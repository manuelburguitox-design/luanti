//! # lsettings — sistema de ajustes del motor Luanti en Rust
//!
//! Crate del sistema de configuración de la fase 5 (ver `NOTES.md`): un
//! archivo TOML ([`DEFAULT_CONFIG_PATH`] = `luanti.toml`) con secciones
//! tipadas y **política opt-in** — toda funcionalidad nueva viene apagada
//! por defecto y el usuario la activa a su antojo desde el archivo.
//!
//! ## Uso
//!
//! ```
//! // Arranque tolerante (el que usa el servidor): archivo ausente o
//! // malformado → defaults, el arranque nunca falla.
//! let settings = lsettings::Settings::load_or_default("/no/existe/luanti.toml");
//! assert!(!settings.world.save_enabled); // opt-in: apagado por defecto
//! assert!(!settings.lighting.enabled);
//! assert!(!settings.chat.enabled);
//! ```
//!
//! ## API
//!
//! - [`Settings::load`]: carga estricta — archivo ausente → [`Error::Io`],
//!   TOML malformado → [`Error::TomlParse`].
//! - [`Settings::load_or_default`]: carga tolerante — ante cualquier
//!   problema loguea y devuelve [`Settings::default`].
//! - [`Settings::save`]: serializa pretty (`toml::to_string_pretty`) y
//!   escribe el archivo.
//! - [`default_toml`]: archivo de ejemplo con comentarios explicativos.
//!
//! ## Secciones
//!
//! [`ServerSettings`] (`bind_addr`), [`WorldSettings`] (`seed`,
//! `gen_radius`, `save_enabled`, `world_dir`), [`LightingSettings`]
//! (`enabled`), [`ChatSettings`] (`enabled`), [`AuthSettings`] (`enabled`),
//! [`DayNightSettings`] (`enabled`, `time_speed`) y [`ModsSettings`] (`dir`,
//! `runtime`, `dangerous_capabilities`). Todas las secciones y campos son
//! opcionales en el TOML (`#[serde(default)]` a nivel de struct Y de
//! campo): los archivos parciales parsean y lo ausente queda en su default
//! documentado.

mod error;
mod settings;

pub use crate::error::{Error, Result};
pub use crate::settings::{
    default_toml, AuthSettings, ChatSettings, DayNightSettings, LightingSettings, ModsSettings,
    ServerSettings, Settings, WorldSettings, DEFAULT_CONFIG_PATH,
};
