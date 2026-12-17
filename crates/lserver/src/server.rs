//! Servidor dedicado: listener TCP, mapa del mundo y manejo de conexiones.
//!
//! La fase 3 integra la ola 1 de la migración (ver `NOTES.md`):
//!
//! * **Handshake INIT2/auth** (subset): `TOSERVER_INIT` → compuerta de
//!   versión → `TOCLIENT_HELLO` (auth `AUTH_MECHANISM_NONE` solamente) →
//!   `TOCLIENT_AUTH_ACCEPT` → espera del `TOSERVER_INIT2` del cliente (ACK
//!   según upstream) → streaming. SRP y legacy password se difieren.
//! * **Streaming paralelo** del área de spawn (ver [`crate::streaming`]):
//!   generación con rayon + luz solar lateral + `TOCLIENT_BLOCKDATA` en
//!   orden canónico determinista.
//! * **Node timers** (ver [`crate::timers`]): el servidor posee un
//!   [`lmap::NodeTimers`] y un loop de tick de mundo (10 Hz) que se detiene
//!   con el shutdown; API pública testeable con reloj inyectable
//!   ([`Server::schedule_node_timer`] / [`Server::tick_node_timers`]).
//! * **Iluminación paralela** (ver [`crate::lighting`]): luz solar por
//!   bloque del área de spawn con `llight` + rayon, almacenamiento lateral
//!   ([`Server::sunlight`]); el formato de cable no cambia.
//! * **Fase 4 — mods y edición de nodos**:
//!   * El hilo dedicado de mods (módulo interno `crate::mods`) carga `lmods` desde
//!     [`ServerConfig::mods_dir`], despacha `Init`/`Timer`/`Reload`/
//!     `Shutdown` y drena los comandos de los scripts ejecutándolos contra
//!     el `Map` y los node timers del [`Inner`].
//!   * `TOSERVER_EDIT_NODE` (`0x8001`) tras el handshake: el servidor
//!     resuelve el nombre contra el registro de contenidos, aplica el nodo
//!     al `Map` y difunde `TOCLIENT_ADDNODE` a TODOS los clientes (el
//!     editor incluido). Las denegaciones son silenciosas para el cliente y
//!     se loguean (decisión documentada en `lnet::TOSERVER_EDIT_NODE`).
//!   * Difusión: un canal `tokio::sync::broadcast` de frames ya codificados;
//!     cada conexión se suscribe ANTES del streaming del spawn y una tarea
//!     "bomba de salida" (`outbound_pump`) los escribe en su socket. Los
//!     bloques del streaming inicial NO cambian de camino (se escriben
//!     directo en la conexión, en orden canónico).
//! * **Fase 5 — features opt-in gateadas por [`ServerConfig`]**:
//!   * `lighting_enabled`: [`llight::propagate_light`] se aplica a los
//!     bloques del spawn recién generados (ver [`crate::streaming`]) y a
//!     cada edición de nodo aplicada ([`apply_node`], clientes y mods)
//!     ANTES de serializar/difundir. Con el flag apagado, `param1` no se
//!     toca (comportamiento de las fases 3-4).
//!   * `chat_enabled`: `TOSERVER_CHAT_MESSAGE` (`0x8002`) tras el
//!     handshake: contenido ≤ [`MAX_CHAT_CONTENT_LEN`] bytes UTF-8, `sender`
//!     corregido al jugador autenticado de la conexión y difusión
//!     `TOCLIENT_CHAT_MESSAGE` (`0x8003`) a TODOS los clientes (el emisor
//!     incluido) por el mismo canal de difusión. Con el flag apagado los
//!     mensajes se loguean e ignoran (sin difusión).
//!   * `save_enabled`: [`crate::persistence`] carga el mundo de
//!     [`ServerConfig::world_dir`] al arrancar y lo guarda al apagar (antes
//!     del shutdown de mods). Con el flag apagado, cero escrituras en disco.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use lcore::{Error, NodeId, Result, MAP_BLOCK_SIZE, V3F, V3S};
use llight::SunlightMask;
use lmap::{ContentDefinitions, Map, MapBlock, MapNode, NodeTimers};
use lnet::{
    command_name, decode_frame, decode_message, encode_frame, ToClientAccessDenied,
    ToClientAddNode, ToClientAuthAccept, ToClientChatMessage, ToClientHello, ToServerChatMessage,
    ToServerEditNode, ToServerInit, ToServerInit2, AUTH_MECHANISM_NONE,
    SERVER_ACCESSDENIED_WRONG_VERSION, TOCLIENT_ACCESS_DENIED, TOCLIENT_ADDNODE,
    TOCLIENT_AUTH_ACCEPT, TOCLIENT_CHAT_MESSAGE, TOCLIENT_HELLO, TOSERVER_CHAT_MESSAGE,
    TOSERVER_EDIT_NODE, TOSERVER_INIT, TOSERVER_INIT2,
};
use lworldgen::{TerrainGenerator, WorldGenSettings};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, oneshot, Notify};
use tracing::{debug, error, info, warn};

use crate::config::{ServerConfig, DEFAULT_RECOMMENDED_SEND_INTERVAL};
use crate::framing;
use crate::mods;
use crate::persistence;
use crate::streaming;
use crate::timers;

/// Bloquea un `Mutex` compartido del [`Inner`], recuperándose de un veneno.
///
/// El estado compartido puede tener locks tomados por tareas que paniquearon
/// (no debería ocurrir: el servidor nunca panica por datos de cliente); en
/// ese caso se recupera el estado con [`PoisonError::into_inner`] y se
/// loguea, en vez de propagar el fallo.
///
/// [`PoisonError::into_inner`]: std::sync::PoisonError::into_inner
pub(crate) fn lock_shared<'a, T>(name: &str, lock: &'a Mutex<T>) -> MutexGuard<'a, T> {
    match lock.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            warn!(name, "lock envenenado; se recupera el estado compartido");
            poisoned.into_inner()
        }
    }
}

/// Bloquea el mapa del mundo, recuperándose de un veneno.
pub(crate) fn lock_map(map: &Mutex<Map>) -> MutexGuard<'_, Map> {
    lock_shared("mapa del mundo", map)
}

/// Bloquea el registro de node timers, recuperándose de un veneno.
pub(crate) fn lock_timers(timers: &Mutex<NodeTimers>) -> MutexGuard<'_, NodeTimers> {
    lock_shared("node timers", timers)
}

/// Bloquea el registro de máscaras de luz solar, recuperándose de un veneno.
pub(crate) fn lock_sunlight(
    sunlight: &Mutex<HashMap<V3S, SunlightMask>>,
) -> MutexGuard<'_, HashMap<V3S, SunlightMask>> {
    lock_shared("luz solar", sunlight)
}

/// Bloquea un bloque para lectura, recuperándose de un veneno.
pub(crate) fn read_block(block: &RwLock<MapBlock>) -> RwLockReadGuard<'_, MapBlock> {
    match block.read() {
        Ok(guard) => guard,
        Err(poisoned) => {
            warn!("lock de bloque envenenado (lectura); se recupera el estado");
            poisoned.into_inner()
        }
    }
}

/// Bloquea un bloque para escritura, recuperándose de un veneno.
pub(crate) fn write_block(block: &RwLock<MapBlock>) -> RwLockWriteGuard<'_, MapBlock> {
    match block.write() {
        Ok(guard) => guard,
        Err(poisoned) => {
            warn!("lock de bloque envenenado (escritura); se recupera el estado");
            poisoned.into_inner()
        }
    }
}

/// Estado compartido entre todas las conexiones del servidor.
///
/// El mundo (`map` + `gen`) es compartido: los bloques generados para un
/// cliente se reutilizan para los siguientes. El `map` vive detrás de un
/// `Mutex` porque [`Map::get_or_create_block`] exige `&mut self`; el lock
/// nunca se sostiene a través de un `.await` (la generación de terreno,
/// que es el trabajo costoso, ocurre fuera de él, en paralelo con rayon).
///
/// Fase 3 añade: el registro de node timers ([`NodeTimers`], con su reloj de
/// mundo), el almacenamiento lateral de máscaras de luz solar por bloque
/// ([`llight::SunlightMask`]) y la marca [`Self::shutting_down`] que detiene
/// el loop de tick de mundo con el shutdown.
///
/// Fase 4 añade: el canal de difusión [`Self::broadcast`] (frames de
/// `lnet` ya codificados que las conexiones suscritas escriben en sus
/// sockets) y la resolución nombre → [`NodeId`]
/// ([`Self::content_names`]) que usan las ediciones de clientes y los
/// comandos `SetNode` de los mods.
pub(crate) struct Inner {
    /// Configuración del servidor.
    pub(crate) config: ServerConfig,
    /// Mapa del mundo con lock estructural.
    pub(crate) map: Mutex<Map>,
    /// Generador determinista de terreno (construido con `config.seed`).
    pub(crate) gen: TerrainGenerator,
    /// Contenidos de mundo registrados (`lworldgen::register_contents`).
    pub(crate) contents: Arc<ContentDefinitions>,
    /// Señal de apagado gracioso (compartida con el loop de tick).
    pub(crate) shutdown: Arc<Notify>,
    /// Marca de shutdown ya señalizado: red de seguridad para el loop de
    /// tick (ver [`timers::world_tick_loop`]).
    pub(crate) shutting_down: AtomicBool,
    /// Node timers del mundo (fase 3; reloj inyectable vía
    /// [`crate::Server::tick_node_timers`]).
    pub(crate) timers: Mutex<NodeTimers>,
    /// Máscaras de luz solar por posición de bloque (almacenamiento lateral
    /// fase 3; el cable no cambia).
    pub(crate) sunlight: Mutex<HashMap<V3S, SunlightMask>>,
    /// Difusión de frames salientes (fase 4): cada frame es la salida de
    /// [`lnet::encode_frame`] (id + payload, sin el prefijo de longitud del
    /// [`crate::framing`], que añade la bomba de salida de cada conexión).
    /// Las conexiones se suscriben con [`broadcast::Sender::subscribe`]
    /// antes del streaming del spawn; el servidor difunde `ADDNODE`/
    /// `REMOVENODE` aquí (edición de clientes y `SetNode` de mods).
    pub(crate) broadcast: broadcast::Sender<Vec<u8>>,
    /// Resolución nombre → [`NodeId`] del registro de contenidos (fase 4):
    /// la usan `TOSERVER_EDIT_NODE` y el comando `SetNode` de los mods.
    /// [`ContentDefinitions`] no tiene iteración, así que se construye
    /// escaneando el espacio de `NodeId` una sola vez al crear el `Inner`
    /// (ver [`build_content_names`]).
    pub(crate) content_names: HashMap<String, NodeId>,
}

