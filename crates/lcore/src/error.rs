//! Tipos de error compartidos por los crates del motor.

/// Alias de resultado con [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Error genérico del motor.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Coordenada o parámetro fuera de rango permitido.
    #[error("out of range: {0}")]
    OutOfRange(String),

    /// Id de contenido sin definición registrada.
    #[error("unknown content: {0}")]
    UnknownContent(String),

    /// El MapBlock solicitado no existe en el mapa.
    #[error("block not found at ({x},{y},{z})")]
    BlockNotFound {
        /// Coordenada X del bloque.
        x: i16,
        /// Coordenada Y del bloque.
        y: i16,
        /// Coordenada Z del bloque.
        z: i16,
    },

    /// Error de E/S (red, archivos).
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// Mensaje de red malformado o inválido.
    #[error("protocol error: {0}")]
    Protocol(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_displays() {
        let e = Error::BlockNotFound { x: 1, y: 2, z: 3 };
        assert_eq!(e.to_string(), "block not found at (1,2,3)");
        let e = Error::OutOfRange("param2 > 255".into());
        assert_eq!(e.to_string(), "out of range: param2 > 255");
    }

    #[test]
    fn io_error_converts() {
        let io = std::io::Error::other("boom");
        let e: Error = io.into();
        assert!(matches!(e, Error::Io(_)));
    }
}
