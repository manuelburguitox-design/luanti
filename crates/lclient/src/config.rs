//! Configuración del cliente headless: [`ClientConfig`] y las constantes del
//! protocolo que el cliente anuncia en `TOSERVER_INIT` y valida contra el
//! `TOCLIENT_HELLO` del servidor durante el handshake.

use std::net::SocketAddr;
use std::time::Duration;

/// Puerto por defecto del servidor Luanti: 30000.
///
/// Luanti histórico usa `30000` para su servidor dedicado (ver
/// `doc/protocol.txt` upstream). La constante se replica aquí —en vez de
/// importarla de `lserver`— porque `lclient` NO depende de `lserver`
/// (`AGENTS.md` §1: ownership por crate); la unificación en `lnet` es objetivo
/// de la fase 5.
pub const DEFAULT_PORT: u16 = 30000;

/// Nombre de jugador por defecto que anuncia el `TOSERVER_INIT`.
pub const DEFAULT_PLAYER_NAME: &str = "rust_client";

/// Timeout de lectura por defecto de [`ClientConfig::read_timeout`]: 5 s.
///
/// Suficiente para un servidor local y corto bastante para que un bucle de
/// recepción detecte una conexión muerta sin colgarse. Los tests usan
/// timeouts mucho menores vía [`ClientConfig::with_read_timeout`].
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Versión del formato de serialización que el cliente soporta (la anuncia en
/// `TOSERVER_INIT.serialization_ver`; C++: `SER_FMT_VER_HIGHEST_READ`).
///
/// El subset de la migración habla el formato bulk `serialize_bulk(2, 1)` de
/// `lmap` (el de `TOCLIENT_BLOCKDATA`, 16 KiB/bloque), que corresponde a la
/// versión 1. Un `TOCLIENT_HELLO` con `serialization_ver` mayor se rechaza:
/// el cliente no sabría decodificarlo (verificado contra la compuerta de
/// versión de `lserver`, que aplica la regla simétrica).
pub const SERIALIZATION_VERSION: u8 = 1;

/// Versión mínima de protocolo de red que anuncia el cliente (inclusive).
///
/// El contrato de la fase 4 fija el rango anunciado `1..=7`: cubre el rango
/// por defecto de `lserver` (`1..=8`), de modo que la negociación
/// `proto_version = min(client.max, server.max)` despliega `7`.
pub const PROTOCOL_VERSION_MIN: u16 = 1;

/// Versión máxima de protocolo de red que anuncia el cliente (inclusive).
///
/// Ver [`PROTOCOL_VERSION_MIN`]: rango `1..=7` del contrato de la fase 4.
pub const PROTOCOL_VERSION_MAX: u16 = 7;

/// Invariante del rango anunciado, verificada en tiempo de compilación
/// (mismo idiom que `lworldgen::settings`).
const _: () = assert!(PROTOCOL_VERSION_MIN <= PROTOCOL_VERSION_MAX);

/// Configuración del cliente headless.
///
/// Por defecto conecta a `127.0.0.1:30000` (puerto de Luanti) como jugador
/// `"rust_client"`, con un timeout de lectura de 5 s. Los constructores
/// `with_*` son encadenables.
///
/// El handshake que usa esta configuración está documentado en
/// [`Client::connect`](crate::Client::connect).
///
/// [`Client::connect`]: crate::Client::connect
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    /// Dirección IP y puerto del servidor al que conectar (TCP).
    pub server_addr: SocketAddr,
    /// Nombre de jugador que anuncia el `TOSERVER_INIT` (C++: `playerName`).
    pub player_name: String,
    /// Timeout de cada lectura de frame del servidor
    /// ([`Client::read_message`](crate::Client::read_message)). El cliente
    /// nunca bloquea para siempre: al expirar, la lectura devuelve
    /// [`Error::Timeout`](crate::Error::Timeout) y la conexión se cierra.
    ///
    /// [`Client::read_message`]: crate::Client::read_message
    pub read_timeout: Duration,
}

impl Default for ClientConfig {
    /// Configuración por defecto: `127.0.0.1:30000`, jugador
    /// `"rust_client"`, timeout de lectura 5 s.
    fn default() -> Self {
        Self {
            server_addr: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            player_name: DEFAULT_PLAYER_NAME.to_owned(),
            read_timeout: DEFAULT_READ_TIMEOUT,
        }
    }
}

impl ClientConfig {
    /// Crea una configuración que conecta a `server_addr`, dejando el resto
    /// de los campos con sus valores por defecto.
    pub fn new(server_addr: SocketAddr) -> Self {
        Self {
            server_addr,
            ..Self::default()
        }
    }

    /// Configuración en `127.0.0.1` con el puerto indicado.
    ///
    /// Útil para tests: con `port = 0` el sistema operativo asigna un puerto
    /// efímero (el mock de los tests de integración bindea en `127.0.0.1:0` y
    /// lee la dirección real del `TcpListener`).
    pub fn with_port(port: u16) -> Self {
        Self::new(SocketAddr::from(([127, 0, 0, 1], port)))
    }

    /// Fija el nombre de jugador y devuelve la configuración para encadenar.
    pub fn with_player_name(mut self, player_name: impl Into<String>) -> Self {
        self.player_name = player_name.into();
        self
    }

    /// Fija el timeout de lectura de frames y devuelve la configuración para
    /// encadenar.
    pub fn with_read_timeout(mut self, read_timeout: Duration) -> Self {
        self.read_timeout = read_timeout;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_luanti_port_and_rust_client() {
        let config = ClientConfig::default();
        assert_eq!(config.server_addr.port(), DEFAULT_PORT);
        assert_eq!(config.server_addr.ip().to_string(), "127.0.0.1");
        assert_eq!(config.player_name, DEFAULT_PLAYER_NAME);
        assert_eq!(config.read_timeout, DEFAULT_READ_TIMEOUT);
    }

    #[test]
    fn with_port_zero_is_ephemeral() {
        let config = ClientConfig::with_port(0);
        assert_eq!(config.server_addr.port(), 0);
        assert!(config.server_addr.ip().is_loopback());
        // El resto conserva los defaults.
        assert_eq!(config.player_name, DEFAULT_PLAYER_NAME);
    }

    #[test]
    fn builders_are_chainable() {
        let config = ClientConfig::with_port(1234)
            .with_player_name("alice")
            .with_read_timeout(Duration::from_millis(250));
        assert_eq!(config.server_addr.port(), 1234);
        assert_eq!(config.player_name, "alice");
        assert_eq!(config.read_timeout, Duration::from_millis(250));
    }

    #[test]
    fn protocol_constants_match_phase4_contract() {
        // Contrato de la fase 4: INIT con serialización 1 y proto 1..=7;
        // el rango por defecto de lserver (1..=8) debe quedar cubierto.
        assert_eq!(SERIALIZATION_VERSION, 1);
        assert_eq!(PROTOCOL_VERSION_MIN, 1);
        assert_eq!(PROTOCOL_VERSION_MAX, 7);
        // El invariante min <= max vive en el `const assert!` del módulo.
    }
}
