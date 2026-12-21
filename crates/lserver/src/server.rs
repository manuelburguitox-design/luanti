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
//! * **Fase 6 (ola 2) — login, día/noche, metadatos y runtime de mods**:
//!   * `auth_enabled`: tras el `TOSERVER_INIT2` el servidor espera un
//!     [`TOSERVER_LOGIN`] (timeout [`DEFAULT_LOGIN_TIMEOUT`]) y verifica las
//!     credenciales contra [`lauth::AuthManager`] (usuario desconocido →
//!     auto-registro; fallo → [`TOCLIENT_ACCESS_DENIED`]
//!     `SERVER_ACCESSDENIED_WRONG_PASSWORD` + cierre; éxito →
//!     [`TOCLIENT_LOGIN_OK`]). Antes del login las acciones
//!     (edición/chat) se descartan con log. **La password viaja EN CLARO por
//!     TCP** (el crate `lsecure` implementa SRP-6a+TLS pero su cableado al
//!     servidor dedicado no está en `master`); en reposo `lauth` hashea con
//!     `sha256(salt||password)`.
//!   * `daynight_enabled`: el loop de tick ([`crate::timers`]) avanza un
//!     [`DayNightCycle`] con `dtime * (time_speed / 72.0)` y la hora se
//!     difunde como [`TOCLIENT_TIME_OF_DAY`] (al terminar el streaming de
//!     cada conexión + cada [`TIME_OF_DAY_BROADCAST_INTERVAL`]); accessor
//!     [`Server::daynight_time`].
//!   * Ediciones que eliminan un nodo (contenido `"air"`) limpian los
//!     metadatos de la posición (comportamiento verificado de upstream
//!     `src/map.cpp`: `removeNodeAndUpdate` → `removeNodeMetadata`); ver
//!     [`apply_node`].
//!   * `mod_runtime`: selección del backend de scripts de los mods
//!     (módulo interno `crate::mods`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use lcore::{Error, NodeId, Result, MAP_BLOCK_SIZE, V3F, V3S};
use llight::{DayNightCycle, SunlightMask};
use lmap::{ContentDefinitions, Map, MapBlock, MapNode, NodeTimers};
use lnet::{
    command_name, decode_frame, decode_message, encode_frame, ContentEntry, ToClientAccessDenied,
    ToClientAddNode, ToClientAuthAccept, ToClientChatMessage, ToClientContentsSync, ToClientHello,
    ToClientInventory, ToClientInventoryEntry, ToClientLoginOk, ToClientTimeOfDay,
    ToServerChatMessage, ToServerEditNode, ToServerInit, ToServerInit2, ToServerInventoryMove,
    ToServerLogin, AUTH_MECHANISM_NONE, SERVER_ACCESSDENIED_WRONG_PASSWORD,
    SERVER_ACCESSDENIED_WRONG_VERSION, TOCLIENT_ACCESS_DENIED, TOCLIENT_ADDNODE,
    TOCLIENT_AUTH_ACCEPT, TOCLIENT_CHAT_MESSAGE, TOCLIENT_CONTENTS_SYNC, TOCLIENT_HELLO,
    TOCLIENT_INVENTORY, TOCLIENT_LOGIN_OK, TOCLIENT_TIME_OF_DAY, TOSERVER_CHAT_MESSAGE,
    TOSERVER_CRAFT_REQUEST, TOSERVER_EDIT_NODE, TOSERVER_INIT, TOSERVER_INIT2,
    TOSERVER_INVENTORY_MOVE, TOSERVER_INVENTORY_REQUEST, TOSERVER_LOGIN,
};
use lworldgen::{TerrainGenerator, WorldGenSettings};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot, Notify};
use tracing::{debug, error, info, warn};

use crate::config::{ServerConfig, DEFAULT_RECOMMENDED_SEND_INTERVAL};
use crate::crafting::{
    CraftError, CraftRegistry, CraftStatus, RecipeId, ShapedRecipe, ShapelessRecipe,
};
use crate::entities::EntityRegistry;
use crate::framing;
use crate::gameplay;
use crate::inventory::{InventoryError, InventoryListId, ItemStackLimits, PlayerInventory};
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

/// Bloquea el registro de entidades (ola A3), recuperándose de un veneno.
pub(crate) fn lock_entities(entities: &Mutex<EntityRegistry>) -> MutexGuard<'_, EntityRegistry> {
    lock_shared("registro de entidades", entities)
}

/// Bloquea el estado visual de los mods (ola A4: texturas, modelos,
/// partículas, formularios y cámaras), recuperándose de un veneno.
pub(crate) fn lock_visual(
    visual: &Mutex<lmods::visual::VisualState>,
) -> MutexGuard<'_, lmods::visual::VisualState> {
    lock_shared("estado visual", visual)
}

/// Bloquea el registro de máscaras de luz solar, recuperándose de un veneno.
pub(crate) fn lock_sunlight(
    sunlight: &Mutex<HashMap<V3S, SunlightMask>>,
) -> MutexGuard<'_, HashMap<V3S, SunlightMask>> {
    lock_shared("luz solar", sunlight)
}

/// Bloquea el ciclo día/noche del mundo, recuperándose de un veneno
/// (fase 6).
///
/// Elección de sincronización documentada: `Mutex` y no atómico. El ciclo
/// ([`DayNightCycle`], un `f32` `Copy`) lo comparten el loop de tick (lo
/// avanza cada 100 ms) y las conexiones (leen la hora para difundirla y
/// [`Server::daynight_time`]); la contención es despreciable (locks de
/// nanosegundos sin `.await` dentro) y un atómico obligaría a codificar el
/// `f32` a mano (`to_bits`/`from_bits`) sin beneficio real. Misma política
/// que `map`/`timers`/`sunlight`: lock corto, veneno recuperado.
pub(crate) fn lock_daynight(daynight: &Mutex<DayNightCycle>) -> MutexGuard<'_, DayNightCycle> {
    lock_shared("ciclo día/noche", daynight)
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
    /// Contenidos de mundo registrados (`lworldgen::register_contents`
    /// más el contenido declarado por mods; ola A1).
    pub(crate) contents: Arc<ContentDefinitions>,
    /// Registro de ítems (Fase 14, ola A5): ítems, herramientas, armaduras,
    /// comida, combustible, líquidos y drops. Lo usan recetas, drops de
    /// nodos y consultas de mods. Detrás de Mutex para permitir registro
    /// dinámico en runtime.
    pub(crate) item_registry: Mutex<litems::ItemRegistry>,
    /// Ola A1: `true` cuando los mods declararon contenido nuevo. El sync
    /// `TOCLIENT_CONTENTS_SYNC` solo se envía en ese caso: sin contenido de
    /// mods el registro del cliente ( Generado con el mismo `lworldgen`) ya
    /// coincide con el del servidor, y un frame extra rompería el orden del
    /// cable que las pruebas y los clientes antiguos esperan tras INIT2.
    pub(crate) has_mod_contents: bool,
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
    /// Registro de autenticación de jugadores (fase 6, gate
    /// [`ServerConfig::auth_enabled`]): lo usan [`wait_for_login`] y
    /// [`check_login`] en la etapa de login de cada conexión.
    /// [`lauth::AuthManager`] es `Send + Sync` (estado interior detrás de su
    /// propio `Mutex` con veneno recuperado; `Clone` comparte el estado),
    /// así que el `Arc` se comparte entre todas las tareas de conexión sin
    /// lock exterior. En memoria únicamente (sin persistencia en fase 6).
    pub(crate) auth: Arc<lauth::AuthManager>,
    /// Ciclo día/noche del mundo (fase 6, gate
    /// [`ServerConfig::daynight_enabled`]): lo avanza el loop de tick
    /// ([`crate::timers::tick`] con `dtime * time_speed / 72.0`) y lo leen
    /// las conexiones para difundir [`TOCLIENT_TIME_OF_DAY`] y
    /// [`Server::daynight_time`]. Detrás de `Mutex` (ver [`lock_daynight`]:
    /// elección de sincronización documentada).
    pub(crate) daynight: Mutex<DayNightCycle>,
    /// Canal de tareas del hilo de mods (ola A2b): `None` antes de `run()`.
    /// Detrás de `Mutex` porque `Inner` vive en un `Arc` compartido y el
    /// sender se instala al lanzar el hilo (similar al patrón de los demás
    /// campos mutables del estado compartido).
    pub(crate) mod_tx: Mutex<Option<std::sync::mpsc::Sender<crate::mods::ModTask>>>,
    /// Inventarios por jugador (sistemas de gameplay): creados lazy por
    /// nombre de jugador al primer uso (ver [`crate::gameplay`]). Detrás de
    /// `Mutex` con el patrón de veneno recuperado del crate; en memoria
    /// durante la vida del servidor (persistencia a disco diferida).
    pub(crate) inventories: Mutex<HashMap<String, PlayerInventory>>,
    /// Registro de recetas de crafteo (sistemas de gameplay): shaped +
    /// shapeless, con las prioridades de resolución upstream (ver
    /// [`crate::crafting`]). Lo consultan el crafteo de servicio y el
    /// puente de mods.
    pub(crate) crafts: Mutex<CraftRegistry>,
    /// Límites de stack por item (sistemas de gameplay): default 99
    /// (verificado en `src/itemdef.cpp` upstream), sobrescribible por item
    /// (ver [`ItemStackLimits`]).
    pub(crate) stack_limits: Mutex<ItemStackLimits>,
    /// Registro de entidades nombradas con cuerpo físico (ola A3): el tick
    /// de mundo las simula con `lphys` y despacha sus eventos de IA al hilo
    /// de mods. Detrás de `Mutex` (veneno recuperado, [`lock_entities`]);
    /// los mods lo controlan por comandos/consultas validados, nunca tocan
    /// los `Body` directamente.
    pub(crate) entities: Mutex<EntityRegistry>,
    /// Clima del mundo (Fase 13): lo establecen los mods con `SetWeather` y
    /// lo leen con `GetWeather`; lo difunden por cable a los clientes. Valor
    /// por defecto `"clear"`.
    pub(crate) weather: Mutex<String>,
    /// Estado visual de los mods (ola A4, capa visual 2): los cinco
    /// registros (texturas, modelos, partículas, UI y cámaras) más la
    /// simulación de partículas/secuencias. Lo mutan los comandos visuales
    /// de los mods (hilo de mods) y lo avanza el tick de mundo; detrás de
    /// `Mutex` con veneno recuperado ([`lock_visual`]).
    pub(crate) visual: Mutex<lmods::visual::VisualState>,
    /// Registro conexión↔jugador para el push de inventario (ola 3):
    /// identidad de la conexión → canales DIRECTOS de sus conexiones
    /// activas. Lo llena [`serve_client`] tras conocer la identidad (login
    /// con `auth.enabled` o `player_name` del `INIT` sin él) y lo limpia el
    /// [`PlayerChannelGuard`] al terminar la conexión; lo consume
    /// [`push_inventory_update`] (puente de mods tras `inventory_add`/
    /// `inventory_remove`/`craft`). Los frames del canal los escribe la
    /// bomba de salida de cada conexión (`outbound_pump`), junto con los de
    /// difusión —nunca al revés: un snapshot de inventario es POR
    /// CONEXIÓN y jamás pasa por el broadcast (filtraría inventarios ajenos).
    pub(crate) player_channels: Mutex<HashMap<String, Vec<(ConnectionId, DirectSender)>>>,
    /// Contador de identificadores de conexión del registro
    /// [`Self::player_channels`] (cada conexión activa recibe uno al
    /// registrarse; los clones del mismo canal comparten el id).
    pub(crate) next_connection_id: AtomicU64,
}

/// Sender del canal DIRECTO de una conexión (ola 3): frames `lnet` ya
/// codificados (salida de [`lnet::encode_frame`], sin el prefijo de
/// longitud del [`crate::framing`], que añade la bomba de salida). Los
/// snapshots de inventario (respuesta a move/craft/request y push de mods)
/// viajan por aquí —nunca por el broadcast (filtraría inventarios ajenos)—.
///
/// Alias legible del tipo profundamente anidado del registro
/// [`Inner::player_channels`].
pub(crate) type DirectSender = mpsc::UnboundedSender<Vec<u8>>;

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

