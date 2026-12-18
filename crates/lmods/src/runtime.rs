//! La puerta de los runtime de mods: traits intercambiables.
//!
//! [`ModRuntime`] es la puerta por la que se crea una instancia de mod. Hoy
//! la implementan dos backends, sin tocar el resto del crate (el registro,
//! la cola de comandos y las capacidades viven detrás de estos traits):
//!
//! - [`LuauRuntime`](crate::luau::LuauRuntime): Luau sandboxed (fase 4).
//! - [`WasmRuntime`](crate::wasm::WasmRuntime): WASM con wasmtime + *fuel*
//!   como límite duro de ejecución (fase 6).
//!
//! # Fuente de scripts
//!
//! Los scripts de un mod son [`ScriptSource`]: texto (Luau) o binario
//! (módulos `.wasm`). [`ModRegistry`](crate::registry::ModRegistry) los lee
//! del disco y decide por la extensión del archivo (`.wasm` → binario; el
//! resto → texto, debe ser UTF-8 válido). Cada runtime acepta solo su tipo
//! de script y falla con un error claro si recibe el otro.
//!
//! # Hilos
//!
//! [`ModInstance`] NO es `Send` en general: `luau::Lua` usa `Rc` internamente,
//! así que una instancia Luau está atada al hilo que la creó. [`ModRegistry`]
//! se usa desde un único hilo (el tick del servidor). Las instancias WASM
//! ([`WasmInstance`](crate::wasm::WasmInstance)) son `Send` (el `Store` de
//! wasmtime lo es con estado `Send`), pero el registro sigue atado a un hilo
//! por la instancia Luau; relajar la restricción quedó para el futuro.

use std::sync::Arc;

use crate::api::{ModCommand, ModEvent, ModQuery, ModQueryResult};
use crate::error::Result;
use crate::manifest::{Capability, ModManifest};

/// Fuente de código de un script de mod: texto (Luau) o binario (WASM).
///
/// El registro de mods lee los archivos del directorio del mod y decide la
/// variante por la extensión: `*.wasm` → [`ScriptSource::Wasm`] (bytes del
/// módulo); cualquier otra extensión → [`ScriptSource::Luau`] (el archivo
/// debe ser UTF-8 válido, si no es error de carga). Así un mismo `mod.toml`
/// puede listar scripts de texto, binarios o ambos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptSource {
    /// Script de texto: código fuente Luau (el [`LuauRuntime`](crate::luau::LuauRuntime)
    /// lo compila y ejecuta).
    Luau(String),
    /// Módulo WebAssembly binario (el [`WasmRuntime`](crate::wasm::WasmRuntime)
    /// lo valida e instancia con wasmtime).
    Wasm(Vec<u8>),
}

impl ScriptSource {
    /// Vista borrowida como texto Luau, si esta fuente es de texto.
    pub fn as_luau(&self) -> Option<&str> {
        match self {
            Self::Luau(code) => Some(code),
            Self::Wasm(_) => None,
        }
    }

    /// Vista borrowida como bytes WASM, si esta fuente es binaria.
    pub fn as_wasm(&self) -> Option<&[u8]> {
        match self {
            Self::Luau(_) => None,
            Self::Wasm(bytes) => Some(bytes),
        }
    }
}

impl From<String> for ScriptSource {
    fn from(code: String) -> Self {
        Self::Luau(code)
    }
}

impl From<&str> for ScriptSource {
    fn from(code: &str) -> Self {
        Self::Luau(code.to_string())
    }
}

impl From<Vec<u8>> for ScriptSource {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Wasm(bytes)
    }
}

/// Acceso del mod al host (el servidor), inyectado al crear la instancia.
///
/// El runtime lo invoca desde los callbacks host DEL VM para las consultas
/// síncronas ([`query`](Self::query)); los comandos encolados los drena el
/// servidor FUERA del VM y los ejecuta con
/// [`execute_command`](Self::execute_command) — las órdenes las ejecuta Rust
/// en el tick, nunca el script.
///
/// Debe ser `Send + Sync` porque viaja dentro de un `Arc` compartido entre
/// el registro y las instancias.
pub trait ModHostAccess: Send + Sync {
    /// Ejecuta una orden drenada de la cola de un mod.
    ///
    /// El servidor valida aquí (rango, contenido registrado, permisos) y
    /// aplica la orden al mundo. `mod_name` es el nombre del mod dueño.
    ///
    /// # Errors
    ///
    /// [`Error`](crate::error::Error) si la orden es inválida o no se pudo
    /// aplicar (p. ej. contenido desconocido). El runtime ya filtra los
    /// comandos sin capacidad antes de encolarlos; esta es la segunda
    /// barrera (defensa en profundidad).
    fn execute_command(&self, mod_name: &str, cmd: ModCommand) -> Result<()>;

