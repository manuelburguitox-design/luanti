//! Errores del crate `lpersist`.
//!
//! Todos los fallos de la API de persistencia se reportan como [`Error`]
//! (con `thiserror`, `AGENTS.md` §3.7): E/S, archivo de bloque corrupto,
//! bloque ausente, fallo de decodificación del bulk de `lmap` y nombre de
//! archivo no parseable. Ninguna operación de `lpersist` entra en pánico.

use lcore::V3S;

/// Error genérico del crate `lpersist`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Fallo de E/S (leer, escribir, sincronizar, renombrar o crear
    /// directorios).
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// Archivo de bloque corrupto: magic o tamaño total incorrectos.
    #[error("corrupt block file: {0}")]
    Corrupt(String),

    /// El archivo del bloque en esa posición de bloque no existe.
    ///
    /// [`V3S`] formatea como `(x,y,z)`; el mensaje resultante es p. ej.
    /// `block not found at (1,-2,3)`.
    #[error("block not found at {0}")]
    NotFound(V3S),

    /// Fallo al decodificar el payload bulk de un bloque ([`lmap`]:
    /// longitudes o anchos del formato bulk).
    #[error(transparent)]
    Lmap(#[from] lmap::Error),

    /// Nombre de archivo de bloque que no parsea como
    /// `<x>_<y>_<z>.bin` con componentes `i16` (ver
    /// [`crate::storage::parse_block_name`]).
    #[error("invalid block file name: {0}")]
    BadName(String),
}

/// Alias de resultado de `lpersist`.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_messages() {
        assert_eq!(
            Error::Corrupt("bad magic".to_string()).to_string(),
            "corrupt block file: bad magic"
        );
        assert_eq!(
            Error::NotFound(V3S::new(1, -2, 3)).to_string(),
            "block not found at (1,-2,3)"
        );
        assert_eq!(
            Error::BadName("basura.bin".to_string()).to_string(),
            "invalid block file name: basura.bin"
        );
    }

    #[test]
    fn io_and_lmap_errors_convert() {
        let io: Error = std::io::Error::new(std::io::ErrorKind::NotFound, "x").into();
        assert!(matches!(io, Error::Io(_)));
        let from_lmap: Error = lmap::Error::BlockNotFound { x: 0, y: 0, z: 0 }.into();
        assert!(matches!(from_lmap, Error::Lmap(_)));
        assert_eq!(from_lmap.to_string(), "block not found at (0,0,0)");
    }
}
