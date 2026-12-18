//! Tipos de error del crate `lsettings`.

/// Alias de resultado con [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Errores del sistema de ajustes: lectura/escritura del archivo TOML y
/// parseo/serialización.
///
/// [`Settings::load`](crate::Settings::load) los propaga (llamada
/// estricta). [`Settings::load_or_default`](crate::Settings::load_or_default)
/// NO los propaga: los loguea y devuelve los defaults — el arranque nunca
/// falla por ajustes (política documentada en el crate).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Error de E/S al leer o escribir el archivo de configuración.
    ///
    /// En una llamada estricta ([`Settings::load`](crate::Settings::load))
    /// cubre también el caso "archivo ausente" (`NotFound`).
    #[error("config file I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// El archivo de configuración no es TOML válido, o sus valores no
    /// cuadran con los tipos esperados (p. ej. `seed = "abc"`).
    #[error("malformed configuration file: {0}")]
    TomlParse(#[from] toml::de::Error),

    /// No se pudo serializar la configuración a TOML.
    ///
    /// Teórico con los tipos actuales (`String`, `u64`, `u16`, `bool`
    /// siempre serializan); se propaga por completitud del contrato.
    #[error("cannot serialize settings to TOML: {0}")]
    TomlWrite(#[from] toml::ser::Error),
}
