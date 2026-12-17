//! Configuración del servidor dedicado.
//!
//! [`ServerConfig`] reúne los parámetros ajustables del servidor: la
//! dirección de bind de red, el rango de protocolo de red y la versión del
//! formato de serialización que el servidor soporta (compuerta de versión
//! del handshake `TOSERVER_INIT`, fase 2), la semilla del mundo, el radio
//! de streaming del área de spawn y el directorio de mods (fase 4).

use std::net::SocketAddr;
use std::path::PathBuf;

/// Puerto por defecto del servidor Luanti.
///
/// Luanti histórico usa `30000` para su servidor dedicado (ver
/// `doc/protocol.txt` upstream, que se conecta a `port = 30000`).
pub const DEFAULT_PORT: u16 = 30000;

/// Versión mínima de protocolo de red soportada por defecto (inclusive).
///
/// El cliente de los tests de fase 1 anuncia `min_proto_version = 1`, así
/// que el rango por defecto debe cubrirlo.
pub const DEFAULT_PROTO_MIN: u16 = 1;

/// Versión máxima de protocolo de red soportada por defecto (inclusive).
///
/// El rango por defecto `1..=8` debe aceptar al cliente de los tests de
/// fase 1, que anuncia `max_proto_version = 7`.
pub const DEFAULT_PROTO_MAX: u16 = 8;

/// Versión del formato de serialización que el servidor despliega por
/// defecto (la anuncia en `TOCLIENT_HELLO.serialization_ver`).
pub const DEFAULT_SERIALIZATION_VER: u8 = 1;

/// Radio de streaming del área de spawn por defecto, en bloques.
///
/// Con radio `r` el servidor envía los bloques de las columnas
/// `(bx, bz)` con `|bx|, |bz| <= r` tras el handshake. `0` desactiva el
/// streaming.
pub const DEFAULT_GEN_RADIUS: u16 = 2;

/// Semilla del mundo por defecto para la generación de terreno
/// (`lworldgen`).
pub const DEFAULT_SEED: u64 = 0;

/// Directorio de mods por defecto (fase 4), relativo al CWD del proceso.
///
/// Si el directorio no existe, el servidor loguea y arranca SIN mods: un
/// directorio de mods ausente o ilegible NUNCA hace fallar el arranque
/// (ver [`ServerConfig::mods_dir`]).
pub const DEFAULT_MODS_DIR: &str = "mods";

/// Intervalo de envío recomendado que anuncia `TOCLIENT_AUTH_ACCEPT`
/// (fase 3).
///
/// Upstream escribe el ajuste `dedicated_server_step` (el writer es
/// `Server::acceptAuth` en `src/server.cpp`, master:
/// `g_settings->getFloat("dedicated_server_step")`). Este subset fija `0.1`
/// segundos — el mismo periodo que el loop de tick del mundo
/// ([`DEFAULT_WORLD_TICK_INTERVAL`], 10 Hz)— y lo documenta como constante
/// fija (no hay archivo de ajustes en la migración).
pub const DEFAULT_RECOMMENDED_SEND_INTERVAL: f32 = 0.1;

