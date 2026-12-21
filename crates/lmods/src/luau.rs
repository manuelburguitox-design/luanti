//! Backend Luau del runtime de mods ([`luau-rs`](https://github.com/luau-rs/luau)
//! 0.739, puerto puro Rust de Luau).
//!
//! # Modelo de aislamiento
//!
//! "Luau solo da órdenes y Rust las ejecuta":
//!
//! - El VM se crea solo con las librerías seguras de
//!   [`sandboxed_std_libs`]; `os`, `debug`, `buffer`, `vector` y `class` no
//!   se cargan. Luau además NO tiene `io`, `load`, `loadstring`, `dofile` ni
//!   `require` en su librería base (a diferencia de Lua 5.x): no hay forma
//!   de compilar código nuevo ni de tocar disco/red desde el VM.
//! - Cada script se carga con [`Chunk::into_sandboxed`](luau::Chunk::into_sandboxed):
//!   entorno aislado (las escrituras a globales son locales al script; las
//!   lecturas caen a una base inmutable) sobre una base capturada cuando se
//!   activa [`Lua::sandbox`](luau::Lua::sandbox).
//! - La tabla `host` (global) es de solo lectura: los scripts la llaman, no
//!   la modifican.
//! - `host.command(nombre, ...)` parsea y ENCOLA un [`ModCommand`] (con su
//!   [`Capability`]); el servidor lo drena y ejecuta fuera del VM. Un comando
//!   sin su capacidad se deniega, se loguea y NO se encola.
//! - `host.query(nombre, ...)` ejecuta una consulta síncrona vía
//!   [`ModHostAccess::query`] con chequeo de capacidad (denegado → `nil` en
//!   el script + log; vía Rust → [`ModQueryResult::Denied`]).
//! - Presupuesto de instrucciones por llamada con
//!   [`InterruptHooks`] en modo `Continuous`:
//!   un `while true do end` interrumpe la llamada con
//!   [`Error::BudgetExhausted`]; el mod NO muere (el VM sigue vivo y las
//!   órdenes ya encoladas sobreviven, porque viven en Rust).
//!
//! # Política de límites
//!
//! El presupuesto cuenta *puntos de interrupción del VM* (llamadas y saltos
//! hacia atrás de bucle), que es la granularidad que expone luau-rs; es un
//! proxy de instrucciones, no un conteo exacto. Por defecto
//! [`LuauConfig::DEFAULT_INSTRUCTION_BUDGET`] = 10 000 000 puntos por llamada
//! de nivel superior (cada carga de script y cada evento despachado). Un
//! límite de memoria del VM (allocator con tope) está planificado para fase
//! 5 junto con el backend WASM (wasmtime + fuel).
//!
//! # Convención de handlers (ciclo de vida)
//!
//! El chunk de un script puede devolver una tabla con handlers opcionales:
//!
//! ```lua
//! return {
//!     on_init = function() end,             -- ModEvent::Init
//!     on_shutdown = function() end,         -- ModEvent::Shutdown
//!     on_reload = function() end,           -- ModEvent::Reload
//!     on_timer = function(x, y, z) end,     -- ModEvent::Timer { pos }
//!     on_generate = function(x, y, z) end,  -- ModEvent::Generate { pos }
//!     on_node_change = function(            -- ModEvent::NodeChange { .. }
//!         x, y, z, old, new, player)
//!     end,
//! }
//! ```
//!
//! `dispatch_event` los invoca si existen (tablas con metatable `__index`
//! también valen). Un handler que no es función hace fallar la carga del mod
//! (error claro, pronto). Varios scripts del mismo mod pueden definir el
//! mismo handler: el último gana (se loguea).
//!
//! Los argumentos numéricos de los handlers (coords, ids de contenido) llegan
//! como **números Luau (`f64`)**, no como enteros: en este VM (`luau-vm`
//! 0.739) el operador `==` es estricto con la etiqueta del valor — los
//! literales del script (`0`, `8`) se compilan como `NUMBER` (f64) y un
//! `Value::Integer` de Rust entra como `INTEGER`; etiquetas distintas nunca
//! son iguales (sin coerción int↔float), así que un argumento `INTEGER`
//! rompería en silencio todo `x == 3` de los scripts. Verificado en
//! `luau-vm-0.739.0/src/vm/execute.rs` (`Opcode::JumpIfEq`: `ra.tt() !=
//! rb.tt()` → no igual, sin rama de coerción). Las coords (`i16`) y los ids
//! de contenido (`u16`) son exactos en `f64`, no hay pérdida.
//!
//! # Sin acceso a disco/red
//!
//! El VM no expede archivos ni red: todo efecto pasa por `host.command` /
//! `host.query`. El aislamiento es estructural (no hay syscalls en el
//! surface del runtime), documentado aquí para los auditores.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use glam::{Quat, Vec3};
use lcore::{V3F, V3S};
use luau::function::Function;
use luau::hooks::{InterruptAction, InterruptHandle, InterruptHooks, InterruptMode};
use luau::lua::{Lua, RegistryKey};
use luau::table::Table;
use luau::{StdLib, Value};

use crate::api::{
    AnimId, AnimSequence, BoneDef, BoneFrame, CameraKeyframe, CameraMode, CameraSequence,
    EmitterDef, EmitterId, EmitterType, FilterMode, FormDef, FormId, MaterialDef, ModCommand,
    ModEvent, ModQuery, ModQueryResult, ModelDef, ModelFormat, ModelId, ParticlePack,
    ParticlePackId, ParticleProps, ParticleVariance, PixelFormat, ProjectionDef, TextureEntry,
    TextureId, TexturePack, TexturePackId, TextureSize, UiColor, UiElementDef, UiElementId,
    UiElementType, UiRect, WrapMode,
};
use crate::error::{Error, Result};
use crate::manifest::{Capability, ModManifest};
use crate::runtime::{ModHostAccess, ModInstance, ModRuntime, ScriptSource};

/// Librerías estándar activas en el sandbox de mods.
///
/// Activas: `base` (assert/error/pcall/xpcall/print/type/… — Luau NO tiene
/// `load`/`loadstring`/`dofile`/`require` en base), `coroutine`, `table`,
/// `string`, `math`, `utf8`, `bit32`, `integer` (aritmética pura).
///
/// Desactivadas: `os` (aunque solo tiene reloj en Luau, el tiempo del mundo
/// se obtiene por `host.query("get_time")`), `debug`, `buffer`, `vector` y
/// `class` (feature desactivada). Ninguna librería de E/S, red o reflexión
/// existe en Luau: el aislamiento es estructural.
pub fn sandboxed_std_libs() -> StdLib {
    StdLib::BASE
        | StdLib::COROUTINE
        | StdLib::TABLE
        | StdLib::STRING
        | StdLib::MATH
        | StdLib::UTF8
        | StdLib::BIT32
        | StdLib::INTEGER
}

/// Hook que recibe la salida de `print` de los scripts (ver
/// [`LuauConfig::with_print_hook`]).
pub type PrintHook = Arc<dyn Fn(&str) + Send + Sync>;

/// Configuración de [`LuauRuntime`].
#[derive(Clone)]
pub struct LuauConfig {
    instruction_budget: u64,
    print_hook: Option<PrintHook>,
}

impl Default for LuauConfig {
    fn default() -> Self {
        Self {
            instruction_budget: LuauConfig::DEFAULT_INSTRUCTION_BUDGET,
            print_hook: None,
        }
    }
}

impl LuauConfig {
    /// Presupuesto de instrucciones por defecto: 10 millones de puntos de
    /// interrupción del VM por llamada de nivel superior.
    pub const DEFAULT_INSTRUCTION_BUDGET: u64 = 10_000_000;

    /// Crea una configuración con valores por defecto.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fija el presupuesto de instrucciones por llamada (puntos de
    /// interrupción del VM). Valores muy bajos/falsean mods legítimos;
    /// valores muy altos relajan el límite anti-bucle infinito.
    #[must_use]
    pub fn with_instruction_budget(mut self, budget: u64) -> Self {
        self.instruction_budget = budget;
        self
    }

    /// Presupuesto de instrucciones por llamada actual.
    pub fn instruction_budget(&self) -> u64 {
        self.instruction_budget
    }

    /// Instala un hook que recibe la salida de `print` de los scripts
    /// (sin el gancho, `print` se rutea a `tracing` con target
    /// `lmods::print`). Útil para redirigir la depuración de mods a un log
    /// propio o a los tests.
    #[must_use]
    pub fn with_print_hook(self, hook: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self {
            instruction_budget: self.instruction_budget,
            print_hook: Some(Arc::new(hook)),
        }
    }

    /// Hook de `print` actual, si hay.
    pub fn print_hook(&self) -> Option<PrintHook> {
        self.print_hook.clone()
    }
}

/// Runtime de mods respaldado por Luau sandboxed.
///
/// Fábrica sin estado de mods: cada mod recibe su propio [`LuauInstance`]
/// (su propio `Lua`), aislado de los demás.
///
/// ```
/// use std::sync::Arc;
///
/// use lmods::api::ModCommand;
/// use lmods::luau::LuauRuntime;
/// use lmods::runtime::{ModHostAccess, ModInstance, ModRuntime};
///
/// struct NullHost;
/// impl ModHostAccess for NullHost {
///     fn execute_command(
///         &self,
///         _mod_name: &str,
///         _cmd: ModCommand,
///     ) -> lmods::Result<()> {
///         Ok(())
///     }
///     fn query(
///         &self,
///         _mod_name: &str,
///         _q: &lmods::api::ModQuery,
///     ) -> lmods::api::ModQueryResult {
///         lmods::api::ModQueryResult::NotFound
///     }
/// }
///
/// let manifest = lmods::ModManifest::from_toml(
///     "name = \"demo\"\ncapabilities = [\"chat\"]\nscripts = [\"init.luau\"]",
/// )?;
/// let runtime = LuauRuntime::new();
/// let mut instance = runtime.create_instance(
///     &manifest,
///     &[("init.luau".into(), "host.command(\"chat\", \"hi\")".into())],
///     Arc::new(NullHost),
/// )?;
/// let drained = instance.drain_commands();
/// assert_eq!(drained.len(), 1);
/// assert!(matches!(drained[0].0, ModCommand::Chat { .. }));
/// # Ok::<_, lmods::Error>(())
/// ```
#[derive(Clone, Default)]
pub struct LuauRuntime {
    config: LuauConfig,
}

impl LuauRuntime {
    /// Crea un runtime con la configuración por defecto.
    pub fn new() -> Self {
        Self::default()
    }

    /// Crea un runtime con la configuración dada.
    pub fn with_config(config: LuauConfig) -> Self {
        Self { config }
    }

    /// Configuración del runtime.
    pub fn config(&self) -> &LuauConfig {
        &self.config
    }
}

impl ModRuntime for LuauRuntime {
    fn name(&self) -> &str {
        "luau"
    }

    fn create_instance(
        &self,
        manifest: &ModManifest,
        scripts: &[(String, ScriptSource)],
        host: Arc<dyn ModHostAccess>,
    ) -> Result<Box<dyn ModInstance>> {
        LuauInstance::new(&self.config, manifest, scripts, host)
            .map(|instance| Box::new(instance) as Box<dyn ModInstance>)
    }
}

/// Handlers de ciclo de vida de un script, enraizados en el registry del VM.
///
/// [`RegistryKey`] es `'static` y enraíza la función en el registry de
/// Luau, de modo que los handlers sobreviven más allá de los préstamos
/// temporales del chunk que los devolvió.
#[derive(Default)]
struct ScriptHandlers {
    on_init: Option<RegistryKey>,
    on_shutdown: Option<RegistryKey>,
    on_reload: Option<RegistryKey>,
    on_timer: Option<RegistryKey>,
    on_generate: Option<RegistryKey>,
    on_node_change: Option<RegistryKey>,
    on_entity_tick: Option<RegistryKey>,
    on_damage: Option<RegistryKey>,
    /// Handler de engine hook (ola A3): el motor dispara `ModEvent::EngineHook`
    /// y este handler lo recibe con `(subsystem, hook, target)`.
    on_engine_hook: Option<RegistryKey>,
    /// Handlers de la capa visual 2 (ola A4).
    on_texture_loaded: Option<RegistryKey>,
    on_model_loaded: Option<RegistryKey>,
    on_particle_emitted: Option<RegistryKey>,
    on_form_event: Option<RegistryKey>,
    on_camera_moved: Option<RegistryKey>,
}

