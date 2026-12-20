//! Tipos de error del crate `lmods`.

use std::path::PathBuf;

/// Alias de resultado con [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Errores de carga de mods, validación de manifiestos y runtime de scripts.
///
/// El tipo conserva `Send + Sync` (puede cruzar hilos y viajar por canales):
/// por eso [`Error::Luau`] transporta el *mensaje* del error de Luau en lugar
/// del objeto `luau::Error`, que no es `Send` (contiene `Rc` internos).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Nombre de mod inválido (vacío o con separadores de ruta).
    #[error("invalid mod name: '{0}'")]
    InvalidModName(String),

    /// Manifiesto inválido: nombre vacío, capacidad desconocida, ruta insegura…
    #[error("invalid manifest for mod '{name}': {reason}")]
    InvalidManifest {
        /// Nombre del mod (o del archivo, si aún no se conoce el nombre).
        name: String,
        /// Motivo concreto de la invalidación.
        reason: String,
    },

    /// Error de E/S leyendo un archivo de un mod.
    #[error("I/O error reading '{path}': {source}")]
    Io {
        /// Ruta del archivo que falló.
        path: PathBuf,
        /// Error subyacente del sistema.
        #[source]
        source: std::io::Error,
    },

    /// Error de sintaxis o tipos al parsear `mod.toml`.
    #[error("invalid mod.toml: {0}")]
    Toml(#[from] toml::de::Error),

    /// Error al serializar un manifiesto a TOML (round-trip).
    #[error("cannot serialize manifest to TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),

    /// El mod no está cargado en el registro.
    #[error("mod '{0}' is not loaded")]
    ModNotFound(String),

    /// El mod ya está cargado en el registro.
    #[error("mod '{0}' is already loaded")]
    ModAlreadyLoaded(String),

    /// Error del runtime Luau al compilar, cargar o ejecutar un script.
    ///
    /// Transporta el mensaje (ver la doc del tipo): `luau::Error` no es
    /// `Send` porque usa `Rc` internamente.
    #[error("Luau error in mod '{mod_name}': {message}")]
    Luau {
        /// Nombre del mod cuyo script falló.
        mod_name: String,
        /// Mensaje del error original de Luau.
        message: String,
    },

    /// Error del backend WASM (wasmtime) de [`WasmRuntime`](crate::wasm::WasmRuntime):
    /// módulo inválido, fallo de instantación, error del ABI host o tipo de
    /// script equivocado.
    ///
    /// Igual que [`Error::Luau`], transporta el *mensaje* del error original
    /// (los errores de wasmtime son `Send + Sync`, pero el mensaje mantiene
    /// este enum homogéneo y ligero).
    #[error("WASM error in mod '{mod_name}': {message}")]
    Wasm {
        /// Nombre del mod cuyo módulo falló.
        mod_name: String,
        /// Mensaje del error original de wasmtime (o del problema de ABI).
        message: String,
    },

    /// Un archivo de script del mod no es UTF-8 válido y no tiene extensión
    /// `.wasm`: el registro no sabe si es texto o módulo binario.
    #[error(
        "script '{path}': not valid UTF-8 text (binary modules must use the '.wasm' extension)"
    )]
    NonUtf8Script {
        /// Ruta del archivo que no pudo leerse como texto.
        path: PathBuf,
    },

    /// Ejecución interrumpida por agotar el presupuesto de instrucciones
    /// (o por una interrupción externa vía
    /// [`LuauInstance::request_interrupt`](crate::luau::LuauInstance::request_interrupt)).
    ///
    /// La llamada aborta pero el mod NO se da de baja: el VM queda vivo y
    /// las órdenes ya encoladas sobreviven (viven en Rust, fuera del VM).
    #[error("mod '{mod_name}' interrupted during {context}: instruction budget exhausted (or external interrupt requested)")]
    BudgetExhausted {
        /// Nombre del mod interrumpido.
        mod_name: String,
        /// Descripción de la operación abortada (p. ej. `event Init`).
        context: String,
    },

    /// Uno o más mods fallaron al despachar un evento.
    ///
    /// Política: el fallo de un mod no impide que los demás reciban el
    /// evento ni da de baja al mod fallido; cada error se loguea y este
    /// error resume cuántos mods fallaron.
    #[error("script errors while dispatching '{event}': {details}")]
    DispatchFailed {
        /// Nombre del evento despachado.
        event: String,
        /// Resumen legible de los fallos (`mod: error`, unidos por `; `).
        details: String,
    },

    /// El watcher de archivos no pudo inicializarse.
    #[error("file watcher failed for '{path}': {reason}")]
    Watcher {
        /// Directorio que se vigilaba.
        path: PathBuf,
        /// Motivo del fallo (mensaje del backend de notify).
        reason: String,
    },

    /// El mod declara una capacidad **peligrosa** y el host no concedió el
    /// consentimiento explícito requerido (ola A3).
    ///
    /// Las capacidades peligrosas ([`Capability::is_dangerous`](crate::
    /// manifest::Capability::is_dangerous): `engine_hooks`, `raw_shaders`)
    /// dan control sustancial del motor; un mod que las declare solo se
    /// carga si el usuario/servidor optó explícitamente
    /// ([`ModRegistry::set_dangerous_consent`](crate::ModRegistry::
    /// set_dangerous_consent), alimentado por el ajuste
    /// `[mods].dangerous_capabilities`). Sin ese consentimiento, el registro
    /// rechaza el mod (el resto de mods no se ve afectado).
    #[error("mod '{name}' requires dangerous capability '{capability}' without explicit consent")]
    DangerousCapabilityDenied {
        /// Nombre del mod que la declara.
        name: String,
        /// Capacidad peligrosa no consentida.
        capability: crate::manifest::Capability,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_messages_are_descriptive() {
        let e = Error::ModNotFound("demo".into());
        assert_eq!(e.to_string(), "mod 'demo' is not loaded");

        let e = Error::BudgetExhausted {
            mod_name: "demo".into(),
            context: "event Init".into(),
        };
        assert!(e.to_string().contains("demo"));
        assert!(e.to_string().contains("event Init"));

        let e = Error::DispatchFailed {
            event: "Init".into(),
            details: "broken: boom".into(),
        };
        assert_eq!(
            e.to_string(),
            "script errors while dispatching 'Init': broken: boom"
        );
    }

    #[test]
    fn error_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Error>();
    }
}
