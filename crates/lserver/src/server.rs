//! Servidor dedicado: listener TCP, mapa del mundo y manejo de conexiones.
//!
//! La fase 2 añade al handshake de la fase 1 una compuerta de versión
//! (protocolo de red y versión de serialización, con rechazo real mediante
//! `TOCLIENT_ACCESS_DENIED`) y el streaming del área de spawn con
//! `TOCLIENT_BLOCKDATA` (ver [`crate::streaming`] y `NOTES.md`).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use lcore::{Error, Result};
use lmap::{ContentDefinitions, Map, MapBlock};
use lnet::{
    command_name, decode_frame, decode_message, encode_frame, ToClientAccessDenied, ToClientHello,
    ToServerInit, SERVER_ACCESSDENIED_WRONG_VERSION, TOCLIENT_ACCESS_DENIED, TOCLIENT_HELLO,
    TOSERVER_INIT,
};
use lworldgen::{TerrainGenerator, WorldGenSettings};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tracing::{debug, error, info, warn};

use crate::config::ServerConfig;
use crate::framing;
use crate::streaming;

/// Bloquea el mapa del mundo, recuperándose de un veneno.
///
/// El mundo es compartido entre conexiones; si otra tarea paniqueó con el
/// lock tomado (no debería ocurrir: el servidor nunca panica por datos de
/// cliente), se recupera el estado con [`PoisonError::into_inner`] y se
/// loguea, en vez de propagar el fallo.
pub(crate) fn lock_map(map: &Mutex<Map>) -> MutexGuard<'_, Map> {
    match map.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            warn!("lock del mapa envenenado; se recupera el estado compartido");
            poisoned.into_inner()
        }
    }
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
/// que es el trabajo costoso, ocurre fuera de él).
pub(crate) struct Inner {
    /// Configuración del servidor.
    pub(crate) config: ServerConfig,
    /// Mapa del mundo con lock estructural.
    pub(crate) map: Mutex<Map>,
    /// Generador determinista de terreno (construido con `config.seed`).
    pub(crate) gen: TerrainGenerator,
    /// Contenidos de mundo registrados (`lworldgen::register_contents`).
    pub(crate) contents: Arc<ContentDefinitions>,
    /// Señal de apagado gracioso.
    pub(crate) shutdown: Arc<Notify>,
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
        }
    }
}