/// Capacidad del canal de difusión de frames (fase 4), en frames por
/// suscriptor.
///
/// Los frames difundidos son `ADDNODE`/`REMOVENODE` (bytes pequeños); una
/// capacidad de 128 da margen a ráfagas de edición (mods + varios clientes)
/// sin retener memoria relevante. Un suscriptor que se atrase más allá
/// recibe [`broadcast::error::RecvError::Lagged`] y la bomba de salida lo
/// loguea (los frames más viejos se pierden para ÉSE cliente; el mundo del
/// servidor manda).
pub(crate) const BROADCAST_CAPACITY: usize = 128;

impl Inner {
    /// Construye el estado compartido: registra los contenidos de mundo y
    /// crea el generador de terreno a partir de `config.seed`.
    pub(crate) fn new(config: ServerConfig) -> Self {
        let mut contents = ContentDefinitions::new();
        // El registro de contenidos de mundo no depende de clientes; si
        // fallara (p. ej. ids duplicados), se loguea y el servidor sigue
        // con el registro parcial (nunca pánico).
        if let Err(err) = lworldgen::register_contents(&mut contents) {
            error!(%err, "no se pudieron registrar los contenidos de mundo");
        }
        let settings = WorldGenSettings {
            seed: config.seed,
            ..Default::default()
        };
        let gen = TerrainGenerator::new(&settings);
        let content_names = build_content_names(&contents);
        let (broadcast, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            config,
            map: Mutex::new(Map::new()),
            gen,
            contents: Arc::new(contents),
            shutdown: Arc::new(Notify::new()),
            shutting_down: AtomicBool::new(false),
            timers: Mutex::new(NodeTimers::new()),
            sunlight: Mutex::new(HashMap::new()),
            broadcast,
            content_names,
        }
    }
}

/// Construye la resolución nombre → [`NodeId`] del registro de contenidos
/// (fase 4).
///
/// [`ContentDefinitions`] solo expone `NodeId → definición` (sin iteración),
/// así que se escanea el espacio completo de `NodeId` (`0..=u16::MAX`,
/// 65536 búsquedas baratas en un `HashMap`) UNA sola vez al crear el
/// estado compartido. Nombres vacíos se ignoran (definiciones sin nombre);
/// un nombre duplicado entre dos ids conserva el id MÁS BAJO (el escaneo es
/// ascendente) y se loguea.
fn build_content_names(contents: &ContentDefinitions) -> HashMap<String, NodeId> {
    let mut names: HashMap<String, NodeId> = HashMap::new();
    for id in 0..=u16::MAX {
        let id = NodeId(id);
        let Ok(definition) = contents.get(id) else {
            continue;
        };
        if definition.name.is_empty() {
            continue;
        }
        match names.entry(definition.name.clone()) {
            std::collections::hash_map::Entry::Occupied(previous) => {
                warn!(
                    name = %definition.name,
                    kept = ?previous.get(),
                    discarded = ?id,
                    "nombre de contenido duplicado en el registro; se conserva el id más bajo"
                );
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(id);
            }
        }
    }
    names
}

/// Divide una posición ABSOLUTA de nodo en (bloque, coords locales).
///
/// Equivalente al `>> 4` de Luanti: el bloque es la división por piso de
/// cada eje entre [`MAP_BLOCK_SIZE`] y las coords locales quedan en
/// `0..=15`. `div_euclid` con divisor positivo es división por piso
/// (correcta también para coordenadas negativas) y toda la aritmética cabe
/// en `i16` sin desbordar (mismo cálculo que `lclient::split_node_position`;
/// la unificación en `lnet`/`lcore` es fase 5).
pub(crate) fn split_node_position(pos: V3S) -> (V3S, V3S) {
    let block = V3S::new(
        pos.x.div_euclid(MAP_BLOCK_SIZE),
        pos.y.div_euclid(MAP_BLOCK_SIZE),
        pos.z.div_euclid(MAP_BLOCK_SIZE),
    );
    let local = V3S::new(
        pos.x - block.x * MAP_BLOCK_SIZE,
        pos.y - block.y * MAP_BLOCK_SIZE,
        pos.z - block.z * MAP_BLOCK_SIZE,
    );
    (block, local)
}

/// Resuelve un nombre de contenido contra el registro del servidor.
///
/// `None` si el nombre no está registrado (la edición se deniega: silencio
/// para el cliente, log en el servidor).
pub(crate) fn resolve_content(inner: &Inner, content: &str) -> Option<NodeId> {
    inner.content_names.get(content).copied()
}

/// Aplica `id` como contenido del nodo en la posición absoluta `pos`.
///
/// Crea el bloque si falta (`get_or_create_block`) y escribe el nodo bajo el
/// `RwLock` del bloque. Locks breves y en orden fijo (mapa → bloque), igual
/// que el streaming: nunca se sostiene un lock a través de un `.await`.
/// Un fallo de escritura (imposible con coords locales válidas) se loguea;
/// nunca hay pánico.
///
/// Fase 5 (gate [`ServerConfig::lighting_enabled`]): con el flag activo, la
/// iluminación completa del bloque editado
/// ([`llight::propagate_light`]) se recalcula AQUÍ (mismo lock de escritura,
/// ANTES de difundir `TOCLIENT_ADDNODE` o serializar el bloque), así todo
/// consumidor posterior del mapa ve `param1` al día. Con el flag apagado
/// (default) `param1` no se toca: comportamiento de las fases 3-4.
pub(crate) fn apply_node(inner: &Inner, pos: V3S, id: NodeId) {
    let (block_pos, local) = split_node_position(pos);
    let block = {
        let mut map = lock_map(&inner.map);
        map.get_or_create_block(block_pos)
    };
    let mut guard = write_block(&block);
    if let Err(err) = guard.set_node(local, MapNode::new(id)) {
        warn!(%pos, %id, %err, "no se pudo aplicar el nodo al mapa");
    }
    if inner.config.lighting_enabled {
        llight::propagate_light(&mut guard, &inner.contents);
    }
}

/// Codifica el frame `TOCLIENT_ADDNODE` que difunde el nodo `id` en `pos`.
///
/// `param1`/`param2` van a 0 (subset: la semántica CPT_*/facedir de
/// `src/nodedef.h` upstream es fase posterior; el nodo se transmite con su
/// contenido y params por defecto). `None` solo si bincode fallara
/// (imposible para este tipo plano; se loguea y se difunde nada).
pub(crate) fn add_node_frame(pos: V3S, id: NodeId) -> Option<Vec<u8>> {
    let (block, _) = split_node_position(pos);
    let message = ToClientAddNode {
        block,
        pos,
        param0: id.0,
        param1: 0,
        param2: 0,
    };
    match encode_frame(TOCLIENT_ADDNODE, &message) {
        Ok(frame) => Some(frame),
        Err(err) => {
            error!(%pos, %id, %err, "no se pudo codificar el frame ADDNODE difundido");
            None
        }
    }
}

/// Difunde un nodo recién aplicado a TODAS las conexiones suscritas.
///
/// Sin suscriptores (o con el canal cerrado) es un no-op: el cambio ya vive
/// en el `Map` del servidor y los nuevos clientes lo reciben por el
/// streaming/bloques. Errores de difusión se loguean a `debug` (no hay nada
/// que reparar).
pub(crate) fn broadcast_node(inner: &Inner, pos: V3S, id: NodeId) {
    let Some(frame) = add_node_frame(pos, id) else {
        return;
    };
    if let Err(err) = inner.broadcast.send(frame) {
        debug!(%pos, %err, "difusión ADDNODE sin suscriptores (o canal cerrado)");
    }
}

/// Longitud máxima del contenido de un mensaje de chat, en bytes UTF-8
/// (fase 5).
///
/// `String::len` es la longitud en bytes; el contenido de
/// [`lnet::ToServerChatMessage`] ya es UTF-8 por tipo, así que la
/// comprobación de bytes Y de UTF-8 queda cubierta con una sola medida.
/// El límite lo fija el contrato de la fase 5 (ver
/// [`lnet::TOSERVER_CHAT_MESSAGE`]); un mensaje mayor se deniega en
/// silencio (logueado en el servidor).
pub(crate) const MAX_CHAT_CONTENT_LEN: usize = 512;

/// Difunde un mensaje de chat (`TOCLIENT_CHAT_MESSAGE`) a TODAS las
/// conexiones suscritas (fase 5).
///
/// Usa el mismo canal de difusión que `ADDNODE`/`REMOVENODE` (las bombas de
/// salida lo escriben en los sockets después del streaming inicial). Sin
/// suscriptores (o con el canal cerrado) es un no-op logueado a `debug`.
pub(crate) fn broadcast_chat(inner: &Inner, sender: &str, content: &str) {
    let message = ToClientChatMessage {
        sender: sender.to_owned(),
        content: content.to_owned(),
    };
    match encode_frame(TOCLIENT_CHAT_MESSAGE, &message) {
        Ok(frame) => {
            if let Err(err) = inner.broadcast.send(frame) {
                debug!(%err, "difusión de chat sin suscriptores (o canal cerrado)");
            }
        }
        Err(err) => {
            error!(%err, "no se pudo codificar el frame de chat difundido");
        }
    }
}