impl ScriptHandlers {
    /// Extrae los handlers conocidos de la tabla devuelta por un script y los
    /// enraíza. Los campos ausentes (o `nil`) se ignoran; un campo presente
    /// que no es función es error (fallo claro y pronto).
    fn install<'lua>(
        &mut self,
        lua: &'lua Lua,
        mod_name: &str,
        script: &str,
        table: &Table<'lua>,
    ) -> Result<()> {
        let fields = [
            ("on_init", &mut self.on_init),
            ("on_shutdown", &mut self.on_shutdown),
            ("on_reload", &mut self.on_reload),
            ("on_timer", &mut self.on_timer),
            ("on_generate", &mut self.on_generate),
            ("on_node_change", &mut self.on_node_change),
            ("on_entity_tick", &mut self.on_entity_tick),
            ("on_damage", &mut self.on_damage),
            ("on_engine_hook", &mut self.on_engine_hook),
            ("on_texture_loaded", &mut self.on_texture_loaded),
            ("on_model_loaded", &mut self.on_model_loaded),
            ("on_particle_emitted", &mut self.on_particle_emitted),
            ("on_form_event", &mut self.on_form_event),
            ("on_camera_moved", &mut self.on_camera_moved),
        ];
        for (field, slot) in fields {
            let context = format!("script '{script}' handler '{field}'");
            let handler: Option<Function<'lua>> = table
                .get(field)
                .map_err(|error| map_luau_error(mod_name, &context, error))?;
            if let Some(function) = handler {
                if slot.is_some() {
                    tracing::debug!(mod = mod_name, script, field, "handler replaced by a later script");
                }
                *slot = Some(
                    lua.create_registry_value(function)
                        .map_err(|error| map_luau_error(mod_name, &context, error))?,
                );
            }
        }
        Ok(())
    }

    /// Devuelve la key del handler correspondiente al evento.
    fn get(&self, event: &ModEvent) -> Option<&RegistryKey> {
        match event {
            ModEvent::Init => self.on_init.as_ref(),
            ModEvent::Shutdown => self.on_shutdown.as_ref(),
            ModEvent::Reload => self.on_reload.as_ref(),
            ModEvent::Timer { .. } => self.on_timer.as_ref(),
            ModEvent::Generate { .. } => self.on_generate.as_ref(),
            ModEvent::NodeChange { .. } => self.on_node_change.as_ref(),
            ModEvent::EntityTick { .. } => self.on_entity_tick.as_ref(),
            ModEvent::EntityDamage { .. } => self.on_damage.as_ref(),
            ModEvent::EngineHook { .. } => self.on_engine_hook.as_ref(),
            // Ola A4: capa visual 2.
            ModEvent::TextureLoaded { .. } => self.on_texture_loaded.as_ref(),
            ModEvent::ModelLoaded { .. } => self.on_model_loaded.as_ref(),
            ModEvent::ParticleEmitted { .. } => self.on_particle_emitted.as_ref(),
            ModEvent::FormEvent { .. } => self.on_form_event.as_ref(),
            ModEvent::CameraMoved { .. } => self.on_camera_moved.as_ref(),
            // Fase 13: eventos de metadatos y clima, no-op en Luau.
            ModEvent::NodeMetadataChange { .. } => None,
            ModEvent::WeatherChange { .. } => None,
        }
    }
}

/// Instancia Luau de un mod: un estado `Lua` sandboxed con sus handlers.
///
/// Está atada al hilo que la creó (`luau::Lua` usa `Rc` internos, no es
/// `Send`). Véase la doc del módulo para el modelo de aislamiento.
pub struct LuauInstance {
    mod_name: String,
    lua: Lua,
    capabilities: Vec<Capability>,
    host: Arc<dyn ModHostAccess>,
    /// Cola de órdenes encoladas por `host.command` (compartida con los
    /// callbacks del VM, que deben ser `'static`).
    pending: Arc<Mutex<Vec<(ModCommand, Capability)>>>,
    /// Contador de puntos de interrupción consumidos en la llamada actual.
    budget_used: Arc<AtomicU64>,
    /// Manija para pedir interrupciones externas del VM.
    interrupt: InterruptHandle,
    handlers: ScriptHandlers,
}

impl LuauInstance {
    fn new(
        config: &LuauConfig,
        manifest: &ModManifest,
        scripts: &[(String, ScriptSource)],
        host: Arc<dyn ModHostAccess>,
    ) -> Result<Self> {
        // El backend Luau solo carga scripts de texto: un módulo WASM aquí
        // es error de configuración (el backend correcto es
        // `WasmRuntime`). Se valida TODO antes de crear el VM (todo o nada).
        let codes: Vec<(&str, &str)> = scripts
            .iter()
            .map(|(script_name, source)| match source {
                ScriptSource::Luau(code) => Ok((script_name.as_str(), code.as_str())),
                ScriptSource::Wasm(_) => Err(Error::Luau {
                    mod_name: manifest.name.clone(),
                    message: format!(
                        "script '{script_name}' is a WASM module; LuauRuntime only loads text scripts (use WasmRuntime)"
                    ),
                }),
            })
            .collect::<Result<_>>()?;

        let mod_name = manifest.name.clone();
        let mut lua = Lua::new_with_libs(sandboxed_std_libs())
            .map_err(|error| map_luau_error(&mod_name, "vm creation", error))?;

        // `print` de los scripts: hook del servidor o tracing.
        match config.print_hook() {
            Some(hook) => lua.set_output(move |bytes| {
                hook(&normalize_print(bytes));
                Ok(())
            }),
            None => lua.set_output(|bytes| {
                tracing::info!(target: "lmods::print", "{}", normalize_print(bytes));
                Ok(())
            }),
        }

        let pending: Arc<Mutex<Vec<(ModCommand, Capability)>>> = Arc::new(Mutex::new(Vec::new()));
        let capabilities: Vec<Capability> = manifest.capabilities.clone();

        // Tabla `host` expuesta a los scripts (solo lectura).
        let host_table = lua
            .create_table()
            .map_err(|error| map_luau_error(&mod_name, "host table", error))?;

        // host.command(nombre, ...) — parsea y encola la orden.
        {
            let queue = Arc::clone(&pending);
            let caps = capabilities.clone();
            let owner = mod_name.clone();
            host_table
                .set(
                    "command",
                    luau::function!(move |_lua, name: String, ..rest| {
                        let mut args = Vec::with_capacity(rest.len());
                        for value in rest.iter() {
                            args.push(value?);
                        }
                        let command = parse_command(&name, &args).map_err(luau::Error::runtime)?;
                        let capability = command.capability();
                        if !caps.contains(&capability) {
                            tracing::warn!(
                                mod = %owner,
                                command = %name,
                                capability = %capability,
                                "command denied: missing capability (not enqueued)"
                            );
                            return Ok(());
                        }
                        let mut queue = queue
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        queue.push((command, capability));
                        Ok(())
                    }),
                )
                .map_err(|error| map_luau_error(&mod_name, "host.command", error))?;
        }

        // host.query(nombre, ...) — consulta síncrona con capacidad.
        {
            let host = Arc::clone(&host);
            let caps = capabilities.clone();
            let owner = mod_name.clone();
            host_table
                .set(
                    "query",
                    luau::function!(move |lua, name: String, ..rest| {
                        let mut args = Vec::with_capacity(rest.len());
                        for value in rest.iter() {
                            args.push(value?);
                        }
                        let query = parse_query(&name, &args).map_err(luau::Error::runtime)?;
                        if let Some(capability) = query.capability() {
                            if !caps.contains(&capability) {
                                tracing::warn!(
                                    mod = %owner,
                                    query = %name,
                                    capability = %capability,
                                    "query denied: missing capability"
                                );
                                return Ok(Value::Nil);
                            }
                        }
                        match host.query(&owner, &query) {
                            ModQueryResult::Node(content) => {
                                Ok(Value::String(lua.create_string(content)?))
                            }
                            ModQueryResult::NotFound | ModQueryResult::Denied(_) => Ok(Value::Nil),
                            ModQueryResult::Time(seconds) => Ok(Value::Number(f64::from(seconds))),
                            // Puente de gameplay: el listado de stacks se
                            // entrega como una tabla array de entradas
                            // `{ item = string, count = integer }` (índice
                            // 1-based, como toda tabla array en Luau). Un
                            // jugador sin inventario → tabla vacía (nunca
                            // nil: la consulta siempre responde).
                            ModQueryResult::Inventory(stacks) => {
                                let table = lua.create_table()?;
                                for (item, count) in &stacks {
                                    let entry = lua.create_table()?;
                                    entry.set("item", item.as_str())?;
                                    entry.set("count", i64::from(*count))?;
                                    table.push(entry)?;
                                }
                                Ok(Value::Table(table))
                            }
                            // Ola A3: el estado de la entidad se entrega como
                            // una tabla de campos planos (name/kind/x/y/z/
                            // vx/vy/vz/health/on_ground), legible directo
                            // desde el script.
                            ModQueryResult::Entity(state) => {
                                let table = lua.create_table()?;
                                table.set("name", state.name.as_str())?;
                                table.set("kind", state.kind.as_str())?;
                                table.set("x", i64::from(state.pos.x))?;
                                table.set("y", i64::from(state.pos.y))?;
                                table.set("z", i64::from(state.pos.z))?;
                                table.set("vx", f64::from(state.vel.x))?;
                                table.set("vy", f64::from(state.vel.y))?;
                                table.set("vz", f64::from(state.vel.z))?;
                                table.set("health", i64::from(state.health))?;
                                table.set("on_ground", state.on_ground)?;
                                Ok(Value::Table(table))
                            }
                            // Fase 13: metadatos de nodo y clima, no mapeados
                            // a un valor Luau simple; se devuelven nil.
                            ModQueryResult::NodeMetadata(_) => Ok(Value::Nil),
                            ModQueryResult::Weather(_) => Ok(Value::Nil),
                            // Fase 14: ítems, no mapeados a un valor Luau
                            // simple en el ABI WASM/Luau; se devuelven nil.
                            ModQueryResult::Item(_) => Ok(Value::Nil),
                            ModQueryResult::ItemDrop(_) => Ok(Value::Nil),
                            // Fase 16: versión de API como número.
                            ModQueryResult::ApiVersion(version) => {
                                Ok(Value::Number(version as f64))
                            }
                        }
                    }),
                )
                .map_err(|error| map_luau_error(&mod_name, "host.query", error))?;
        }

        host_table
            .set_readonly(true)
            .map_err(|error| map_luau_error(&mod_name, "host table readonly", error))?;
        lua.globals()
            .map_err(|error| map_luau_error(&mod_name, "host global", error))?
            .set("host", host_table)
            .map_err(|error| map_luau_error(&mod_name, "host global", error))?;

        // Sandbox: desde aquí la base de cada script (globales originales,
        // incluida la tabla `host`) es inmutable; las escrituras son locales.
        lua.sandbox(true)
            .map_err(|error| map_luau_error(&mod_name, "sandbox", error))?;

        // Presupuesto de instrucciones por llamada de nivel superior.
        let budget_used = Arc::new(AtomicU64::new(0));
        let budget = config.instruction_budget;
        let used = Arc::clone(&budget_used);
        lua.set_interrupt_handler(
            InterruptHooks::new()
                .set_mode(InterruptMode::Continuous)
                .on_execution(move |_| {
                    let consumed = used.fetch_add(1, Ordering::Relaxed) + 1;
                    if consumed > budget {
                        Ok(InterruptAction::Break)
                    } else {
                        Ok(InterruptAction::Continue)
                    }
                }),
        );
        let interrupt = lua.interrupt_handle();

        // Carga y ejecución de cada script en su entorno sandboxed aislado.
        let mut handlers = ScriptHandlers::default();
        for (script_name, code) in codes {
            let context = format!("script load '{script_name}'");
            budget_used.store(0, Ordering::Relaxed);
            // El thread sandboxed se enlaza a una variable: el `Value`
            // devuelto por el chunk presta su vida al thread que lo corrió.
            let thread = lua
                .load(code)
                .set_name(format!("@{script_name}"))
                .into_sandboxed()
                .map_err(|error| map_luau_error(&mod_name, &context, error))?
                .into_thread();
            let result: Value<'_> = thread
                .resume(())
                .map_err(|error| map_luau_error(&mod_name, &context, error))?;
            if let Value::Table(table) = &result {
                handlers.install(&lua, &mod_name, script_name, table)?;
            }
        }

        Ok(Self {
            mod_name,
            lua,
            capabilities,
            host,
            pending,
            budget_used,
            interrupt,
            handlers,
        })
    }

    /// Nombre del mod de esta instancia.
    pub fn mod_name(&self) -> &str {
        &self.mod_name
    }

    /// Pide la interrupción de la ejecución actual del VM (desde cualquier
    /// hilo). La llamada en curso aborta con [`Error::BudgetExhausted`]; el
    /// mod sigue vivo. Útil para el servidor: un mod que se colgó no puede
    /// tumbar el tick.
    pub fn request_interrupt(&self) {
        self.interrupt.request();
    }

    /// Reinicia el contador del presupuesto para una nueva llamada.
    fn reset_budget(&self) {
        self.budget_used.store(0, Ordering::Relaxed);
    }

    /// Recupera un handler enraizado y lo llama con el contexto dado.
    ///
    /// El handler se conduce como coroutine (`into_thread` + `resume`), no
    /// con `Function::call`: una llamada Rust→Lua directa establece una
    /// frontera de C-call que el `Break` de interrupción no puede desfacer
    /// (el presupuesto fallaría con "attempt to break across
    /// metamethod/C-call boundary"). `resume` da una frontera limpia.
    ///
    /// Limitación documentada: un handler que haga `coroutine.yield`
    /// termina el despacho sin error (la coroutine queda en yield); los
    /// handlers de ciclo de vida no deben ceder.
    fn call_handler(&self, event: &ModEvent, args: HandlerArgs) -> Result<()> {
        let Some(key) = self.handlers.get(event) else {
            return Ok(()); // Script sin este handler: no-op.
        };
        let context = format!("event {}", event.name());
        let function: Function<'_> = self
            .lua
            .registry_value(key)
            .map_err(|error| map_luau_error(&self.mod_name, &context, error))?;
        self.reset_budget();
        let thread = function
            .into_thread()
            .map_err(|error| map_luau_error(&self.mod_name, &context, error))?;
        let result = match args {
            HandlerArgs::None => thread.resume::<()>(()),
            // Los numéricos viajan como `f64` (Luau `NUMBER`), no como
            // enteros: el `==` del VM es estricto con la etiqueta y los
            // literales de los scripts son `NUMBER` (ver la nota de la
            // cabecera del módulo). `i16`/`u16` son exactos en `f64`.
            HandlerArgs::Pos((x, y, z)) => thread.resume::<()>((x as f64, y as f64, z as f64)),
            HandlerArgs::NodeChange {
                x,
                y,
                z,
                old,
                new,
                player,
            } => {
                thread.resume::<()>((x as f64, y as f64, z as f64, old as f64, new as f64, player))
            }
            // Ola A3: on_entity_tick(name, x, y, z, on_ground, health).
            HandlerArgs::EntityTick {
                name,
                x,
                y,
                z,
                on_ground,
                health,
            } => {
                thread.resume::<()>((name, x as f64, y as f64, z as f64, on_ground, health as f64))
            }
            // Ola A3: on_damage(name, amount, health).
            HandlerArgs::EntityDamage {
                name,
                amount,
                health,
            } => thread.resume::<()>((name, amount as f64, health as f64)),
            // Ola A3: on_engine_hook(subsystem, hook, target).
            HandlerArgs::EngineHook {
                subsystem,
                hook,
                target,
            } => thread.resume::<()>((subsystem, hook, target)),
            // Ola A4: handlers de capa visual 2.
            HandlerArgs::TextureLoaded { pack } => thread.resume::<()>((pack,)),
            HandlerArgs::ModelLoaded { id } => thread.resume::<()>((id,)),
            HandlerArgs::ParticleEmitted { id } => thread.resume::<()>((id as f64,)),
            HandlerArgs::FormEvent { form_id, element } => thread.resume::<()>((form_id, element)),
            HandlerArgs::CameraMoved { id } => thread.resume::<()>((id,)),
        };
        result.map_err(|error| map_luau_error(&self.mod_name, &context, error))
    }
}