/// Servidor dedicado del motor.
///
/// Posee el mundo ([`Map`], [`ContentDefinitions`] registrados por
/// `lworldgen` y el generador de terreno determinista), la
/// [`ServerConfig`] y el listener TCP, que se crea con [`Server::bind`].
/// [`Server::run`] acepta conexiones concurrentemente (una tarea tokio por
/// conexión con `tokio::spawn`) hasta que se señaliza el apagado con
/// [`Server::shutdown`] o [`Server::shutdown_handle`].
///
/// Por conexión (fase 2): compuerta de versión en `TOSERVER_INIT` (ver
/// [`ServerConfig`]), respuesta `TOCLIENT_HELLO` o rechazo
/// `TOCLIENT_ACCESS_DENIED`, y streaming del área de spawn con
/// `TOCLIENT_BLOCKDATA` cuando `config.gen_radius > 0`.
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

    /// Clon del [`Notify`] de apagado.
    ///
    /// Útil para señalizar el shutdown desde otro contexto, por ejemplo
    /// tras mover el `Server` dentro de una tarea con `tokio::spawn` (como
    /// hacen los tests). `Notify::notify_one` guarda un permiso, así que
    /// no hay carrera aunque [`Server::run`] aún no esté esperando.
    pub fn shutdown_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.inner.shutdown)
    }

    /// Señaliza el apagado gracioso: [`Server::run`] termina su bucle, deja
    /// de aceptar conexiones y devuelve `Ok`.
    pub fn shutdown(&self) {
        self.inner.shutdown.notify_one();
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
    /// Si aún no hay listener, bindea con `config.bind_addr`. Acepta
    /// conexiones concurrentemente con `tokio::spawn` (cada tarea recibe
    /// un clon del [`Arc<Inner>`] con el mundo compartido) hasta recibir
    /// la señal de shutdown ([`Server::shutdown`]). Los errores de
    /// aceptación se loguean y se reintenta; nunca hacen pánico.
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

/// Atiende una conexión de cliente hasta que el cliente desconecta, manda
/// un comando desconocido o envía un frame malformado.
///
/// Fase 2: en `TOSERVER_INIT` aplica la compuerta de versión (ver
/// [`ServerConfig`]); si acepta responde `TOCLIENT_HELLO` y —con
/// `gen_radius > 0—` envía el área de spawn; si rechaza manda
/// `TOCLIENT_ACCESS_DENIED` (`SERVER_ACCESSDENIED_WRONG_VERSION`) y cierra.
/// Devuelve `Ok(())` si la conexión terminó limpiamente (EOF del cliente) y
/// `Err` si hubo protocolo inválido o error de E/S; el llamador sólo
/// loguea el resultado.
async fn serve_client(stream: TcpStream, inner: Arc<Inner>) -> Result<()> {
    let (mut reader, mut writer) = stream.into_split();

    loop {
        let frame = framing::read_frame(&mut reader).await?;
        let (cmd, payload) =
            decode_frame(&frame).map_err(|err| Error::Protocol(err.to_string()))?;

        match cmd {
            TOSERVER_INIT => {
                // El payload debe ser un ToServerInit válido; si no, es un
                // error de decoding: se loguea y la conexión muere.
                let init: ToServerInit = decode_message(&payload).map_err(|err| {
                    Error::Protocol(format!("invalid TOSERVER_INIT payload: {err}"))
                })?;
                handle_init(&inner, &mut writer, &init).await?;
            }
            unknown => {
                // Sólo se conocen los comandos del handshake y el init;
                // cualquier otro id cierra la conexión limpiamente.
                warn!(
                    cmd = unknown,
                    name = command_name(unknown),
                    "id de comando desconocido"
                );
                return Err(Error::Protocol(format!(
                    "unknown command id {unknown} ({})",
                    command_name(unknown)
                )));
            }
        }
    }
}

/// Procesa un `TOSERVER_INIT`: compuerta de versión, `TOCLIENT_HELLO` o
/// `TOCLIENT_ACCESS_DENIED`, y streaming del área de spawn si procede.
///
/// En aceptación, el `TOCLIENT_HELLO` se envía **antes** de cualquier
/// generación (contrato de la fase 2) y después se envía el área de spawn
/// si `gen_radius > 0`. En rechazo, se manda el `ACCESS_DENIED` y se
/// devuelve un error de protocolo para cerrar la conexión.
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

            // Streaming del área de spawn (si está activado): orden
            // determinista de columnas y bloques (ver crate::streaming).
            if inner.config.gen_radius > 0 {
                streaming::stream_spawn_area(writer, inner).await?;
            }
            Ok(())
        }
    }
}

/// Construye el `TOCLIENT_HELLO` de respuesta a un `TOSERVER_INIT`
/// aceptado.
///
/// Subset del handshake (la negociación `INIT2` completa con auth se difiere
/// a la fase 3 según `NOTES.md`): el servidor despliega su versión de
/// serialización y la versión de protocolo negociada por la compuerta
/// ([`check_version`]), sin compresión y sin métodos de auth;
/// `legacy_player_name_casing` devuelve el nombre del cliente tal cual
/// hasta que exista el hash de auth legacy.
fn build_hello(config: &ServerConfig, client: &ToServerInit, proto_version: u16) -> ToClientHello {
    ToClientHello {
        serialization_ver: config.serialization_ver,
        compression_mode: 0,
        proto_version,
        auth_methods: 0,
        legacy_player_name_casing: client.player_name.clone(),
    }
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
    /// incluso cuando run() debe bindear el listener por su cuenta.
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
    /// señalizado, termina sin colgarse.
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
    /// protocolo negociada y ecoea el nombre del jugador (subset fase 2).
    #[test]
    fn hello_deploys_server_serialization_and_negotiated_proto() {
        let server = ServerConfig::default();
        let init = client_init(1, 7, 1);
        let hello = build_hello(&server, &init, 7);
        assert_eq!(hello.serialization_ver, server.serialization_ver);
        assert_eq!(hello.proto_version, 7);
        assert_eq!(hello.compression_mode, 0);
        assert_eq!(hello.auth_methods, 0);
        assert_eq!(hello.legacy_player_name_casing, init.player_name);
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
}