/// Procesa un `TOSERVER_CHAT_MESSAGE` de un cliente (fase 5).
///
/// Gates y validación, en orden (todos con denegación SILENCIOSA para el
/// cliente y log en el servidor, política de [`lnet::TOSERVER_EDIT_NODE`]):
///
/// 1. [`ServerConfig::chat_enabled`] apagado (default): loguea e ignora —
///    sin difusión ni cierre de conexión.
/// 2. Contenido > [`MAX_CHAT_CONTENT_LEN`] bytes UTF-8: denegado.
/// 3. **Corrección del remitente (decisión documentada)**: si `sender` no
///    coincide con el nombre del jugador autenticado en la conexión
///    (`TOSERVER_INIT.player_name`), se loguea y se CORRIGE al autenticado
///    en vez de denegar: el subset de auth es `NONE` (no hay credenciales
///    que verificar más allá del nombre de la conexión), y corregir mantiene
///    la difusión viva ante clientes maliciosos o torpes. Un cliente no puede
///    hacer pasar un mensaje por otro emisor: el `sender` difundido es SIEMPRE
///    el de la conexión.
///
/// Si pasa todo: se difunde [`lnet::ToClientChatMessage`] con el `sender`
/// corregido al canal de difusión (TODOS los clientes, incluido el emisor).
pub(crate) fn handle_chat_message(
    inner: &Inner,
    connection_player: &str,
    msg: &ToServerChatMessage,
) {
    if !inner.config.chat_enabled {
        warn!(
            sender = %msg.sender,
            "chat desactivado (chat.enabled = false); mensaje ignorado (sin difusión)"
        );
        return;
    }
    if msg.content.len() > MAX_CHAT_CONTENT_LEN {
        warn!(
            sender = %msg.sender,
            len = msg.content.len(),
            limite = MAX_CHAT_CONTENT_LEN,
            "mensaje de chat denegado: contenido demasiado largo (silencioso para el cliente)"
        );
        return;
    }
    let sender = if msg.sender == connection_player {
        connection_player
    } else {
        warn!(
            declared = %msg.sender,
            authenticated = %connection_player,
            "chat: sender no coincide con la conexión autenticada; se corrige"
        );
        connection_player
    };
    info!(%sender, len = msg.content.len(), "mensaje de chat difundido");
    broadcast_chat(inner, sender, &msg.content);
}

/// Servidor dedicado del motor.
///
/// Posee el mundo ([`Map`], [`ContentDefinitions`] registrados por
/// `lworldgen`, el generador de terreno determinista, el registro de node
/// timers [`lmap::NodeTimers`] y el almacenamiento lateral de luz solar), la
/// [`ServerConfig`] y el listener TCP, que se crea con [`Server::bind`].
/// [`Server::run`] acepta conexiones concurrentemente (una tarea tokio por
/// conexión con `tokio::spawn`), lanza el loop de tick de mundo
/// ([`timers::world_tick_loop`]) y termina hasta que se señaliza el apagado
/// con [`Server::shutdown`] o [`Server::shutdown_handle`].
///
/// Por conexión (fases 2-5): compuerta de versión en `TOSERVER_INIT` (ver
/// [`ServerConfig`]), respuesta `TOCLIENT_HELLO` (auth `NONE` solamente) o
/// rechazo `TOCLIENT_ACCESS_DENIED`, `TOCLIENT_AUTH_ACCEPT` inmediato,
/// espera del `TOSERVER_INIT2` del cliente y streaming paralelo del área de
/// spawn con `TOCLIENT_BLOCKDATA` cuando `config.gen_radius > 0`. Tras el
/// handshake, `TOSERVER_EDIT_NODE` (fase 4) edita nodos y se difunde
/// `TOCLIENT_ADDNODE` a todos, y `TOSERVER_CHAT_MESSAGE` (fase 5, gate
/// [`ServerConfig::chat_enabled`]) se valida y difunde
/// `TOCLIENT_CHAT_MESSAGE`; cualquier otro comando cierra la conexión.
///
/// [`Server::run`] lanza además el hilo dedicado de mods (fase 4, módulo
/// interno `crate::mods`): carga los mods de `config.mods_dir`, despacha
/// `Init`/`Timer`/`Reload`/`Shutdown` y ejecuta los comandos que encolan
/// los scripts. El apagado los detiene limpiamente.
///
/// Ninguna entrada de un cliente puede provocar pánico: todo error se
/// loguea y la conexión muere sola.
pub struct Server {
    inner: Arc<Inner>,
    listener: Option<TcpListener>,
    /// Hilo dedicado de mods (fase 4), lanzado por [`Server::run`].
    /// `None` antes de `run` o tras el apagado (ya detenido).
    mod_thread: Option<mods::ModThreadHandle>,
}

impl Server {
    /// Crea un servidor con la configuración dada.
    ///
    /// Registra los contenidos de mundo (`lworldgen::register_contents`) y
    /// construye el generador de terreno determinista a partir de
    /// `config.seed`. El listener no se bindea hasta [`Server::bind`] o
    /// [`Server::run`], y los mods NO se cargan hasta [`Server::run`]
    /// (decisión documentada en el módulo interno `crate::mods`: los
    /// constructores no lanzan hilos).
    pub fn new(config: ServerConfig) -> Self {
        Self {
            inner: Arc::new(Inner::new(config)),
            listener: None,
            mod_thread: None,
        }
    }

    /// Configuración actual del servidor.
    pub fn config(&self) -> &ServerConfig {
        &self.inner.config
    }

