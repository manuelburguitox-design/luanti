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

use lcore::V3S;
use luau::function::Function;
use luau::hooks::{InterruptAction, InterruptHandle, InterruptHooks, InterruptMode};
use luau::lua::{Lua, RegistryKey};
use luau::table::Table;
use luau::{StdLib, Value};

use crate::api::{ModCommand, ModEvent, ModQuery, ModQueryResult};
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
            // Ola A4: capa visual 2 (sin handler específico aún, no-op)
            ModEvent::TextureLoaded { .. } => None,
            ModEvent::ModelLoaded { .. } => None,
            ModEvent::ParticleEmitted { .. } => None,
            ModEvent::FormEvent { .. } => None,
            ModEvent::CameraMoved { .. } => None,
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
