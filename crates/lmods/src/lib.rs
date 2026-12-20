//! # lmods — runtime de mods sandboxed
//!
//! Crate del runtime de mods del motor Luanti en Rust. El contrato central
//! (petición del propietario de la migración): **Luau solo da órdenes y Rust
//! las ejecuta** — mods aislados (que no corrompan el dispositivo ni ejecuten
//! código malicioso), hot reload y puerta abierta a WASM.
//!
//! ## Arquitectura
//!
//! - [`ModManifest`] + [`Capability`]: cada mod declara en `mod.toml` sus
//!   scripts y las capacidades que necesita (`node_read`, `node_edit`,
//!   `chat`, `timers`, `server_log`). Un comando/consulta sin su capacidad
//!   se deniega y se loguea.
//! - [`ModCommand`]: órdenes de escritura (`SetNode`, `Chat`, `Log`,
//!   `ScheduleTimer`). Los scripts NO tocan el motor: encolan comandos vía
//!   `host.command(...)` y el servidor los drena
//!   ([`ModInstance::drain_commands`]) y ejecuta fuera del VM en el tick
//!   ([`ModHostAccess::execute_command`]). El contenido viaja por NOMBRE; el
//!   host lo resuelve.
//! - [`ModQuery`]/[`ModQueryResult`]: lecturas síncronas (`GetNode`,
//!   `GetTime`) con chequeo de capacidad vía `host.query(...)`.
//! - [`ModEvent`]: lifecycle Rust → script (`Init`, `Shutdown`, `Reload`,
//!   `Timer { pos }`). El chunk de un script puede devolver una tabla con
//!   handlers `on_init`/`on_shutdown`/`on_reload`/`on_timer` (ver
//!   [`luau`]); un módulo WASM exporta esas funciones (ver [`wasm`]).
//! - [`ModRuntime`]/[`ModInstance`]: la puerta intercambiable, con dos
//!   backends: [`luau::LuauRuntime`] (Luau sandboxed de luau-rs 0.739) y
//!   [`wasm::WasmRuntime`] (WebAssembly con wasmtime + *fuel*, fase 6). Los
//!   scripts son [`runtime::ScriptSource`]: texto (Luau) o binario
//!   (`.wasm`), clasificados por el registro según la extensión.
//! - [`ModRegistry`]: carga desde directorio, lifecycle, drenado y
//!   [`reload`](ModRegistry::reload) (destruye el VM y lo recrea: el estado
//!   del mundo vive en Rust, el VM es desechable).
//! - [`watcher::ModWatcher`]: hot reload por archivos (notify 9 event-driven
//!   + fallback de polling portable).
//!
//! ## Sandbox real
//!
//! El VM Luau se crea solo con librerías seguras (ver
//! [`luau::sandboxed_std_libs`]): nada de `os`, `debug`, `io`, `buffer`,
//! `vector` ni `class`. Luau no tiene `load`/`loadstring`/`dofile`/`require`
//! en su base: no hay forma de compilar código nuevo desde un script. Cada
//! script vive en un entorno sandboxed aislado, la tabla `host` es de solo
//! lectura, y un presupuesto de instrucciones por llamada (con
//! interrupt hooks) aborta bucles infinitos sin matar el mod. El aislamiento
//! es estructural: el VM no tiene syscalls — todo efecto pasa por
//! `host.command`/`host.query`, que el servidor valida y ejecuta.
//!
//! El backend WASM ([`wasm::WasmRuntime`]) aplica el mismo contrato con las
//! garantías del sandbox WebAssembly: sin syscalls, memoria acotada a la
//! lineal del módulo, y *fuel* de wasmtime como límite duro de instrucciones
//! por llamada (trap [`Error::BudgetExhausted`], el mod sobrevive). Su ABI
//! (funciones host `host_command`/`host_query` y exports de lifecycle) está
//! documentada en [`wasm::abi`].
//!
//! ## Ejemplo end-to-end
//!
//! ```
//! use std::sync::Arc;
//!
//! use lmods::api::{ModCommand, ModEvent, ModQuery, ModQueryResult};
//! use lmods::luau::LuauRuntime;
//! use lmods::runtime::ModHostAccess;
//! use lmods::ModRegistry;
//!
//! /// Host mínimo: registra comandos y sirve datos fijos.
//! #[derive(Default)]
//! struct DemoHost;
//!
//! impl ModHostAccess for DemoHost {
//!     fn execute_command(
//!         &self,
//!         _mod_name: &str,
//!         cmd: ModCommand,
//!     ) -> lmods::Result<()> {
//!         println!("el host ejecuta {cmd:?}");
//!         Ok(())
//!     }
//!     fn query(&self, _mod_name: &str, q: &ModQuery) -> ModQueryResult {
//!         match q {
//!             ModQuery::GetTime => ModQueryResult::Time(0.0),
//!             _ => ModQueryResult::NotFound,
//!         }
//!     }
//! }
//!
//! let dir = std::env::temp_dir().join(format!("lmods-lib-doctest-{}", std::process::id()));
//! std::fs::create_dir_all(dir.join("greeter")).expect("create dir");
//! std::fs::write(
//!     dir.join("greeter/mod.toml"),
//!     "name = \"greeter\"\ncapabilities = [\"chat\"]\nscripts = [\"init.luau\"]",
//! )
//! .expect("write manifest");
//! std::fs::write(
//!     dir.join("greeter/init.luau"),
//!     "return { on_init = function() host.command(\"chat\", \"hello from Luau\") end }",
//! )
//! .expect("write script");
//!
//! let mut registry = ModRegistry::new(Arc::new(LuauRuntime::new()), Arc::new(DemoHost), &dir);
//! assert_eq!(registry.load_all()?, 1);
//! registry.dispatch_event(&ModEvent::Init)?;
//!
//! let drained = registry.drain_all_commands();
//! assert_eq!(drained.len(), 1);
//! assert!(matches!(
//!     &drained[0].1,
//!     ModCommand::Chat { message } if message == "hello from Luau"
//! ));
//! # Ok::<_, lmods::Error>(())
//! ```

pub mod api;
pub mod error;
pub mod luau;
pub mod manifest;
pub mod registry;
pub mod runtime;
/// Estado visual del host (ola A4, capa visual 2): aplica los comandos
/// visuales de los mods sobre los cinco registros, simula partículas y
/// avanza cámaras/secuencias; genera los eventos visuales.
pub mod visual;
/// Backend WASM (wasmtime + *fuel*): gated por la feature `wasm`
/// (default ON). `landroid` lo apaga para el target Android (ola A2c).
#[cfg(feature = "wasm")]
pub mod wasm;
pub mod watcher;

pub use api::{ModCommand, ModEvent, ModQuery, ModQueryResult};
pub use error::{Error, Result};
pub use manifest::{Capability, ModManifest};
pub use registry::ModRegistry;
pub use runtime::{ModHostAccess, ModInstance, ModRuntime};
