//! Manifiestos de mods (`mod.toml`) y capacidades.
//!
//! Cada subdirectorio de mods contiene un `mod.toml` con el manifiesto:
//!
//! ```toml
//! name = "example"
//! title = "Mod de ejemplo"
//! description = "Demuestra la API de mods."
//! capabilities = ["node_read", "node_edit", "chat", "timers", "server_log"]
//! scripts = ["init.luau"]
//! ```
//!
//! Las rutas de `scripts` son relativas al directorio del mod y se validan
//! contra traversal (`..`, rutas absolutas) para que un manifiesto malicioso
//! no pueda hacer que el servidor lea archivos ajenos.
//!
//! Los scripts pueden ser de texto (`.luau`, ejecutados por
//! [`LuauRuntime`](crate::luau::LuauRuntime)) o binarios (`*.wasm`,
//! módulos WebAssembly ejecutados por [`WasmRuntime`](crate::wasm::WasmRuntime));
//! el registro clasifica cada archivo por su extensión
//! ([`ScriptSource`](crate::runtime::ScriptSource)).

use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

use crate::error::{Error, Result};

/// Filename del manifiesto dentro del directorio de un mod.
pub const MANIFEST_FILE: &str = "mod.toml";

/// Capacidad que un mod puede declarar en su manifiesto.
///
/// Un comando o consulta sin su capacidad se **deniega y se loguea**: el
/// runtime nunca deja que un mod ejecute órdenes fuera de lo que declaró.
/// En los manifiestos viaja como `snake_case` (round-trip con
/// [`Capability::as_str`] y [`FromStr`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Capability {
    /// Leer nodos del mundo (consultas como `GetNode`).
    NodeRead,
    /// Modificar nodos del mundo (comando `SetNode`).
    NodeEdit,
    /// Enviar mensajes de chat a los jugadores (comando `Chat`).
    Chat,
    /// Programar node timers (comando `ScheduleTimer`).
    Timers,
    /// Escribir en el log del servidor (comando `Log`).
    ServerLog,
    /// Manipular los inventarios de los jugadores (comandos
    /// `inventory_add`/`inventory_remove` y consulta `get_inventory` del
    /// puente de gameplay; lo consume `lserver`).
    Inventory,
    /// Solicitar el crafteo del grid de un jugador (comando `craft` del
    /// puente de gameplay; lo consume `lserver`).
    Craft,
}

impl Capability {
    /// Todas las capacidades en orden canónico.
    pub const ALL: [Capability; 7] = [
        Capability::NodeRead,
        Capability::NodeEdit,
        Capability::Chat,
        Capability::Timers,
        Capability::ServerLog,
        Capability::Inventory,
        Capability::Craft,
    ];

