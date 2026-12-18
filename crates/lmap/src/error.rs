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

    /// Los anchos del formato bulk no son válidos (0 o más de 2 bytes).
    ///
    /// upstream solo acepta `content_width` 1 o 2 y un ancho total de 2
    /// bytes para los dos params (`MapNode::deSerializeBulk`,
    /// `src/mapnode.cpp`); `param0` es `u16` y `param1`/`param2` son `u8`,
    /// así que anchos mayores de 2 bytes no tienen sentido.
    #[error(
        "invalid bulk widths: content_width={content_width}, params_width={params_width} (both must be 1 or 2)"
    )]
    InvalidBulkWidth {
        /// Ancho configurado para la sección de contenidos (bytes por nodo).
        content_width: u8,
        /// Ancho configurado para las secciones `param1`/`param2`
        /// (bytes por nodo).
        params_width: u8,
    },

    /// La longitud del buffer bulk no coincide con la esperada.
    ///
    /// La longitud esperada es `4096 * (content_width + 2 * params_width)`;
    /// cualquier otra longitud implica datos truncados o sobrantes.
    #[error("invalid bulk data length: expected {expected} bytes, got {got}")]
    InvalidBulkLength {
        /// Longitud esperada, en bytes.
        expected: usize,
        /// Longitud real del buffer recibido.
        got: usize,
    },

    /// Un valor no cabe en el ancho configurado para su sección del formato
    /// bulk (ver [`super::serialization`]).
    #[error("node {node}: {field} value {value} does not fit in {width} byte(s)")]
    BulkValueTooWide {
        /// Índice del nodo en el orden `(z * 16 + y) * 16 + x`.
        node: usize,
        /// Sección del formato bulk: `"content"`, `"param1"` o `"param2"`.
        field: &'static str,
        /// Ancho configurado para esa sección, en bytes.
        width: u8,
        /// Valor decodificado (o a serializar) que excede el ancho.
        value: u32,
    },

    /// Los bytes de metadatos de nodo no corresponden a un registro
    /// válido (ver el módulo [`crate::metadata`]).
    ///
    /// Causas: entrada de menos de 4 bytes (falta el contador de
    /// campos), un contador o una longitud (`klen`/`vlen`) que exceda
    /// los datos disponibles, UTF-8 inválido, claves duplicadas o bytes
    /// sobrantes después del último par.
    #[error("invalid node metadata: {0}")]
    InvalidMetadata(String),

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

    #[test]
    fn invalid_metadata_message() {
        assert_eq!(
            Error::InvalidMetadata("bad length".to_string()).to_string(),
            "invalid node metadata: bad length"
        );
    }

    #[test]
    fn bulk_error_messages() {
        assert_eq!(
            Error::InvalidBulkWidth {
                content_width: 0,
                params_width: 1
            }
            .to_string(),
            "invalid bulk widths: content_width=0, params_width=1 (both must be 1 or 2)"
        );
        assert_eq!(
            Error::InvalidBulkLength {
                expected: 16384,
                got: 100
            }
            .to_string(),
            "invalid bulk data length: expected 16384 bytes, got 100"
        );
        assert_eq!(
            Error::BulkValueTooWide {
                node: 5,
                field: "content",
                width: 1,
                value: 300
            }
            .to_string(),
            "node 5: content value 300 does not fit in 1 byte(s)"
        );
    }
}
