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

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use lcore::{Error, Result, V3F, V3S};
use llight::SunlightMask;
use lmap::{ContentDefinitions, Map, MapBlock, NodeTimers};
use lnet::{
    command_name, decode_frame, decode_message, encode_frame, ToClientAccessDenied,
    ToClientAuthAccept, ToClientHello, ToServerInit, ToServerInit2, AUTH_MECHANISM_NONE,
    SERVER_ACCESSDENIED_WRONG_VERSION, TOCLIENT_ACCESS_DENIED, TOCLIENT_AUTH_ACCEPT,
    TOCLIENT_HELLO, TOSERVER_INIT, TOSERVER_INIT2,
};
use lworldgen::{TerrainGenerator, WorldGenSettings};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tracing::{debug, error, info, warn};

use crate::config::{ServerConfig, DEFAULT_RECOMMENDED_SEND_INTERVAL};
use crate::framing;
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
fn lock_shared<'a, T>(name: &str, lock: &'a Mutex<T>) -> MutexGuard<'a, T> {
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
}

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
        Self {
            config,
            map: Mutex::new(Map::new()),
            gen,
            contents: Arc::new(contents),
            shutdown: Arc::new(Notify::new()),
            shutting_down: AtomicBool::new(false),
            timers: Mutex::new(NodeTimers::new()),
            sunlight: Mutex::new(HashMap::new()),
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
/// Por conexión (fase 3): compuerta de versión en `TOSERVER_INIT` (ver
/// [`ServerConfig`]), respuesta `TOCLIENT_HELLO` (auth `NONE` solamente) o
/// rechazo `TOCLIENT_ACCESS_DENIED`, `TOCLIENT_AUTH_ACCEPT` inmediato,
/// espera del `TOSERVER_INIT2` del cliente y streaming paralelo del área de
/// spawn con `TOCLIENT_BLOCKDATA` cuando `config.gen_radius > 0`. Tras el
/// handshake el subset no define más comandos.
///
/// Ninguna entrada de un cliente puede provocar pánico: todo error se
/// loguea y la conexión muere sola.
pub struct Server {
    inner: Arc<Inner>,
    listener: Option<TcpListener>,
}

impl Server {
    /// Crea un servidor con la configuración dada.
    ///
    /// Registra los contenidos de mundo (`lworldgen::register_contents`) y
    /// construye el generador de terreno determinista a partir de
    /// `config.seed`. El listener no se bindea hasta [`Server::bind`] o
    /// [`Server::run`].
    pub fn new(config: ServerConfig) -> Self {
        Self {
            inner: Arc::new(Inner::new(config)),
            listener: None,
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
    /// Si aún no hay listener, bindea con `config.bind_addr`. Lanza el loop
    /// de tick de mundo ([`timers::world_tick_loop`], node timers) y acepta
    /// conexiones concurrentemente con `tokio::spawn` (cada tarea recibe un
    /// clon del [`Arc<Inner>`] con el mundo compartido) hasta recibir la
    /// señal de shutdown ([`Server::shutdown`]). Los errores de aceptación
    /// se loguean y se reintenta; nunca hacen pánico.
    ///
    /// Al terminar el bucle de aceptación detiene el loop de tick con el
    /// mismo [`Notify`] (marca [`Inner::shutting_down`] + `notify_waiters`;
    /// la marca es la red de seguridad si el loop aún no esperaba) y espera
    /// a que su tarea termine (≤ un periodo de tick).
    pub async fn run(&mut self) -> Result<()> {
        let listener = match self.listener.take() {
            Some(listener) => listener,
            None => TcpListener::bind(self.config().bind_addr).await?,
        };
        let addr = listener.local_addr()?;
        info!(
            %addr,
            gen_radius = self.config().gen_radius,
            "lserver escuchando conexiones"
        );

        // Loop de tick de mundo (fase 3): se detiene con el mismo shutdown.
        let tick_task = tokio::spawn(timers::world_tick_loop(Arc::clone(&self.inner)));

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

/// Atiende una conexión de cliente a través del handshake de la fase 3.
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
///    `gen_radius > 0`.
/// 4. **Cierre**: el subset no define más comandos; el siguiente frame
///    (conocido o no) cierra la conexión.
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

    // Etapa 3: streaming del área de spawn (si está activado): generación
    // paralela + luz solar + TOCLIENT_BLOCKDATA en orden canónico.
    if inner.config.gen_radius > 0 {
        streaming::stream_spawn_area(&mut writer, &inner).await?;
    }

    // Etapa 4: el subset fase 3 no define más comandos tras el handshake.
    // El siguiente frame (EOF propagado por read_frame) cierra la conexión;
    // nunca pánico.
    let frame = framing::read_frame(&mut reader).await?;
    let (cmd, _) =
        decode_frame(&frame).map_err(|err| Error::Protocol(format!("malformed frame: {err}")))?;
    warn!(
        cmd,
        name = command_name(cmd),
        "comando tras el handshake (fuera del subset fase 3)"
    );
    Err(Error::Protocol(format!(
        "command {cmd} ({}) after handshake is outside the phase-3 subset",
        command_name(cmd)
    )))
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
}