/// Tiempo máximo que el servidor espera el `TOSERVER_LOGIN` tras el
/// `TOSERVER_INIT2` (fase 6, gate [`ServerConfig::auth_enabled`]).
///
/// Subset propio: el handshake SRP upstream no tiene un "timeout de login"
/// explícito en el servidor dedicado (la conexión SRP vive hasta que el
/// cliente termina o el servidor la cierra), así que este subset fija una
/// constante documentada y conservadora: 10 segundos dan margen a un cliente
/// humano que teclea la contraseña (el cliente headless de `lclient` manda el
/// login de inmediato). Vencido el plazo: loguea (`warn`) y cierra la
/// conexión (nunca pánico). Durante la espera, `TOSERVER_EDIT_NODE` y
/// `TOSERVER_CHAT_MESSAGE` se descartan con log (denegación silenciosa
/// para el cliente, política de la fase 4) y cualquier otro comando fuera de
/// etapa cierra la conexión.
pub(crate) const DEFAULT_LOGIN_TIMEOUT: Duration = Duration::from_secs(10);

/// Intervalo de difusión periódica de `TOCLIENT_TIME_OF_DAY` (fase 6, gate
/// [`ServerConfig::daynight_enabled`]).
///
/// El loop de tick ([`crate::timers::world_tick_loop`]) difunde la hora del
/// mundo a los clientes conectados cada 30 segundos (constante documentada:
/// suficiente para que un cliente nuevo o rezagado converja pronto, y barata
/// —un frame de 8 bytes por suscriptor—). Además de esta difusión
/// periódica, cada conexión recibe la hora al terminar el streaming de su
/// spawn (ver [`serve_client`]). La hora viaja normalizada a `0.0..=1.0`
/// (`0.5` = mediodía; ver [`lnet::ToClientTimeOfDay`]).
pub(crate) const TIME_OF_DAY_BROADCAST_INTERVAL: Duration = Duration::from_secs(30);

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
        // Contenido DECLARADO por mods (API de contenido, ola A1): se
        // registra AHORA — antes de compartir el registro (Arc) y de que
        // conecte ningún cliente—, así el sync TOCLIENT_CONTENTS_SYNC
        // (enviado al conectar) manda el registro completo. Un mods_dir
        // ausente o mods rotos no fallan el arranque (política de mods).
        let has_mod_contents = mods::register_mod_contents(&mut contents, &config.mods_dir) > 0;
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
            item_registry: Mutex::new(litems::ItemRegistry::new()),
            has_mod_contents,
            shutdown: Arc::new(Notify::new()),
            shutting_down: AtomicBool::new(false),
            timers: Mutex::new(NodeTimers::new()),
            sunlight: Mutex::new(HashMap::new()),
            broadcast,
            content_names,
            // Fase 6: registro de auth vacío (los jugadores se auto-registran
            // en su primer login con auth.enabled; sin persistencia en fase 6)
            // y ciclo día/noche en medianoche (el loop de tick lo avanza si
            // daynight.enabled).
            auth: Arc::new(lauth::AuthManager::new()),
            daynight: Mutex::new(DayNightCycle::new()),
            mod_tx: Mutex::new(None),
            // Sistemas de gameplay: inventarios lazy por jugador (vacío),
            // registro de crafteo vacío (las recetas las registran las capas
            // de contenido/mods) y límites de stack con el default 99.
            inventories: Mutex::new(HashMap::new()),
            crafts: Mutex::new(CraftRegistry::new()),
            stack_limits: Mutex::new(ItemStackLimits::new()),
            // Ola A3: registro de entidades vacío (lo pueblan los mods por
            // comandos; el tick de mundo lo simula con lphys).
            entities: Mutex::new(EntityRegistry::default()),
            // Fase 13: clima por defecto "clear".
            weather: Mutex::new("clear".to_string()),
            // Ola A4: estado visual de mods vacío (los comandos visuales lo
            // pueblan; el tick de mundo avanza partículas y cámaras).
            visual: Mutex::new(lmods::visual::VisualState::new()),
            // Ola 3 (cable de inventario): registro conexión↔jugador vacío
            // (las conexiones se registran en serve_client tras el login /
            // INIT) y contador de identificadores de conexión en cero.
            player_channels: Mutex::new(HashMap::new()),
            next_connection_id: AtomicU64::new(0),
        }
    }
}