    /// Nombre en el cable (manifiestos TOML y errores), en `snake_case`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NodeRead => "node_read",
            Self::NodeEdit => "node_edit",
            Self::Chat => "chat",
            Self::Timers => "timers",
            Self::ServerLog => "server_log",
            Self::Inventory => "inventory",
            Self::Craft => "craft",
        }
    }

    /// Parsea desde su nombre en el cable; `Err` con el texto recibido.
    pub fn parse(s: &str) -> std::result::Result<Self, String> {
        match s {
            "node_read" => Ok(Self::NodeRead),
            "node_edit" => Ok(Self::NodeEdit),
            "chat" => Ok(Self::Chat),
            "timers" => Ok(Self::Timers),
            "server_log" => Ok(Self::ServerLog),
            "inventory" => Ok(Self::Inventory),
            "craft" => Ok(Self::Craft),
            other => Err(format!("unknown capability '{other}'")),
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Capability {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl serde::Serialize for Capability {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for Capability {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// Valida un nombre de mod (también usado como nombre de subdirectorio).
///
/// Reglas: no vacío, sin separadores de ruta (`/` o `\`), sin ser `.` o `..`.
/// Devuelve `Err` con el motivo para incluirlo en
/// [`Error::InvalidManifest`].
pub fn validate_name(name: &str) -> std::result::Result<(), String> {
    if name.is_empty() {
        return Err("name must not be empty".into());
    }
    if name == "." || name == ".." {
        return Err("name must not be '.' or '..'".into());
    }
    if name.contains('/') || name.contains('\\') {
        return Err("name must not contain path separators".into());
    }
    Ok(())
}

/// Valida una ruta de script relativa al directorio del mod.
///
/// Rechaza rutas absolutas, componentes `.`/`..`, backslashes y el directorio
/// actual; así un manifiesto no puede apuntar fuera de su directorio.
pub fn validate_script_path(path: &str) -> std::result::Result<(), String> {
    if path.is_empty() {
        return Err("script path must not be empty".into());
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err("script path must be relative".into());
    }
    if path.contains('\\') {
        return Err("script path must use '/' as separator".into());
    }
    for component in path.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(format!("unsafe script path '{path}'"));
        }
    }
    Ok(())
}

/// Manifiesto de un mod, parseado desde `mod.toml`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, Deserialize)]
pub struct ModManifest {
    /// Nombre del mod (identificador; también nombre del subdirectorio).
    pub name: String,
    /// Título legible para humanos (opcional, por defecto vacío).
    #[serde(default)]
    pub title: String,
    /// Descripción legible (opcional, por defecto vacía).
    #[serde(default)]
    pub description: String,
    /// Capacidades que el mod declara (opcional, por defecto ninguna).
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    /// Rutas de scripts, relativas al directorio del mod (orden de carga).
    /// Archivos `*.wasm` son módulos binarios
    /// ([`ScriptSource::Wasm`](crate::runtime::ScriptSource::Wasm)); el
    /// resto debe ser texto UTF-8 válido
    /// ([`ScriptSource::Luau`](crate::runtime::ScriptSource::Luau)).
    pub scripts: Vec<String>,
}

impl ModManifest {
    /// Parsea y valida un manifiesto desde texto TOML.
    ///
    /// # Errors
    ///
    /// [`Error::Toml`] si el TOML es inválido; [`Error::InvalidManifest`] si
    /// la sintaxis es correcta pero el manifiesto viola las invariantes
    /// (nombre vacío, capacidad desconocida, ruta de script insegura,
    /// scripts duplicados).
    pub fn from_toml(toml: &str) -> Result<Self> {
        let manifest: Self = toml::from_str(toml)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Valida las invariantes del manifiesto.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidManifest`] con el motivo concreto.
    pub fn validate(&self) -> Result<()> {
        validate_name(&self.name).map_err(|reason| Error::InvalidManifest {
            name: self.name.clone(),
            reason,
        })?;

        let mut seen_scripts = std::collections::HashSet::new();
        for script in &self.scripts {
            validate_script_path(script).map_err(|reason| Error::InvalidManifest {
                name: self.name.clone(),
                reason,
            })?;
            if !seen_scripts.insert(script.as_str()) {
                return Err(Error::InvalidManifest {
                    name: self.name.clone(),
                    reason: format!("duplicate script '{script}'"),
                });
            }
        }
        Ok(())
    }

    /// Indica si el manifiesto declara una capacidad.
    pub fn has_capability(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// Serializa el manifiesto de vuelta a TOML (round-trip).
    ///
    /// # Errors
    ///
    /// [`Error::Toml`] si la serialización falla (prácticamente imposible
    /// para este tipo plano, pero la API no panifica).
    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).map_err(Error::TomlSerialize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
name = "example"
title = "Mod de ejemplo"
description = "Demuestra la API."
capabilities = ["node_read", "chat"]
scripts = ["init.luau", "helpers/utils.luau"]
"#;

    #[test]
    fn parse_valid_manifest() {
        let m = ModManifest::from_toml(VALID).expect("valid manifest");
        assert_eq!(m.name, "example");
        assert_eq!(m.title, "Mod de ejemplo");
        assert_eq!(m.description, "Demuestra la API.");
        assert_eq!(m.capabilities, vec![Capability::NodeRead, Capability::Chat]);
        assert_eq!(m.scripts, vec!["init.luau", "helpers/utils.luau"]);
        assert!(m.has_capability(Capability::NodeRead));
        assert!(!m.has_capability(Capability::NodeEdit));
    }

    #[test]
    fn optional_fields_default() {
        let m = ModManifest::from_toml("name = \"minimal\"\nscripts = []").expect("minimal");
        assert_eq!(m.title, "");
        assert_eq!(m.description, "");
        assert!(m.capabilities.is_empty());
        assert!(m.scripts.is_empty());
    }

    #[test]
    fn missing_name_is_invalid() {
        let err = ModManifest::from_toml("scripts = []").expect_err("missing name");
        assert!(matches!(err, Error::Toml(_)));
    }

    #[test]
    fn empty_name_is_invalid() {
        let err = ModManifest::from_toml("name = \"\"\nscripts = []").expect_err("empty name");
        assert!(matches!(err, Error::InvalidManifest { .. }));
    }

    #[test]
    fn unknown_capability_is_rejected() {
        let err = ModManifest::from_toml("name = \"x\"\ncapabilities = [\"fly\"]\nscripts = []")
            .expect_err("unknown capability");
        match err {
            Error::Toml(e) => assert!(e.to_string().contains("fly")),
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn absolute_script_path_is_rejected() {
        let err = ModManifest::from_toml("name = \"x\"\nscripts = [\"/etc/passwd\"]")
            .expect_err("absolute path");
        assert!(matches!(err, Error::InvalidManifest { .. }));
    }

    #[test]
    fn traversal_script_path_is_rejected() {
        for path in [
            "../evil.luau",
            "a/../../evil.luau",
            "./init.luau",
            "a//b.luau",
        ] {
            let toml = format!("name = \"x\"\nscripts = [\"{path}\"]");
            let err = ModManifest::from_toml(&toml).expect_err("traversal");
            assert!(matches!(err, Error::InvalidManifest { .. }), "{path}");
        }
    }

    #[test]
    fn duplicate_scripts_are_rejected() {
        let err = ModManifest::from_toml("name = \"x\"\nscripts = [\"a.luau\", \"a.luau\"]")
            .expect_err("duplicate");
        assert!(matches!(err, Error::InvalidManifest { .. }));
    }

    #[test]
    fn capability_round_trip() {
        for capability in Capability::ALL {
            let text = capability.as_str();
            assert_eq!(Capability::parse(text).expect("parse"), capability);
            assert_eq!(capability.to_string(), text);
            assert_eq!(text.parse::<Capability>().expect("from_str"), capability);
        }
    }

    #[test]
    fn manifest_toml_round_trip() {
        let m = ModManifest::from_toml(VALID).expect("valid");
        let text = m.to_toml().expect("serialize");
        let back = ModManifest::from_toml(&text).expect("re-parse");
        assert_eq!(back, m);
    }

    #[test]
    fn name_validation_rejects_separators() {
        assert!(validate_name("ok-name_1").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name(".").is_err());
        assert!(validate_name("..").is_err());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name("a\\b").is_err());
    }
}