    /// Acceso al mapa del mundo.
    ///
    /// Devuelve un guard de lock: el mapa es compartido entre conexiones y
    /// su estructura exige exclusividad mutua. El acceso a bloques
    /// individuales pasa por los `Arc<RwLock<MapBlock>>` que
    /// [`Map::get_block`] y [`Map::get_or_create_block`] devuelven, que ya
    /// no requieren sostener el lock del mapa.
    pub fn map(&self) -> MutexGuard<'_, Map> {
        lock_map(&self.inner.map)
    }

    /// Registro de contenidos de mundo (compartido).
    ///
    /// Devuelve un `Arc` propio para que el registro pueda vivir más allá
    /// del `Server` (p. ej. a través de un `tokio::spawn` que mueva el
    /// servidor, como hacen los tests de integración).
    pub fn contents(&self) -> Arc<ContentDefinitions> {
        Arc::clone(&self.inner.contents)
    }

    /// Máscara de luz solar del bloque en `pos` (almacenamiento lateral
    /// fase 3).
    ///
    /// Devuelve un clon de la máscara calculada con `llight` para los
    /// bloques del área de spawn (ver [`crate::lighting`]); `None` si el
    /// bloque aún no tiene máscara (el área no se ha generado —todavía no
    /// hay conexión que complete el handshake— o `gen_radius = 0`).
    ///
    /// Subset documentado: la iluminación aún no se manda al cliente (el
    /// formato de cable no cambia; `NOTES.md` fase 3).
    pub fn sunlight(&self, pos: V3S) -> Option<SunlightMask> {
        lock_sunlight(&self.inner.sunlight).get(&pos).cloned()
    }

    /// Programa un node timer en `pos` que expira en `time + delay`.
    ///
    /// Subset fase 3 de `NodeTimerList` upstream (ver [`lmap::NodeTimers`]):
    /// el servidor posee el registro de timers y el loop de tick de mundo
    /// ([`Server::run`] lo lanza con [`crate::config::DEFAULT_WORLD_TICK_INTERVAL`]
    /// de periodo, 10 Hz). Las posiciones expiradas se loguean con
    /// `tracing` (aún no hay acción de gameplay). El reloj lo avanza el loop
    /// de tick o [`Server::tick_node_timers`] (reloj inyectable para tests):
    /// programa un timer aquí y avanza el reloj a mano para determinismo.
    ///
    /// # Errors
    ///
    /// Devuelve [`lmap::Error::OutOfRange`] si `delay` es negativo o `NaN`
    /// (ver [`lmap::NodeTimers::add`]).
    pub fn schedule_node_timer(&self, pos: V3S, delay: f32) -> lmap::Result<()> {
        timers::schedule(&self.inner, pos, delay)
    }

    /// Avanza el reloj de mundo `dtime` segundos y devuelve las posiciones
    /// con node timer expirado, en orden determinista (expiración y luego
    /// posición; ver [`lmap::NodeTimers::step`]).
    ///
    /// Es el mismo camino que usa el loop de tick de [`Server::run`]
    /// ([`timers::world_tick_loop`]), con el `dtime` inyectable para tests:
    /// no depende del tiempo real ni del loop. En el loop el `dtime` es el
    /// delta real medido entre ticks de `interval`.
    ///
    /// # Errors
    ///
    /// Devuelve [`lmap::Error::OutOfRange`] si `dtime` es negativo o `NaN`
    /// (ver [`lmap::NodeTimers::advance`]).
    pub fn tick_node_timers(&self, dtime: f32) -> lmap::Result<Vec<V3S>> {
        timers::tick(&self.inner, dtime)
    }

    /// Clon del [`Notify`] de apagado.
    ///
    /// Útil para señalizar el shutdown desde otro contexto, por ejemplo
    /// tras mover el `Server` dentro de una tarea con `tokio::spawn` (como
    /// hacen los tests). Para reproducir [`Server::shutdown`] desde la
    /// manija hay que despertar a **todos** los waiters:
    /// `notify_one()` (guarda un permiso si aún no hay waiters —carrera
    /// shutdown-before-run—) seguido de `notify_waiters()` (despierta a los
    /// waiters ya registrados: el bucle de `run` y el loop de tick, que
    /// comparten este `Notify`).
    pub fn shutdown_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.inner.shutdown)
    }

    /// Señaliza el apagado gracioso: [`Server::run`] termina su bucle, deja
    /// de aceptar conexiones, detiene el loop de tick de mundo y devuelve
    /// `Ok`.
    ///
    /// Despierta a **todos** los waiters del [`Notify`] compartido (el bucle
    /// de aceptación de `run` y el loop de tick, que esperan el mismo):
    ///
    /// * `notify_one` guarda un permiso si aún no hay waiters registrados
    ///   (carrera shutdown-before-run: el primer `notified()` de `run` se
    ///   completa al instante).
    /// * `notify_waiters` despierta a los waiters ya registrados (caso
    ///   normal: `run` y el loop de tick están esperando). Con un solo
    ///   `notify_one` sólo uno sería despertado y el otro quedaría colgado.
    pub fn shutdown(&self) {
        self.inner.shutdown.notify_one();
        self.inner.shutdown.notify_waiters();
    }

    /// Bindea el listener TCP en `config.bind_addr` y devuelve la dirección
    /// real asignada.
    ///
    /// Con puerto `0` en la config, la dirección devuelta incluye el puerto
    /// efímero que asignó el sistema operativo (útil en tests).
    pub async fn bind(&mut self) -> Result<SocketAddr> {
        let listener = TcpListener::bind(self.config().bind_addr).await?;
        let addr = listener.local_addr()?;
        self.listener = Some(listener);
        Ok(addr)
    }

    /// Dirección real del listener, si ya fue bindeado.
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.listener.as_ref().and_then(|l| l.local_addr().ok())
    }

    /// Bucle principal del servidor.
    ///
    /// Si aún no hay listener, bindea con `config.bind_addr`. Lanza el hilo
    /// dedicado de mods (fase 4: carga los mods de `config.mods_dir` de
    /// forma asíncrona —el hilo loguea los nombres cargados—) y el loop de
    /// tick de mundo ([`timers::world_tick_loop`], node timers + eventos
    /// `Timer` hacia los mods), y acepta conexiones concurrentemente con
    /// `tokio::spawn` (cada tarea recibe un clon del [`Arc<Inner>`] con el
    /// mundo compartido) hasta recibir la señal de shutdown
    /// ([`Server::shutdown`]). Los errores de aceptación se loguean y se
    /// reintenta; nunca hacen pánico.
    ///
    /// Antes del bucle de aceptación carga el mundo persistido (fase 5,
    /// gate [`ServerConfig::save_enabled`], ver [`crate::persistence`]):
    /// ANTES de lanzar el hilo de mods para que los `on_init` vean el mundo
    /// guardado. Un `world_dir` ausente o ilegible se loguea y el servidor
    /// arranca con un mundo nuevo (el arranque nunca falla por esto).
    ///
    /// Al terminar el bucle de aceptación detiene el loop de tick con el
    /// mismo [`Notify`] (marca [`Inner::shutting_down`] + `notify_waiters`;
    /// la marca es la red de seguridad si el loop aún no esperaba) y espera
    /// a que su tarea termine (≤ un periodo de tick). Después GUARDA el
    /// mundo (fase 5, mismo gate; DECISIÓN DE ORDEN: el guardado ocurre
    /// ANTES del shutdown de mods para que el estado del mundo quede
    /// persistido aunque el cierre de los scripts se cuelgue o falle — el
    /// coste documentado es que las ediciones de `on_shutdown` NO se
    /// persisten) y por último detiene el hilo de mods (evento `Shutdown` a
    /// los scripts + join, vía `spawn_blocking` para no bloquear el
    /// runtime).
    pub async fn run(&mut self) -> Result<()> {
        let listener = match self.listener.take() {
            Some(listener) => listener,
            None => TcpListener::bind(self.config().bind_addr).await?,
        };
        let addr = listener.local_addr()?;
        info!(
            %addr,
            gen_radius = self.config().gen_radius,
            mods_dir = %self.config().mods_dir.display(),
            lighting_enabled = self.config().lighting_enabled,
            chat_enabled = self.config().chat_enabled,
            save_enabled = self.config().save_enabled,
            "lserver escuchando conexiones"
        );

        // Fase 5 (gate world.save_enabled): carga del mundo persistido
        // ANTES del hilo de mods (los on_init ven el mundo guardado). Con el
        // flag apagado es un no-op (cero acceso a disco).
        persistence::load_world(&self.inner);

        // Hilo dedicado de mods (fase 4): carga asíncrona desde mods_dir;
        // un directorio ausente o mods rotos se loguean y el servidor
        // sigue sin mods (nunca se falla el arranque por esto).
        self.mod_thread = Some(mods::spawn_mod_thread(&self.inner));
        info!("hilo de mods lanzado (la carga y los nombres cargados se loguean allí)");

        // Loop de tick de mundo (fase 3): se detiene con el mismo shutdown.
        // Fase 4: las posiciones expiradas se despachan además como
        // ModEvent::Timer al hilo de mods.
        let mod_tx = self.mod_thread.as_ref().map(mods::ModThreadHandle::sender);
        let tick_task = tokio::spawn(timers::world_tick_loop(Arc::clone(&self.inner), mod_tx));

        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, peer)) => {
                            debug!(%peer, "conexión entrante");
                            let inner = Arc::clone(&self.inner);
                            tokio::spawn(async move {
                                if let Err(err) = serve_client(stream, inner).await {
                                    warn!(%peer, %err, "conexión terminada");
                                }
                            });
                        }
                        Err(err) => {
                            // Error transitorio de aceptación: loguear y
                            // seguir el bucle (nunca tumbar el servidor).
                            error!(%err, "fallo aceptando conexión");
                        }
                    }
                }
                _ = self.inner.shutdown.notified() => {
                    info!("señal de shutdown recibida");
                    break;
                }
            }
        }

        // Detener el loop de tick con el mismo Notify: la marca atómica es
        // la red de seguridad (si el loop aún no estaba esperando el
        // `Notify`, su próximo tick de interval la observa y termina).
        self.inner.shutting_down.store(true, Ordering::Relaxed);
        self.inner.shutdown.notify_waiters();
        // El loop termina al instante (si ya esperaba) o en ≤ un periodo
        // (interval + marca); se espera para no dejar tareas colgando.
        if let Err(err) = tick_task.await {
            warn!(%err, "la tarea del world tick terminó anormalmente");
        }

        // Fase 5 (gate world.save_enabled): guardar el mundo ANTES del
        // shutdown de mods (decisión de orden documentada en run(): el
        // estado del mundo queda persistido aunque el cierre de los scripts
        // se cuelgue; las ediciones de on_shutdown NO se persisten). Con el
        // flag apagado es un no-op (cero escrituras en disco).
        persistence::save_world(&self.inner);

        // Detener el hilo de mods (fase 4): evento Shutdown a los scripts,
        // drenaje pendiente descartado y join. El join se espera vía
        // spawn_blocking (el hilo duerme en cortes de ≤ 50 ms, así que el
        // join es rápido y no se bloquea el runtime de tokio).
        if let Some(handle) = self.mod_thread.take() {
            if let Err(err) = tokio::task::spawn_blocking(move || handle.stop()).await {
                warn!(%err, "no se pudo esperar al hilo de mods al detenerlo");
            }
        }

        info!("lserver detenido");
        Ok(())
    }
}

/// Resultado de la compuerta de versión del `TOSERVER_INIT`.
enum VersionCheck {
    /// Hay intersección de rangos: aceptar y desplegar esta versión de
    /// protocolo de red (la cima de la intersección,
    /// `min(client.max, server.max)`).
    Accept {
        /// Versión de protocolo de red a anunciar en `TOCLIENT_HELLO`.
        proto_version: u16,
    },
    /// Sin versión compatible: rechazar con `SERVER_ACCESSDENIED_WRONG_VERSION`.
    Reject {
        /// Razón legible para el log y el payload de `ACCESS_DENIED`.
        reason: String,
    },
}

/// Compuerta de versión en `TOSERVER_INIT` (subset fase 2, documentado en
/// [`ServerConfig`]).
///
/// Reglas, en orden:
///
/// 1. `client.serialization_ver > server.serialization_ver` → rechazo: el
///    servidor no puede leer un formato de serialización más nuevo que el
///    que despliega.
/// 2. Intersección de rangos de protocolo
///    `[max(cmin, smin), min(cmax, smax)]`; si está vacía
///    (`lo > hi`) → rechazo. Un rango de cliente invertido (`cmin > cmax`)
///    cae aquí sin pánico.
/// 3. Si no → aceptación con `proto_version = min(cmax, smax)` (espejo de
///    la negociación `net_proto_version` de upstream).
fn check_version(server: &ServerConfig, client: &ToServerInit) -> VersionCheck {
    if client.serialization_ver > server.serialization_ver {
        return VersionCheck::Reject {
            reason: format!(
                "client serialization version {} is newer than server {}",
                client.serialization_ver, server.serialization_ver
            ),
        };
    }
    let lo = client.min_proto_version.max(server.proto_min);
    let hi = client.max_proto_version.min(server.proto_max);
    if lo > hi {
        return VersionCheck::Reject {
            reason: format!(
                "no protocol version overlap: client {}..={}, server {}..={}",
                client.min_proto_version,
                client.max_proto_version,
                server.proto_min,
                server.proto_max,
            ),
        };
    }
    VersionCheck::Accept { proto_version: hi }
}

