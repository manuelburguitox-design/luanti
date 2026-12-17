//! Configuración del servidor dedicado.

use std::net::SocketAddr;

/// Puerto por defecto del servidor Luanti.
///
/// Luanti histórico usa `30000` para su servidor dedicado (ver
/// `doc/protocol.txt` upstream, que se conecta a `port = 30000`).
pub const DEFAULT_PORT: u16 = 30000;

/// Configuración del servidor dedicado.
///
/// Por defecto escucha en `127.0.0.1:30000` (puerto de Luanti, sólo local).
/// Usa [`ServerConfig::with_port`] para elegir puerto (p. ej. `0` para uno
/// efímero en tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerConfig {
    /// Dirección IP y puerto a los que se bindea el listener TCP.
    pub bind_addr: SocketAddr,
}

impl Default for ServerConfig {
    /// Configuración por defecto: `127.0.0.1:30000`.
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
        }
    }
}

impl ServerConfig {
    /// Crea una configuración que bindea en `bind_addr`.
    pub fn new(bind_addr: SocketAddr) -> Self {
        Self { bind_addr }
    }

    /// Configuración en `127.0.0.1` con el puerto indicado.
    ///
    /// Útil para tests: con `port = 0` el sistema operativo asigna un puerto
    /// efímero y [`crate::Server::bind`] devuelve la dirección real.
    pub fn with_port(port: u16) -> Self {
        Self::new(SocketAddr::from(([127, 0, 0, 1], port)))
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
    fn with_port_keeps_localhost() {
        let config = ServerConfig::with_port(1234);
        assert_eq!(config.bind_addr.port(), 1234);
        assert!(config.bind_addr.ip().is_loopback());
    }

    #[test]
    fn with_port_zero_is_ephemeral() {
        assert_eq!(ServerConfig::with_port(0).bind_addr.port(), 0);
    }
}