/// Construye el payload `TOCLIENT_CONTENTS_SYNC` (ola A1, API de
/// contenido) con TODO el registro de contenidos del servidor, en orden
/// determinista de id ascendente. El cliente lo aplica a su registro local
/// (salta duplicados por id/nombre).
fn build_contents_sync(contents: &ContentDefinitions) -> ToClientContentsSync {
    let mut ids: Vec<NodeId> = contents.ids().collect();
    ids.sort_unstable_by_key(|id| id.0);
    let mut entries = Vec::with_capacity(ids.len());
    for id in ids {
        let Ok(def) = contents.get(id) else {
            continue;
        };
        entries.push(ContentEntry {
            id: id.0,
            name: def.name.clone(),
            description: def.description.clone(),
            color: def.color,
            solid: def.solid,
            walkable: def.walkable,
            pointable: def.pointable,
            diggable: def.diggable,
            hardness: def.hardness,
            drops: def.drops.map(|drop| drop.0),
            drawtype: def.drawtype.as_name().to_string(),
            light_source: def.light_source,
        });
    }
    ToClientContentsSync { entries }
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

/// ¿Es `id` el contenido `"air"` del registro del servidor? (fase 6)
///
/// `"air"` lo registra [`lworldgen::register_contents`]
/// ([`lworldgen::ID_AIR`]); si no estuviera registrado (imposible en la
/// práctica), la comparación da `false` y no se limpia nada (default seguro:
/// los metadatos se conservan).
fn is_air_content(inner: &Inner, id: NodeId) -> bool {
    inner.content_names.get("air") == Some(&id)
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
///
/// Fase 6 — metadatos al eliminar un nodo (decisión verificada en upstream,
/// `AGENTS.md` §4): cuando el contenido aplicado es `"air"` (la edición
/// elimina/cava el nodo), se limpian TODOS los metadatos de `pos` con
/// [`Map::clear_metadata`], ANTES de escribir el nodo. Fuente: `src/map.cpp`
/// de luanti-org/luanti (master, consultado el 2026-12-17):
/// `Map::removeNodeAndUpdate(p, modified_blocks)` se implementa como
/// `addNodeAndUpdate(p, MapNode(CONTENT_AIR), modified_blocks, true)` —el
/// último argumento es `remove_metadata`— y `Map::addNodeAndUpdate` ejecuta
/// `if (remove_metadata) { removeNodeMetadata(p); }` antes de escribir el
/// nodo; `Map::removeNodeMetadata` borra los metadatos de la posición en el
/// bloque. Este subset espeja ese orden (limpiar → escribir).
///
/// Subset documentado: solo la eliminación (contenido `"air"`) limpia
/// metadatos; reemplazar un nodo por OTRO contenido no los borra aquí (el
/// camino de colocación de upstream, `Map::addNodeWithEvent`, recibe
/// `remove_metadata` del llamador según el evento `MEET_ADDNODE`/
/// `MEET_SWAPNODE`; fuera del alcance de la ola 2). Los metadatos NO se
/// difunden a los clientes por cable (decisión ya tomada y documentada en
/// `NOTES.md`: upstream tampoco los difunde en este subset).
pub(crate) fn apply_node(inner: &Inner, pos: V3S, id: NodeId) {
    let (block_pos, local) = split_node_position(pos);
    // Fase 6: la eliminación de nodo (contenido "air") limpia los metadatos
    // de la posición, como upstream (ver la doc de la función: src/map.cpp).
    let clear_metadata = is_air_content(inner, id);
    let block = {
        let mut map = lock_map(&inner.map);
        if clear_metadata {
            map.clear_metadata(pos);
        }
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

/// Difunde la hora del mundo actual (`TOCLIENT_TIME_OF_DAY`) a TODAS las
/// conexiones suscritas (fase 6, gate [`ServerConfig::daynight_enabled`]).
///
/// # Estrategia de difusión (documentada)
///
/// Reutiliza el canal de difusión existente ([`Inner::broadcast`], el mismo
/// que `ADDNODE`/`REMOVENODE`/chat): el frame se codifica aquí y las bombas
/// de salida (`outbound_pump`) de cada conexión lo escriben en su socket.
/// Como cada conexión se SUSCRIBE antes del streaming del spawn y la bomba
/// arranca después, los frames difundidos llegan SIEMPRE después de los
/// bloques del streaming inicial —orden que se preserva también para la
/// hora: bloques primero, `TIME_OF_DAY` después (ver [`serve_client`]). No
/// hace falta un canal propio: la hora es un frame más del mismo tipo de
/// difusión (frames ya codificados, capacidad
/// [`BROADCAST_CAPACITY`], atrasados → `Lagged` logueado).
///
/// Sin suscriptores (o con el canal cerrado) es un no-op logueado a `debug`
/// (mismo tratamiento que [`broadcast_chat`]: no hay nada que reparar).
pub(crate) fn broadcast_time_of_day(inner: &Inner) {
    let time = lock_daynight(&inner.daynight).time();
    let message = ToClientTimeOfDay { time };
    match encode_frame(TOCLIENT_TIME_OF_DAY, &message) {
        Ok(frame) => {
            if let Err(err) = inner.broadcast.send(frame) {
                debug!(%err, "difusión de hora del día sin suscriptores (o canal cerrado)");
            }
        }
        Err(err) => {
            error!(%err, "no se pudo codificar el frame TIME_OF_DAY difundido");
        }
    }
}

// ---------------------------------------------------------------------------
// Ola 3 + gameplay: cable de inventario/crafteo (TOCLIENT_INVENTORY y
// TOSERVER_INVENTORY_MOVE / TOSERVER_CRAFT_REQUEST / TOSERVER_INVENTORY_REQUEST)
// ---------------------------------------------------------------------------
//
// Decisiones documentadas de la ola:
//
// * **Identidad**: el jugador objetivo de TODA operación de inventario es
//   SIEMPRE la identidad autenticada de la conexión (nombre del login con
//   `auth.enabled`; `player_name` del `INIT` sin él —mismo patrón que el
//   chat de la ola 2). Los mensajes de cable NO llevan nombre de jugador:
//   un cliente NUNCA puede operar el inventario de otro.
// * **Snapshots, no diffs**: tras cada acción del cliente (y en el snapshot
//   inicial + las REQUEST) se reenvía el inventario COMPLETO
//   (`TOCLIENT_INVENTORY`). Simple y correcto; los diffs incrementales son
//   una optimización futura.
// * **Canal directo por conexión**: los snapshots NUNCA pasan por el canal
//   de difusión (`Inner::broadcast` es a TODOS y filtraría inventarios
//   ajenos); viajan por el canal `mpsc` directo de cada conexión, que la
//   bomba de salida (`outbound_pump`) escribe en el socket junto con los
//   frames difundidos.
// * **Push por mods**: los cambios de mod (`inventory_add`/
//   `inventory_remove`/`craft` vía `ServerHost`) empujan el snapshot del
//   jugador afectado por sus canales registrados
//   ([`push_inventory_update`]); además el cliente puede pedir el snapshot
//   en cualquier momento con `TOSERVER_INVENTORY_REQUEST` (cubre cualquier
//   cambio no empujado).
// * **Denegaciones**: silenciosas para el cliente + log (política de
//   edición/chat), EXCEPCIÓN hecha con el crafteo: su respuesta SIEMPRE es
//   el snapshot (el estado real queda visible aunque la petición no crape;
//   ver [`handle_craft_request`]).
// * **Sin gates de settings nuevos**: estos comandos son mecanismo de
//   cable; el acceso lo gatean el login y la identidad (decisión del
//   contrato de la ola, documentada también en `lnet::commands`).

/// Identificador único de conexión del registro canal↔jugador
/// ([`Inner::player_channels`]).
///
/// Cada conexión que completa el handshake recibe uno
/// ([`register_player_channel`], con el contador atómico del `Inner`); los
/// clones del mismo canal directo comparten el id, y el
/// [`PlayerChannelGuard`] desregitra por id al soltarse (fin de conexión o
/// camino de error). tokio 1.54 no expone un id propio en sus
/// `UnboundedSender`, de ahí el contador propio (determinista y testeable).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConnectionId(u64);

/// Registra el canal directo de una conexión bajo la identidad del jugador
/// (ola 3) y devuelve el guard que la desregitra al soltarse.
///
/// La identidad es la del patrón chat: nombre AUTENTICADO del login con
/// `auth.enabled`, `player_name` del `INIT` sin él. Varias conexiones con
/// la misma identidad (permitido: el subset no limita reconexiones por
/// nombre) comparten la entrada; cada una recibe sus propios frames.
fn register_player_channel(
    inner: &Arc<Inner>,
    player: &str,
    tx: DirectSender,
) -> PlayerChannelGuard {
    let id = ConnectionId(inner.next_connection_id.fetch_add(1, Ordering::Relaxed));
    lock_shared("canales de jugador", &inner.player_channels)
        .entry(player.to_owned())
        .or_default()
        .push((id, tx));
    PlayerChannelGuard {
        inner: Arc::clone(inner),
        player: player.to_owned(),
        id,
    }
}

/// Desregitra el canal de una conexión al soltarla (ola 3): fin de
/// conexión o camino de error. Evita que los push de mods apunten a
/// canales muertos entre pushes; la poda por `send` Err de
/// [`push_inventory_update`] es la segunda barrera (el receptor muere con
/// la bomba de salida).
struct PlayerChannelGuard {
    inner: Arc<Inner>,
    player: String,
    id: ConnectionId,
}

impl Drop for PlayerChannelGuard {
    fn drop(&mut self) {
        let mut channels = lock_shared("canales de jugador", &self.inner.player_channels);
        if let Some(list) = channels.get_mut(&self.player) {
            list.retain(|(cid, _)| *cid != self.id);
            if list.is_empty() {
                channels.remove(&self.player);
            }
        }
    }
}

/// Codifica el frame `TOCLIENT_INVENTORY` con el snapshot del inventario de
/// `player` (ola 3): una entrada por slot OCUPADO (listas `main` → `craft`
/// → `craftresult`, índices ascendentes —orden determinista, el mismo de
/// [`crate::inventory::PlayerInventory::listing`]); los slots no listados
/// están vacíos (contrato del mensaje). Un jugador sin inventario produce
/// el snapshot vacío estándar (las lecturas NO lo crean).
///
/// `None` solo si bincode fallara (imposible para este tipo plano; se
/// loguea y no se envía nada, mismo tratamiento que [`add_node_frame`]).
pub(crate) fn inventory_frame(inner: &Inner, player: &str) -> Option<Vec<u8>> {
    let inventory = gameplay::inventory_snapshot(inner, player);
    let mut entries = Vec::new();
    for id in InventoryListId::ALL {
        for (index, slot) in inventory.list(id).slots().iter().enumerate() {
            if let Some(stack) = slot.as_ref().filter(|stack| !stack.is_empty()) {
                entries.push(ToClientInventoryEntry {
                    list: id.as_str().to_owned(),
                    // El ancho máximo de una lista es MAIN_SLOTS (32): el
                    // índice siempre cabe en u16.
                    slot: index as u16,
                    item: stack.item.clone(),
                    count: stack.count,
                });
            }
        }
    }
    let message = ToClientInventory { entries };
    match encode_frame(TOCLIENT_INVENTORY, &message) {
        Ok(frame) => Some(frame),
        Err(err) => {
            error!(player, %err, "no se pudo codificar el frame INVENTORY");
            None
        }
    }
}

/// Empuja el snapshot de inventario de `player` a TODAS sus conexiones
/// registradas (ola 3). Lo usa el puente de mods
/// ([`crate::mods::ServerHost`]) tras `inventory_add`/`inventory_remove`/
/// `craft`: cambios que el cliente NO disparó y debe poder ver sin esperar
/// una REQUEST.
///
/// Sin conexiones registradas es un no-op logueado a `debug` (el cliente
/// refrescará con [`TOSERVER_INVENTORY_REQUEST`]). Los canales muertos
/// (bomba de salida ya terminada) se podan de inmediato. El frame se
/// codifica UNA vez y se clona por suscriptor (típicamente 0-1).
pub(crate) fn push_inventory_update(inner: &Inner, player: &str) {
    let Some(frame) = inventory_frame(inner, player) else {
        return;
    };
    let mut channels = lock_shared("canales de jugador", &inner.player_channels);
    let Some(list) = channels.get_mut(player) else {
        debug!(
            player,
            "push de inventario sin conexiones registradas (el cliente pedirá snapshot con TOSERVER_INVENTORY_REQUEST)"
        );
        return;
    };
    list.retain(|(_, tx)| tx.send(frame.clone()).is_ok());
    if list.is_empty() {
        channels.remove(player);
    }
}

/// Envía el snapshot de inventario de `player` por el canal directo de una
/// conexión (lo escribe su bomba de salida). Errores logueados, nunca
/// pánico: un canal muerto significa que la conexión se está cerrando.
fn send_inventory_snapshot(inner: &Inner, direct_tx: &DirectSender, player: &str) {
    let Some(frame) = inventory_frame(inner, player) else {
        return;
    };
    if let Err(err) = direct_tx.send(frame) {
        debug!(%err, player, "canal de inventario cerrado (la conexión se está terminando)");
    }
}

/// Escribe el snapshot INICIAL de inventario (`TOCLIENT_INVENTORY`) de la
/// conexión directamente en el socket (ola 3).
///
/// Punto de integración en [`serve_client`]: tras el login (o el `INIT2`
/// sin auth) y tras el streaming del spawn, ANTES de arrancar la bomba de
/// salida —orden determinista en el cable: bloques → snapshot inicial →
/// (hora del día / push encolados). Un fallo de codificación se loguea y
/// se omite (mismo tratamiento que [`add_node_frame`]); un error de E/S se
/// propaga (la conexión muere, como en el streaming).
async fn send_initial_inventory(
    writer: &mut OwnedWriteHalf,
    inner: &Inner,
    identity: &str,
) -> Result<()> {
    let Some(frame) = inventory_frame(inner, identity) else {
        return Ok(());
    };
    framing::write_frame(writer, &frame).await?;
    debug!(player = %identity, "snapshot inicial de inventario enviado (TOCLIENT_INVENTORY)");
    Ok(())
}

/// Procesa un `TOSERVER_INVENTORY_MOVE` de un cliente (ola 3).
///
/// El jugador objetivo es SIEMPRE `identity` (la identidad autenticada de
/// la conexión; el mensaje no lleva jugador). Validación, en orden (todos
/// los rechazos son SILENCIOSOS para el cliente + log, política de
/// edición/chat):
///
/// 1. Listas conocidas (`"main"`/`"craft"`/`"craftresult"`;
///    [`InventoryListId::parse`]).
/// 2. `count >= 1` (el subset no admite el centinela upstream "todo").
/// 3. [`gameplay::move_items`]: slots en rango, origen no vacío y destino
///    compatible (vacío → mover; mismo item → fusionar hasta el stack
///    máximo; item distinto → denegar), atómicos.
///
/// Un movimiento aplicado se responde con el snapshot
/// [`TOCLIENT_INVENTORY`] actualizado por el canal directo de la conexión.
fn handle_inventory_move(
    inner: &Inner,
    identity: &str,
    msg: &ToServerInventoryMove,
    direct_tx: &DirectSender,
) {
    let (Some(from), Some(to)) = (
        InventoryListId::parse(&msg.from_list),
        InventoryListId::parse(&msg.to_list),
    ) else {
        warn!(
            player = %identity,
            from_list = %msg.from_list,
            to_list = %msg.to_list,
            "movimiento de inventario denegado: lista desconocida (solo 'main'/'craft'/'craftresult'; silencioso para el cliente)"
        );
        return;
    };
    if msg.count == 0 {
        warn!(
            player = %identity,
            "movimiento de inventario denegado: count 0 (el subset exige count >= 1; silencioso para el cliente)"
        );
        return;
    }
    match gameplay::move_items(
        inner,
        identity,
        from,
        msg.from_slot,
        to,
        msg.to_slot,
        msg.count,
    ) {
        Ok(()) => {
            info!(
                player = %identity,
                from = %from,
                from_slot = msg.from_slot,
                to = %to,
                to_slot = msg.to_slot,
                count = msg.count,
                "movimiento de inventario de cliente aplicado"
            );
            send_inventory_snapshot(inner, direct_tx, identity);
        }
        Err(err) => {
            warn!(
                player = %identity,
                from = %from,
                from_slot = msg.from_slot,
                to = %to,
                to_slot = msg.to_slot,
                count = msg.count,
                %err,
                "movimiento de inventario denegado (silencioso para el cliente)"
            );
        }
    }
}

/// Procesa un `TOSERVER_CRAFT_REQUEST` de un cliente (ola 3).
///
/// El jugador es SIEMPRE `identity` (patrón chat: el mensaje no lleva
/// jugador). Se intenta el crafteo desde el grid del servidor
/// ([`gameplay::craft`] → [`CraftStatus`]); las denegaciones
/// ([`CraftStatus::NoRecipe`] / [`CraftStatus::ResultBlocked`]) se loguean
/// y son silenciosas para el cliente.
///
/// **La respuesta SIEMPRE es el snapshot** (decisión documentada, a
/// diferencia de los moves): el crafteo exitoso deja el resultado en
/// `craftresult` (el cliente lo ve en el snapshot) y las denegaciones
/// dejan el estado tal cual —en ambos casos el snapshot responde la
/// petición y mantiene al cliente convergido.
fn handle_craft_request(inner: &Inner, identity: &str, direct_tx: &DirectSender) {
    match gameplay::craft(inner, identity) {
        CraftStatus::Crafted(result) => info!(
            player = %identity,
            item = %result.item,
            count = result.count,
            "crafteo de cliente aplicado"
        ),
        CraftStatus::NoRecipe => debug!(
            player = %identity,
            "crafteo denegado: el grid no casa con ninguna receta (silencioso para el cliente)"
        ),
        CraftStatus::ResultBlocked => warn!(
            player = %identity,
            "crafteo denegado: slot de resultado ocupado por otro item o sin espacio (silencioso para el cliente)"
        ),
    }
    send_inventory_snapshot(inner, direct_tx, identity);
}

/// Procesa un `TOSERVER_INVENTORY_REQUEST` de un cliente (ola 3): responde
/// SIEMPRE con el snapshot actual (jugador sin inventario → snapshot vacío
/// estándar; la lectura no lo crea). Cubre los cambios causados por mods
/// entre acciones del cliente (y cualquier refresco que el cliente quiera).
fn handle_inventory_request(inner: &Inner, identity: &str, direct_tx: &DirectSender) {
    debug!(player = %identity, "snapshot de inventario solicitado por el cliente");
    send_inventory_snapshot(inner, direct_tx, identity);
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
///    coincide con la identidad autenticada de la conexión
///    (`connection_player`), se loguea y se CORRIGE a esa identidad en vez
///    de denegar: corregir mantiene la difusión viva ante clientes
///    maliciosos o torpes. Un cliente no puede hacer pasar un mensaje por
///    otro emisor: el `sender` difundido es SIEMPRE el de la conexión.
///
/// Identidad de la conexión (fase 6): `connection_player` es el nombre
/// AUTENTICADO del login ([`TOSERVER_LOGIN`]) cuando [`ServerConfig::auth_enabled`]
/// está activo y el login tuvo éxito; sin ese gate (default) es el
/// `player_name` del `TOSERVER_INIT` (comportamiento de la fase 5). La
/// corrección prefiere siempre la identidad autenticada: con auth activo,
/// un cliente que declare en `sender` el `player_name` del INIT (distinto del
/// nombre de login) ve su mensaje corregido al nombre autenticado.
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

/// Resultado de la verificación de credenciales de un `TOSERVER_LOGIN`
/// (fase 6).
enum LoginCheck {
    /// Credenciales correctas: sesión de [`lauth`] abierta.
    Accepted {
        /// Nombre de usuario AUTENTICADO (lo fija [`check_login`] a partir
        /// de las credenciales verificadas; el cliente lo recibe en
        /// [`TOCLIENT_LOGIN_OK`]).
        username: String,
        /// Token de sesión activo: se invalida al terminar la conexión
        /// (ver [`SessionGuard`]).
        token: lauth::SessionToken,
    },
    /// Credenciales rechazadas: username vacío, usuario desconocido cuyo
    /// auto-registro falló (p. ej. nombre inválido para la política de
    /// `lauth`) o contraseña incorrecta.
    Rejected {
        /// Razón para el log del servidor. El cliente NO la ve: recibe una
        /// denegación genérica única
        /// ([`SERVER_ACCESSDENIED_WRONG_PASSWORD`]) para no filtrar por qué
        /// falló el registro ni si la cuenta existe (ver [`check_login`]).
        reason: String,
    },
}

/// Verifica las credenciales de un `TOSERVER_LOGIN` contra
/// [`Inner::auth`] (fase 6, gate [`ServerConfig::auth_enabled`]).
///
/// Flujo (simplificación documentada — el registro explícito de upstream es
/// fase 7):
///
/// 1. Username vacío → [`LoginCheck::Rejected`] (mismo camino que la
///    contraseña incorrecta: el cliente solo ve la denegación genérica).
/// 2. Usuario DESCONOCIDO por [`lauth::AuthManager`]
///    ([`lauth::Error::UnknownUser`]) → **auto-registro** en el primer
///    login ([`lauth::AuthManager::register`], con los
///    [`lauth::DEFAULT_PRIVILEGES`]). Simplificación frente a upstream: el
///    registro upstream es un flujo explícito separado (base de datos de
///    auth + comando dedicado); aquí cualquier usuario desconocido se
///    registra con la contraseña que presenta. Si el registro falla (p. ej.
///    nombre que no cumple la política de `lauth`: 3..=16 caracteres
///    alfanuméricos, `_` o `-`) → [`LoginCheck::Rejected`] (la razón real se
///    loguea en el servidor; el cliente solo ve la denegación genérica, lo
///    que evita filtrar por qué falló el registro).
/// 3. Usuario conocido (o recién auto-registrado) →
///    [`lauth::AuthManager::authenticate`]: correctas →
///    [`LoginCheck::Accepted`] con token de sesión; incorrectas →
///    [`LoginCheck::Rejected`].
///
/// # Seguridad honesta (el propietario exige no omitirla)
///
/// La contraseña llega **EN CLARO** por TCP hasta la fase 7 (SRP-6a/TLS,
/// como hace el Luanti upstream): en reposo `lauth` hashea con
/// `sha256(salt||password)` (sal aleatoria por registro), pero el cable de
/// la ola 2 no cifra. **No activar `auth.enabled` en redes no confiables.**
/// Además, [`lauth::AuthManager::authenticate`] distingue
/// `UnknownUser` de `WrongPassword` (inherente al esquema, documentado en
/// `lauth`); este servidor NO propaga esa distinción al cliente: todas las
/// denegaciones de login son el mismo
/// [`SERVER_ACCESSDENIED_WRONG_PASSWORD`] genérico.
fn check_login(inner: &Inner, username: &str, password: &str) -> LoginCheck {
    if username.is_empty() {
        return LoginCheck::Rejected {
            reason: "empty username".to_owned(),
        };
    }
    match inner.auth.authenticate(username, password) {
        Ok(token) => LoginCheck::Accepted {
            username: username.to_owned(),
            token,
        },
        Err(lauth::Error::UnknownUser(name)) => {
            // Auto-registro en el primer login (simplificación documentada;
            // el registro explícito de upstream es fase 7).
            if let Err(err) = inner.auth.register(&name, password) {
                warn!(
                    player = %name,
                    %err,
                    "login: auto-registro fallido (nombre inválido para la política de lauth); denegado"
                );
                return LoginCheck::Rejected {
                    reason: format!("auto-registration failed: {err}"),
                };
            }
            match inner.auth.authenticate(&name, password) {
                Ok(token) => {
                    info!(
                        player = %name,
                        "login: jugador nuevo auto-registrado y autenticado"
                    );
                    LoginCheck::Accepted {
                        username: name,
                        token,
                    }
                }
                Err(err) => {
                    // No debería ocurrir (la contraseña acaba de registrarse
                    // con ella): fail closed.
                    warn!(
                        player = %name,
                        %err,
                        "login: autenticación fallida tras el auto-registro"
                    );
                    LoginCheck::Rejected {
                        reason: format!("authentication failed after auto-registration: {err}"),
                    }
                }
            }
        }
        Err(err) => {
            // WrongPassword (o hash almacenado corrupto): fail closed.
            warn!(player = %username, %err, "login: credenciales incorrectas; denegado");
            LoginCheck::Rejected {
                reason: err.to_string(),
            }
        }
    }
}

/// Mantiene viva la sesión de login durante la conexión y la invalida al
/// soltarla (fase 6).
///
/// Los tokens de [`lauth`] NO expiran en fase 6 (sin TTL; documentado en
/// [`lauth::AuthManager::authenticate`]), y la doc de `lauth` recomienda
/// invalidarlos al desconectarse un cliente para que el manager no filtre
/// memoria con cada login. Este guard hace exactamente eso: en su drop —fin
/// normal de la conexión, denegación, error de E/S o pánico de la tarea—
/// invalida la sesión vía
/// [`lauth::AuthManager::invalidate_session`].
struct SessionGuard {
    auth: Arc<lauth::AuthManager>,
    token: lauth::SessionToken,
}

impl SessionGuard {
    /// Toma propiedad de la sesión (el guard la invalida al soltarlo).
    fn new(auth: Arc<lauth::AuthManager>, token: lauth::SessionToken) -> Self {
        Self { auth, token }
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if !self.auth.invalidate_session(&self.token) {
            debug!("la sesión de login ya estaba invalidada (o no existía)");
        }
    }
}

/// Espera el `TOSERVER_LOGIN` tras el `TOSERVER_INIT2` y lo verifica
/// (fase 6, gate [`ServerConfig::auth_enabled`]).
///
/// Devuelve el nombre autenticado y el [`SessionGuard`] de la sesión (que
/// invalida el token al soltarlo). En cualquier fallo devuelve `Err`: el
/// llamador cierra la conexión (logueado, nunca pánico). Comportamiento, en
/// orden:
///
/// * **Timeout** ([`DEFAULT_LOGIN_TIMEOUT`], documentada): loguea (`warn`)
///   y cierra (no se envía mensaje de rechazo: el cliente simplemente no
///   recibió `TOCLIENT_LOGIN_OK` ni `TOCLIENT_ACCESS_DENIED`).
/// * [`TOSERVER_LOGIN`] con payload inválido: error de protocolo → cierre
///   (misma política que los payloads inválidos de otras etapas).
/// * Credenciales rechazadas ([`check_login`]): envía
///   [`TOCLIENT_ACCESS_DENIED`] con [`SERVER_ACCESSDENIED_WRONG_PASSWORD`]
///   (razón genérica, `reconnect: false`) y cierra.
/// * Credenciales correctas: envía [`TOCLIENT_LOGIN_OK`] con el nombre
///   autenticado y devuelve el par (nombre, guard).
/// * [`TOSERVER_EDIT_NODE`] / [`TOSERVER_CHAT_MESSAGE`] / los comandos de
///   inventario de la ola 3 ([`TOSERVER_INVENTORY_MOVE`] /
///   [`TOSERVER_CRAFT_REQUEST`] / [`TOSERVER_INVENTORY_REQUEST`]) ANTES del
///   login exitoso: se DESCARTAN con log (denegación silenciosa para el
///   cliente —política de la fase 4, ver [`handle_client_edit`]); la espera
///   continúa. Este es el gate de acciones previas al login.
/// * Cualquier otro comando en esta etapa: fuera del subset → cierre
///   (logueado).
///
/// # Seguridad honesta
///
/// La contraseña viaja EN CLARO por TCP hasta la fase 7 (SRP-6a/TLS); ver
/// [`check_login`] para el detalle completo.
async fn wait_for_login(
    reader: &mut OwnedReadHalf,
    writer: &mut OwnedWriteHalf,
    inner: &Inner,
) -> Result<(String, SessionGuard)> {
    // Plazo del login pineado una sola vez: sobrevive entre iteraciones del
    // select (mismo patrón que el `Notified` del loop de tick, ver
    // crate::timers::world_tick_loop) y acumula el tiempo de espera total.
    let deadline = tokio::time::sleep(DEFAULT_LOGIN_TIMEOUT);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            received = framing::read_frame(reader) => {
                let frame = received
                    .map_err(|err| Error::Protocol(format!("login: reading frame: {err}")))?;
                let (cmd, payload) = decode_frame(&frame)
                    .map_err(|err| Error::Protocol(format!("login: malformed frame: {err}")))?;
                match cmd {
                    TOSERVER_LOGIN => {
                        let login: ToServerLogin = decode_message(&payload)
                            .map_err(|err| {
                                Error::Protocol(format!("invalid TOSERVER_LOGIN payload: {err}"))
                            })?;
                        match check_login(inner, &login.username, &login.password) {
                            LoginCheck::Accepted { username, token } => {
                                // El guard se construye ANTES de escribir el
                                // LOGIN_OK: si la escritura fallara (error de
                                // E/S), el guard cae aquí y la sesión ya
                                // emitida se invalida (sin filtrar memoria en
                                // el manager de lauth).
                                let guard = SessionGuard::new(Arc::clone(&inner.auth), token);
                                let ok = encode_frame(
                                    TOCLIENT_LOGIN_OK,
                                    &ToClientLoginOk {
                                        username: username.clone(),
                                    },
                                )?;
                                framing::write_frame(writer, &ok).await?;
                                info!(
                                    player = %username,
                                    "login aceptado (TOCLIENT_LOGIN_OK enviado)"
                                );
                                return Ok((username, guard));
                            }
                            LoginCheck::Rejected { reason } => {
                                warn!(
                                    reason = %reason,
                                    "login denegado (TOCLIENT_ACCESS_DENIED enviado); cerrando la conexión"
                                );
                                let denied = ToClientAccessDenied {
                                    code: SERVER_ACCESSDENIED_WRONG_PASSWORD,
                                    // Razón genérica para el cliente: el
                                    // mensaje por defecto de upstream para
                                    // este código. No se filtra la razón
                                    // interna (ni si la cuenta existe).
                                    reason: "Invalid password".to_owned(),
                                    reconnect: false,
                                };
                                let frame = encode_frame(TOCLIENT_ACCESS_DENIED, &denied)?;
                                framing::write_frame(writer, &frame).await?;
                                return Err(Error::Protocol(format!("login denied: {reason}")));
                            }
                        }
                    }
                    TOSERVER_EDIT_NODE | TOSERVER_CHAT_MESSAGE | TOSERVER_INVENTORY_MOVE
                    | TOSERVER_CRAFT_REQUEST | TOSERVER_INVENTORY_REQUEST => {
                        // Gate de acciones previas al login (fase 6; ola 3
                        // añade los comandos de inventario/crafteo):
                        // denegación silenciosa con log (política de la
                        // fase 4; el cliente NO recibe respuesta).
                        warn!(
                            cmd,
                            name = command_name(cmd),
                            "acción antes del login exitoso: descartada (silenciosa para el cliente; auth.enabled)"
                        );
                    }
                    other => {
                        warn!(
                            cmd = other,
                            name = command_name(other),
                            "comando fuera de etapa durante el login (se esperaba TOSERVER_LOGIN); cerrando la conexión"
                        );
                        return Err(Error::Protocol(format!(
                            "expected TOSERVER_LOGIN, got {other} ({})",
                            command_name(other)
                        )));
                    }
                }
            }
            _ = &mut deadline => {
                warn!(
                    timeout_secs = DEFAULT_LOGIN_TIMEOUT.as_secs(),
                    "timeout esperando TOSERVER_LOGIN tras INIT2 (auth.enabled); cerrando la conexión"
                );
                return Err(Error::Protocol("login timeout".to_owned()));
            }
        }
    }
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
/// Por conexión (fases 2-6): compuerta de versión en `TOSERVER_INIT` (ver
/// [`ServerConfig`]), respuesta `TOCLIENT_HELLO` (auth `NONE` solamente) o
/// rechazo `TOCLIENT_ACCESS_DENIED`, `TOCLIENT_AUTH_ACCEPT` inmediato,
/// espera del `TOSERVER_INIT2` del cliente y —gate
/// [`ServerConfig::auth_enabled`] (fase 6)— espera del `TOSERVER_LOGIN`
/// (`TOCLIENT_LOGIN_OK` / `TOCLIENT_ACCESS_DENIED`; ver [`wait_for_login`])
/// antes del streaming paralelo del área de spawn con `TOCLIENT_BLOCKDATA`
/// cuando `config.gen_radius > 0`. Tras el handshake,
/// `TOSERVER_EDIT_NODE` (fase 4) edita nodos y se difunde
/// `TOCLIENT_ADDNODE` a todos, `TOSERVER_CHAT_MESSAGE` (fase 5, gate
/// [`ServerConfig::chat_enabled`]) se valida y difunde
/// `TOCLIENT_CHAT_MESSAGE`, y los comandos de inventario/crafteo de la ola
/// 3 (`TOSERVER_INVENTORY_MOVE`/`TOSERVER_CRAFT_REQUEST`/
/// `TOSERVER_INVENTORY_REQUEST`) operan SIEMPRE el inventario de la
/// identidad autenticada de la conexión (cada conexión recibe además su
/// snapshot inicial `TOCLIENT_INVENTORY`); cualquier otro comando cierra la
/// conexión.
/// Gate [`ServerConfig::daynight_enabled`] (fase 6): cada conexión recibe
/// la hora del mundo (`TOCLIENT_TIME_OF_DAY`) al terminar el streaming y el
/// loop de tick la difunde periódicamente (ver [`broadcast_time_of_day`]).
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

    /// Hora del día normalizada del ciclo día/noche (fase 6).
    ///
    /// Devuelve el tiempo del [`DayNightCycle`] del mundo, normalizado a
    /// `0.0..1.0`: `0.0` = medianoche, `0.5` = mediodía (ver
    /// [`llight::DayNightCycle`]). Lo avanza el loop de tick de
    /// [`Server::run`] ([`crate::timers::world_tick_loop`] vía
    /// [`crate::timers::tick`]) con `dtime * (time_speed / 72.0)` segundos
    /// por tick —mapeo documentado en `llight::daynight` (con `time_speed`
    /// 72, un día dura [`llight::DEFAULT_DAY_LENGTH_SECONDS`] = 1200 s
    /// reales)— cuando [`ServerConfig::daynight_enabled`] está activo.
    ///
    /// Con el flag apagado (default) el ciclo nunca avanza y este método
    /// devuelve `0.0` (medianoche): comportamiento de las fases 1-5. El
    /// reloj también es testeable con `dtime` inyectable a través de
    /// [`Server::tick_node_timers`] (mismo camino que el loop de tick).
    pub fn daynight_time(&self) -> f32 {
        lock_daynight(&self.inner.daynight).time()
    }

    // ---------------------------------------------------------------------
    // Sistemas de gameplay: inventarios por jugador + crafteo
    // (capa 1 del ecosistema de mods; ver [`crate::inventory`],
    // [`crate::crafting`] y [`crate::gameplay`]).
    //
    // SIN gate de settings nuevo (decisión documentada de la fase): estas
    // APIs son servicio interno/aditivo —no cambian el comportamiento
    // existente— y el gate de acceso (qué conexión, mod o capa puede
    // llamarlas) lo decidirá el llamador futuro. El puente de mods SÍ está
    // gated por capacidades (`inventory`/`craft` de `lmods`, doble barrera
    // en [`crate::mods::ServerHost`]).
    // ---------------------------------------------------------------------

    /// Snapshot (clon) del inventario de `player`.
    ///
    /// Un jugador sin inventario creado devuelve el inventario vacío
    /// estándar (32 + 9 + 1 slots); las lecturas NO crean inventarios
    /// (ver [`crate::gameplay`]). Los inventarios viven en memoria durante
    /// la vida del servidor (persistencia a disco diferida).
    #[must_use]
    pub fn player_inventory(&self, player: &str) -> PlayerInventory {
        gameplay::inventory_snapshot(&self.inner, player)
    }

    /// Añade `count` unidades de `item` a la lista `list` del inventario de
    /// `player` (lo crea lazy si no existe). Colocación automática con
    /// apilado hasta el límite de stack del item (default 99, ver
    /// [`crate::inventory::ItemStackLimits`]); devuelve el *leftover*
    /// (cuánto no cupo).
    ///
    /// # Errors
    ///
    /// [`InventoryError::EmptyPlayerName`] si `player` está vacío; los
    /// mismos de [`crate::inventory::InventoryList::add_item`].
    pub fn add_items(
        &self,
        player: &str,
        list: InventoryListId,
        item: &str,
        count: u16,
    ) -> std::result::Result<u16, InventoryError> {
        gameplay::add_items(&self.inner, player, list, item, count)
    }

    /// Añade `count` unidades de `item` al slot `slot` CONCRETO de la lista
    /// `list` del inventario de `player` (lo crea lazy si no existe). Es la
    /// puerta para llenar el grid de crafteo (un ítem por celda, como hace
    /// el jugador arrastrando en la UI upstream); devuelve el *leftover*
    /// (slot con otro item → todo el `count`; mismo item → lo que no cupo).
    ///
    /// # Errors
    ///
    /// [`InventoryError::EmptyPlayerName`] si `player` está vacío;
    /// [`InventoryError::IndexOutOfRange`] si `slot` queda fuera del ancho
    /// de la lista; los mismos de validación de `item`/`count`.
    pub fn add_items_at(
        &self,
        player: &str,
        list: InventoryListId,
        item: &str,
        count: u16,
        slot: u16,
    ) -> std::result::Result<u16, InventoryError> {
        gameplay::add_items_at(&self.inner, player, list, item, count, slot)
    }

    /// Quita `count` unidades de `item` de la lista `list` del inventario de
    /// `player` (atómico: si no hay suficiente, error y nada se quita). Un
    /// jugador sin inventario NO se crea.
    ///
    /// # Errors
    ///
    /// [`InventoryError::EmptyPlayerName`] si `player` está vacío;
    /// [`InventoryError::InsufficientItems`] si no hay suficiente (incluido
    /// el caso jugador-desconocido, con `available: 0`).
    pub fn remove_items(
        &self,
        player: &str,
        list: InventoryListId,
        item: &str,
        count: u16,
    ) -> std::result::Result<(), InventoryError> {
        gameplay::remove_items(&self.inner, player, list, item, count)
    }

    /// Solicita el crafteo de `player`: resuelve su grid de crafteo contra
    /// el registro de recetas, coloca el resultado en el slot
    /// `craftresult` y consume el grid (−1 a cada celda no vacía;
    /// semántica upstream verificada — ver [`crate::crafting`] y
    /// [`crate::gameplay`]).
    ///
    /// Las denegaciones ([`CraftStatus::NoRecipe`] /
    /// [`CraftStatus::ResultBlocked`]) no son errores: son resultados
    /// legítimos logueados por el llamador (p. ej. el puente de mods).
    #[must_use]
    pub fn craft(&self, player: &str) -> CraftStatus {
        gameplay::craft(&self.inner, player)
    }

    /// Registra una receta con forma (shaped) en el servidor.
    ///
    /// El contenido del juego (las recetas) lo registrarán las capas de
    /// contenido/mods futures; esta es la API de servicio para el
    /// registro desde Rust.
    ///
    /// # Errors
    ///
    /// [`CraftError`] si la receta es inválida o el nombre ya existe (nunca
    /// pánico; ver [`crate::crafting`]).
    pub fn register_shaped_recipe(
        &self,
        recipe: ShapedRecipe,
    ) -> std::result::Result<RecipeId, CraftError> {
        gameplay::register_shaped(&self.inner, recipe)
    }

    /// Registra una receta sin forma (shapeless) en el servidor.
    ///
    /// # Errors
    ///
    /// [`CraftError`] si la receta es inválida o el nombre ya existe.
    pub fn register_shapeless_recipe(
        &self,
        recipe: ShapelessRecipe,
    ) -> std::result::Result<RecipeId, CraftError> {
        gameplay::register_shapeless(&self.inner, recipe)
    }

    /// Límite de stack aplicado al añadir/fusionar `item` (el override
    /// registrado, o [`crate::inventory::DEFAULT_STACK_MAX`] = 99).
    #[must_use]
    pub fn item_stack_max(&self, item: &str) -> u16 {
        gameplay::lock_limits(&self.inner.stack_limits).max_for(item)
    }

    /// Fija (o sobrescribe) el límite de stack de `item`.
    ///
    /// # Errors
    ///
    /// [`InventoryError::EmptyItemName`] si `item` está vacío;
    /// [`InventoryError::InvalidStackMax`] si `max == 0`.
    pub fn set_item_stack_max(
        &self,
        item: &str,
        max: u16,
    ) -> std::result::Result<(), InventoryError> {
        gameplay::lock_limits(&self.inner.stack_limits).set_max(item, max)
    }

    /// Nombres de los jugadores con inventario creado (orden determinista;
    /// diagnóstico — los inventarios se crean lazy con el primer uso).
    #[must_use]
    pub fn player_names(&self) -> Vec<String> {
        gameplay::player_names(&self.inner)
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
    /// Fase 6: el reloj de mundo avanza LOS DOS relojes — los node timers y
    /// el ciclo día/noche ([`Server::daynight_time`], gate
    /// [`ServerConfig::daynight_enabled`], con `dtime * time_speed / 72.0`).
    /// Así los tests del ciclo día/noche usan este mismo camino inyectable
    /// (patrón de los tests de node timers). Con el flag apagado (default)
    /// el ciclo no se toca.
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
        *self
            .inner
            .mod_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            self.mod_thread.as_ref().map(mods::ModThreadHandle::sender);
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

/// Atiende una conexión de cliente a través del handshake y las fases 4-6.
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
/// 3. **Login (fase 6, gate [`ServerConfig::auth_enabled`])**: con el flag
///    activo, [`wait_for_login`] espera el `TOSERVER_LOGIN` (timeout
///    [`DEFAULT_LOGIN_TIMEOUT`] → cierre), verifica las credenciales contra
///    [`Inner::auth`] (usuario desconocido → auto-registro) y responde
///    `TOCLIENT_LOGIN_OK` o `TOCLIENT_ACCESS_DENIED` + cierre. Las acciones
///    (edición/chat) antes del login exitoso se descartan con log. Con el
///    flag apagado (default) esta etapa no existe: comportamiento de las
///    fases 1-5. **La contraseña viaja EN CLARO por TCP hasta la fase 7**
///    (ver [`check_login`]).
/// 4. **Streaming**: tras el login (o tras el `INIT2` sin auth), el área de
///    spawn ([`streaming::stream_spawn_area`], generación paralela) si
///    `gen_radius > 0`. Antes del streaming la conexión ya está SUSCRITA al
///    canal de difusión (fase 4): las ediciones aplicadas mientras se
///    envían los bloques se encolan para este cliente en vez de perderse.
///    Ola 3 (cable de inventario): tras el streaming y ANTES de la bomba de
///    salida, la conexión se REGISTRA en el mapa conexión↔jugador
///    ([`register_player_channel`]) y recibe su snapshot inicial de
///    inventario ([`TOCLIENT_INVENTORY`], escrito directo en el socket:
///    orden determinista bloques → snapshot). Gate
///    [`ServerConfig::daynight_enabled`]: al terminar el streaming se
///    difunde la hora del mundo (`TOCLIENT_TIME_OF_DAY`, ver
///    [`broadcast_time_of_day`]).
/// 5. **Edición de nodos (fase 4), chat (fase 5) e inventario (ola 3)**:
///    tras el streaming arranca la bomba de salida ([`outbound_pump`]:
///    escribe en el socket los frames difundidos Y los del canal directo de
///    la conexión —snapshots de inventario y push de mods—, así el cliente
///    recibe primero los bloques y después los frames encolados) y el bucle
///    de lectura acepta:
///    * [`TOSERVER_EDIT_NODE`]: resuelve el contenido, aplica el nodo al
///      `Map` y difunde `TOCLIENT_ADDNODE` a TODOS los clientes (el editor
///      incluido). Las denegaciones (contenido desconocido) son silenciosas
///      para el cliente y se loguean (decisión documentada en
///      `lnet::TOSERVER_EDIT_NODE`).
///    * [`TOSERVER_CHAT_MESSAGE`] (gate [`ServerConfig::chat_enabled`]):
///      [`handle_chat_message`] valida (≤ [`MAX_CHAT_CONTENT_LEN`] bytes
///      UTF-8, `sender` corregido a la identidad de la conexión: nombre
///      autenticado del login con `auth.enabled`, `player_name` del INIT
///      sin él) y difunde `TOCLIENT_CHAT_MESSAGE` a todos. Con el flag
///      apagado se loguea e ignora (la conexión NO se cierra).
///    * [`TOSERVER_INVENTORY_MOVE`] / [`TOSERVER_CRAFT_REQUEST`] /
///      [`TOSERVER_INVENTORY_REQUEST`] (ola 3): el jugador objetivo es
///      SIEMPRE la identidad de la conexión (el mensaje no lleva jugador);
///      ver [`handle_inventory_move`] / [`handle_craft_request`] /
///      [`handle_inventory_request`]. Las denegaciones son silenciosas +
///      log (el crafteo responde siempre con snapshot).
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

    // Fase 6 (gate auth_enabled): login tras el INIT2. El login ocurre
    // DESPUÉS del handshake de fases 1-3 (decisión documentada: el subset de
    // auth de este motor no es el SRP upstream —que ocurre antes del
    // INIT2—; aquí el handshake NONE completa y ENTONCES se verifican las
    // credenciales). Con el gate apagado (default) no se espera nada:
    // comportamiento idéntico a las fases 1-5. Ver wait_for_login para el
    // detalle (timeout, auto-registro, gate de acciones previas al login y
    // la advertencia de seguridad de la contraseña en claro).
    let mut session: Option<SessionGuard> = None;
    let authenticated: Option<String> = if inner.config.auth_enabled {
        let (username, guard) = wait_for_login(&mut reader, &mut writer, &inner).await?;
        session = Some(guard);
        Some(username)
    } else {
        None
    };
    // Identidad de la conexión (ola 3; mismo patrón del chat de la ola 2):
    // el nombre AUTENTICADO del login tiene prioridad; sin auth (default)
    // es el player_name del INIT. La usan el chat (fase 5,
    // handle_chat_message) y el cable de inventario/crafteo (ola 3): el
    // jugador objetivo de las operaciones de inventario es SIEMPRE esta
    // identidad —un cliente nunca opera el inventario de otro.
    let identity = authenticated.clone().unwrap_or_else(|| player_name.clone());

    // Fase 4: suscripción a la difusión ANTES del streaming: cualquier
    // edición aplicada mientras se envían los bloques queda encolada para
    // esta conexión (el broadcast retiene los frames por suscriptor).
    let broadcast_rx = inner.broadcast.subscribe();
    let (cancel_tx, cancel_rx) = oneshot::channel();

    // Ola A1 (API de contenido): sync del registro de contenidos completo al
    // cliente (worldgen + mods), DESPUÉS del login y ANTES del streaming.
    // Solo si los mods declararon contenido: sin él el cliente ya tiene el
    // mismo registro de worldgen y un frame extra sería redundante (y
    // rompería el orden del cable de las fases 1-6). Escrito directo en el
    // socket (la bomba aún no arranca): orden determinista sync → bloques →
    // snapshot de inventario.
    if inner.has_mod_contents {
        let contents_sync = encode_frame(
            TOCLIENT_CONTENTS_SYNC,
            &build_contents_sync(&inner.contents),
        )?;
        framing::write_frame(&mut writer, &contents_sync).await?;
    }

    // Etapa 3: streaming del área de spawn (si está activado): generación
    // paralela + luz solar + TOCLIENT_BLOCKDATA en orden canónico. Los
    // bloques del streaming NO pasan por el canal de difusión (camino
    // propio documentado): así el orden canónico es el único camino.
    if inner.config.gen_radius > 0 {
        streaming::stream_spawn_area(&mut writer, &inner).await?;
    }

    // Ola 3 (cable de inventario): registro conexión↔jugador + snapshot
    // inicial. El registro va ANTES del snapshot: un push de mods en esta
    // ventana se encola en el canal directo y la bomba lo entrega después
    // del snapshot (orden en el cable: bloques → snapshot inicial → push /
    // hora). El guard desregitra al soltarse (cualquier camino de salida,
    // incluido un `?` intermedio).
    let (direct_tx, direct_rx) = mpsc::unbounded_channel();
    let channel_guard = register_player_channel(&inner, &identity, direct_tx.clone());

    // Ola 3: snapshot inicial de inventario, escrito DIRECTO en el socket
    // (la bomba aún no arranca): orden determinista bloques → snapshot →
    // (hora del día difundida / push encolados). Un jugador sin inventario
    // recibe el snapshot vacío estándar (la lectura no lo crea).
    send_initial_inventory(&mut writer, &inner, &identity).await?;

    // Fase 6 (gate daynight_enabled): la hora del mundo viaja al cliente al
    // terminar el streaming. Estrategia documentada (ver
    // broadcast_time_of_day): frame por el canal de difusión existente; la
    // conexión YA está suscrita, así que la bomba de salida lo escribe
    // JUSTO después de los bloques (orden: bloques → hora). Con
    // gen_radius = 0 no hay streaming y la hora se envía igualmente al
    // quedar la conexión lista.
    if inner.config.daynight_enabled {
        broadcast_time_of_day(&inner);
    }

    // Etapa 4 (fase 4): bomba de salida + bucle de edición de nodos. La
    // bomba escribe en el socket los frames difundidos (ADDNODE/chat/hora)
    // Y los del canal directo de esta conexión (ola 3: snapshots de
    // inventario como respuesta a move/craft/request y push de mods);
    // arranca DESPUÉS del streaming para que el cliente reciba primero los
    // bloques y después los frames encolados.
    let pump = tokio::spawn(outbound_pump(writer, broadcast_rx, direct_rx, cancel_rx));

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
                handle_client_edit(&inner, &edit, &identity);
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
                // Fase 6: la identidad es el nombre AUTENTICADO del login
                // cuando auth.enabled; sin ese gate, el player_name del
                // INIT (fase 5). Ver identity / handle_chat_message.
                handle_chat_message(&inner, &identity, &chat);
            }
            TOSERVER_INVENTORY_MOVE => {
                // Ola 3: el jugador objetivo es SIEMPRE la identidad de la
                // conexión (el mensaje no lleva jugador: un cliente nunca
                // opera el inventario de otro). Un payload indescifrable es
                // violación de protocolo: cierra la conexión (misma
                // política que EDIT_NODE/CHAT).
                let mv: ToServerInventoryMove = match decode_message(&payload) {
                    Ok(mv) => mv,
                    Err(err) => {
                        warn!(%err, "payload inválido de TOSERVER_INVENTORY_MOVE; cerrando la conexión");
                        break;
                    }
                };
                handle_inventory_move(&inner, &identity, &mv, &direct_tx);
            }
            TOSERVER_CRAFT_REQUEST => {
                // Ola 3: payload de struct unitario (vacío por diseño; el
                // jugador es la identidad de la conexión). No se decodifica
                // porque no hay campos que validar: bincode aceptaría
                // cualquier payload en un struct unitario (ver
                // lnet::TOSERVER_CRAFT_REQUEST).
                handle_craft_request(&inner, &identity, &direct_tx);
            }
            TOSERVER_INVENTORY_REQUEST => {
                // Ola 3: ídem —payload unitario vacío, sin campos que
                // validar (ver lnet::TOSERVER_INVENTORY_REQUEST).
                handle_inventory_request(&inner, &identity, &direct_tx);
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
    // Ola 3: desregistrar el canal de inventario YA (antes de esperar la
    // bomba): los push de mods dejan de apuntar a esta conexión de
    // inmediato. El guard también cae sola en los caminos de error
    // intermedios (drop al salir del scope).
    drop(channel_guard);
    if let Err(err) = pump.await {
        warn!(%err, "la bomba de salida terminó anormalmente");
    }
    // Fase 6: la sesión de login se invalida AQUÍ (drop del guard; los
    // tokens de lauth no expiran en fase 6, ver SessionGuard). En las rutas
    // de error intermedias el guard también cae (drop al salir del scope) y
    // la sesión se invalida igualmente. Sin auth_enabled es `None`: no-op.
    drop(session);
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
fn handle_client_edit(inner: &Inner, edit: &ToServerEditNode, player: &str) {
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
    // Ola A2b: contenido anterior para `on_node_change` (lectura antes de
    // aplicar). El evento se despacha al hilo de mods sin bloquear; los mods
    // con capacidad `node_events` reaccionan (p. ej. drops, trampas).
    let old = {
        let (block_pos, local) = split_node_position(edit.pos);
        let map = lock_map(&inner.map);
        map.get_block(block_pos)
            .ok()
            .and_then(|block| {
                read_block(&block)
                    .get_node(local)
                    .ok()
                    .map(|n| n.content().0)
            })
            .unwrap_or(0)
    };
    apply_node(inner, edit.pos, id);
    notify_node_change(inner, edit.pos, old, id.0, player);
    broadcast_node(inner, edit.pos, id);
}

/// Despacha `ModTask::NodeChange` al hilo de mods (ola A2b). No bloquea: si
/// el hilo no está arrancado (tests de unidad) o el canal cerró, es un no-op
/// silencioso (el juego sigue; el evento es best-effort como el resto de la
/// integración de mods).
pub(crate) fn notify_node_change(inner: &Inner, pos: V3S, old: u16, new: u16, player: &str) {
    let guard = inner
        .mod_tx
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(tx) = guard.as_ref() else {
        return;
    };
    if let Err(err) = tx.send(crate::mods::ModTask::NodeChange {
        pos,
        old,
        new,
        player: player.to_owned(),
    }) {
        debug!(%err, "no se pudo despachar NodeChange al hilo de mods");
    }
}

/// Bomba de salida de una conexión (fase 4; ola 3: + canal directo).
///
/// Escribe en el socket de la conexión, precedidos de su longitud `u16` BE
/// ([`framing`]):
///
/// * los frames que llegan por el canal de difusión ([`Inner::broadcast`]:
///   `ADDNODE`/`REMOVENODE`/chat/hora del día);
/// * los frames del canal DIRECTO de la conexión (ola 3: snapshots de
///   inventario —respuesta a move/craft/request y push de mods—). El canal
///   directo es POR CONEXIÓN a propósito: un snapshot de inventario jamás
///   debe pasar por el broadcast (filtraría inventarios ajenos).
///
/// Termina cuando:
///
/// * la conexión principal suelta `cancel` (EOF, error o cierre): la bomba
///   sale y el write half se suelta (cierra la escritura del socket);
/// * el canal de difusión se cierra (el servidor se apaga);
/// * el canal directo se desconecta (todas las senders soltadas = la tarea
///   de la conexión está terminando; los frames ya encolados se drenan
///   antes del `Disconnected`);
/// * un frame no se puede escribir (cliente muerto): se loguea y se sale.
///
/// Un suscriptor atrasado recibe [`broadcast::error::RecvError::Lagged`]: se
/// loguea y se continúa con los frames más recientes (el mundo del servidor
/// manda; ver [`BROADCAST_CAPACITY`]).
async fn outbound_pump(
    mut writer: OwnedWriteHalf,
    mut rx: broadcast::Receiver<Vec<u8>>,
    mut direct_rx: mpsc::UnboundedReceiver<Vec<u8>>,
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
            received = direct_rx.recv() => match received {
                // `UnboundedReceiver::recv` devuelve `Option`: `None` =
                // todas las senders soltadas (la tarea de la conexión está
                // terminando; suelta `cancel` al instante). Los frames ya
                // encolados se drenan antes del `None`.
                Some(frame) => {
                    if let Err(err) = framing::write_frame(&mut writer, &frame).await {
                        debug!(%err, "no se pudo enviar un frame directo (inventario); cerrando la conexión");
                        break;
                    }
                }
                None => {
                    debug!("canal directo de inventario cerrado; bomba de salida detenida");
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
        api_version: lcore::API_VERSION,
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
            api_version: lcore::API_VERSION,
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

        // El bloque de spawn (0,0,0) es piedra/bedrock (wy 0..=15, h >= 24),
        // ambos opacos. Las cuevas de la ola A2a pueden dejar aire iluminado,
        // pero ningún nodo SÓLIDO puede recibir sol (ver el test del modelo
        // de terreno en streaming.rs para la aserción completa).
        let mask = server.sunlight(V3S::ZERO).expect("máscara del spawn");
        let is_opaque = llight::is_opaque_from_contents(&server.inner.contents);
        let block = {
            let map = crate::server::lock_map(&server.inner.map);
            map.get_block(V3S::ZERO).expect("bloque de spawn").clone()
        };
        let guard = block
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for ly in 0..16 {
            for lz in 0..16 {
                for lx in 0..16 {
                    if mask.is_set(lx, ly, lz) {
                        let content = guard
                            .get_node(V3S::new(lx, ly, lz))
                            .expect("coordenada local")
                            .content();
                        assert!(
                            !is_opaque(content),
                            "sólido {content} iluminado en el spawn"
                        );
                    }
                }
            }
        }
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
            "tester",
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
            "tester",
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

    /// Fase 6 (login): `check_login` auto-registra al usuario desconocido en
    /// su primer login (simplificación documentada; el registro explícito
    /// de upstream es fase 7) y autentica al conocido; la contraseña
    /// incorrecta, el username vacío y el nombre inválido para la política
    /// de `lauth` se rechazan (fail closed).
    #[test]
    fn check_login_auto_registers_and_authenticates() {
        let inner = Inner::new(ServerConfig::with_port(0));

        // Usuario desconocido → auto-registro + aceptación (sesión viva).
        match check_login(&inner, "alice", "s3cret") {
            LoginCheck::Accepted { username, token } => {
                assert_eq!(username, "alice");
                assert_eq!(
                    inner.auth.session_name(&token).as_deref(),
                    Some("alice"),
                    "la sesión emitida es resoluble"
                );
            }
            LoginCheck::Rejected { reason } => panic!("rechazo inesperado: {reason}"),
        }
        assert!(
            inner.auth.list_names().contains(&"alice".to_string()),
            "el auto-registro dejó al jugador en el manager"
        );

        // Segundo login con la misma contraseña: usuario conocido → aceptación.
        assert!(matches!(
            check_login(&inner, "alice", "s3cret"),
            LoginCheck::Accepted { .. }
        ));

        // Contraseña incorrecta → rechazo (fail closed).
        assert!(matches!(
            check_login(&inner, "alice", "wrong"),
            LoginCheck::Rejected { .. }
        ));

        // Username vacío → rechazo (mismo camino que contraseña incorrecta).
        assert!(matches!(
            check_login(&inner, "", "qualquier-cosa"),
            LoginCheck::Rejected { .. }
        ));

        // Nombre inválido para la política de lauth (2 chars): el
        // auto-registro falla → rechazo y el usuario NO queda registrado.
        assert!(matches!(
            check_login(&inner, "ab", "pw"),
            LoginCheck::Rejected { .. }
        ));
        assert!(!inner.auth.list_names().contains(&"ab".to_string()));
    }

    /// Fase 6 (login): `SessionGuard` invalida la sesión al soltarlo (los
    /// tokens de `lauth` no expiran en fase 6; sin el guard el manager
    /// filtraría memoria con cada login).
    #[test]
    fn session_guard_invalidates_on_drop() {
        let inner = Inner::new(ServerConfig::with_port(0));
        let LoginCheck::Accepted { token, .. } = check_login(&inner, "bob", "pw") else {
            panic!("el login de un usuario nuevo debe aceptarse");
        };
        assert!(inner.auth.session_name(&token).is_some());
        {
            let _guard = SessionGuard::new(Arc::clone(&inner.auth), token.clone());
            // Mientras el guard vive, la sesión sigue activa.
            assert!(inner.auth.session_name(&token).is_some());
        }
        // Al soltar el guard (fin de bloque), la sesión se invalida.
        assert!(
            inner.auth.session_name(&token).is_none(),
            "el drop del guard invalida la sesión"
        );
    }

    /// Fase 6 (metadatos): una edición que elimina el nodo (contenido
    /// `"air"`) limpia los metadatos de la posición (comportamiento
    /// verificado de upstream `src/map.cpp`: `removeNodeAndUpdate` →
    /// `removeNodeMetadata`); reemplazar por otro contenido NO los borra
    /// (subset documentado en [`apply_node`]).
    #[test]
    fn edit_to_air_clears_node_metadata() {
        let inner = Inner::new(ServerConfig::with_port(0));
        let pos = V3S::new(3, 60, 3);

        // Metadatos preexistentes en la posición.
        lock_map(&inner.map).set_metadata(pos, "sign", "hola".to_owned());
        assert!(lock_map(&inner.map).has_metadata(pos));

        // Edición a "air" (el nodo se elimina): metadatos limpiados.
        handle_client_edit(
            &inner,
            &ToServerEditNode {
                pos,
                content: "air".to_owned(),
            },
            "tester",
        );
        assert!(
            !lock_map(&inner.map).has_metadata(pos),
            "la edición a air limpia los metadatos (upstream src/map.cpp)"
        );
        assert!(lock_map(&inner.map).metadata(pos).is_none());

        // Edición a contenido NO aire: los metadatos se conservan.
        lock_map(&inner.map).set_metadata(pos, "sign", "otro".to_owned());
        handle_client_edit(
            &inner,
            &ToServerEditNode {
                pos,
                content: "stone".to_owned(),
            },
            "tester",
        );
        assert!(
            lock_map(&inner.map).has_metadata(pos),
            "reemplazar por stone no borra metadatos (subset documentado)"
        );
        assert_eq!(
            lock_map(&inner.map).get_metadata(pos, "sign").as_deref(),
            Some("otro")
        );
    }

    /// Fase 6 (día/noche): el reloj de mundo inyectable (mismo camino que el
    /// loop de tick, vía `tick_node_timers`) avanza el ciclo con
    /// `dtime * time_speed / 72` y `daynight_time()` refleja el avance (con
    /// wrap en 1.0 → 0.0).
    #[test]
    fn daynight_advances_with_injected_clock() {
        // time_speed por defecto (72): 300 s = 1/4 del día de 1200 s.
        let server = Server::new(ServerConfig::with_port(0).with_daynight_enabled(true));
        assert_eq!(server.daynight_time(), 0.0, "arranca en medianoche");
        server.tick_node_timers(300.0).expect("dtime válido");
        assert!(
            (server.daynight_time() - 0.25).abs() < 1e-6,
            "300 s a speed 72 → 0.25 de día"
        );

        // time_speed 144 (2×): 300 s reales avanzan 600 s de mundo.
        let server = Server::new(
            ServerConfig::with_port(0)
                .with_daynight_enabled(true)
                .with_daynight_time_speed(144),
        );
        server.tick_node_timers(300.0).expect("dtime válido");
        assert!(
            (server.daynight_time() - 0.5).abs() < 1e-6,
            "300 s a speed 144 → 0.5 de día"
        );

        // Wrap: 0.75 + 300 s (speed 72) = 1.0 → 0.0 (medianoche).
        let server = Server::new(ServerConfig::with_port(0).with_daynight_enabled(true));
        lock_daynight(&server.inner.daynight).set_time(0.75);
        server.tick_node_timers(300.0).expect("dtime válido");
        assert!(
            server.daynight_time().abs() < 1e-6,
            "el wrap de 1.0 vuelve a medianoche"
        );
    }

    /// Fase 6 (día/noche): con `daynight.enabled` apagado (default) el ciclo
    /// NO avanza aunque el reloj de mundo tickée (comportamiento de las
    /// fases 1-5; regresión).
    #[test]
    fn daynight_disabled_does_not_advance() {
        let server = Server::new(ServerConfig::with_port(0)); // daynight off
        server.tick_node_timers(300.0).expect("dtime válido");
        server.tick_node_timers(900.0).expect("dtime válido");
        assert_eq!(
            server.daynight_time(),
            0.0,
            "flag inactivo: tiempo congelado"
        );
    }

    /// Fase 6 (día/noche): `broadcast_time_of_day` difunde
    /// `TOCLIENT_TIME_OF_DAY` con la hora normalizada del ciclo a los
    /// suscriptores del canal; sin suscriptores es un no-op silencioso.
    #[test]
    fn broadcast_time_of_day_delivers_to_subscribers() {
        let server = Server::new(ServerConfig::with_port(0).with_daynight_enabled(true));
        lock_daynight(&server.inner.daynight).set_time(0.25);
        let mut rx = server.inner.broadcast.subscribe();

        broadcast_time_of_day(&server.inner);
        let frame = rx.try_recv().expect("el suscriptor recibe el frame");
        let (cmd, payload) = lnet::decode_frame(&frame).expect("frame válido");
        assert_eq!(cmd, TOCLIENT_TIME_OF_DAY);
        let message: lnet::ToClientTimeOfDay = lnet::decode_message(&payload).expect("payload");
        assert!((message.time - 0.25).abs() < 1e-6);

        // Sin suscriptores: no panifica (el sender devuelve Err y se loguea).
        drop(rx);
        broadcast_time_of_day(&server.inner);
    }

    // ---------------------------------------------------------------------
    // Ola 3: cable de inventario/crafteo (handlers + registro de canales)
    // ---------------------------------------------------------------------

    use crate::inventory::ItemStack;
    use crate::mods::ServerHost;
    use lmods::api::ModCommand;
    use lmods::manifest::Capability;
    use lmods::runtime::ModHostAccess;

    /// Decodifica un frame de canal directo/difusión en su comando +
    /// snapshot de inventario (helper de los tests de la ola 3).
    fn decode_inventory(frame: Vec<u8>) -> (u16, ToClientInventory) {
        let (cmd, payload) = lnet::decode_frame(&frame).expect("frame válido");
        let snapshot = lnet::decode_message(&payload).expect("payload INVENTORY");
        (cmd, snapshot)
    }

    /// `inventory_frame` codifica el snapshot en entradas planas
    /// (listas main → craft → craftresult, índices ascendentes; solo slots
    /// ocupados). Jugador desconocido → snapshot vacío estándar SIN crear
    /// inventario.
    #[test]
    fn inventory_frame_encodes_snapshot_entries() {
        let inner = Inner::new(ServerConfig::with_port(0));
        gameplay::add_items(&inner, "alice", InventoryListId::Main, "default:wood", 6)
            .expect("add");
        gameplay::add_items_at(
            &inner,
            "alice",
            InventoryListId::Craft,
            "default:wood",
            1,
            4,
        )
        .expect("grid");

        let frame = inventory_frame(&inner, "alice").expect("codificable");
        let (cmd, snapshot) = decode_inventory(frame);
        assert_eq!(cmd, TOCLIENT_INVENTORY);
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.entries[0].list, "main");
        assert_eq!(snapshot.entries[0].slot, 0);
        assert_eq!(snapshot.entries[0].item, "default:wood");
        assert_eq!(snapshot.entries[0].count, 6);
        assert_eq!(snapshot.entries[1].list, "craft");
        assert_eq!(snapshot.entries[1].slot, 4);
        assert_eq!(snapshot.entries[1].count, 1);

        // Jugador desconocido: snapshot vacío y el mapa de inventarios NO
        // gana entradas (las lecturas no crean).
        let frame = inventory_frame(&inner, "fantasma").expect("codificable");
        let (_, snapshot) = decode_inventory(frame);
        assert!(snapshot.entries.is_empty());
        assert_eq!(
            gameplay::player_names(&inner),
            vec!["alice".to_owned()],
            "la lectura no creó el inventario de 'fantasma'"
        );
    }

    /// `push_inventory_update` entrega el snapshot a los canales
    /// registrados; sin conexiones es un no-op silencioso y los canales
    /// muertos se podan.
    #[test]
    fn push_inventory_update_delivers_to_registered_channels() {
        let inner = Arc::new(Inner::new(ServerConfig::with_port(0)));
        gameplay::add_items(&inner, "alice", InventoryListId::Main, "default:stone", 2)
            .expect("add");

        // Sin conexiones registradas: no-op (no panifica).
        push_inventory_update(&inner, "alice");

        let (tx, mut rx) = mpsc::unbounded_channel();
        let guard = register_player_channel(&inner, "alice", tx);
        push_inventory_update(&inner, "alice");
        let frame = rx.try_recv().expect("el push llega al canal registrado");
        let (cmd, snapshot) = decode_inventory(frame);
        assert_eq!(cmd, TOCLIENT_INVENTORY);
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].item, "default:stone");
        assert_eq!(snapshot.entries[0].count, 2);

        // Canal muerto (receiver soltado): el push lo poda y no panifica.
        drop(rx);
        push_inventory_update(&inner, "alice");
        drop(guard);
        // El guard desregitró el canal: el push ya no encuentra nada.
        push_inventory_update(&inner, "alice");
    }

    /// El `PlayerChannelGuard` desregitra su canal al soltarlo; dos
    /// conexiones con la MISMA identidad reciben ambas el push y el guard
    /// de una no desregitra la otra.
    #[test]
    fn player_channel_guard_unregisters_on_drop() {
        let inner = Arc::new(Inner::new(ServerConfig::with_port(0)));

        let (tx, mut rx) = mpsc::unbounded_channel();
        {
            let guard = register_player_channel(&inner, "bob", tx);
            push_inventory_update(&inner, "bob");
            assert!(
                rx.try_recv().is_ok(),
                "mientras el guard vive, el push llega"
            );
            drop(guard);
        }
        // Desregistrado: el push no encuentra canal (no panifica).
        push_inventory_update(&inner, "bob");
        assert!(
            lock_shared("canales de jugador", &inner.player_channels).is_empty(),
            "el registro quedó vacío"
        );

        // Dos conexiones de la misma identidad ("carol"): ambas reciben.
        let (tx1, mut rx1) = mpsc::unbounded_channel();
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let g1 = register_player_channel(&inner, "carol", tx1);
        let g2 = register_player_channel(&inner, "carol", tx2);
        push_inventory_update(&inner, "carol");
        assert!(rx1.try_recv().is_ok(), "conexión 1 recibe el push");
        assert!(rx2.try_recv().is_ok(), "conexión 2 recibe el push");
        drop(g1);
        push_inventory_update(&inner, "carol");
        assert!(rx1.try_recv().is_err(), "la conexión 1 ya no recibe");
        assert!(
            rx2.try_recv().is_ok(),
            "la conexión 2 sigue registrada (su guard vive)"
        );
        drop(g2);
    }

    /// `handle_inventory_move` aplicado: el inventario del `Inner` cambia y
    /// la conexión recibe el snapshot actualizado por su canal directo.
    #[test]
    fn handle_inventory_move_applies_and_resnapshots() {
        let inner = Inner::new(ServerConfig::with_port(0));
        gameplay::add_items(&inner, "alice", InventoryListId::Main, "default:wood", 6)
            .expect("add");

        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_inventory_move(
            &inner,
            "alice",
            &ToServerInventoryMove {
                from_list: "main".to_owned(),
                from_slot: 0,
                to_list: "craft".to_owned(),
                to_slot: 4,
                count: 1,
            },
            &tx,
        );
        let frame = rx
            .try_recv()
            .expect("el move aplicado responde con snapshot");
        let (cmd, snapshot) = decode_inventory(frame);
        assert_eq!(cmd, TOCLIENT_INVENTORY);
        // main: 5 wood; craft: 1 wood (orden main → craft).
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(
            (
                snapshot.entries[0].list.as_str(),
                snapshot.entries[0].slot,
                snapshot.entries[0].count
            ),
            ("main", 0, 5)
        );
        assert_eq!(
            (
                snapshot.entries[1].list.as_str(),
                snapshot.entries[1].slot,
                snapshot.entries[1].count
            ),
            ("craft", 4, 1)
        );
        // El estado compartido también cambió (la respuesta refleja el Inner).
        let inv = gameplay::inventory_snapshot(&inner, "alice");
        assert_eq!(inv.count_in(InventoryListId::Main, "default:wood"), 5);
        assert_eq!(inv.count_in(InventoryListId::Craft, "default:wood"), 1);
    }

    /// Denegaciones de move: SILENCIOSAS (nada por el canal) y sin tocar el
    /// inventario — lista desconocida, slots fuera de rango (origen y
    /// destino), count 0, origen vacío, jugador sin inventario (que NO se
    /// crea) y destino con otro item.
    #[test]
    fn handle_inventory_move_denials_are_silent() {
        let inner = Inner::new(ServerConfig::with_port(0));
        gameplay::add_items(&inner, "alice", InventoryListId::Main, "default:wood", 3)
            .expect("add");
        gameplay::add_items_at(
            &inner,
            "alice",
            InventoryListId::Craft,
            "default:stone",
            1,
            0,
        )
        .expect("grid");

        let (tx, mut rx) = mpsc::unbounded_channel();
        let mv = |from_list: &str, from_slot: u16, to_list: &str, to_slot: u16, count: u16| {
            ToServerInventoryMove {
                from_list: from_list.to_owned(),
                from_slot,
                to_list: to_list.to_owned(),
                to_slot,
                count,
            }
        };
        // Lista desconocida (origen y destino).
        handle_inventory_move(&inner, "alice", &mv("hand", 0, "craft", 0, 1), &tx);
        handle_inventory_move(&inner, "alice", &mv("main", 0, "hand", 0, 1), &tx);
        // Slots fuera de rango (main 32, craft 9).
        handle_inventory_move(&inner, "alice", &mv("main", 32, "craft", 0, 1), &tx);
        handle_inventory_move(&inner, "alice", &mv("main", 0, "craft", 9, 1), &tx);
        // count 0 (el subset no admite el centinela upstream "todo").
        handle_inventory_move(&inner, "alice", &mv("main", 0, "craft", 0, 0), &tx);
        // Origen vacío.
        handle_inventory_move(&inner, "alice", &mv("main", 5, "craft", 0, 1), &tx);
        // Destino con otro item (wood → stone).
        handle_inventory_move(&inner, "alice", &mv("main", 0, "craft", 0, 1), &tx);
        // Jugador sin inventario (no se crea).
        handle_inventory_move(&inner, "bob", &mv("main", 0, "craft", 0, 1), &tx);

        assert!(
            rx.try_recv().is_err(),
            "las denegaciones no responden nada (silenciosas + log)"
        );
        // El inventario no cambió y 'bob' no apareció.
        let inv = gameplay::inventory_snapshot(&inner, "alice");
        assert_eq!(inv.count_in(InventoryListId::Main, "default:wood"), 3);
        assert_eq!(inv.count_in(InventoryListId::Craft, "default:stone"), 1);
        assert_eq!(gameplay::player_names(&inner), vec!["alice".to_owned()]);
    }

    /// `handle_craft_request`: el crafteo coloca el resultado en
    /// `craftresult` y consume el grid; la respuesta es SIEMPRE el snapshot
    /// (también cuando la petición no crape —sin receta—).
    #[test]
    fn handle_craft_request_produces_result_in_snapshot() {
        let inner = Inner::new(ServerConfig::with_port(0));
        let recipe = ShapedRecipe::new(
            "planks",
            &["W", "W"],
            [('W', "default:wood")],
            ItemStack::new("default:planks", 4),
        );
        gameplay::register_shaped(&inner, recipe).expect("receta válida");
        gameplay::add_items(&inner, "alice", InventoryListId::Main, "default:wood", 6)
            .expect("add");
        for slot in [1, 4] {
            gameplay::add_items_at(
                &inner,
                "alice",
                InventoryListId::Craft,
                "default:wood",
                1,
                slot,
            )
            .expect("grid");
        }

        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_craft_request(&inner, "alice", &tx);
        let frame = rx.try_recv().expect("el crafteo responde con snapshot");
        let (cmd, snapshot) = decode_inventory(frame);
        assert_eq!(cmd, TOCLIENT_INVENTORY);
        // main: 6 wood (el grid se llenó con add_items_at; el main no se
        // tocó); craft: vacío (consumido); craftresult: 4 planks.
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.entries[0].list, "main");
        assert_eq!(snapshot.entries[0].count, 6);
        assert_eq!(snapshot.entries[1].list, "craftresult");
        assert_eq!(snapshot.entries[1].item, "default:planks");
        assert_eq!(snapshot.entries[1].count, 4);

        // Segunda petición sin grid: NoRecipe → SIEMPRE responde snapshot
        // (decisión documentada: el estado real queda visible).
        handle_craft_request(&inner, "alice", &tx);
        let frame = rx
            .try_recv()
            .expect("la denegación también responde snapshot");
        let (_, snapshot) = decode_inventory(frame);
        assert_eq!(
            snapshot.entries.len(),
            2,
            "el estado no cambió (sin receta)"
        );
    }

    /// `handle_inventory_request`: responde SIEMPRE el snapshot actual
    /// (jugador desconocido → snapshot vacío estándar; no crea inventario).
    #[test]
    fn handle_inventory_request_responds_snapshot() {
        let inner = Inner::new(ServerConfig::with_port(0));
        gameplay::add_items(&inner, "alice", InventoryListId::Main, "default:wood", 2)
            .expect("add");

        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_inventory_request(&inner, "alice", &tx);
        let frame = rx.try_recv().expect("la request responde snapshot");
        let (cmd, snapshot) = decode_inventory(frame);
        assert_eq!(cmd, TOCLIENT_INVENTORY);
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].count, 2);

        // Jugador desconocido: snapshot vacío y sin crear inventario.
        handle_inventory_request(&inner, "fantasma", &tx);
        let frame = rx.try_recv().expect("responde también para desconocido");
        let (_, snapshot) = decode_inventory(frame);
        assert!(snapshot.entries.is_empty());
        assert_eq!(
            gameplay::player_names(&inner),
            vec!["alice".to_owned()],
            "la request no creó el inventario de 'fantasma'"
        );
    }

    /// Identidad (ola 3): cada conexión opera SIEMPRE su propio inventario
    /// —la identidad se la pasa el handler desde la conexión; un cliente no
    /// puede nombrar a otro—. "bob" nunca ve ni toca el inventario de
    /// "alice".
    #[test]
    fn inventory_identity_isolation_between_players() {
        let inner = Inner::new(ServerConfig::with_port(0));
        gameplay::add_items(&inner, "alice", InventoryListId::Main, "default:wood", 6)
            .expect("add");

        let (tx_a, mut rx_a) = mpsc::unbounded_channel();
        let (tx_b, mut rx_b) = mpsc::unbounded_channel();
        handle_inventory_request(&inner, "alice", &tx_a);
        handle_inventory_request(&inner, "bob", &tx_b);
        let (_, snap_a) = decode_inventory(rx_a.try_recv().expect("alice recibe el suyo"));
        let (_, snap_b) = decode_inventory(rx_b.try_recv().expect("bob recibe el suyo"));
        assert_eq!(snap_a.entries.len(), 1);
        assert!(
            snap_b.entries.is_empty(),
            "bob no ve el inventario de alice"
        );

        // Un move de bob (sin inventario) es denegado en silencio y no
        // toca a alice.
        handle_inventory_move(
            &inner,
            "bob",
            &ToServerInventoryMove {
                from_list: "main".to_owned(),
                from_slot: 0,
                to_list: "craft".to_owned(),
                to_slot: 0,
                count: 1,
            },
            &tx_b,
        );
        assert!(rx_b.try_recv().is_err(), "denegación silenciosa");
        assert_eq!(
            gameplay::inventory_snapshot(&inner, "alice")
                .count_in(InventoryListId::Main, "default:wood"),
            6,
            "el inventario de alice intacto"
        );
    }

    /// Puente de mods (ola 3): un comando de mod con capacidad `inventory`
    /// que modifica el inventario empuja el snapshot actualizado por el
    /// canal directo del jugador (push proactivo).
    #[test]
    fn mod_inventory_command_pushes_snapshot_to_player_channel() {
        let inner = Arc::new(Inner::new(ServerConfig::with_port(0)));
        let host = ServerHost::new(Arc::clone(&inner));
        host.remember_capabilities("dador", vec![Capability::Inventory]);

        // Canal directo registrado para "alice" (como haría serve_client).
        let (tx, mut rx) = mpsc::unbounded_channel();
        let guard = register_player_channel(&inner, "alice", tx);

        host.execute_command(
            "dador",
            ModCommand::InventoryAdd {
                player: "alice".to_owned(),
                item: "default:wood".to_owned(),
                count: 3,
                list: "main".to_owned(),
                slot: None,
            },
        )
        .expect("el host no devuelve error por denegaciones");

        let frame = rx
            .try_recv()
            .expect("el push del mod llega al canal registrado");
        let (cmd, snapshot) = decode_inventory(frame);
        assert_eq!(cmd, TOCLIENT_INVENTORY);
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].list, "main");
        assert_eq!(snapshot.entries[0].item, "default:wood");
        assert_eq!(snapshot.entries[0].count, 3);
        drop(guard);
    }
}