/// Periodo del loop de tick de mundo (node timers, fase 3): 100 ms = 10 Hz.
///
/// El loop (ver [`crate::timers::world_tick_loop`], lanzado por
/// [`crate::Server::run`]) avanza el reloj de [`lmap::NodeTimers`] por el
/// delta real transcurrido en cada tick de `tokio::time::interval` con este
/// periodo. Coincide con [`DEFAULT_RECOMMENDED_SEND_INTERVAL`], igual que
/// upstream usa `dedicated_server_step` para el intervalo recomendado de
/// envío.
pub const DEFAULT_WORLD_TICK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// Configuración del servidor dedicado.
///
/// Por defecto escucha en `127.0.0.1:30000` (puerto de Luanti, sólo local)
/// con protocolo de red `1..=8`, versión de serialización 1, streaming del
/// área de spawn activado (radio 2 bloques) y semilla 0. Usa
/// [`ServerConfig::with_port`] para elegir puerto (p. ej. `0` para uno
/// efímero en tests) y los constructores `with_*` para ajustar el resto;
/// todos son encadenables.
///
/// # Compuerta de versión + handshake INIT2/auth (fases 2 y 3)
///
/// Al recibir `TOSERVER_INIT` el servidor aplica, en orden:
///
/// 1. Si `client.serialization_ver > serialization_ver`, rechaza con
///    `TOCLIENT_ACCESS_DENIED` código `SERVER_ACCESSDENIED_WRONG_VERSION`
///    y cierra la conexión (el servidor no puede leer un formato de
///    serialización más nuevo que el que despliega).
/// 2. Si la intersección de rangos
///    `[max(client.min_proto_version, proto_min),
///    min(client.max_proto_version, proto_max)]`
///    está vacía (límite inferior > límite superior), el mismo rechazo.
///    Un rango de cliente invertido (`min > max`) cae aquí sin pánico.
/// 3. Si no, responde `TOCLIENT_HELLO` con
///    `proto_version = min(client.max_proto_version, proto_max)` (la cima
///    de la intersección) y `auth_methods = AUTH_MECHANISM_NONE`
///    solamente (subset fase 3: SRP y legacy password se difieren según
///    `NOTES.md`), seguido de `TOCLIENT_AUTH_ACCEPT` (aceptación de auth
///    inmediata; ver [`crate::Server`] y `build_auth_accept`).
/// 4. Espera el `TOSERVER_INIT2` del cliente (ACK de `TOCLIENT_AUTH_ACCEPT`
///    según upstream) y, solo tras recibirlo, streamea el área de spawn con
///    `TOCLIENT_BLOCKDATA` si [`ServerConfig::gen_radius`] > 0 (generación
///    paralela con rayon; ver [`crate::streaming`]).
///
/// Tras el handshake, el subset fase 4 acepta [`lnet::TOSERVER_EDIT_NODE`]
/// (edición de nodos: el servidor aplica el cambio al `Map` y difunde
/// `TOCLIENT_ADDNODE` a todos los clientes; ver [`crate::server`]).
/// Cualquier otro frame posterior cierra la conexión (logueada, nunca
/// pánico).
///
/// Nota: ya no deriva `Copy` porque [`ServerConfig::mods_dir`] es un
/// [`PathBuf`]; la config se mueve o se comparte por referencia.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Dirección IP y puerto a los que se bindea el listener TCP.
    pub bind_addr: SocketAddr,
    /// Versión mínima de protocolo de red soportada (inclusive).
    pub proto_min: u16,
    /// Versión máxima de protocolo de red soportada (inclusive).
    pub proto_max: u16,
    /// Versión del formato de serialización que el servidor despliega
    /// (u8). Un cliente que anuncie una versión mayor es rechazado con
    /// `SERVER_ACCESSDENIED_WRONG_VERSION`.
    pub serialization_ver: u8,
    /// Radio de streaming del área de spawn, en bloques: tras el handshake
    /// se envían los bloques de las columnas `(bx, bz)` con
    /// `|bx|, |bz| <= gen_radius`. `0` desactiva el streaming.
    ///
    /// Nota: el radio efectivo se limita a `i16::MAX` (las coordenadas de
    /// bloque son `i16` en [`lcore::V3S`]); los radios grandes consumen
    /// mucha memoria y tiempo de generación.
    pub gen_radius: u16,
    /// Semilla del mundo para la generación de terreno (`lworldgen`).
    pub seed: u64,
    /// Directorio de mods que carga el servidor al arrancar (fase 4).
    ///
    /// [`crate::Server::run`] lanza el hilo dedicado de mods (módulo
    /// interno `crate::mods`), que carga los subdirectorios con `mod.toml`
    /// desde aquí vía [`lmods::ModRegistry::load_all`]. Si el directorio no
    /// existe (o no se puede leer), se loguea y el servidor sigue SIN
    /// mods: el arranque nunca falla por esto. Por defecto
    /// [`DEFAULT_MODS_DIR`] (`"mods"`, relativo al CWD).
    pub mods_dir: PathBuf,
}

impl Default for ServerConfig {
    /// Configuración por defecto: `127.0.0.1:30000`, protocolo `1..=8`,
    /// serialización 1, radio de streaming 2, semilla 0 y directorio de
    /// mods [`DEFAULT_MODS_DIR`].
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            proto_min: DEFAULT_PROTO_MIN,
            proto_max: DEFAULT_PROTO_MAX,
            serialization_ver: DEFAULT_SERIALIZATION_VER,
            gen_radius: DEFAULT_GEN_RADIUS,
            seed: DEFAULT_SEED,
            mods_dir: PathBuf::from(DEFAULT_MODS_DIR),
        }
    }
}

impl ServerConfig {
    /// Crea una configuración que bindea en `bind_addr`, dejando el resto
    /// de los campos con sus valores por defecto (protocolo `1..=8`,
    /// serialización 1, streaming radio 2, semilla 0).
    pub fn new(bind_addr: SocketAddr) -> Self {
        Self {
            bind_addr,
            ..Self::default()
        }
    }

    /// Configuración en `127.0.0.1` con el puerto indicado.
    ///
    /// Útil para tests: con `port = 0` el sistema operativo asigna un
    /// puerto efímero y [`crate::Server::bind`] devuelve la dirección
    /// real.
    pub fn with_port(port: u16) -> Self {
        Self::new(SocketAddr::from(([127, 0, 0, 1], port)))
    }