/// Argumentos con los que se invoca un handler de evento (ola A2b/A3).
///
/// Los campos numéricos son `i64` (ancho del origen: coords `i16`/`i32` y
/// ids `u16` caben exactos); [`LuauInstance::call_handler`] los convierte a
/// `f64` al empujarlos a la pila del VM (ver la nota de la cabecera).
enum HandlerArgs {
    None,
    Pos((i64, i64, i64)),
    NodeChange {
        x: i64,
        y: i64,
        z: i64,
        old: i64,
        new: i64,
        player: String,
    },
    EntityTick {
        name: String,
        x: i64,
        y: i64,
        z: i64,
        on_ground: bool,
        health: u16,
    },
    EntityDamage {
        name: String,
        amount: u16,
        health: u16,
    },
    /// Ola A3: engine hook (subsystem, hook, target).
    EngineHook {
        subsystem: String,
        hook: String,
        target: Option<String>,
    },
    /// Ola A4: capa visual 2.
    TextureLoaded {
        pack: String,
    },
    ModelLoaded {
        id: String,
    },
    ParticleEmitted {
        id: u64,
    },
    FormEvent {
        form_id: String,
        element: String,
    },
    CameraMoved {
        id: String,
    },
}

impl ModInstance for LuauInstance {
    fn dispatch_event(&mut self, event: &ModEvent) -> Result<()> {
        match event {
            ModEvent::Timer { pos } | ModEvent::Generate { pos } => self.call_handler(
                event,
                HandlerArgs::Pos((i64::from(pos.x), i64::from(pos.y), i64::from(pos.z))),
            ),
            ModEvent::NodeChange {
                pos,
                old,
                new,
                player,
            } => self.call_handler(
                event,
                HandlerArgs::NodeChange {
                    x: i64::from(pos.x),
                    y: i64::from(pos.y),
                    z: i64::from(pos.z),
                    old: i64::from(*old),
                    new: i64::from(*new),
                    player: player.clone(),
                },
            ),
            // Ola A3: eventos de entidad (IA / daño).
            ModEvent::EntityTick {
                name,
                pos,
                on_ground,
                health,
            } => self.call_handler(
                event,
                HandlerArgs::EntityTick {
                    name: name.clone(),
                    x: i64::from(pos.x),
                    y: i64::from(pos.y),
                    z: i64::from(pos.z),
                    on_ground: *on_ground,
                    health: *health,
                },
            ),
            ModEvent::EntityDamage {
                name,
                amount,
                health,
            } => self.call_handler(
                event,
                HandlerArgs::EntityDamage {
                    name: name.clone(),
                    amount: *amount,
                    health: *health,
                },
            ),
            ModEvent::EngineHook {
                subsystem,
                hook,
                target,
            } => self.call_handler(
                event,
                HandlerArgs::EngineHook {
                    subsystem: subsystem.clone(),
                    hook: hook.clone(),
                    target: target.clone(),
                },
            ),
            // Ola A4: capa visual 2.
            ModEvent::TextureLoaded { pack } => self.call_handler(
                event,
                HandlerArgs::TextureLoaded {
                    pack: pack.0.clone(),
                },
            ),
            ModEvent::ModelLoaded { id } => {
                self.call_handler(event, HandlerArgs::ModelLoaded { id: id.0.clone() })
            }
            ModEvent::ParticleEmitted { id } => {
                self.call_handler(event, HandlerArgs::ParticleEmitted { id: id.0 })
            }
            ModEvent::FormEvent { form_id, element } => self.call_handler(
                event,
                HandlerArgs::FormEvent {
                    form_id: form_id.0.clone(),
                    element: element.0.clone(),
                },
            ),
            ModEvent::CameraMoved { id } => {
                self.call_handler(event, HandlerArgs::CameraMoved { id: id.0.clone() })
            }
            _ => self.call_handler(event, HandlerArgs::None),
        }
    }

    fn run_query(&mut self, query: &ModQuery) -> Result<ModQueryResult> {
        if let Some(capability) = query.capability() {
            if !self.capabilities.contains(&capability) {
                tracing::warn!(
                    mod = %self.mod_name,
                    capability = %capability,
                    "query denied: missing capability"
                );
                return Ok(ModQueryResult::Denied(capability));
            }
        }
        Ok(self.host.query(&self.mod_name, query))
    }

    fn drain_commands(&mut self) -> Vec<(ModCommand, Capability)> {
        let mut queue = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut queue)
    }
}

/// Convierte un `luau::Error` en `Error` de `lmods`, distinguiendo la
/// interrupción por presupuesto.
fn map_luau_error(mod_name: &str, context: &str, error: luau::Error) -> Error {
    match error {
        luau::Error::Interrupted => Error::BudgetExhausted {
            mod_name: mod_name.to_string(),
            context: context.to_string(),
        },
        other => Error::Luau {
            mod_name: mod_name.to_string(),
            message: other.to_string(),
        },
    }
}

/// Normaliza la salida cruda de `print` (quita saltos de línea finales).
fn normalize_print(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches(['\n', '\r'])
        .to_string()
}