    /// Responde una consulta síncrona de solo lectura.
    ///
    /// El runtime chequea la capacidad ANTES de llamar aquí; un host
    /// defensivo puede volver a chequearla y devolver
    /// [`ModQueryResult::Denied`]. API infalible (sin `Result`): los fallos
    /// se modelan como [`ModQueryResult::Denied`] o [`ModQueryResult::NotFound`].
    fn query(&self, mod_name: &str, q: &ModQuery) -> ModQueryResult;
}

/// Una instancia viva de un mod (un VM, o lo que el backend use).
///
/// El estado del mundo vive en Rust (Map, timers); la instancia es
/// desechable: [`ModRegistry::reload`](crate::registry::ModRegistry::reload)
/// la destruye y la recrea sin tocar el mundo.
pub trait ModInstance {
    /// Despacha un evento de ciclo de vida a los handlers del script.
    ///
    /// Si el script no definió el handler correspondiente, es no-op. Un
    /// fallo (error de script, presupuesto agotado) devuelve `Err`: la
    /// instancia sigue viva, solo aborta esta llamada.
    ///
    /// # Errors
    ///
    /// [`Error`](crate::error::Error) si el handler del script falló o la
    /// ejecución fue interrumpida por el presupuesto de instrucciones.
    fn dispatch_event(&mut self, event: &ModEvent) -> Result<()>;

    /// Ejecuta una consulta síncrona con comprobación de capacidad.
    ///
    /// Sin la capacidad requerida devuelve [`ModQueryResult::Denied`] (y se
    /// loguea); con ella, delega en [`ModHostAccess::query`].
    ///
    /// # Errors
    ///
    /// [`Error`](crate::error::Error) solo si el propio host falla de forma
    /// inesperada; las denegaciones son `Ok(ModQueryResult::Denied(_))`.
    fn run_query(&mut self, query: &ModQuery) -> Result<ModQueryResult>;

    /// Drena y devuelve las órdenes encoladas por el script, cada una con
    /// la capacidad que exige.
    ///
    /// El servidor las ejecuta con
    /// [`ModHostAccess::execute_command`]
    /// (revalidando la capacidad: defensa en profundidad) y luego vacía la
    /// cola. Después del drenaje, la cola queda vacía.
    fn drain_commands(&mut self) -> Vec<(ModCommand, Capability)>;
}

/// Runtime de mods: la puerta intercambiable entre backends.
///
/// Implementaciones:
///
/// - [`LuauRuntime`](crate::luau::LuauRuntime): Luau sandboxed (fase 4);
///   acepta solo [`ScriptSource::Luau`].
/// - [`WasmRuntime`](crate::wasm::WasmRuntime): wasmtime con *fuel* como
///   límite duro de instrucciones (fase 6); acepta solo
///   [`ScriptSource::Wasm`].
///
/// Un runtime es una fábrica sin estado de mods: cada mod recibe su propia
/// [`ModInstance`] aislada de las demás.
pub trait ModRuntime: Send + Sync {
    /// Nombre del backend (p. ej. `"luau"`), para logs y diagnósticos.
    fn name(&self) -> &str;

    /// Crea una instancia de mod aislada.
    ///
    /// `scripts` son pares `(nombre, fuente)` en orden de carga; `host` es
    /// el acceso inyectado que los callbacks del VM usarán para consultas
    /// síncronas y encolado de comandos.
    ///
    /// # Errors
    ///
    /// [`Error`](crate::error::Error) si un script no compila, excede el
    /// presupuesto durante la carga o el backend falla al instanciarse. Un
    /// mod que falla aquí NO se carga (todo o nada); el resto de mods no
    /// se ve afectado. Un runtime que reciba un [`ScriptSource`] del tipo
    /// equivocado (p. ej. WASM en [`LuauRuntime`](crate::luau::LuauRuntime))
    /// también falla con error claro.
    fn create_instance(
        &self,
        manifest: &ModManifest,
        scripts: &[(String, ScriptSource)],
        host: Arc<dyn ModHostAccess>,
    ) -> Result<Box<dyn ModInstance>>;
}