    /// Fija el rango de protocolo de red soportado `[min, max]`
    /// (ambos inclusive) y devuelve la configuración para encadenar.
    pub fn with_proto_range(mut self, min: u16, max: u16) -> Self {
        self.proto_min = min;
        self.proto_max = max;
        self
    }

    /// Fija la versión del formato de serialización que el servidor
    /// despliega y devuelve la configuración para encadenar.
    pub fn with_serialization_ver(mut self, version: u8) -> Self {
        self.serialization_ver = version;
        self
    }

    /// Fija el radio de streaming del área de spawn, en bloques; `0`
    /// desactiva el streaming. Devuelve la configuración para encadenar.
    pub fn with_gen_radius(mut self, radius: u16) -> Self {
        self.gen_radius = radius;
        self
    }

    /// Fija la semilla del mundo y devuelve la configuración para
    /// encadenar.
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Fija el directorio de mods (fase 4) y devuelve la configuración
    /// para encadenar.
    ///
    /// Si el directorio no existe, el servidor loguea y arranca sin mods
    /// (el arranque nunca falla por esto); ver [`ServerConfig::mods_dir`].
    pub fn with_mods_dir(mut self, mods_dir: impl Into<PathBuf>) -> Self {
        self.mods_dir = mods_dir.into();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_luanti_port() {
        let config = ServerConfig::default();
        assert_eq!(config.bind_addr.port(), DEFAULT_PORT);
        assert_eq!(config.bind_addr.ip().to_string(), "127.0.0.1");
    }

    #[test]
    fn default_protocol_range_accepts_phase1_client() {
        // El cliente de los tests de fase 1 anuncia min=1, max=7: el rango
        // por defecto debe cubrirlo (contrato de la fase 2).
        let config = ServerConfig::default();
        assert_eq!(config.proto_min, DEFAULT_PROTO_MIN);
        assert_eq!(config.proto_max, DEFAULT_PROTO_MAX);
        assert!(config.proto_min <= 1 && config.proto_max >= 7);
        assert_eq!(config.serialization_ver, DEFAULT_SERIALIZATION_VER);
        assert_eq!(config.gen_radius, DEFAULT_GEN_RADIUS);
        assert_eq!(config.seed, DEFAULT_SEED);
    }

    #[test]
    fn with_port_keeps_localhost() {
        let config = ServerConfig::with_port(1234);
        assert_eq!(config.bind_addr.port(), 1234);
        assert!(config.bind_addr.ip().is_loopback());
    }

    #[test]
    fn with_port_zero_is_ephemeral() {
        assert_eq!(ServerConfig::with_port(0).bind_addr.port(), 0);
    }

    #[test]
    fn new_applies_defaults() {
        let addr = ServerConfig::with_port(0).bind_addr;
        let config = ServerConfig::new(addr);
        let defaults = ServerConfig::default();
        assert_eq!(config.proto_min, defaults.proto_min);
        assert_eq!(config.proto_max, defaults.proto_max);
        assert_eq!(config.serialization_ver, defaults.serialization_ver);
        assert_eq!(config.gen_radius, defaults.gen_radius);
        assert_eq!(config.seed, defaults.seed);
    }

    #[test]
    fn builders_are_chainable() {
        let config = ServerConfig::with_port(0)
            .with_proto_range(3, 9)
            .with_serialization_ver(2)
            .with_gen_radius(4)
            .with_seed(42);
        assert_eq!(config.proto_min, 3);
        assert_eq!(config.proto_max, 9);
        assert_eq!(config.serialization_ver, 2);
        assert_eq!(config.gen_radius, 4);
        assert_eq!(config.seed, 42);
        assert_eq!(config.bind_addr.port(), 0);
    }

    #[test]
    fn with_gen_radius_zero_disables_streaming() {
        assert_eq!(ServerConfig::default().with_gen_radius(0).gen_radius, 0);
    }

    #[test]
    fn default_mods_dir_is_relative_mods() {
        assert_eq!(ServerConfig::default().mods_dir, PathBuf::from("mods"));
        assert_eq!(DEFAULT_MODS_DIR, "mods");
    }

    #[test]
    fn with_mods_dir_is_chainable() {
        let config = ServerConfig::with_port(0)
            .with_mods_dir("/tmp/mis-mods")
            .with_seed(7);
        assert_eq!(config.mods_dir, PathBuf::from("/tmp/mis-mods"));
        assert_eq!(config.seed, 7);
        // Acepta cualquier `Into<PathBuf>` (String, &str, PathBuf).
        let config = ServerConfig::default().with_mods_dir(PathBuf::from("a/b"));
        assert_eq!(config.mods_dir, PathBuf::from("a/b"));
    }
}