/// Parsea una orden desde la llamada `host.command(nombre, ...)`.
///
/// Errores con mensajes claros: el callback los convierte en error Luau
/// (capturable con `pcall` en el script).
fn parse_command(name: &str, args: &[Value<'_>]) -> std::result::Result<ModCommand, String> {
    match name {
        "set_node" => {
            let pos = parse_pos(args, 0)?;
            let content = parse_string(args, 3, "set_node")?;
            Ok(ModCommand::SetNode { pos, content })
        }
        "chat" => Ok(ModCommand::Chat {
            message: parse_string(args, 0, "chat")?,
        }),
        "log" => Ok(ModCommand::Log {
            message: parse_string(args, 0, "log")?,
        }),
        "schedule_timer" => {
            let pos = parse_pos(args, 0)?;
            let delay = args
                .get(3)
                .and_then(value_to_f32)
                .filter(|delay| delay.is_finite() && *delay > 0.0)
                .ok_or("schedule_timer expects (x, y, z, delay: number > 0)")?;
            Ok(ModCommand::ScheduleTimer { pos, delay })
        }
        // Puente de gameplay (lo consume lserver): la lista viaja por
        // NOMBRE ("main"/"craft"; el host la resuelve y deniega lo demás,
        // mismo patrón que el content de set_node). El slot opcional de
        // inventory_add llena el grid de crafteo un ítem por celda.
        "inventory_add" => {
            let player = parse_string(args, 0, "inventory_add")?;
            let item = parse_string(args, 1, "inventory_add")?;
            let count = parse_count(args, 2, "inventory_add")?;
            let list = parse_string(args, 3, "inventory_add")?;
            let slot = if args.len() > 4 {
                Some(parse_slot(args, 4, "inventory_add")?)
            } else {
                None
            };
            Ok(ModCommand::InventoryAdd {
                player,
                item,
                count,
                list,
                slot,
            })
        }
        "inventory_remove" => {
            let player = parse_string(args, 0, "inventory_remove")?;
            let item = parse_string(args, 1, "inventory_remove")?;
            let count = parse_count(args, 2, "inventory_remove")?;
            let list = parse_string(args, 3, "inventory_remove")?;
            Ok(ModCommand::InventoryRemove {
                player,
                item,
                count,
                list,
            })
        }
        "craft" => Ok(ModCommand::Craft {
            player: parse_string(args, 0, "craft")?,
        }),
        // Ola A3: física y entidades (host: lserver / landroid contra lphys).
        "set_physics" => {
            let target = parse_string(args, 0, "set_physics")?;
            let gravity = parse_f32(args, 1, "set_physics")?;
            let jump = parse_f32(args, 2, "set_physics")?;
            let speed = parse_f32(args, 3, "set_physics")?;
            let flying = parse_bool(args, 4, "set_physics")?;
            Ok(ModCommand::SetPhysics {
                target,
                gravity,
                jump,
                speed,
                flying,
            })
        }
        "spawn_entity" => {
            let name = parse_string(args, 0, "spawn_entity")?;
            let kind = parse_string(args, 1, "spawn_entity")?;
            let pos = parse_pos(args, 2)?;
            Ok(ModCommand::SpawnEntity { name, kind, pos })
        }
        "remove_entity" => Ok(ModCommand::RemoveEntity {
            name: parse_string(args, 0, "remove_entity")?,
        }),
        "teleport_entity" => {
            let name = parse_string(args, 0, "teleport_entity")?;
            let pos = parse_pos(args, 1)?;
            Ok(ModCommand::TeleportEntity { name, pos })
        }
        "set_entity_velocity" => {
            let name = parse_string(args, 0, "set_entity_velocity")?;
            let (vx, vy, vz) = parse_vec3(args, 1, "set_entity_velocity")?;
            Ok(ModCommand::SetEntityVelocity { name, vx, vy, vz })
        }
        "damage_entity" => {
            let name = parse_string(args, 0, "damage_entity")?;
            let amount = parse_count(args, 1, "damage_entity")?;
            Ok(ModCommand::DamageEntity { name, amount })
        }
        // Ola A3: engine hooks (peligrosas, gated por consentimiento).
        "register_engine_hook" => {
            let subsystem = parse_string(args, 0, "register_engine_hook")?;
            let hook = parse_string(args, 1, "register_engine_hook")?;
            Ok(ModCommand::RegisterEngineHook { subsystem, hook })
        }
        // Ola A4: capa visual 2. Las estructuras anidadas viajan como tablas
        // Luau con campos por nombre (ver la doc de cada `parse_*`).
        "set_texture_pack" => {
            let value = args
                .first()
                .ok_or("set_texture_pack expects a pack table argument")?;
            Ok(ModCommand::SetTexturePack {
                pack: parse_texture_pack(value)?,
            })
        }
        "set_model" => {
            let value = args
                .first()
                .ok_or("set_model expects a model table argument")?;
            Ok(ModCommand::SetModel {
                model: parse_model_def(value)?,
            })
        }
        "set_particle_pack" => {
            let value = args
                .first()
                .ok_or("set_particle_pack expects a pack table argument")?;
            Ok(ModCommand::SetParticlePack {
                pack: parse_particle_pack(value)?,
            })
        }
        "set_ui_form" => {
            let value = args
                .first()
                .ok_or("set_ui_form expects a form table argument")?;
            Ok(ModCommand::SetUiForm {
                form: parse_form_def(value)?,
            })
        }
        "create_camera" => {
            let id = crate::api::CameraId(parse_string(args, 0, "create_camera")?);
            let mode_value = args
                .get(1)
                .ok_or("create_camera expects (id, mode[, projection_table])")?;
            let mode = parse_camera_mode(mode_value, "create_camera.mode")?;
            let projection = match args.get(2) {
                Some(value) if !matches!(value, Value::Nil) => parse_projection(value)?,
                _ => ProjectionDef {
                    fov_deg: 70.0,
                    near: 0.1,
                    far: 500.0,
                    aspect_ratio: 16.0 / 9.0,
                },
            };
            Ok(ModCommand::CreateCamera {
                id,
                mode,
                projection,
            })
        }
        "update_camera" => {
            let id = crate::api::CameraId(parse_string(args, 0, "update_camera")?);
            // Dos formas: tablas `(id, {x,y,z}, {x,y,z,w})` o números
            // `(id, x, y, z[, qx, qy, qz, qw])`.
            let (position, rotation) = match args.get(1) {
                Some(Value::Table(_)) => {
                    let value = &args[1];
                    let pos = vec3_from_value(value, "update_camera.position", [0.0; 3])?;
                    // La rotación es opcional (identidad por defecto).
                    let rot = match args.get(2) {
                        Some(v) if !matches!(v, Value::Nil) => {
                            quat_from_value(v, "update_camera.rotation", [0.0, 0.0, 0.0, 1.0])?
                        }
                        _ => [0.0, 0.0, 0.0, 1.0],
                    };
                    (pos, rot)
                }
                Some(_) => {
                    let x = parse_f32(args, 1, "update_camera")?;
                    let y = parse_f32(args, 2, "update_camera")?;
                    let z = parse_f32(args, 3, "update_camera")?;
                    let rotation = if args.len() > 4 {
                        [
                            parse_f32(args, 4, "update_camera")?,
                            parse_f32(args, 5, "update_camera")?,
                            parse_f32(args, 6, "update_camera")?,
                            parse_f32(args, 7, "update_camera")?,
                        ]
                    } else {
                        [0.0, 0.0, 0.0, 1.0]
                    };
                    ([x, y, z], rotation)
                }
                None => return Err("update_camera expects (id, position, rotation)".into()),
            };
            Ok(ModCommand::UpdateCamera {
                id,
                position: V3F::new(position[0], position[1], position[2]),
                rotation,
            })
        }
        "bind_camera_to_entity" => {
            let id = crate::api::CameraId(parse_string(args, 0, "bind_camera_to_entity")?);
            let entity = parse_string(args, 1, "bind_camera_to_entity")?;
            let distance = parse_f32(args, 2, "bind_camera_to_entity")?;
            Ok(ModCommand::BindCameraToEntity {
                id,
                entity,
                distance,
            })
        }
        "register_camera_sequence" => {
            let value = args
                .first()
                .ok_or("register_camera_sequence expects a sequence table argument")?;
            Ok(ModCommand::RegisterCameraSequence {
                sequence: parse_camera_sequence(value)?,
            })
        }
        "start_camera_sequence" => {
            let id = crate::api::CameraId(parse_string(args, 0, "start_camera_sequence")?);
            let sequence_name = parse_string(args, 1, "start_camera_sequence")?;
            Ok(ModCommand::StartCameraSequence { id, sequence_name })
        }
        "spawn_emitter" => {
            let value = args
                .first()
                .ok_or("spawn_emitter expects an emitter table argument")?;
            let table = table_from_value(value, "spawn_emitter")?;
            Ok(ModCommand::SpawnEmitter {
                def: parse_emitter_def(table, "spawn_emitter", EmitterId(0))?,
            })
        }
        "remove_emitter" => {
            let raw = args
                .first()
                .and_then(value_to_i64)
                .filter(|id| *id >= 0)
                .ok_or("remove_emitter expects a non-negative integer emitter id")?;
            Ok(ModCommand::RemoveEmitter {
                id: EmitterId(raw as u64),
            })
        }
        "open_form" => Ok(ModCommand::OpenForm {
            form_id: crate::api::FormId(parse_string(args, 0, "open_form")?),
            player: parse_string(args, 1, "open_form")?,
        }),
        "close_form" => Ok(ModCommand::CloseForm {
            form_id: crate::api::FormId(parse_string(args, 0, "close_form")?),
            player: parse_string(args, 1, "close_form")?,
        }),
        "set_postprocess_effect" => Ok(ModCommand::SetPostprocessEffect {
            wgsl: parse_string(args, 0, "set_postprocess_effect")?,
        }),
        other => Err(format!("unknown command '{other}'")),
    }
}

/// Parsea una consulta desde la llamada `host.query(nombre, ...)`.
fn parse_query(name: &str, args: &[Value<'_>]) -> std::result::Result<ModQuery, String> {
    match name {
        "get_node" => {
            let pos = parse_pos(args, 0)?;
            Ok(ModQuery::GetNode { pos })
        }
        "get_time" => Ok(ModQuery::GetTime),
        "get_inventory" => Ok(ModQuery::GetInventory {
            player: parse_string(args, 0, "get_inventory")?,
        }),
        // Ola A3: estado de una entidad.
        "get_entity" => Ok(ModQuery::GetEntity {
            name: parse_string(args, 0, "get_entity")?,
        }),
        other => Err(format!("unknown query '{other}'")),
    }
}

/// Lee tres coordenadas enteras desde `args[at..]` y las valida en rango
/// `i16` (las coordenadas de bloque son `i16`). Estricto: un número con
/// parte fraccionaria (`1.5`) es error, no se trunca.
fn parse_pos(args: &[Value<'_>], at: usize) -> std::result::Result<V3S, String> {
    let mut coords = [0i16; 3];
    for (index, slot) in coords.iter_mut().enumerate() {
        let value = args.get(at + index).and_then(value_to_i64).ok_or_else(|| {
            format!(
                "expected an integer coordinate at argument {}",
                at + index + 1
            )
        })?;
        *slot = i16::try_from(value)
            .map_err(|_| format!("coordinate {value} is out of range for an i16 position"))?;
    }
    Ok(V3S::new(coords[0], coords[1], coords[2]))
}

/// Lee un argumento de texto desde `args[at..]`.
fn parse_string(args: &[Value<'_>], at: usize, what: &str) -> std::result::Result<String, String> {
    let value = args
        .get(at)
        .and_then(Value::as_string)
        .ok_or_else(|| format!("{what} expects a string argument"))?;
    value
        .to_str()
        .map(str::to_string)
        .map_err(|error| format!("{what} expects a string argument: {error}"))
}

/// Lee una cantidad de ítems (entero exacto en `1..=u16::MAX`) desde
/// `args[at..]` (puente de gameplay).
fn parse_count(args: &[Value<'_>], at: usize, what: &str) -> std::result::Result<u16, String> {
    let value = args
        .get(at)
        .and_then(value_to_i64)
        .ok_or_else(|| format!("{what} expects an integer count at argument {}", at + 1))?;
    if value < 1 {
        return Err(format!("{what} count must be at least 1 (got {value})"));
    }
    u16::try_from(value).map_err(|_| format!("{what} count {value} is out of range (1..=65535)"))
}

/// Lee un índice de slot (entero exacto en `0..=u16::MAX`) desde
/// `args[at..]` (puente de gameplay; el slot 0 es válido).
fn parse_slot(args: &[Value<'_>], at: usize, what: &str) -> std::result::Result<u16, String> {
    let value = args
        .get(at)
        .and_then(value_to_i64)
        .ok_or_else(|| format!("{what} expects an integer slot at argument {}", at + 1))?;
    if value < 0 {
        return Err(format!("{what} slot must not be negative (got {value})"));
    }
    u16::try_from(value).map_err(|_| format!("{what} slot {value} is out of range (0..=65535)"))
}

/// Convierte un valor Luau (entero o número) a `f32`.
fn value_to_f32(value: &Value<'_>) -> Option<f32> {
    match value {
        Value::Integer(integer) => Some(*integer as f32),
        Value::Number(float) => Some(*float as f32),
        _ => None,
    }
}

/// Lee un número finito (`f32`) desde `args[at..]` (ola A3: física/velocidad).
fn parse_f32(args: &[Value<'_>], at: usize, what: &str) -> std::result::Result<f32, String> {
    let value = args
        .get(at)
        .and_then(value_to_f32)
        .filter(|f| f.is_finite())
        .ok_or_else(|| format!("{what} expects a finite number at argument {}", at + 1))?;
    Ok(value)
}

/// Lee un booleano desde `args[at..]` (ola A3: `flying`).
fn parse_bool(args: &[Value<'_>], at: usize, what: &str) -> std::result::Result<bool, String> {
    match args.get(at) {
        Some(Value::Boolean(b)) => Ok(*b),
        _ => Err(format!("{what} expects a boolean at argument {}", at + 1)),
    }
}

/// Lee tres números finitos (un vector `f32`) desde `args[at..]` (ola A3:
/// velocidad de entidad).
fn parse_vec3(
    args: &[Value<'_>],
    at: usize,
    what: &str,
) -> std::result::Result<(f32, f32, f32), String> {
    let x = parse_f32(args, at, what)?;
    let y = parse_f32(args, at + 1, what)?;
    let z = parse_f32(args, at + 2, what)?;
    Ok((x, y, z))
}

/// Convierte un valor Luau a `i64` solo si es exactamente entero
/// (`Value::as_i32` truncaría `1.5` a `1`; aquí eso es error).
fn value_to_i64(value: &Value<'_>) -> Option<i64> {
    match value {
        Value::Integer(integer) => Some(*integer),
        Value::Number(float) if float.is_finite() && float.fract() == 0.0 => Some(*float as i64),
        _ => None,
    }
}

// -- Ola A4: lectores de tablas Luau para los comandos visuales ------------

/// Extrae la tabla de un `Value` con un error claro si no lo es.
fn table_from_value<'a, 'lua>(
    value: &'a Value<'lua>,
    what: &str,
) -> std::result::Result<&'a Table<'lua>, String> {
    value
        .as_table()
        .ok_or_else(|| format!("{what} expects a table (got {})", value.type_name()))
}

/// Lee un campo de tabla; `Ok(None)` si está ausente o es `nil`.
fn field_value_opt<'lua>(
    table: &Table<'lua>,
    key: &str,
    what: &str,
) -> std::result::Result<Option<Value<'lua>>, String> {
    let value = table
        .get::<Value>(key)
        .map_err(|error| format!("{what}.{key}: {error}"))?;
    if matches!(value, Value::Nil) {
        Ok(None)
    } else {
        Ok(Some(value))
    }
}

/// Lee un campo de tabla que debe ser una tabla (o `nil`/ausente).
fn field_table<'lua>(
    table: &Table<'lua>,
    key: &str,
    what: &str,
) -> std::result::Result<Option<Table<'lua>>, String> {
    match field_value_opt(table, key, what)? {
        None => Ok(None),
        Some(Value::Table(inner)) => Ok(Some(inner)),
        Some(other) => Err(format!(
            "{what}.{key} must be a table (got {})",
            other.type_name()
        )),
    }
}

/// Lee un campo de tabla como array Luau (índices 1..n). Ausente → vacío.
fn field_values<'lua>(
    table: &Table<'lua>,
    key: &str,
    what: &str,
) -> std::result::Result<Vec<Value<'lua>>, String> {
    match field_value_opt(table, key, what)? {
        None => Ok(Vec::new()),
        Some(Value::Table(array)) => {
            let mut values = Vec::new();
            for item in array.sequence_values::<Value>() {
                values.push(item.map_err(|error| format!("{what}.{key}: {error}"))?);
            }
            Ok(values)
        }
        Some(other) => Err(format!(
            "{what}.{key} must be an array table (got {})",
            other.type_name()
        )),
    }
}

fn field_string_opt(
    table: &Table<'_>,
    key: &str,
    what: &str,
) -> std::result::Result<Option<String>, String> {
    match field_value_opt(table, key, what)? {
        None => Ok(None),
        Some(Value::String(text)) => match text.to_str() {
            Ok(text) => Ok(Some(text.to_string())),
            Err(error) => Err(format!("{what}.{key}: {error}")),
        },
        Some(other) => Err(format!(
            "{what}.{key} must be a string (got {})",
            other.type_name()
        )),
    }
}

fn field_string(table: &Table<'_>, key: &str, what: &str) -> std::result::Result<String, String> {
    field_string_opt(table, key, what)?.ok_or_else(|| format!("{what}.{key} is required"))
}

fn number_value(value: &Value<'_>, what: &str) -> std::result::Result<f32, String> {
    match value {
        Value::Integer(integer) => Ok(*integer as f32),
        Value::Number(number) if number.is_finite() => Ok(*number as f32),
        Value::Number(_) => Err(format!("{what} must be a finite number")),
        other => Err(format!(
            "{what} must be a number (got {})",
            other.type_name()
        )),
    }
}

fn field_f32_opt(
    table: &Table<'_>,
    key: &str,
    what: &str,
) -> std::result::Result<Option<f32>, String> {
    match field_value_opt(table, key, what)? {
        None => Ok(None),
        Some(value) => number_value(&value, &format!("{what}.{key}")).map(Some),
    }
}

fn field_f32(
    table: &Table<'_>,
    key: &str,
    what: &str,
    default: f32,
) -> std::result::Result<f32, String> {
    Ok(field_f32_opt(table, key, what)?.unwrap_or(default))
}

fn field_f32_required(
    table: &Table<'_>,
    key: &str,
    what: &str,
) -> std::result::Result<f32, String> {
    field_f32_opt(table, key, what)?.ok_or_else(|| format!("{what}.{key} is required"))
}

fn field_i64_opt(
    table: &Table<'_>,
    key: &str,
    what: &str,
) -> std::result::Result<Option<i64>, String> {
    match field_value_opt(table, key, what)? {
        None => Ok(None),
        Some(value) => value_to_i64(&value)
            .map(Some)
            .ok_or_else(|| format!("{what}.{key} must be an integer")),
    }
}

fn field_u32_opt(
    table: &Table<'_>,
    key: &str,
    what: &str,
) -> std::result::Result<Option<u32>, String> {
    match field_i64_opt(table, key, what)? {
        None => Ok(None),
        Some(value) => u32::try_from(value)
            .map(Some)
            .map_err(|_| format!("{what}.{key} must be a non-negative 32-bit integer")),
    }
}

fn field_u32(table: &Table<'_>, key: &str, what: &str) -> std::result::Result<u32, String> {
    field_u32_opt(table, key, what)?.ok_or_else(|| format!("{what}.{key} is required"))
}

fn field_u64_opt(
    table: &Table<'_>,
    key: &str,
    what: &str,
) -> std::result::Result<Option<u64>, String> {
    match field_i64_opt(table, key, what)? {
        None => Ok(None),
        Some(value) => u64::try_from(value)
            .map(Some)
            .map_err(|_| format!("{what}.{key} must be a non-negative integer")),
    }
}

fn field_i32(table: &Table<'_>, key: &str, what: &str) -> std::result::Result<i32, String> {
    let value =
        field_i64_opt(table, key, what)?.ok_or_else(|| format!("{what}.{key} is required"))?;
    i32::try_from(value).map_err(|_| format!("{what}.{key} must be a 32-bit integer"))
}

fn field_bool(
    table: &Table<'_>,
    key: &str,
    what: &str,
    default: bool,
) -> std::result::Result<bool, String> {
    match field_value_opt(table, key, what)? {
        None => Ok(default),
        Some(Value::Boolean(flag)) => Ok(flag),
        Some(other) => Err(format!(
            "{what}.{key} must be a boolean (got {})",
            other.type_name()
        )),
    }
}

/// Vector de 3 números: tabla array `{x, y, z}` o tabla con campos `x/y/z`.
fn vec3_from_value(
    value: &Value<'_>,
    what: &str,
    default: [f32; 3],
) -> std::result::Result<[f32; 3], String> {
    if matches!(value, Value::Nil) {
        return Ok(default);
    }
    let table = table_from_value(value, what)?;
    let first = table
        .get::<Value>(1)
        .map_err(|error| format!("{what}: {error}"))?;
    if !matches!(first, Value::Nil) {
        let x = number_value(&first, &format!("{what}[1]"))?;
        let y_value = table
            .get::<Value>(2)
            .map_err(|error| format!("{what}: {error}"))?;
        let z_value = table
            .get::<Value>(3)
            .map_err(|error| format!("{what}: {error}"))?;
        let y = number_value(&y_value, &format!("{what}[2]"))?;
        let z = number_value(&z_value, &format!("{what}[3]"))?;
        return Ok([x, y, z]);
    }
    let missing = || format!("{what} needs an array of 3 numbers or fields x, y, z");
    let x = field_f32_opt(table, "x", what)?.ok_or_else(missing)?;
    let y = field_f32_opt(table, "y", what)?.ok_or_else(missing)?;
    let z = field_f32_opt(table, "z", what)?.ok_or_else(missing)?;
    Ok([x, y, z])
}

/// Cuaternión `[x, y, z, w]`: tabla array `{x, y, z, w}` o campos `x/y/z/w`.
fn quat_from_value(
    value: &Value<'_>,
    what: &str,
    default: [f32; 4],
) -> std::result::Result<[f32; 4], String> {
    if matches!(value, Value::Nil) {
        return Ok(default);
    }
    let table = table_from_value(value, what)?;
    let first = table
        .get::<Value>(1)
        .map_err(|error| format!("{what}: {error}"))?;
    if !matches!(first, Value::Nil) {
        let x = number_value(&first, &format!("{what}[1]"))?;
        let y_value = table
            .get::<Value>(2)
            .map_err(|error| format!("{what}: {error}"))?;
        let z_value = table
            .get::<Value>(3)
            .map_err(|error| format!("{what}: {error}"))?;
        let w_value = table
            .get::<Value>(4)
            .map_err(|error| format!("{what}: {error}"))?;
        let y = number_value(&y_value, &format!("{what}[2]"))?;
        let z = number_value(&z_value, &format!("{what}[3]"))?;
        let w = number_value(&w_value, &format!("{what}[4]"))?;
        return Ok([x, y, z, w]);
    }
    let missing = || format!("{what} needs an array of 4 numbers or fields x, y, z, w");
    let x = field_f32_opt(table, "x", what)?.ok_or_else(missing)?;
    let y = field_f32_opt(table, "y", what)?.ok_or_else(missing)?;
    let z = field_f32_opt(table, "z", what)?.ok_or_else(missing)?;
    let w = field_f32_opt(table, "w", what)?.ok_or_else(missing)?;
    Ok([x, y, z, w])
}

/// Color RGBA: array de 3/4 números o campos `r/g/b/a` (alfa por defecto el
/// del `default`).
fn color_from_value(
    value: &Value<'_>,
    what: &str,
    default: [f32; 4],
) -> std::result::Result<[f32; 4], String> {
    if matches!(value, Value::Nil) {
        return Ok(default);
    }
    let table = table_from_value(value, what)?;
    let first = table
        .get::<Value>(1)
        .map_err(|error| format!("{what}: {error}"))?;
    if !matches!(first, Value::Nil) {
        let r = number_value(&first, &format!("{what}[1]"))?;
        let g_value = table
            .get::<Value>(2)
            .map_err(|error| format!("{what}: {error}"))?;
        let b_value = table
            .get::<Value>(3)
            .map_err(|error| format!("{what}: {error}"))?;
        let a_value = table
            .get::<Value>(4)
            .map_err(|error| format!("{what}: {error}"))?;
        let g = number_value(&g_value, &format!("{what}[2]"))?;
        let b = number_value(&b_value, &format!("{what}[3]"))?;
        let a = if matches!(a_value, Value::Nil) {
            default[3]
        } else {
            number_value(&a_value, &format!("{what}[4]"))?
        };
        return Ok([r, g, b, a]);
    }
    let missing = || format!("{what} needs an array [r, g, b] or fields r, g, b, a");
    let r = field_f32_opt(table, "r", what)?.ok_or_else(missing)?;
    let g = field_f32_opt(table, "g", what)?.ok_or_else(missing)?;
    let b = field_f32_opt(table, "b", what)?.ok_or_else(missing)?;
    let a = field_f32(table, "a", what, default[3])?;
    Ok([r, g, b, a])
}

/// Bytes de un asset: string Lua (bytes crudos) o array de enteros 0..=255.
fn bytes_from_value(value: &Value<'_>, what: &str) -> std::result::Result<Vec<u8>, String> {
    match value {
        Value::String(text) => Ok(text.as_bytes().to_vec()),
        Value::Table(table) => {
            let mut bytes = Vec::new();
            for item in table.sequence_values::<Value>() {
                let item = item.map_err(|error| format!("{what}: {error}"))?;
                let byte = value_to_i64(&item)
                    .filter(|byte| (0..=255).contains(byte))
                    .ok_or_else(|| {
                        format!("{what}: byte array elements must be integers in 0..=255")
                    })?;
                bytes.push(byte as u8);
            }
            Ok(bytes)
        }
        other => Err(format!(
            "{what} must be a string of bytes or an array of integers (got {})",
            other.type_name()
        )),
    }
}

fn opt_f32(
    table: Option<&Table<'_>>,
    key: &str,
    what: &str,
    default: f32,
) -> std::result::Result<f32, String> {
    match table {
        Some(table) => field_f32(table, key, what, default),
        None => Ok(default),
    }
}

fn opt_vec3(
    table: Option<&Table<'_>>,
    key: &str,
    what: &str,
    default: [f32; 3],
) -> std::result::Result<[f32; 3], String> {
    let Some(table) = table else {
        return Ok(default);
    };
    match field_value_opt(table, key, what)? {
        Some(raw) => vec3_from_value(&raw, &format!("{what}.{key}"), default),
        None => Ok(default),
    }
}

fn opt_quat(
    table: Option<&Table<'_>>,
    key: &str,
    what: &str,
    default: [f32; 4],
) -> std::result::Result<[f32; 4], String> {
    let Some(table) = table else {
        return Ok(default);
    };
    match field_value_opt(table, key, what)? {
        Some(raw) => quat_from_value(&raw, &format!("{what}.{key}"), default),
        None => Ok(default),
    }
}

fn opt_color(
    table: Option<&Table<'_>>,
    key: &str,
    what: &str,
    default: [f32; 4],
) -> std::result::Result<[f32; 4], String> {
    let Some(table) = table else {
        return Ok(default);
    };
    match field_value_opt(table, key, what)? {
        Some(raw) => color_from_value(&raw, &format!("{what}.{key}"), default),
        None => Ok(default),
    }
}

fn parse_rect_from_table(table: &Table<'_>, what: &str) -> std::result::Result<UiRect, String> {
    let x = field_f32(table, "x", what, 0.0)?;
    let y = field_f32(table, "y", what, 0.0)?;
    let width = field_f32_required(table, "width", what)?;
    let height = field_f32_required(table, "height", what)?;
    let relative = field_bool(table, "relative", what, true)?;
    Ok(UiRect {
        x,
        y,
        width,
        height,
        relative,
    })
}

fn opt_rect(
    table: Option<&Table<'_>>,
    key: &str,
    what: &str,
    default: UiRect,
) -> std::result::Result<UiRect, String> {
    let Some(table) = table else {
        return Ok(default);
    };
    match field_value_opt(table, key, what)? {
        Some(raw) => {
            let rect_what = format!("{what}.{key}");
            let rect_table = table_from_value(&raw, &rect_what)?;
            parse_rect_from_table(rect_table, &rect_what)
        }
        None => Ok(default),
    }
}

fn normalize_enum_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| !matches!(c, '_' | '-' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Índice de un enum por nombre (snake_case/kebab-case, insensible a
/// mayúsculas) o por número entero `0..names.len()`.
fn enum_index(value: &Value<'_>, what: &str, names: &[&str]) -> std::result::Result<usize, String> {
    match value {
        Value::String(text) => {
            let raw = text.to_str().map_err(|error| format!("{what}: {error}"))?;
            let normalized = normalize_enum_name(raw);
            names
                .iter()
                .position(|name| *name == normalized.as_str())
                .ok_or_else(|| {
                    format!(
                        "{what}: unknown value '{raw}' (expected one of: {})",
                        names.join(", ")
                    )
                })
        }
        other => {
            let index = value_to_i64(other)
                .ok_or_else(|| format!("{what} expects a string name or integer index"))?;
            if index < 0 || index as usize >= names.len() {
                return Err(format!(
                    "{what}: index {index} out of range 0..={}",
                    names.len().saturating_sub(1)
                ));
            }
            Ok(index as usize)
        }
    }
}

fn parse_pixel_format(value: &Value<'_>, what: &str) -> std::result::Result<PixelFormat, String> {
    Ok(
        match enum_index(value, what, &["rgba8", "rgba16f", "rgba32f"])? {
            0 => PixelFormat::Rgba8,
            1 => PixelFormat::Rgba16F,
            _ => PixelFormat::Rgba32F,
        },
    )
}

fn parse_wrap_mode(value: &Value<'_>, what: &str) -> std::result::Result<WrapMode, String> {
    Ok(
        match enum_index(value, what, &["repeat", "clamptoedge", "mirroredrepeat"])? {
            0 => WrapMode::Repeat,
            1 => WrapMode::ClampToEdge,
            _ => WrapMode::MirroredRepeat,
        },
    )
}

fn parse_filter_mode(value: &Value<'_>, what: &str) -> std::result::Result<FilterMode, String> {
    Ok(match enum_index(value, what, &["nearest", "linear"])? {
        0 => FilterMode::Nearest,
        _ => FilterMode::Linear,
    })
}

fn parse_model_format(value: &Value<'_>, what: &str) -> std::result::Result<ModelFormat, String> {
    Ok(match enum_index(value, what, &["gltf", "obj", "dsl"])? {
        0 => ModelFormat::Gltf,
        1 => ModelFormat::Obj,
        _ => ModelFormat::Dsl,
    })
}

fn parse_camera_mode(value: &Value<'_>, what: &str) -> std::result::Result<CameraMode, String> {
    Ok(
        match enum_index(
            value,
            what,
            &["firstperson", "thirdperson", "free", "cinematic"],
        )? {
            0 => CameraMode::FirstPerson,
            1 => CameraMode::ThirdPerson,
            2 => CameraMode::Free,
            _ => CameraMode::Cinematic,
        },
    )
}

fn parse_emitter_type(value: &Value<'_>, what: &str) -> std::result::Result<EmitterType, String> {
    Ok(
        match enum_index(value, what, &["point", "sphere", "box", "trail"])? {
            0 => EmitterType::Point,
            1 => EmitterType::Sphere,
            2 => EmitterType::Box,
            _ => EmitterType::Trail,
        },
    )
}

fn parse_ui_element_type(
    value: &Value<'_>,
    what: &str,
) -> std::result::Result<UiElementType, String> {
    Ok(
        match enum_index(
            value,
            what,
            &[
                "text", "image", "button", "slider", "input", "list", "tab", "grid", "tooltip",
            ],
        )? {
            0 => UiElementType::Text,
            1 => UiElementType::Image,
            2 => UiElementType::Button,
            3 => UiElementType::Slider,
            4 => UiElementType::Input,
            5 => UiElementType::List,
            6 => UiElementType::Tab,
            7 => UiElementType::Grid,
            _ => UiElementType::Tooltip,
        },
    )
}

fn parse_texture_pack(value: &Value<'_>) -> std::result::Result<TexturePack, String> {
    let what = "set_texture_pack";
    let table = table_from_value(value, what)?;
    let id = TexturePackId(field_string(table, "id", what)?);
    let mut entries = Vec::new();
    for (index, item) in field_values(table, "entries", what)?.iter().enumerate() {
        let item_what = format!("{what}.entries[{index}]");
        let entry = table_from_value(item, &item_what)?;
        let entry_id = TextureId(field_string(entry, "id", &item_what)?);
        let (width, height) = match field_table(entry, "size", &item_what)? {
            Some(size) => {
                let size_what = format!("{item_what}.size");
                (
                    field_u32(&size, "width", &size_what)?,
                    field_u32(&size, "height", &size_what)?,
                )
            }
            None => (
                field_u32(entry, "width", &item_what)?,
                field_u32(entry, "height", &item_what)?,
            ),
        };
        let format = match field_value_opt(entry, "format", &item_what)? {
            Some(raw) => parse_pixel_format(&raw, &format!("{item_what}.format"))?,
            None => PixelFormat::Rgba8,
        };
        let data_value = field_value_opt(entry, "data", &item_what)?.ok_or_else(|| {
            format!("{item_what}.data is required (string of bytes or array of integers)")
        })?;
        let data = bytes_from_value(&data_value, &format!("{item_what}.data"))?;
        entries.push(TextureEntry {
            id: entry_id,
            size: TextureSize { width, height },
            format,
            data,
        });
    }
    let mut materials = Vec::new();
    for (index, item) in field_values(table, "materials", what)?.iter().enumerate() {
        let item_what = format!("{what}.materials[{index}]");
        let entry = table_from_value(item, &item_what)?;
        let name = field_string(entry, "name", &item_what)?;
        let base_texture = field_string_opt(entry, "base_texture", &item_what)?.map(TextureId);
        let normal_texture = field_string_opt(entry, "normal_texture", &item_what)?.map(TextureId);
        let emissive_texture =
            field_string_opt(entry, "emissive_texture", &item_what)?.map(TextureId);
        let base_color = opt_color(Some(entry), "base_color", &item_what, [1.0, 1.0, 1.0, 1.0])?;
        let alpha = field_f32(entry, "alpha", &item_what, 1.0)?;
        let wrap_mode = match field_value_opt(entry, "wrap_mode", &item_what)? {
            Some(raw) => parse_wrap_mode(&raw, &format!("{item_what}.wrap_mode"))?,
            None => WrapMode::Repeat,
        };
        let filter_mode = match field_value_opt(entry, "filter_mode", &item_what)? {
            Some(raw) => parse_filter_mode(&raw, &format!("{item_what}.filter_mode"))?,
            None => FilterMode::Nearest,
        };
        let animated = field_bool(entry, "animated", &item_what, false)?;
        let anim_fps = field_f32(entry, "anim_fps", &item_what, 0.0)?;
        materials.push((
            name,
            MaterialDef {
                base_texture,
                normal_texture,
                emissive_texture,
                base_color,
                alpha,
                wrap_mode,
                filter_mode,
                animated,
                anim_fps,
            },
        ));
    }
    Ok(TexturePack {
        id,
        entries,
        materials,
    })
}

fn parse_model_def(value: &Value<'_>) -> std::result::Result<ModelDef, String> {
    let what = "set_model";
    let table = table_from_value(value, what)?;
    let id = ModelId(field_string(table, "id", what)?);
    let format = match field_value_opt(table, "format", what)? {
        Some(raw) => parse_model_format(&raw, &format!("{what}.format"))?,
        None => ModelFormat::Dsl,
    };
    let data_value = field_value_opt(table, "data", what)?
        .ok_or_else(|| format!("{what}.data is required (string of bytes or array of integers)"))?;
    let data = bytes_from_value(&data_value, &format!("{what}.data"))?;
    let mut bones = Vec::new();
    for (index, item) in field_values(table, "bones", what)?.iter().enumerate() {
        let item_what = format!("{what}.bones[{index}]");
        let entry = table_from_value(item, &item_what)?;
        let name = field_string(entry, "name", &item_what)?;
        let parent = field_string_opt(entry, "parent", &item_what)?;
        let bind_position = opt_vec3(Some(entry), "bind_position", &item_what, [0.0; 3])?;
        let bind_rotation = opt_quat(
            Some(entry),
            "bind_rotation",
            &item_what,
            [0.0, 0.0, 0.0, 1.0],
        )?;
        let bind_scale = opt_vec3(Some(entry), "bind_scale", &item_what, [1.0; 3])?;
        bones.push(BoneDef {
            name,
            parent,
            bind_position: Vec3::new(bind_position[0], bind_position[1], bind_position[2]),
            bind_rotation: Quat::from_xyzw(
                bind_rotation[0],
                bind_rotation[1],
                bind_rotation[2],
                bind_rotation[3],
            ),
            bind_scale: Vec3::new(bind_scale[0], bind_scale[1], bind_scale[2]),
        });
    }
    let mut animations = Vec::new();
    for (index, item) in field_values(table, "animations", what)?.iter().enumerate() {
        let item_what = format!("{what}.animations[{index}]");
        let entry = table_from_value(item, &item_what)?;
        let anim_id = AnimId(field_string(entry, "id", &item_what)?);
        let name =
            field_string_opt(entry, "name", &item_what)?.unwrap_or_else(|| anim_id.0.clone());
        let duration_sec = field_f32(entry, "duration_sec", &item_what, 0.0)?;
        let looped = field_bool(entry, "looped", &item_what, false)?;
        let mut frames_per_bone = Vec::new();
        for (bone_index, bone_item) in field_values(entry, "frames_per_bone", &item_what)?
            .iter()
            .enumerate()
        {
            let bone_what = format!("{item_what}.frames_per_bone[{bone_index}]");
            let bone_table = table_from_value(bone_item, &bone_what)?;
            let bone = field_string(bone_table, "bone", &bone_what)?;
            let mut frames = Vec::new();
            for (frame_index, frame_item) in field_values(bone_table, "frames", &bone_what)?
                .iter()
                .enumerate()
            {
                let frame_what = format!("{bone_what}.frames[{frame_index}]");
                let frame_table = table_from_value(frame_item, &frame_what)?;
                let time_sec = field_f32(frame_table, "time_sec", &frame_what, 0.0)?;
                let position = opt_vec3(Some(frame_table), "position", &frame_what, [0.0; 3])?;
                let rotation = opt_quat(
                    Some(frame_table),
                    "rotation",
                    &frame_what,
                    [0.0, 0.0, 0.0, 1.0],
                )?;
                let scale = opt_vec3(Some(frame_table), "scale", &frame_what, [1.0; 3])?;
                frames.push(BoneFrame {
                    time_sec,
                    position: Vec3::new(position[0], position[1], position[2]),
                    rotation: Quat::from_xyzw(rotation[0], rotation[1], rotation[2], rotation[3]),
                    scale: Vec3::new(scale[0], scale[1], scale[2]),
                });
            }
            frames_per_bone.push((bone, frames));
        }
        animations.push(AnimSequence {
            id: anim_id,
            name,
            duration_sec,
            frames_per_bone,
            looped,
        });
    }
    let collision_box = match field_value_opt(table, "collision_box", what)? {
        None => None,
        Some(raw) => {
            let box_what = format!("{what}.collision_box");
            let box_table = table_from_value(&raw, &box_what)?;
            let min_value = field_value_opt(box_table, "min", &box_what)?
                .ok_or_else(|| format!("{box_what}.min is required"))?;
            let max_value = field_value_opt(box_table, "max", &box_what)?
                .ok_or_else(|| format!("{box_what}.max is required"))?;
            let min = vec3_from_value(&min_value, &format!("{box_what}.min"), [0.0; 3])?;
            let max = vec3_from_value(&max_value, &format!("{box_what}.max"), [0.0; 3])?;
            Some([
                Vec3::new(min[0], min[1], min[2]),
                Vec3::new(max[0], max[1], max[2]),
            ])
        }
    };
    let mut lods = Vec::new();
    for (index, item) in field_values(table, "lods", what)?.iter().enumerate() {
        let item_what = format!("{what}.lods[{index}]");
        let entry = table_from_value(item, &item_what)?;
        let distance = field_f32_required(entry, "distance", &item_what)?;
        let lod = field_u32(entry, "lod", &item_what)?;
        lods.push((distance, lod));
    }
    Ok(ModelDef {
        id,
        format,
        data,
        bones,
        animations,
        collision_box,
        lods,
    })
}

fn parse_emitter_def(
    table: &Table<'_>,
    what: &str,
    default_id: EmitterId,
) -> std::result::Result<EmitterDef, String> {
    let id = match field_u64_opt(table, "id", what)? {
        Some(raw) => EmitterId(raw),
        None => default_id,
    };
    let emitter_type = match field_value_opt(table, "emitter_type", what)? {
        Some(raw) => parse_emitter_type(&raw, &format!("{what}.emitter_type"))?,
        None => EmitterType::Point,
    };
    let position = opt_vec3(Some(table), "position", what, [0.0; 3])?;
    let rotation = opt_quat(Some(table), "rotation", what, [0.0, 0.0, 0.0, 1.0])?;
    let rate = field_f32(table, "rate", what, 10.0)?;
    let max_particles = field_u32_opt(table, "max_particles", what)?.unwrap_or(100);
    let attach_entity = field_string_opt(table, "attach_entity", what)?;
    let attach_node = match field_value_opt(table, "attach_node", what)? {
        None => None,
        Some(raw) => {
            let node_what = format!("{what}.attach_node");
            let node = table_from_value(&raw, &node_what)?;
            let x = field_i32(node, "x", &node_what)?;
            let y = field_i32(node, "y", &node_what)?;
            let z = field_i32(node, "z", &node_what)?;
            Some((x, y, z))
        }
    };
    let props_table = field_table(table, "initial_props", what)?;
    let props = props_table.as_ref();
    let props_what = format!("{what}.initial_props");
    let props_position = opt_vec3(props, "position", &props_what, [0.0; 3])?;
    let props_velocity = opt_vec3(props, "velocity", &props_what, [0.0; 3])?;
    let props_color = opt_color(props, "color", &props_what, [1.0, 1.0, 1.0, 1.0])?;
    let props_size = opt_f32(props, "size", &props_what, 0.25)?;
    let props_life = opt_f32(props, "life_sec", &props_what, 1.0)?;
    let props_max_life = opt_f32(props, "max_life_sec", &props_what, 0.0)?;
    let props_gravity = opt_f32(props, "gravity", &props_what, -9.81)?;
    let props_friction = opt_f32(props, "friction", &props_what, 0.0)?;
    let variance_table = field_table(table, "variance", what)?;
    let variance = variance_table.as_ref();
    let variance_what = format!("{what}.variance");
    let variance_position = opt_vec3(variance, "position", &variance_what, [0.0; 3])?;
    let variance_velocity = opt_vec3(variance, "velocity", &variance_what, [0.0; 3])?;
    let variance_color = opt_color(variance, "color", &variance_what, [0.0; 4])?;
    let variance_size = opt_f32(variance, "size", &variance_what, 0.0)?;
    let variance_life = opt_f32(variance, "life_sec", &variance_what, 0.0)?;
    Ok(EmitterDef {
        id,
        emitter_type,
        position: Vec3::new(position[0], position[1], position[2]),
        rotation: Quat::from_xyzw(rotation[0], rotation[1], rotation[2], rotation[3]),
        rate,
        initial_props: ParticleProps {
            position: Vec3::new(props_position[0], props_position[1], props_position[2]),
            velocity: Vec3::new(props_velocity[0], props_velocity[1], props_velocity[2]),
            color: props_color,
            size: props_size,
            life_sec: props_life,
            max_life_sec: props_max_life,
            gravity: props_gravity,
            friction: props_friction,
        },
        variance: ParticleVariance {
            position: Vec3::new(
                variance_position[0],
                variance_position[1],
                variance_position[2],
            ),
            velocity: Vec3::new(
                variance_velocity[0],
                variance_velocity[1],
                variance_velocity[2],
            ),
            color: variance_color,
            size: variance_size,
            life_sec: variance_life,
        },
        max_particles,
        attach_entity,
        attach_node,
    })
}

fn parse_particle_pack(value: &Value<'_>) -> std::result::Result<ParticlePack, String> {
    let what = "set_particle_pack";
    let table = table_from_value(value, what)?;
    let id = ParticlePackId(field_string(table, "id", what)?);
    let mut emitters = Vec::new();
    for (index, item) in field_values(table, "emitters", what)?.iter().enumerate() {
        let item_what = format!("{what}.emitters[{index}]");
        let entry = table_from_value(item, &item_what)?;
        emitters.push(parse_emitter_def(
            entry,
            &item_what,
            EmitterId(index as u64 + 1),
        )?);
    }
    Ok(ParticlePack { id, emitters })
}

fn parse_form_def(value: &Value<'_>) -> std::result::Result<FormDef, String> {
    let what = "set_ui_form";
    let table = table_from_value(value, what)?;
    let id = FormId(field_string(table, "id", what)?);
    let title = field_string_opt(table, "title", what)?.unwrap_or_default();
    let rect = opt_rect(
        Some(table),
        "rect",
        what,
        UiRect {
            x: 0.25,
            y: 0.2,
            width: 0.5,
            height: 0.6,
            relative: true,
        },
    )?;
    let mut elements = Vec::new();
    for (index, item) in field_values(table, "elements", what)?.iter().enumerate() {
        let item_what = format!("{what}.elements[{index}]");
        let entry = table_from_value(item, &item_what)?;
        let element_id = UiElementId(field_string(entry, "id", &item_what)?);
        let type_value = match field_value_opt(entry, "element_type", &item_what)? {
            Some(raw) => Some(raw),
            None => field_value_opt(entry, "type", &item_what)?,
        };
        let element_type = match type_value {
            Some(raw) => parse_ui_element_type(&raw, &format!("{item_what}.element_type"))?,
            None => UiElementType::Button,
        };
        let default_interactive = matches!(
            element_type,
            UiElementType::Button
                | UiElementType::Slider
                | UiElementType::Input
                | UiElementType::List
                | UiElementType::Tab
                | UiElementType::Grid
        );
        let interactive = field_bool(entry, "interactive", &item_what, default_interactive)?;
        let rect = opt_rect(
            Some(entry),
            "rect",
            &item_what,
            UiRect {
                x: 0.0,
                y: 0.0,
                width: 0.2,
                height: 0.08,
                relative: true,
            },
        )?;
        let bg = opt_color(Some(entry), "bg_color", &item_what, [0.15, 0.15, 0.2, 0.9])?;
        let fg = opt_color(Some(entry), "text_color", &item_what, [1.0; 4])?;
        elements.push(UiElementDef {
            id: element_id,
            element_type,
            rect,
            text: field_string_opt(entry, "text", &item_what)?.unwrap_or_default(),
            texture: field_string_opt(entry, "texture", &item_what)?,
            bg_color: UiColor {
                r: bg[0],
                g: bg[1],
                b: bg[2],
                a: bg[3],
            },
            text_color: UiColor {
                r: fg[0],
                g: fg[1],
                b: fg[2],
                a: fg[3],
            },
            interactive,
            initial_value: field_f32(entry, "initial_value", &item_what, 0.0)?,
            min_value: field_f32(entry, "min_value", &item_what, 0.0)?,
            max_value: field_f32(entry, "max_value", &item_what, 1.0)?,
            tooltip: field_string_opt(entry, "tooltip", &item_what)?,
        });
    }
    let modal = field_bool(table, "modal", what, false)?;
    let closable = field_bool(table, "closable", what, true)?;
    Ok(FormDef {
        id,
        title,
        rect,
        elements,
        modal,
        closable,
    })
}

fn parse_projection(value: &Value<'_>) -> std::result::Result<ProjectionDef, String> {
    let what = "projection";
    let table = table_from_value(value, what)?;
    let fov_value = match field_value_opt(table, "fov_deg", what)? {
        Some(raw) => Some(raw),
        None => field_value_opt(table, "fov", what)?,
    };
    let fov_deg = match fov_value {
        Some(raw) => number_value(&raw, &format!("{what}.fov_deg"))?,
        None => 70.0,
    };
    let near = field_f32(table, "near", what, 0.1)?;
    let far = field_f32(table, "far", what, 500.0)?;
    let aspect_value = match field_value_opt(table, "aspect_ratio", what)? {
        Some(raw) => Some(raw),
        None => field_value_opt(table, "aspect", what)?,
    };
    let aspect_ratio = match aspect_value {
        Some(raw) => number_value(&raw, &format!("{what}.aspect_ratio"))?,
        None => 16.0 / 9.0,
    };
    Ok(ProjectionDef {
        fov_deg,
        near,
        far,
        aspect_ratio,
    })
}

fn parse_camera_sequence(value: &Value<'_>) -> std::result::Result<CameraSequence, String> {
    let what = "register_camera_sequence";
    let table = table_from_value(value, what)?;
    let name = field_string(table, "name", what)?;
    let duration_value = match field_value_opt(table, "duration_sec", what)? {
        Some(raw) => Some(raw),
        None => field_value_opt(table, "duration", what)?,
    };
    let duration_sec = match duration_value {
        Some(raw) => number_value(&raw, &format!("{what}.duration_sec"))?,
        None => 1.0,
    };
    let mut keyframes = Vec::new();
    for (index, item) in field_values(table, "keyframes", what)?.iter().enumerate() {
        let item_what = format!("{what}.keyframes[{index}]");
        let entry = table_from_value(item, &item_what)?;
        let time_value = match field_value_opt(entry, "time_sec", &item_what)? {
            Some(raw) => Some(raw),
            None => field_value_opt(entry, "time", &item_what)?,
        };
        let time_sec = match time_value {
            Some(raw) => number_value(&raw, &format!("{item_what}.time_sec"))?,
            None => 0.0,
        };
        let position = opt_vec3(Some(entry), "position", &item_what, [0.0; 3])?;
        let rotation = opt_quat(Some(entry), "rotation", &item_what, [0.0, 0.0, 0.0, 1.0])?;
        let fov_value = match field_value_opt(entry, "fov_deg", &item_what)? {
            Some(raw) => Some(raw),
            None => field_value_opt(entry, "fov", &item_what)?,
        };
        let fov_deg = match fov_value {
            Some(raw) => number_value(&raw, &format!("{item_what}.fov_deg"))?,
            None => 70.0,
        };
        keyframes.push(CameraKeyframe {
            time_sec,
            position: Vec3::new(position[0], position[1], position[2]),
            rotation: Quat::from_xyzw(rotation[0], rotation[1], rotation[2], rotation[3]),
            fov_deg,
        });
    }
    let looped = field_bool(table, "looped", what, false)?;
    let smooth_interpolation = field_bool(table, "smooth_interpolation", what, false)?;
    Ok(CameraSequence {
        name,
        duration_sec,
        keyframes,
        looped,
        smooth_interpolation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_libs_exclude_dangerous_ones() {
        let libs = sandboxed_std_libs();
        // Peligrosas o inútiles para mods: fuera.
        assert!(!libs.contains(StdLib::OS));
        assert!(!libs.contains(StdLib::DEBUG));
        assert!(!libs.contains(StdLib::BUFFER));
        assert!(!libs.contains(StdLib::VECTOR));
        // Seguras y útiles: dentro.
        assert!(libs.contains(StdLib::BASE));
        assert!(libs.contains(StdLib::COROUTINE));
        assert!(libs.contains(StdLib::TABLE));
        assert!(libs.contains(StdLib::STRING));
        assert!(libs.contains(StdLib::MATH));
        assert!(libs.contains(StdLib::UTF8));
        assert!(libs.contains(StdLib::BIT32));
        assert!(libs.contains(StdLib::INTEGER));
    }

    #[test]
    fn parse_set_node_command() {
        let lua = Lua::new().expect("vm");
        let args = vec![
            Value::Integer(1),
            Value::Integer(-2),
            Value::Integer(3),
            Value::String(lua.create_string("default:stone").expect("string")),
        ];
        assert_eq!(
            parse_command("set_node", &args).expect("parse"),
            ModCommand::SetNode {
                pos: V3S::new(1, -2, 3),
                content: "default:stone".into(),
            }
        );
    }

    #[test]
    fn parse_chat_and_log_commands() {
        let lua = Lua::new().expect("vm");
        let chat = Value::String(lua.create_string("hello").expect("string"));
        let log = Value::String(lua.create_string("hello").expect("string"));
        assert_eq!(
            parse_command("chat", &[chat]).expect("parse"),
            ModCommand::Chat {
                message: "hello".into()
            }
        );
        assert_eq!(
            parse_command("log", &[log]).expect("parse"),
            ModCommand::Log {
                message: "hello".into()
            }
        );
    }

    #[test]
    fn parse_schedule_timer_command() {
        let args = vec![
            Value::Integer(0),
            Value::Integer(0),
            Value::Integer(0),
            Value::Number(2.5),
        ];
        assert_eq!(
            parse_command("schedule_timer", &args).expect("parse"),
            ModCommand::ScheduleTimer {
                pos: V3S::ZERO,
                delay: 2.5,
            }
        );
        // Entero también vale como delay.
        let args = vec![
            Value::Integer(0),
            Value::Integer(0),
            Value::Integer(0),
            Value::Integer(3),
        ];
        assert_eq!(
            parse_command("schedule_timer", &args).expect("parse"),
            ModCommand::ScheduleTimer {
                pos: V3S::ZERO,
                delay: 3.0,
            }
        );
    }

    /// Crea un valor de texto nuevo (`luau::Value` no es `Clone`: cada
    /// llamada de parseo lleva valores propios).
    fn text_value<'a>(lua: &'a Lua, text: &str) -> Value<'a> {
        Value::String(lua.create_string(text).expect("string"))
    }

    #[test]
    fn parse_gameplay_commands() {
        let lua = Lua::new().expect("vm");

        // inventory_add sin slot: colocación automática.
        assert_eq!(
            parse_command(
                "inventory_add",
                &[
                    text_value(&lua, "alice"),
                    text_value(&lua, "default:wood"),
                    Value::Integer(6),
                    text_value(&lua, "craft")
                ]
            )
            .expect("parse"),
            ModCommand::InventoryAdd {
                player: "alice".into(),
                item: "default:wood".into(),
                count: 6,
                list: "craft".into(),
                slot: None,
            }
        );
        // inventory_add con slot: llenar el grid.
        assert_eq!(
            parse_command(
                "inventory_add",
                &[
                    text_value(&lua, "alice"),
                    text_value(&lua, "default:wood"),
                    Value::Integer(1),
                    text_value(&lua, "craft"),
                    Value::Integer(4)
                ]
            )
            .expect("parse"),
            ModCommand::InventoryAdd {
                player: "alice".into(),
                item: "default:wood".into(),
                count: 1,
                list: "craft".into(),
                slot: Some(4),
            }
        );
        // inventory_remove.
        assert_eq!(
            parse_command(
                "inventory_remove",
                &[
                    text_value(&lua, "alice"),
                    text_value(&lua, "default:wood"),
                    Value::Integer(2),
                    text_value(&lua, "craft")
                ]
            )
            .expect("parse"),
            ModCommand::InventoryRemove {
                player: "alice".into(),
                item: "default:wood".into(),
                count: 2,
                list: "craft".into(),
            }
        );
        // craft.
        assert_eq!(
            parse_command("craft", &[text_value(&lua, "alice")]).expect("parse"),
            ModCommand::Craft {
                player: "alice".into()
            }
        );
    }

    #[test]
    fn parse_gameplay_command_errors() {
        let lua = Lua::new().expect("vm");
        // Count ausente / cero / fraccionario / fuera de rango.
        assert!(parse_command(
            "inventory_add",
            &[text_value(&lua, "alice"), text_value(&lua, "default:wood")]
        )
        .is_err());
        assert!(parse_command(
            "inventory_add",
            &[
                text_value(&lua, "alice"),
                text_value(&lua, "default:wood"),
                Value::Integer(0),
                text_value(&lua, "main")
            ]
        )
        .is_err());
        assert!(parse_command(
            "inventory_add",
            &[
                text_value(&lua, "alice"),
                text_value(&lua, "default:wood"),
                Value::Number(1.5),
                text_value(&lua, "main")
            ]
        )
        .is_err());
        assert!(parse_command(
            "inventory_add",
            &[
                text_value(&lua, "alice"),
                text_value(&lua, "default:wood"),
                Value::Integer(70_000),
                text_value(&lua, "main")
            ]
        )
        .is_err());
        // Slot negativo.
        assert!(parse_command(
            "inventory_add",
            &[
                text_value(&lua, "alice"),
                text_value(&lua, "default:wood"),
                Value::Integer(1),
                text_value(&lua, "main"),
                Value::Integer(-1)
            ]
        )
        .is_err());
        // craft sin jugador.
        assert!(parse_command("craft", &[]).is_err());
        // inventory_remove con lista que no es texto.
        assert!(parse_command(
            "inventory_remove",
            &[
                text_value(&lua, "alice"),
                text_value(&lua, "default:wood"),
                Value::Integer(1),
                Value::Integer(0)
            ]
        )
        .is_err());
    }

    #[test]
    fn parse_get_inventory_query() {
        let lua = Lua::new().expect("vm");
        assert_eq!(
            parse_query("get_inventory", &[text_value(&lua, "alice")]).expect("parse"),
            ModQuery::GetInventory {
                player: "alice".into()
            }
        );
        assert!(parse_query("get_inventory", &[]).is_err());
    }

    /// Evalúa un literal de tabla Luau para armar argumentos de prueba (los
    /// comandos visuales de la ola A4 viajan como tablas con campos por
    /// nombre).
    fn eval_table<'a>(lua: &'a Lua, source: &'a str) -> Value<'a> {
        let table: Table<'a> = lua.load(source).eval().expect("tabla de prueba");
        Value::Table(table)
    }

    #[test]
    fn parse_visual_texture_and_model() {
        let lua = Lua::new().expect("vm");

        // set_texture_pack: entrada mínima (formato/alfa/wrap/filter por
        // defecto) + un material.
        let pack = eval_table(
            &lua,
            r#"return {
                id = "pack1",
                entries = {
                    { id = "tex1", width = 2, height = 2, data = {1, 2, 3, 4} },
                },
                materials = {
                    { name = "mat1", base_texture = "tex1", alpha = 0.5 },
                },
            }"#,
        );
        assert_eq!(
            parse_command("set_texture_pack", &[pack]).expect("parse"),
            ModCommand::SetTexturePack {
                pack: TexturePack {
                    id: TexturePackId("pack1".into()),
                    entries: vec![TextureEntry {
                        id: TextureId("tex1".into()),
                        size: TextureSize {
                            width: 2,
                            height: 2
                        },
                        format: PixelFormat::Rgba8,
                        data: vec![1, 2, 3, 4],
                    }],
                    materials: vec![(
                        "mat1".to_string(),
                        MaterialDef {
                            base_texture: Some(TextureId("tex1".into())),
                            normal_texture: None,
                            emissive_texture: None,
                            base_color: [1.0, 1.0, 1.0, 1.0],
                            alpha: 0.5,
                            wrap_mode: WrapMode::Repeat,
                            filter_mode: FilterMode::Nearest,
                            animated: false,
                            anim_fps: 0.0,
                        },
                    )],
                },
            }
        );

        // set_model: huesos + animación + collision_box + lods anidados.
        let model = eval_table(
            &lua,
            r#"return {
                id = "model1",
                format = "gltf",
                data = {1, 2, 3},
                bones = {
                    { name = "root", bind_position = {0, 1, 0} },
                    { name = "arm", parent = "root", bind_scale = {2, 2, 2} },
                },
                animations = {
                    {
                        id = "anim1",
                        duration_sec = 1.5,
                        looped = true,
                        frames_per_bone = {
                            { bone = "arm", frames = {
                                { time_sec = 0.0 },
                                { time_sec = 0.5, position = {1, 0, 0} },
                            } },
                        },
                    },
                },
                collision_box = { min = {0, 0, 0}, max = {1, 2, 1} },
                lods = { { distance = 10.0, lod = 1 } },
            }"#,
        );
        assert_eq!(
            parse_command("set_model", &[model]).expect("parse"),
            ModCommand::SetModel {
                model: ModelDef {
                    id: ModelId("model1".into()),
                    format: ModelFormat::Gltf,
                    data: vec![1, 2, 3],
                    bones: vec![
                        BoneDef {
                            name: "root".into(),
                            parent: None,
                            bind_position: Vec3::new(0.0, 1.0, 0.0),
                            bind_rotation: Quat::IDENTITY,
                            bind_scale: Vec3::ONE,
                        },
                        BoneDef {
                            name: "arm".into(),
                            parent: Some("root".into()),
                            bind_position: Vec3::ZERO,
                            bind_rotation: Quat::IDENTITY,
                            bind_scale: Vec3::new(2.0, 2.0, 2.0),
                        },
                    ],
                    animations: vec![AnimSequence {
                        id: AnimId("anim1".into()),
                        name: "anim1".into(),
                        duration_sec: 1.5,
                        frames_per_bone: vec![(
                            "arm".to_string(),
                            vec![
                                BoneFrame {
                                    time_sec: 0.0,
                                    position: Vec3::ZERO,
                                    rotation: Quat::IDENTITY,
                                    scale: Vec3::ONE,
                                },
                                BoneFrame {
                                    time_sec: 0.5,
                                    position: Vec3::new(1.0, 0.0, 0.0),
                                    rotation: Quat::IDENTITY,
                                    scale: Vec3::ONE,
                                },
                            ],
                        )],
                        looped: true,
                    }],
                    collision_box: Some([Vec3::ZERO, Vec3::new(1.0, 2.0, 1.0)]),
                    lods: vec![(10.0, 1)],
                },
            }
        );
    }

    #[test]
    fn parse_visual_particle_and_ui() {
        let lua = Lua::new().expect("vm");

        // set_particle_pack: el emisor hereda id = índice + 1 y defaults.
        let pack = eval_table(
            &lua,
            r#"return {
                id = "ppack",
                emitters = { { position = {0, 1, 0}, rate = 20, max_particles = 50 } },
            }"#,
        );
        assert_eq!(
            parse_command("set_particle_pack", &[pack]).expect("parse"),
            ModCommand::SetParticlePack {
                pack: ParticlePack {
                    id: ParticlePackId("ppack".into()),
                    emitters: vec![EmitterDef {
                        id: EmitterId(1),
                        emitter_type: EmitterType::Point,
                        position: Vec3::new(0.0, 1.0, 0.0),
                        rotation: Quat::IDENTITY,
                        rate: 20.0,
                        initial_props: ParticleProps {
                            position: Vec3::ZERO,
                            velocity: Vec3::ZERO,
                            color: [1.0, 1.0, 1.0, 1.0],
                            size: 0.25,
                            life_sec: 1.0,
                            max_life_sec: 0.0,
                            gravity: -9.81,
                            friction: 0.0,
                        },
                        variance: ParticleVariance {
                            position: Vec3::ZERO,
                            velocity: Vec3::ZERO,
                            color: [0.0, 0.0, 0.0, 0.0],
                            size: 0.0,
                            life_sec: 0.0,
                        },
                        max_particles: 50,
                        attach_entity: None,
                        attach_node: None,
                    }],
                },
            }
        );

        // set_ui_form: tipo por `type`, Button interactivo por defecto,
        // rect/bg/text por defecto.
        let form = eval_table(
            &lua,
            r#"return {
                id = "form1",
                title = "Hola",
                elements = {
                    { id = "btn", type = "Button", text = "Ir" },
                    { id = "txt", element_type = "Text", text = "Info", interactive = false },
                },
            }"#,
        );
        assert_eq!(
            parse_command("set_ui_form", &[form]).expect("parse"),
            ModCommand::SetUiForm {
                form: FormDef {
                    id: FormId("form1".into()),
                    title: "Hola".into(),
                    rect: UiRect {
                        x: 0.25,
                        y: 0.2,
                        width: 0.5,
                        height: 0.6,
                        relative: true,
                    },
                    elements: vec![
                        UiElementDef {
                            id: UiElementId("btn".into()),
                            element_type: UiElementType::Button,
                            rect: UiRect {
                                x: 0.0,
                                y: 0.0,
                                width: 0.2,
                                height: 0.08,
                                relative: true,
                            },
                            text: "Ir".into(),
                            texture: None,
                            bg_color: UiColor {
                                r: 0.15,
                                g: 0.15,
                                b: 0.2,
                                a: 0.9,
                            },
                            text_color: UiColor {
                                r: 1.0,
                                g: 1.0,
                                b: 1.0,
                                a: 1.0,
                            },
                            interactive: true,
                            initial_value: 0.0,
                            min_value: 0.0,
                            max_value: 1.0,
                            tooltip: None,
                        },
                        UiElementDef {
                            id: UiElementId("txt".into()),
                            element_type: UiElementType::Text,
                            rect: UiRect {
                                x: 0.0,
                                y: 0.0,
                                width: 0.2,
                                height: 0.08,
                                relative: true,
                            },
                            text: "Info".into(),
                            texture: None,
                            bg_color: UiColor {
                                r: 0.15,
                                g: 0.15,
                                b: 0.2,
                                a: 0.9,
                            },
                            text_color: UiColor {
                                r: 1.0,
                                g: 1.0,
                                b: 1.0,
                                a: 1.0,
                            },
                            interactive: false,
                            initial_value: 0.0,
                            min_value: 0.0,
                            max_value: 1.0,
                            tooltip: None,
                        },
                    ],
                    modal: false,
                    closable: true,
                },
            }
        );

        // spawn_emitter: id por defecto EmitterId(0), color/variance parciales.
        let emitter = eval_table(
            &lua,
            r#"return {
                emitter_type = "sphere",
                position = {0, 2, 0},
                initial_props = { color = {1, 0, 0} },
                variance = { position = {0.5, 0, 0} },
            }"#,
        );
        let command = parse_command("spawn_emitter", &[emitter]).expect("parse");
        match command {
            ModCommand::SpawnEmitter { def } => {
                assert_eq!(def.id, EmitterId(0));
                assert_eq!(def.emitter_type, EmitterType::Sphere);
                assert_eq!(def.position, Vec3::new(0.0, 2.0, 0.0));
                assert_eq!(def.initial_props.color, [1.0, 0.0, 0.0, 1.0]);
                assert_eq!(def.variance.position, Vec3::new(0.5, 0.0, 0.0));
            }
            other => panic!("esperaba SpawnEmitter, fue {other:?}"),
        }
    }

    #[test]
    fn parse_visual_camera_commands() {
        let lua = Lua::new().expect("vm");

        // create_camera con proyección por defecto (modo por nombre).
        assert_eq!(
            parse_command(
                "create_camera",
                &[text_value(&lua, "cam1"), text_value(&lua, "first_person")]
            )
            .expect("parse"),
            ModCommand::CreateCamera {
                id: crate::api::CameraId("cam1".into()),
                mode: CameraMode::FirstPerson,
                projection: ProjectionDef {
                    fov_deg: 70.0,
                    near: 0.1,
                    far: 500.0,
                    aspect_ratio: 16.0 / 9.0,
                },
            }
        );

        // create_camera con tabla de proyección (fov/aspect por alias).
        let projection = eval_table(
            &lua,
            r#"return { fov_deg = 90, near = 0.2, far = 100, aspect = 2.0 }"#,
        );
        assert_eq!(
            parse_command(
                "create_camera",
                &[
                    text_value(&lua, "cam2"),
                    text_value(&lua, "cinematic"),
                    projection
                ]
            )
            .expect("parse"),
            ModCommand::CreateCamera {
                id: crate::api::CameraId("cam2".into()),
                mode: CameraMode::Cinematic,
                projection: ProjectionDef {
                    fov_deg: 90.0,
                    near: 0.2,
                    far: 100.0,
                    aspect_ratio: 2.0,
                },
            }
        );

        // update_camera en forma de tablas (posición + rotación).
        let position = eval_table(&lua, r#"return {1, 2, 3}"#);
        let rotation = eval_table(&lua, r#"return {0, 0, 0, 1}"#);
        assert_eq!(
            parse_command(
                "update_camera",
                &[text_value(&lua, "cam1"), position, rotation]
            )
            .expect("parse"),
            ModCommand::UpdateCamera {
                id: crate::api::CameraId("cam1".into()),
                position: V3F::new(1.0, 2.0, 3.0),
                rotation: [0.0, 0.0, 0.0, 1.0],
            }
        );

        // update_camera en forma numérica (sin cuaternión: identidad).
        assert_eq!(
            parse_command(
                "update_camera",
                &[
                    text_value(&lua, "cam1"),
                    Value::Number(1.0),
                    Value::Number(2.0),
                    Value::Number(3.0),
                ]
            )
            .expect("parse"),
            ModCommand::UpdateCamera {
                id: crate::api::CameraId("cam1".into()),
                position: V3F::new(1.0, 2.0, 3.0),
                rotation: [0.0, 0.0, 0.0, 1.0],
            }
        );

        // bind_camera_to_entity.
        assert_eq!(
            parse_command(
                "bind_camera_to_entity",
                &[
                    text_value(&lua, "cam1"),
                    text_value(&lua, "entity1"),
                    Value::Number(4.5),
                ]
            )
            .expect("parse"),
            ModCommand::BindCameraToEntity {
                id: crate::api::CameraId("cam1".into()),
                entity: "entity1".into(),
                distance: 4.5,
            }
        );

        // register_camera_sequence (duration/fov/time por alias, looped).
        let sequence = eval_table(
            &lua,
            r#"return {
                name = "seq1",
                duration = 2.0,
                keyframes = {
                    { time_sec = 0.0, position = {0, 0, 0} },
                    { time = 1.0, position = {1, 2, 3}, fov = 80 },
                },
                looped = true,
            }"#,
        );
        assert_eq!(
            parse_command("register_camera_sequence", &[sequence]).expect("parse"),
            ModCommand::RegisterCameraSequence {
                sequence: CameraSequence {
                    name: "seq1".into(),
                    duration_sec: 2.0,
                    keyframes: vec![
                        CameraKeyframe {
                            time_sec: 0.0,
                            position: Vec3::ZERO,
                            rotation: Quat::IDENTITY,
                            fov_deg: 70.0,
                        },
                        CameraKeyframe {
                            time_sec: 1.0,
                            position: Vec3::new(1.0, 2.0, 3.0),
                            rotation: Quat::IDENTITY,
                            fov_deg: 80.0,
                        },
                    ],
                    looped: true,
                    smooth_interpolation: false,
                },
            }
        );

        // start_camera_sequence.
        assert_eq!(
            parse_command(
                "start_camera_sequence",
                &[text_value(&lua, "cam1"), text_value(&lua, "seq1")]
            )
            .expect("parse"),
            ModCommand::StartCameraSequence {
                id: crate::api::CameraId("cam1".into()),
                sequence_name: "seq1".into(),
            }
        );

        // remove_emitter + open_form + close_form.
        assert_eq!(
            parse_command("remove_emitter", &[Value::Integer(3)]).expect("parse"),
            ModCommand::RemoveEmitter { id: EmitterId(3) }
        );
        assert_eq!(
            parse_command(
                "open_form",
                &[text_value(&lua, "form1"), text_value(&lua, "alice")]
            )
            .expect("parse"),
            ModCommand::OpenForm {
                form_id: FormId("form1".into()),
                player: "alice".into(),
            }
        );
        assert_eq!(
            parse_command(
                "close_form",
                &[text_value(&lua, "form1"), text_value(&lua, "alice")]
            )
            .expect("parse"),
            ModCommand::CloseForm {
                form_id: FormId("form1".into()),
                player: "alice".into(),
            }
        );
    }

    #[test]
    fn parse_visual_errors() {
        let lua = Lua::new().expect("vm");
        // Entrada de textura sin `data`.
        let pack = eval_table(
            &lua,
            r#"return { id = "p", entries = { { id = "t", width = 1, height = 1 } } }"#,
        );
        assert!(parse_command("set_texture_pack", &[pack]).is_err());
        // Modelo sin `data`.
        let model = eval_table(&lua, r#"return { id = "m" }"#);
        assert!(parse_command("set_model", &[model]).is_err());
        // create_camera sin modo.
        assert!(parse_command("create_camera", &[text_value(&lua, "cam")]).is_err());
        // update_camera sin posición.
        assert!(parse_command("update_camera", &[text_value(&lua, "cam")]).is_err());
        // spawn_emitter que no es tabla.
        assert!(parse_command("spawn_emitter", &[Value::Integer(1)]).is_err());
        // remove_emitter negativo.
        assert!(parse_command("remove_emitter", &[Value::Integer(-1)]).is_err());
        // register_camera_sequence sin `name`.
        let sequence = eval_table(&lua, r#"return { duration_sec = 1.0 }"#);
        assert!(parse_command("register_camera_sequence", &[sequence]).is_err());
        // open_form sin jugador.
        assert!(parse_command("open_form", &[text_value(&lua, "form")]).is_err());
    }

    #[test]
    fn parse_visual_set_postprocess_effect() {
        let lua = Lua::new().expect("vm");
        let wgsl = text_value(&lua, "@fragment fn fs_main(@location(0) c: vec4<f32>) -> @location(0) vec4<f32> { return c; }");
        assert_eq!(
            parse_command("set_postprocess_effect", &[wgsl]).expect("parse"),
            ModCommand::SetPostprocessEffect {
                wgsl: "@fragment fn fs_main(@location(0) c: vec4<f32>) -> @location(0) vec4<f32> { return c; }".into(),
            }
        );
        // Sin argumento: error.
        assert!(parse_command("set_postprocess_effect", &[]).is_err());
        // Argumento que no es texto: error.
        assert!(parse_command("set_postprocess_effect", &[Value::Integer(1)]).is_err());
    }

    #[test]
    fn parse_command_errors() {
        let lua = Lua::new().expect("vm");
        // Comando desconocido.
        assert!(parse_command("fly", &[]).is_err());
        // Faltan coordenadas.
        assert!(parse_command("set_node", &[]).is_err());
        // Coordenada fraccionaria.
        let args = vec![
            Value::Number(1.5),
            Value::Integer(0),
            Value::Integer(0),
            Value::String(lua.create_string("stone").expect("string")),
        ];
        assert!(parse_command("set_node", &args).is_err());
        // Coordenada fuera de rango i16.
        let args = vec![
            Value::Integer(40_000),
            Value::Integer(0),
            Value::Integer(0),
            Value::String(lua.create_string("stone").expect("string")),
        ];
        assert!(parse_command("set_node", &args).is_err());
        // Contenido que no es texto.
        let args = vec![
            Value::Integer(0),
            Value::Integer(0),
            Value::Integer(0),
            Value::Integer(7),
        ];
        assert!(parse_command("set_node", &args).is_err());
        // Delay no positivo.
        let args = vec![
            Value::Integer(0),
            Value::Integer(0),
            Value::Integer(0),
            Value::Number(-1.0),
        ];
        assert!(parse_command("schedule_timer", &args).is_err());
        // Delay infinito.
        let args = vec![
            Value::Integer(0),
            Value::Integer(0),
            Value::Integer(0),
            Value::Number(f64::INFINITY),
        ];
        assert!(parse_command("schedule_timer", &args).is_err());
    }

    #[test]
    fn parse_queries() {
        let args = vec![Value::Integer(1), Value::Integer(2), Value::Integer(3)];
        assert_eq!(
            parse_query("get_node", &args).expect("parse"),
            ModQuery::GetNode {
                pos: V3S::new(1, 2, 3)
            }
        );
        assert_eq!(
            parse_query("get_time", &[]).expect("parse"),
            ModQuery::GetTime
        );
        assert!(parse_query("get_everything", &[]).is_err());
        assert!(parse_query("get_node", &[Value::Integer(0)]).is_err());
    }

    #[test]
    fn config_builder() {
        let config = LuauConfig::new()
            .with_instruction_budget(1_000)
            .with_print_hook(|_| {});
        assert_eq!(config.instruction_budget(), 1_000);
        assert!(config.print_hook().is_some());
        assert_eq!(LuauConfig::default().instruction_budget(), 10_000_000);
        assert!(LuauConfig::default().print_hook().is_none());
    }
}
