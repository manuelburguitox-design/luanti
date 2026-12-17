//! Errores del crate `lmap`.
//!
//! [`lcore::Error`] no tiene una variante para "id de contenido duplicado",
//! por lo que `lmap` define su propio enum con `thiserror` que replica las
//! variantes relevantes de [`lcore::Error`] (mismos nombres y mensajes) y
//! añade [`Error::DuplicateContent`]. Además puede propagar cualquier
//! [`lcore::Error`] mediante la conversión [`Error::Core`].
//!
//! Ninguna operación de `lmap` entra en pánico: los fallos (coordenadas
//! fuera de rango, contenidos desconocidos, bloques ausentes) se devuelven
//! como este tipo.

use lcore::NodeId;

/// Error genérico del crate `lmap`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Coordenada o parámetro fuera del rango permitido.
    #[error("out of range: {0}")]
    OutOfRange(String),

    /// Id de contenido sin definición registrada.
    #[error("unknown content: {0}")]
    UnknownContent(String),

    /// Se intentó registrar un id de contenido que ya existía.
    #[error("duplicate content id: {0}")]
    DuplicateContent(NodeId),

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

    /// Error de los fundamentos del motor propagado desde `lcore`.
    #[error(transparent)]
    Core(#[from] lcore::Error),
}

/// Alias de resultado de `lmap`.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_match_lcore_style() {
        assert_eq!(
            Error::UnknownContent("5".to_string()).to_string(),
            "unknown content: 5"
        );
        assert_eq!(
            Error::OutOfRange("bad coordinate".to_string()).to_string(),
            "out of range: bad coordinate"
        );
        assert_eq!(
            Error::BlockNotFound { x: 1, y: 2, z: 3 }.to_string(),
            "block not found at (1,2,3)"
        );
        assert_eq!(
            Error::DuplicateContent(NodeId(4)).to_string(),
            "duplicate content id: 4"
        );
    }

    #[test]
    fn lcore_error_converts() {
        let core = lcore::Error::OutOfRange("x".to_string());
        let mapped: Error = core.into();
        assert!(matches!(mapped, Error::Core(_)));
        assert_eq!(mapped.to_string(), "out of range: x");
    }
}