/// Atiende una conexión de cliente a través del handshake y la fase 4.
///
/// Etapas (ver [`ServerConfig`] para la compuerta de versión):
///
/// 1. **`TOSERVER_INIT`**: compuerta de versión; rechazo →
///    `TOCLIENT_ACCESS_DENIED` (`SERVER_ACCESSDENIED_WRONG_VERSION`) y
///    cierre. Aceptación → `TOCLIENT_HELLO` (auth `AUTH_MECHANISM_NONE`
///    solamente) + `TOCLIENT_AUTH_ACCEPT` (aceptación inmediata, subset
///    NONE; SRP/legacy diferidos).
/// 2. **`TOSERVER_INIT2`**: el servidor espera el ACK del cliente (upstream:
///    "Sent as an ACK for TOCLIENT_AUTH_ACCEPT. After this, the server can
///    send data"). Payload vacío válido (`lang: None`, espejo del
///    `if (pkt->getSize() > 0)` de `Server::handleCommand_Init2`); basura →
///    cierre.
/// 3. **Streaming**: solo tras el `INIT2`, el área de spawn
///    ([`streaming::stream_spawn_area`], generación paralela) si
///    `gen_radius > 0`. Antes del streaming la conexión ya está SUSCRITA al
///    canal de difusión (fase 4): las ediciones aplicadas mientras se
///    envían los bloques se encolan para este cliente en vez de perderse.
/// 4. **Edición de nodos (fase 4) y chat (fase 5)**: tras el streaming
///    arranca la bomba de salida ([`outbound_pump`]: escribe los frames
///    difundidos en el socket, así el cliente recibe primero los bloques y
///    después los `ADDNODE`/chat encolados) y el bucle de lectura acepta:
///    * [`TOSERVER_EDIT_NODE`]: resuelve el contenido, aplica el nodo al
///      `Map` y difunde `TOCLIENT_ADDNODE` a TODOS los clientes (el editor
///      incluido). Las denegaciones (contenido desconocido) son silenciosas
///      para el cliente y se loguean (decisión documentada en
///      `lnet::TOSERVER_EDIT_NODE`).
///    * [`TOSERVER_CHAT_MESSAGE`] (gate [`ServerConfig::chat_enabled`]):
///      [`handle_chat_message`] valida (≤ [`MAX_CHAT_CONTENT_LEN`] bytes
///      UTF-8, `sender` corregido al jugador autenticado de la conexión) y
///      difunde `TOCLIENT_CHAT_MESSAGE` a todos. Con el flag apagado se
///      loguea e ignora (la conexión NO se cierra).
///
/// Comando desconocido, frame malformado, payload inválido o EOF en esta
/// etapa: se loguea y la conexión se cierra — nunca pánico. Devuelve `Ok(())`
/// si la conexión terminó limpiamente y `Err` si hubo protocolo inválido o
/// error de E/S; el llamador sólo loguea el resultado.
async fn serve_client(stream: TcpStream, inner: Arc<Inner>) -> Result<()> {
    let (mut reader, mut writer) = stream.into_split();

    // Etapa 1: TOSERVER_INIT + compuerta de versión.
    let frame = framing::read_frame(&mut reader).await?;
    let (cmd, payload) =
        decode_frame(&frame).map_err(|err| Error::Protocol(format!("malformed frame: {err}")))?;
    if cmd != TOSERVER_INIT {
        // Sólo se conoce el init como primer comando; cualquier otro id
        // cierra la conexión limpiamente (logueado).
        warn!(
            cmd,
            name = command_name(cmd),
            "comando desconocido o fuera de etapa (se esperaba TOSERVER_INIT)"
        );
        return Err(Error::Protocol(format!(
            "expected TOSERVER_INIT, got {cmd} ({})",
            command_name(cmd)
        )));
    }
    // El payload debe ser un ToServerInit válido; si no, es un error de
    // decoding: se loguea y la conexión muere.
    let init: ToServerInit = decode_message(&payload)
        .map_err(|err| Error::Protocol(format!("invalid TOSERVER_INIT payload: {err}")))?;
    // Fase 5: jugador autenticado de ESTA conexión (el `player_name` del
    // `TOSERVER_INIT`): el `sender` de los mensajes de chat se corrige a
    // este valor (ver handle_chat_message).
    let player_name = init.player_name.clone();
    handle_init(&inner, &mut writer, &init).await?;

    // Etapa 2: TOSERVER_INIT2 (ACK del AUTH_ACCEPT; el servidor no streamea
    // antes de recibirlo).
    let frame = framing::read_frame(&mut reader).await?;
    let (cmd, payload) =
        decode_frame(&frame).map_err(|err| Error::Protocol(format!("malformed frame: {err}")))?;
    if cmd != TOSERVER_INIT2 {
        warn!(
            cmd,
            name = command_name(cmd),
            "comando fuera de etapa tras TOCLIENT_AUTH_ACCEPT (se esperaba TOSERVER_INIT2)"
        );
        return Err(Error::Protocol(format!(
            "expected TOSERVER_INIT2 after AUTH_ACCEPT, got {cmd} ({})",
            command_name(cmd)
        )));
    }
    let init2 = decode_init2(&payload)?;
    debug!(
        lang = ?init2.lang,
        "TOSERVER_INIT2 recibido; el cliente ACKeó AUTH_ACCEPT"
    );

    // Fase 4: suscripción a la difusión ANTES del streaming: cualquier
    // edición aplicada mientras se envían los bloques queda encolada para
    // esta conexión (el broadcast retiene los frames por suscriptor).
    let broadcast_rx = inner.broadcast.subscribe();
    let (cancel_tx, cancel_rx) = oneshot::channel();

    // Etapa 3: streaming del área de spawn (si está activado): generación
    // paralela + luz solar + TOCLIENT_BLOCKDATA en orden canónico. Los
    // bloques del streaming NO pasan por el canal de difusión (camino
    // propio documentado): así el orden canónico es el único camino.
    if inner.config.gen_radius > 0 {
        streaming::stream_spawn_area(&mut writer, &inner).await?;
    }

    // Etapa 4 (fase 4): bomba de salida + bucle de edición de nodos. La
    // bomba escribe en el socket los frames que otros (u otra conexión, o
    // los mods) difundan; arranca DESPUÉS del streaming para que el cliente
    // reciba primero los bloques y después los ADDNODE encolados.
    let pump = tokio::spawn(outbound_pump(writer, broadcast_rx, cancel_rx));

    loop {
        let frame = match framing::read_frame(&mut reader).await {
            Ok(frame) => frame,
            Err(err) => {
                // EOF del cliente o error de E/S: la conexión termina
                // limpiamente (logueado; nunca pánico).
                debug!(%err, "lectura terminada tras el handshake; cerrando la conexión");
                break;
            }
        };
        let (cmd, payload) = match decode_frame(&frame) {
            Ok(parts) => parts,
            Err(err) => {
                warn!(%err, "frame malformado tras el handshake; cerrando la conexión");
                break;
            }
        };
        match cmd {
            TOSERVER_EDIT_NODE => {
                let edit: ToServerEditNode = match decode_message(&payload) {
                    Ok(edit) => edit,
                    Err(err) => {
                        warn!(%err, "payload inválido de TOSERVER_EDIT_NODE; cerrando la conexión");
                        break;
                    }
                };
                handle_client_edit(&inner, &edit);
            }
            TOSERVER_CHAT_MESSAGE => {
                // Fase 5 (gate chat.enabled): el handler decide — con el
                // flag apagado loguea e ignora (la conexión sigue abierta),
                // con el flag activo valida y difunde. Un payload
                // indescifrable es violación de protocolo: cierra la
                // conexión (misma política que EDIT_NODE).
                let chat: ToServerChatMessage = match decode_message(&payload) {
                    Ok(chat) => chat,
                    Err(err) => {
                        warn!(%err, "payload inválido de TOSERVER_CHAT_MESSAGE; cerrando la conexión");
                        break;
                    }
                };
                handle_chat_message(&inner, &player_name, &chat);
            }
            other => {
                warn!(
                    cmd = other,
                    name = command_name(other),
                    "comando tras el handshake (fuera del subset); cerrando la conexión"
                );
                break;
            }
        }
    }

    // Señalizar la parada de la bomba: al soltar cancel_tx su `select!`
    // ve el canal cerrado, sale, suelta el write half (cierra el socket
    // de escritura). Se espera a que termine para no dejar la tarea colgando.
    drop(cancel_tx);
    if let Err(err) = pump.await {
        warn!(%err, "la bomba de salida terminó anormalmente");
    }
    Ok(())
}

/// Procesa un `TOSERVER_EDIT_NODE` de un cliente (fase 4).
///
/// Validación: el nombre de contenido debe estar registrado en el registro
/// del servidor (la posición es `i16` por naturaleza —[`V3S`]—, así que no
/// hay rango que validar más). Si se acepta: el nodo se aplica al `Map`
/// (creando el bloque si falta) y se difunde `TOCLIENT_ADDNODE` a TODAS las
/// conexiones suscritas, incluido el editor. Si se deniega (contenido
/// desconocido): silencio para el cliente y log en el servidor (decisión
/// documentada en `lnet::TOSERVER_EDIT_NODE`: upstream no tiene comando
/// "edición denegada").
fn handle_client_edit(inner: &Inner, edit: &ToServerEditNode) {
    let Some(id) = resolve_content(inner, &edit.content) else {
        warn!(
            pos = %edit.pos,
            content = %edit.content,
            "edición denegada: contenido no registrado (silenciosa para el cliente)"
        );
        return;
    };
    info!(
        pos = %edit.pos,
        content = %edit.content,
        ?id,
        "edición de nodo de cliente aplicada"
    );
    apply_node(inner, edit.pos, id);
    broadcast_node(inner, edit.pos, id);
}

