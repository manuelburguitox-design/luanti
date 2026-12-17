//! Errores del crate `lclient`.
//!
//! [`lcore::Error`] no cubre los fallos propios del cliente (timeout de
//! lectura de un frame, rechazo del servidor), así que `lclient` define su
//! propio enum con `thiserror` —mismo estilo que [`lmap::Error`]—: replica
//! las variantes relevantes de [`lcore::Error`] (mismos nombres y mensajes) y
//! añade [`Error::Timeout`] y [`Error::AccessDenied`]. Además puede propagar
//! cualquier [`lcore::Error`] ([`Error::Core`]) y cualquier [`lmap::Error`]
//! ([`Error::Map`]).
//!
//! Ninguna operación de `lclient` entra en pánico: los fallos (E/S de red,
//! frames malformados, payloads inválidos, timeouts y rechazos del servidor)
//! se devuelven como este tipo y se loguean con `tracing` (`AGENTS.md` §3).

use std::time::Duration;

/// Error del cliente headless.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// La lectura de un frame excedió el timeout configurado.
    ///
    /// El cliente **nunca bloquea para siempre**: toda lectura tiene un
    /// timeout ([`ClientConfig::read_timeout`](crate::ClientConfig::read_timeout)
    /// o el explícito de [`Client::read_message_with`](crate::Client::read_message_with)).
    /// Un timeout deja la conexión cerrada: un frame a medias desincroniza el
    /// stream TCP (ver [`Client::read_message_with`](crate::Client::read_message_with)).
    #[error("timed out waiting for a server message after {0:?}")]
    Timeout(Duration),

    /// Error de E/S de la conexión TCP (connect, lectura o escritura).
    ///
    /// Un `UnexpectedEof` en lectura significa que el servidor cerró la
    /// conexión; en escritura, que ya no es utilizable.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// Frame malformado, payload inválido para el comando o estado inesperado
    /// del cliente (p. ej. operar sin conexión, o un `TOCLIENT_HELLO` que no
    /// supera la validación de versiones del handshake).
    #[error("protocol error: {0}")]
    Protocol(String),

    /// El servidor rechazó la conexión con `TOCLIENT_ACCESS_DENIED`
    /// (id `0x0A`; p. ej. compuerta de versión con
    /// `SERVER_ACCESSDENIED_WRONG_VERSION`).
    ///
    /// Se reporta limpiamente durante el handshake
    /// ([`Client::connect`](crate::Client::connect)): el cliente no panica ni
    /// reintenta, solo propaga el código y la razón del servidor.
    #[error("the server denied access (code {code}): {reason}")]
    AccessDenied {
        /// Código de rechazo (constantes `SERVER_ACCESSDENIED_*` de `lnet`).
        code: u8,
        /// Razón legible por humanos enviada por el servidor.
        reason: String,
    },

    /// Error de los fundamentos del motor propagado desde `lcore`
    /// (p. ej. el fallo de bincode de [`lnet::encode_frame`] o el de un
    /// frame truncado de [`crate::framing`]).
    #[error(transparent)]
    Core(#[from] lcore::Error),

    /// Error del mapa local propagado desde `lmap` (p. ej. datos bulk con
    /// longitud inválida al aplicar un `TOCLIENT_BLOCKDATA`).
    #[error(transparent)]
    Map(#[from] lmap::Error),
}

/// Alias de resultado de `lclient`.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_message() {
        let err = Error::Timeout(Duration::from_millis(250));
        assert_eq!(
            err.to_string(),
            "timed out waiting for a server message after 250ms"
        );
    }

    #[test]
    fn access_denied_message() {
        let err = Error::AccessDenied {
            code: 3,
            reason: "no protocol overlap".to_string(),
        };
        assert_eq!(
            err.to_string(),
            "the server denied access (code 3): no protocol overlap"
        );
    }

    #[test]
    fn io_error_converts() {
        let io = std::io::Error::other("connection refused");
        let err: Error = io.into();
        assert!(matches!(err, Error::Io(_)));
        assert_eq!(err.to_string(), "io error: connection refused");
    }

    #[test]
    fn core_and_map_errors_convert() {
        let core = lcore::Error::Protocol("truncated frame".to_string());
        let err: Error = core.into();
        assert!(matches!(err, Error::Core(_)));
        assert_eq!(err.to_string(), "protocol error: truncated frame");

        let map = lmap::Error::InvalidBulkLength {
            expected: 16384,
            got: 10,
        };
        let err: Error = map.into();
        assert!(matches!(err, Error::Map(_)));
    }
}
