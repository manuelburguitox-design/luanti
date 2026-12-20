/// Errores del crate `lshader`.
///
/// Todos los errores son recuperables: el crate nunca hace pánico. Ante un
/// error de resolución se devuelve un shader *passthrough* seguro junto con
/// el error, que el host (`lrender`/`landroid`) puede registrar y seguir
/// renderizando sin el efecto solicitado.
use thiserror::Error;

/// Resultado con [`ShaderError`].
pub type Result<T> = std::result::Result<T, ShaderError>;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ShaderError {
    /// Un efecto curado tiene un campo fuera del rango permitido.
    #[error("curated effect '{0}' out of range: {1}")]
    CuratedOutOfRange(String, String),

    /// Un efecto curado es inválido (NaN, infinito, combinación incoherente).
    #[error("curated effect '{0}' invalid: {1}")]
    CuratedInvalid(String, String),

    /// Error de análisis del DSL en una línea/columna dada.
    #[error("DSL parse error at line {line}, col {col}: {message}")]
    DslParse {
        /// Número de línea (1-based).
        line: usize,
        /// Número de columna (1-based).
        col: usize,
        /// Mensaje descriptivo.
        message: String,
    },

    /// Error de tipos del DSL (semántica).
    #[error("DSL type error: {0}")]
    DslType(String),

    /// Límite del DSL superado (bytes, tokens, nodos, profundidad o uniforms).
    #[error("DSL limit exceeded: {0}")]
    DslLimit(String),

    /// WGSL crudo rechazado: falta el consentimiento explícito del usuario
    /// (capacidad `raw_shaders` + `raw_consent`).
    #[error("raw WGSL rejected: explicit user consent (raw_shaders capability) is required")]
    RawConsentRequired,

    /// WGSL crudo rechazado: origen vacío.
    #[error("raw WGSL rejected: source is empty")]
    RawEmpty,

    /// WGSL crudo rechazado: contiene un byte NUL.
    #[error("raw WGSL rejected: contains a NUL byte")]
    RawContainsNul,

    /// WGSL crudo rechazado: contiene un byte de control no permitido.
    #[error("raw WGSL rejected: invalid control byte at offset {0}")]
    RawInvalidByte(usize),

    /// WGSL crudo rechazado: excede el tamaño máximo permitido.
    #[error("raw WGSL rejected: source too large ({0} bytes, max {1})")]
    RawTooLarge(usize, usize),

    /// El WGSL (curado, DSL o crudo) no pasó la validación de naga.
    #[error("WGSL validation failed: {0}")]
    WgslValidation(String),

    /// Informativo: se usó el shader *passthrough* de fallback por un error
    /// previo. Nunca es fatal.
    #[error("safe passthrough fallback used due to a previous error")]
    FallbackUsed,
}