/// Bomba de salida de una conexión (fase 4).
///
/// Escribe en el socket de la conexión los frames que llegan por el canal de
/// difusión ([`Inner::broadcast`]), precedidos de su longitud `u16` BE
/// ([`framing`]). Termina cuando:
///
/// * la conexión principal suelta `cancel` (EOF, error o cierre): la bomba
///   sale y el write half se suelta (cierra la escritura del socket);
/// * el canal de difusión se cierra (el servidor se apaga);
/// * un frame no se puede escribir (cliente muerto): se loguea y se sale.
///
/// Un suscriptor atrasado recibe [`broadcast::error::RecvError::Lagged`]: se
/// loguea y se continúa con los frames más recientes (el mundo del servidor
/// manda; ver [`BROADCAST_CAPACITY`]).
async fn outbound_pump(
    mut writer: OwnedWriteHalf,
    mut rx: broadcast::Receiver<Vec<u8>>,
    mut cancel: oneshot::Receiver<()>,
) {
    loop {
        tokio::select! {
            _ = &mut cancel => {
                debug!("bomba de salida detenida (conexión terminada)");
                break;
            }
            received = rx.recv() => match received {
                Ok(frame) => {
                    if let Err(err) = framing::write_frame(&mut writer, &frame).await {
                        debug!(%err, "no se pudo enviar un frame difundido; cerrando la conexión");
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(count)) => {
                    warn!(count, "difusión atrasada para una conexión; se descartan los frames más viejos");
                }
                Err(broadcast::error::RecvError::Closed) => {
                    debug!("canal de difusión cerrado; bomba de salida detenida");
                    break;
                }
            },
        }
    }
}

/// Procesa un `TOSERVER_INIT`: compuerta de versión, `TOCLIENT_HELLO` +
/// `TOCLIENT_AUTH_ACCEPT` o `TOCLIENT_ACCESS_DENIED`.
///
/// En aceptación, el `TOCLIENT_HELLO` se envía **antes** de cualquier
/// generación (contrato de la fase 2) y justo después el
/// `TOCLIENT_AUTH_ACCEPT` (aceptación de auth inmediata, subset `NONE`; el
/// streaming queda para después del `TOSERVER_INIT2`, ver [`serve_client`]).
/// En rechazo, se manda el `ACCESS_DENIED` y se devuelve un error de
/// protocolo para cerrar la conexión.
async fn handle_init(
    inner: &Inner,
    writer: &mut OwnedWriteHalf,
    init: &ToServerInit,
) -> Result<()> {
    match check_version(&inner.config, init) {
        VersionCheck::Reject { reason } => {
            warn!(
                player = %init.player_name,
                %reason,
                "compuerta de versión: rechazando con TOCLIENT_ACCESS_DENIED"
            );
            let denied = ToClientAccessDenied {
                code: SERVER_ACCESSDENIED_WRONG_VERSION,
                reason,
                reconnect: false,
            };
            let frame = encode_frame(TOCLIENT_ACCESS_DENIED, &denied)?;
            framing::write_frame(writer, &frame).await?;
            Err(Error::Protocol(format!(
                "version gate rejected the client: {}",
                denied.reason
            )))
        }
        VersionCheck::Accept { proto_version } => {
            info!(
                player = %init.player_name,
                proto_version,
                "handshake: TOSERVER_INIT recibido, respondiendo TOCLIENT_HELLO"
            );
            let hello = encode_frame(
                TOCLIENT_HELLO,
                &build_hello(&inner.config, init, proto_version),
            )?;
            framing::write_frame(writer, &hello).await?;

            // Fase 3: aceptación de auth inmediata (subset NONE) tras el
            // HELLO. El cliente responde con TOSERVER_INIT2 (ACK según
            // upstream) y solo entonces se streamea (ver serve_client).
            let accept = encode_frame(TOCLIENT_AUTH_ACCEPT, &build_auth_accept(&inner.config))?;
            framing::write_frame(writer, &accept).await?;
            Ok(())
        }
    }
}

/// Construye el `TOCLIENT_HELLO` de respuesta a un `TOSERVER_INIT`
/// aceptado.
///
/// Subset del handshake (documentado en [`ServerConfig`]): el servidor
/// despliega su versión de serialización y la versión de protocolo
/// negociada por la compuerta ([`check_version`]), sin compresión y con
/// `auth_methods = [`AUTH_MECHANISM_NONE`] solamente` (los mecanismos SRP y
/// legacy password se difieren según `NOTES.md` fase 3; en el wire `NONE`
/// vale `0`). `legacy_player_name_casing` devuelve el nombre del cliente
/// tal cual hasta que exista el hash de auth legacy.
fn build_hello(config: &ServerConfig, client: &ToServerInit, proto_version: u16) -> ToClientHello {
    ToClientHello {
        serialization_ver: config.serialization_ver,
        compression_mode: 0,
        proto_version,
        // Subset fase 3: solo AUTH_MECHANISM_NONE (vale 0); SRP/legacy
        // diferidos (NOTES.md).
        auth_methods: AUTH_MECHANISM_NONE,
        legacy_player_name_casing: client.player_name.clone(),
    }
}

/// Construye el `TOCLIENT_AUTH_ACCEPT` de un handshake aceptado.
///
/// Subset fase 3 documentado (ver `NOTES.md`): el mecanismo de auth es
/// [`AUTH_MECHANISM_NONE`] ("sin autenticación"), así que el servidor acepta
/// de inmediato sin negociación (el writer upstream es `Server::acceptAuth`
/// en `src/server.cpp`, master):
///
/// * `position`: [`V3F::ZERO`] — en `master` el servidor escribe `v3f()` y
///   el cliente lo descarta (`unused`; el campo era la posición del jugador
///   en 5.7.0).
/// * `map_seed`: [`ServerConfig::seed`] (semilla del mundo).
/// * `recommended_send_interval`:
///   [`DEFAULT_RECOMMENDED_SEND_INTERVAL`] — upstream escribe el ajuste
///   `dedicated_server_step`; este subset fija la constante documentada
///   `0.1`, el mismo periodo del loop de tick de mundo.
/// * `sudo_auth_methods`: [`AUTH_MECHANISM_NONE`] — el modo sudo (cambio de
///   password) queda diferido con SRP/legacy.
fn build_auth_accept(config: &ServerConfig) -> ToClientAuthAccept {
    ToClientAuthAccept {
        position: V3F::ZERO,
        map_seed: config.seed,
        recommended_send_interval: DEFAULT_RECOMMENDED_SEND_INTERVAL,
        sudo_auth_methods: AUTH_MECHANISM_NONE,
    }
}

/// Decodifica el payload de `TOSERVER_INIT2`.
///
/// El handler upstream (`Server::handleCommand_Init2`,
/// `src/network/serverpackethandler.cpp`) lee `lang` solo si el paquete trae
/// bytes (`if (pkt->getSize() > 0)`), así que un payload **vacío** es válido
/// y equivale a `lang: None` (formato de 5.7.0). Un payload que no decodifica
/// como [`ToServerInit2`] es error de protocolo: la conexión se cierra
/// (logueado, nunca pánico).
fn decode_init2(payload: &[u8]) -> Result<ToServerInit2> {
    if payload.is_empty() {
        return Ok(ToServerInit2 { lang: None });
    }
    decode_message(payload)
        .map_err(|err| Error::Protocol(format!("invalid TOSERVER_INIT2 payload: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{timeout, Duration};

    /// `TOSERVER_INIT` de prueba con rangos y versión de serialización
    /// elegidos por el test.
    fn client_init(min: u16, max: u16, serialization_ver: u8) -> ToServerInit {
        ToServerInit {
            serialization_ver,
            compression_modes: 0,
            min_proto_version: min,
            max_proto_version: max,
            player_name: "alice".to_owned(),
        }
    }

    /// `bind` en puerto 0 devuelve una dirección real con puerto efímero.
    #[tokio::test]
    async fn bind_returns_ephemeral_addr() {
        let mut server = Server::new(ServerConfig::with_port(0));
        let addr = server.bind().await.expect("bind debe funcionar");
        assert_ne!(addr.port(), 0, "el SO debe asignar puerto efímero");
        assert!(addr.ip().is_loopback());
        assert_eq!(server.local_addr(), Some(addr));
    }

    /// Shutdown antes de que run() empiece a esperar: el permiso guardado
    /// por `Notify` hace que run() termine inmediatamente (sin carrera),
    /// incluso cuando run() debe bindear el listener por su cuenta. El loop
    /// de tick también se detiene (marca atómica + notify_waiters).
    #[tokio::test]
    async fn shutdown_before_run_stops_it() {
        let mut server = Server::new(ServerConfig::with_port(0));
        server.bind().await.expect("bind");
        server.shutdown();
        timeout(Duration::from_secs(2), server.run())
            .await
            .expect("run debe terminar tras shutdown")
            .expect("run Ok");
    }

    /// run() sin bind previo: bindea internamente y, con shutdown ya
    /// señalizado, termina sin colgarse (incluido el loop de tick).
    #[tokio::test]
    async fn run_binds_when_unbound() {
        let mut server = Server::new(ServerConfig::with_port(0));
        let shutdown = server.shutdown_handle();
        shutdown.notify_one(); // permiso guardado: no hay carrera
        let handle = tokio::spawn(async move { server.run().await });
        timeout(Duration::from_secs(2), handle)
            .await
            .expect("run debe terminar")
            .expect("la tarea no debe paniquear")
            .expect("run Ok");
    }

    /// El gate acepta al cliente de los tests de fase 1 (min=1, max=7,
    /// ser=1) con el servidor por defecto (1..=8, ser=1) y negocia la
    /// versión 7 = min(7, 8).
    #[test]
    fn gate_accepts_phase1_client() {
        let server = ServerConfig::default();
        match check_version(&server, &client_init(1, 7, 1)) {
            VersionCheck::Accept { proto_version } => assert_eq!(proto_version, 7),
            VersionCheck::Reject { reason } => panic!("rechazo inesperado: {reason}"),
        }
    }

    /// Versión de serialización del cliente mayor que la del servidor →
    /// rechazo (aunque hubiera intersección de protocolo).
    #[test]
    fn gate_rejects_newer_serialization_ver() {
        let server = ServerConfig::default(); // serialization_ver = 1
        assert!(matches!(
            check_version(&server, &client_init(1, 7, 2)),
            VersionCheck::Reject { .. }
        ));
    }

    /// Intersección de protocolo vacía por arriba (cliente todo mayor que
    /// proto_max) → rechazo.
    #[test]
    fn gate_rejects_client_above_proto_max() {
        let server = ServerConfig::default(); // 1..=8
        assert!(matches!(
            check_version(&server, &client_init(9, 10, 1)),
            VersionCheck::Reject { .. }
        ));
    }

    /// Intersección de protocolo vacía por abajo (cliente todo menor que
    /// proto_min) → rechazo.
    #[test]
    fn gate_rejects_client_below_proto_min() {
        let server = ServerConfig::default(); // min = 1
        assert!(matches!(
            check_version(&server, &client_init(0, 0, 1)),
            VersionCheck::Reject { .. }
        ));
    }

    /// Solapamiento parcial: se acepta con la cima de la intersección.
    #[test]
    fn gate_accepts_partial_overlap_at_top() {
        let server = ServerConfig::default(); // 1..=8
                                              // Cliente 3..=12 → intersección [3, 8] → proto 8.
        assert!(matches!(
            check_version(&server, &client_init(3, 12, 1)),
            VersionCheck::Accept { proto_version: 8 }
        ));
        // Cliente 1..=4 → intersección [1, 4] → proto 4.
        assert!(matches!(
            check_version(&server, &client_init(1, 4, 1)),
            VersionCheck::Accept { proto_version: 4 }
        ));
    }

    /// Rango de cliente invertido (min > max): rechazo sin pánico.
    #[test]
    fn gate_handles_inverted_client_range_without_panic() {
        let server = ServerConfig::default();
        assert!(matches!(
            check_version(&server, &client_init(7, 2, 1)),
            VersionCheck::Reject { .. }
        ));
    }

    /// El HELLO despliega la serialización del servidor, la versión de
    /// protocolo negociada, ecoea el nombre del jugador y anuncia SOLAMENTE
    /// `AUTH_MECHANISM_NONE` (subset fase 3; SRP/legacy diferidos).
    #[test]
    fn hello_deploys_server_serialization_and_negotiated_proto() {
        let server = ServerConfig::default();
        let init = client_init(1, 7, 1);
        let hello = build_hello(&server, &init, 7);
        assert_eq!(hello.serialization_ver, server.serialization_ver);
        assert_eq!(hello.proto_version, 7);
        assert_eq!(hello.compression_mode, 0);
        assert_eq!(
            hello.auth_methods, AUTH_MECHANISM_NONE,
            "subset fase 3: solo NONE (vale 0)"
        );
        assert_eq!(hello.legacy_player_name_casing, init.player_name);
    }

    /// El AUTH_ACCEPT despliega los campos del subset documentado: posición
    /// `V3F::ZERO` (master la marca unused), semilla del mundo, intervalo
    /// recomendado documentado y sudo auth `NONE`.
    #[test]
    fn auth_accept_deploys_documented_subset() {
        let config = ServerConfig::with_port(0).with_seed(0xDEAD_BEEF);
        let accept = build_auth_accept(&config);
        assert_eq!(accept.position, V3F::ZERO, "master escribe v3f()");
        assert_eq!(accept.map_seed, config.seed, "map_seed = config.seed");
        assert_eq!(
            accept.recommended_send_interval,
            crate::config::DEFAULT_RECOMMENDED_SEND_INTERVAL,
            "constante documentada (0.1)"
        );
        assert_eq!(
            accept.sudo_auth_methods, AUTH_MECHANISM_NONE,
            "modo sudo diferido: solo NONE"
        );
    }

    /// INIT2 con payload vacío es válido (`lang: None`, espejo del
    /// `if (pkt->getSize() > 0)` upstream); basura es error de protocolo;
    /// un bincode válido de `ToServerInit2` decodifica su `lang`.
    #[test]
    fn init2_payload_accepts_empty_and_rejects_garbage() {
        // Payload vacío: válido (formato 5.7.0 sin campos).
        let init2 = decode_init2(&[]).expect("payload vacío válido");
        assert_eq!(init2.lang, None);
        // Basura: error de protocolo (la conexión se cierra, no se panica).
        assert!(decode_init2(&[0xFF, 0x00, 0xAB]).is_err());
        // Payload bincode válido con lang.
        let frame = encode_frame(
            TOSERVER_INIT2,
            &ToServerInit2 {
                lang: Some("es".to_owned()),
            },
        )
        .expect("encode");
        let (_, payload) = decode_frame(&frame).expect("frame");
        let init2 = decode_init2(&payload).expect("payload válido");
        assert_eq!(init2.lang.as_deref(), Some("es"));
    }

    /// El servidor registra los contenidos de mundo y los expone por
    /// `contents()`; dos accesos devuelven el mismo registro compartido.
    #[test]
    fn contents_registry_is_shared_and_populated() {
        let server = Server::new(ServerConfig::with_port(0));
        let contents = server.contents();
        assert!(
            !contents.is_empty(),
            "deben registrarse contenidos de mundo"
        );
        // El mismo Arc que posee el servidor.
        assert!(Arc::ptr_eq(&contents, &server.contents()));
    }

    /// API pública de node timers con reloj inyectable: programar con delay
    /// pequeño, avanzar el reloj a mano y asiértar las posiciones
    /// disparadas (orden determinista de `NodeTimers::step`).
    #[test]
    fn node_timer_api_with_injected_clock() {
        let server = Server::new(ServerConfig::with_port(0));
        let early = V3S::new(1, 2, 3);
        let late = V3S::new(-4, 0, 5);
        server
            .schedule_node_timer(early, 0.5)
            .expect("delay válido");
        server.schedule_node_timer(late, 1.0).expect("delay válido");

        // Antes de las expiraciones: nada.
        assert!(server
            .tick_node_timers(0.4)
            .expect("dtime válido")
            .is_empty());
        // Frontera exacta de `early` (0.5): expiración <= time dispara.
        assert_eq!(
            server.tick_node_timers(0.1).expect("dtime válido"),
            vec![early]
        );
        // `late` expira en 1.0 total (0.4 + 0.1 + 0.5).
        assert_eq!(
            server.tick_node_timers(0.5).expect("dtime válido"),
            vec![late]
        );
        // Nada pendiente.
        assert!(server
            .tick_node_timers(10.0)
            .expect("dtime válido")
            .is_empty());
    }

    /// Delays y deltas inválidos de la API pública se rechazan con
    /// `lmap::Error::OutOfRange` (nunca pánico).
    #[test]
    fn node_timer_api_rejects_invalid_values() {
        let server = Server::new(ServerConfig::with_port(0));
        assert!(matches!(
            server.schedule_node_timer(V3S::ZERO, -1.0),
            Err(lmap::Error::OutOfRange(_))
        ));
        assert!(matches!(
            server.schedule_node_timer(V3S::ZERO, f32::NAN),
            Err(lmap::Error::OutOfRange(_))
        ));
        assert!(matches!(
            server.tick_node_timers(-0.1),
            Err(lmap::Error::OutOfRange(_))
        ));
        assert!(matches!(
            server.tick_node_timers(f32::NAN),
            Err(lmap::Error::OutOfRange(_))
        ));
    }

    /// `sunlight` devuelve `None` antes de generar el área de spawn y la
    /// máscara del lote tras [`crate::streaming::generate_spawn_blocks`]
    /// (acceso directo al `Inner` desde el módulo, sin red).
    #[test]
    fn sunlight_accessor_returns_spawn_masks() {
        let server = Server::new(ServerConfig::with_port(0).with_gen_radius(1));
        // Antes de generar: sin máscaras.
        assert!(server.sunlight(V3S::ZERO).is_none());

        // Generación del lote paralelo (rayon) + luz solar (mismo camino
        // que usa el streaming, sin red de por medio).
        let blocks = crate::streaming::generate_spawn_blocks(&server.inner);
        assert!(!blocks.is_empty());

        // El bloque de spawn (0,0,0) es todo piedra/bedrock (wy 0..=15,
        // h >= 24) → opaco → máscara con count 0 (ver el test del modelo de
        // terreno en streaming.rs para la aserción completa).
        let mask = server.sunlight(V3S::ZERO).expect("máscara del spawn");
        assert_eq!(mask.count(), 0);
        // Todas las posiciones del lote tienen máscara.
        for (pos, _) in &blocks {
            assert!(server.sunlight(*pos).is_some(), "sin máscara en {pos}");
        }
        // Una posición ajena al lote no tiene máscara.
        assert!(server.sunlight(V3S::new(100, 0, 100)).is_none());
    }

    /// `split_node_position` divide en (bloque, local) con división por piso
    /// (casos negativos y extremos i16, sin desbordar).
    #[test]
    fn split_node_position_matches_floor_division() {
        assert_eq!(split_node_position(V3S::ZERO), (V3S::ZERO, V3S::ZERO));
        assert_eq!(
            split_node_position(V3S::new(15, 15, 15)),
            (V3S::ZERO, V3S::new(15, 15, 15))
        );
        // -1 → bloque -1, local 15 (división por piso, como el >> 4 upstream).
        assert_eq!(
            split_node_position(V3S::new(-1, 0, 0)),
            (V3S::new(-1, 0, 0), V3S::new(15, 0, 0))
        );
        assert_eq!(
            split_node_position(V3S::new(i16::MIN, i16::MIN, i16::MIN)),
            (V3S::new(-2048, -2048, -2048), V3S::ZERO)
        );
    }

    /// El registro de contenidos construye la resolución nombre → id: los
    /// contenidos de mundo son resolvibles por nombre y `IGNORE` (sin
    /// registro) no aparece.
    #[test]
    fn content_names_resolve_world_contents() {
        let inner = Inner::new(ServerConfig::with_port(0));
        let stone = inner
            .content_names
            .get("stone")
            .copied()
            .expect("stone registrado por lworldgen");
        assert_eq!(stone, lworldgen::ID_STONE);
        for name in ["air", "dirt", "grass", "water", "bedrock"] {
            assert!(
                inner.content_names.contains_key(name),
                "contenido de mundo '{name}' debe ser resoluble"
            );
        }
        // Nombre desconocido: None (la edición se deniega).
        assert!(resolve_content(&inner, "no_existe").is_none());
        assert_eq!(resolve_content(&inner, "stone"), Some(stone));
    }

    /// `apply_node` escribe el nodo en el mapa compartido (creando el bloque
    /// si falta) y `add_node_frame` codifica el frame de difusión con los
    /// params del nodo.
    #[test]
    fn apply_node_writes_map_and_frame_encodes_node() {
        let inner = Inner::new(ServerConfig::with_port(0));
        let pos = V3S::new(20, 4, 50);
        let stone = lworldgen::ID_STONE;
        apply_node(&inner, pos, stone);

        // El nodo quedó en el mapa (bloque derivado + coords locales).
        let (block_pos, local) = split_node_position(pos);
        let map = lock_map(&inner.map);
        let block = map.get_block(block_pos).expect("bloque creado");
        let node = read_block(&block).get_node(local).expect("coordenada");
        assert_eq!(node.content(), stone);
        drop(map);

        // El frame de difusión decodifica al nodo aplicado.
        let frame = add_node_frame(pos, stone).expect("frame codificable");
        let (cmd, payload) = lnet::decode_frame(&frame).expect("frame válido");
        assert_eq!(cmd, TOCLIENT_ADDNODE);
        let message: ToClientAddNode = lnet::decode_message(&payload).expect("payload");
        assert_eq!(message.pos, pos);
        assert_eq!(message.block, block_pos);
        assert_eq!(NodeId(message.param0), stone);
    }

    /// `broadcast_node` difunde el frame ADDNODE a los suscriptores del
    /// canal (sin suscriptores es un no-op silencioso: el cambio ya vive en
    /// el mapa).
    #[test]
    fn broadcast_node_delivers_to_subscribers() {
        let inner = Inner::new(ServerConfig::with_port(0));
        let mut rx = inner.broadcast.subscribe();
        let pos = V3S::new(1, 2, 3);
        broadcast_node(&inner, pos, lworldgen::ID_DIRT);
        let frame = rx.try_recv().expect("el suscriptor recibe el frame");
        let (cmd, payload) = lnet::decode_frame(&frame).expect("frame válido");
        assert_eq!(cmd, TOCLIENT_ADDNODE);
        let message: ToClientAddNode = lnet::decode_message(&payload).expect("payload");
        assert_eq!(message.pos, pos);
        assert_eq!(NodeId(message.param0), lworldgen::ID_DIRT);

        // Sin suscriptores: no panifica (el sender devuelve Err y se loguea).
        broadcast_node(&inner, pos, lworldgen::ID_DIRT);
    }

    /// `handle_client_edit`: contenido registrado → aplica + difunde;
    /// contenido desconocido → denegación silenciosa (nada difundido, mapa
    /// intacto).
    #[test]
    fn handle_client_edit_applies_or_denies_silently() {
        let inner = Inner::new(ServerConfig::with_port(0));
        let mut rx = inner.broadcast.subscribe();

        // Edición buena: se aplica y se difunde.
        let pos = V3S::new(5, 60, 5);
        handle_client_edit(
            &inner,
            &ToServerEditNode {
                pos,
                content: "stone".to_owned(),
            },
        );
        let frame = rx.try_recv().expect("edición buena difunde");
        let (_, payload) = lnet::decode_frame(&frame).expect("frame");
        let message: ToClientAddNode = lnet::decode_message(&payload).expect("payload");
        assert_eq!(message.pos, pos);
        assert_eq!(NodeId(message.param0), lworldgen::ID_STONE);

        // Edición con contenido desconocido: denegada (nada nuevo difundido).
        handle_client_edit(
            &inner,
            &ToServerEditNode {
                pos,
                content: "contenido_fantasma".to_owned(),
            },
        );
        assert!(
            rx.try_recv().is_err(),
            "la denegación no debe difundir nada"
        );
    }

    /// La config por defecto trae el directorio de mods "mods" y el builder
    /// lo cambia (cobertura de `with_mods_dir` desde el crate del servidor).
    #[test]
    fn config_exposes_mods_dir() {
        let config = ServerConfig::default();
        assert_eq!(config.mods_dir, std::path::PathBuf::from("mods"));
        let config = config.with_mods_dir("/tmp/x");
        assert_eq!(config.mods_dir, std::path::PathBuf::from("/tmp/x"));
    }

    /// Fase 5 (chat): con el flag activo, `handle_chat_message` difunde
    /// `TOCLIENT_CHAT_MESSAGE` con el `sender` CORREGIDO al jugador
    /// autenticado de la conexión (aunque el cliente declare otro).
    #[test]
    fn chat_message_broadcasts_with_corrected_sender() {
        let inner = Inner::new(ServerConfig::with_port(0).with_chat_enabled(true));
        let mut rx = inner.broadcast.subscribe();
        handle_chat_message(
            &inner,
            "alice",
            &ToServerChatMessage {
                sender: "mallory".to_owned(),
                content: "hola mundo".to_owned(),
            },
        );
        let frame = rx.try_recv().expect("el chat se difunde");
        let (cmd, payload) = lnet::decode_frame(&frame).expect("frame válido");
        assert_eq!(cmd, TOCLIENT_CHAT_MESSAGE);
        let message: ToClientChatMessage = lnet::decode_message(&payload).expect("payload");
        assert_eq!(message.sender, "alice", "sender corregido al autenticado");
        assert_eq!(message.content, "hola mundo");
    }

    /// Fase 5 (chat): sender coincide con la conexión → se difunde tal cual.
    #[test]
    fn chat_message_matching_sender_is_not_rewritten() {
        let inner = Inner::new(ServerConfig::with_port(0).with_chat_enabled(true));
        let mut rx = inner.broadcast.subscribe();
        handle_chat_message(
            &inner,
            "alice",
            &ToServerChatMessage {
                sender: "alice".to_owned(),
                content: "yendo al norte".to_owned(),
            },
        );
        let frame = rx.try_recv().expect("el chat se difunde");
        let (_, payload) = lnet::decode_frame(&frame).expect("frame válido");
        let message: ToClientChatMessage = lnet::decode_message(&payload).expect("payload");
        assert_eq!(message.sender, "alice");
        assert_eq!(message.content, "yendo al norte");
    }

    /// Fase 5 (chat): contenido > 512 bytes → denegado en silencio (nada
    /// difundido); exactamente 512 bytes SÍ se difunde (frontera).
    #[test]
    fn chat_content_limit_is_512_bytes() {
        let inner = Inner::new(ServerConfig::with_port(0).with_chat_enabled(true));
        let mut rx = inner.broadcast.subscribe();

        // 513 bytes: excede → silencio.
        let too_long = "x".repeat(MAX_CHAT_CONTENT_LEN + 1);
        handle_chat_message(
            &inner,
            "alice",
            &ToServerChatMessage {
                sender: "alice".to_owned(),
                content: too_long,
            },
        );
        assert!(
            rx.try_recv().is_err(),
            "el contenido > 512 bytes no debe difundirse"
        );

        // 512 bytes: la frontera exacta se acepta.
        let exact = "y".repeat(MAX_CHAT_CONTENT_LEN);
        handle_chat_message(
            &inner,
            "alice",
            &ToServerChatMessage {
                sender: "alice".to_owned(),
                content: exact,
            },
        );
        let frame = rx.try_recv().expect("la frontera exacta se difunde");
        let (_, payload) = lnet::decode_frame(&frame).expect("frame válido");
        let message: ToClientChatMessage = lnet::decode_message(&payload).expect("payload");
        assert_eq!(message.content.len(), MAX_CHAT_CONTENT_LEN);
    }

    /// Fase 5 (chat): con el flag INACTIVO (default), el mensaje se ignora
    /// (sin difusión) y la llamada no falla (el llamador loguea y sigue).
    #[test]
    fn chat_message_disabled_flag_ignores_silently() {
        let inner = Inner::new(ServerConfig::with_port(0)); // chat off
        let mut rx = inner.broadcast.subscribe();
        handle_chat_message(
            &inner,
            "alice",
            &ToServerChatMessage {
                sender: "alice".to_owned(),
                content: "hola".to_owned(),
            },
        );
        assert!(
            rx.try_recv().is_err(),
            "con chat.enabled = false no debe difundirse nada"
        );
    }

    /// Bloque de prueba de la fase 5: `y >= 8` aire (las columnas ven el
    /// sol) y `y < 8` piedra (opaco). Devuelve el `Arc` del bloque.
    fn air_over_stone_block(inner: &Inner, pos: V3S) -> std::sync::Arc<RwLock<MapBlock>> {
        let (block_pos, _) = split_node_position(pos);
        let mut map = lock_map(&inner.map);
        let block = map.get_or_create_block(block_pos);
        let mut guard = write_block(&block);
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    let content = if y >= 8 {
                        lworldgen::ID_AIR
                    } else {
                        lworldgen::ID_STONE
                    };
                    guard
                        .set_node(V3S::new(x, y, z), lmap::MapNode::new(content))
                        .expect("coordenada local válida");
                }
            }
        }
        // El guard suelta el lock de escritura ANTES de mover el Arc
        // (E0505: el guard mantiene un borrow de `block` hasta su drop).
        drop(guard);
        block
    }

    /// Fase 5 (iluminación): con `lighting_enabled` activo, `apply_node`
    /// recalcula `param1` del bloque editado: las columnas de aire del
    /// bloque reciben sol (`param1 != 0`) DESPUÉS de la edición (antes de
    /// la edición el bloque recién construido está en 0).
    #[test]
    fn apply_node_propagates_light_when_enabled() {
        let inner = Inner::new(ServerConfig::with_port(0).with_lighting_enabled(true));
        let pos = V3S::new(1, 12, 1); // dentro de la zona de aire
        let (block_pos, _) = split_node_position(pos);
        let block = air_over_stone_block(&inner, pos);

        // Antes de editar: param1 sin calcular (0 en el nodo expuesto).
        assert_eq!(
            read_block(&block)
                .get_node(V3S::new(0, 15, 0))
                .expect("coordenada")
                .param1,
            0
        );

        // La edición dispara la propagación completa del bloque.
        apply_node(&inner, pos, lworldgen::ID_AIR);

        let map = lock_map(&inner.map);
        let stored = map.get_block(block_pos).expect("bloque");
        let node = read_block(&stored)
            .get_node(V3S::new(0, 15, 0))
            .expect("coordenada local válida");
        assert_ne!(
            node.param1, 0,
            "la columna de aire debe recibir sol tras propagate_light"
        );
    }

    /// Fase 5 (iluminación): con el flag INACTIVO (default), `apply_node`
    /// deja `param1` intacto (0): comportamiento de las fases 3-4.
    #[test]
    fn apply_node_keeps_param1_untouched_when_disabled() {
        let inner = Inner::new(ServerConfig::with_port(0)); // lighting off
        let pos = V3S::new(1, 12, 1);
        let (block_pos, local) = split_node_position(pos);
        air_over_stone_block(&inner, pos);

        apply_node(&inner, pos, lworldgen::ID_AIR);

        let map = lock_map(&inner.map);
        let block = map.get_block(block_pos).expect("bloque creado");
        let exposed = read_block(&block)
            .get_node(V3S::new(0, 15, 0))
            .expect("coordenada");
        assert_eq!(exposed.param1, 0, "flag inactivo: param1 sin tocar");
        let edited = read_block(&block).get_node(local).expect("coordenada");
        assert_eq!(edited.content(), lworldgen::ID_AIR);
    }
}
