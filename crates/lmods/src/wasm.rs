//! Backend WASM del runtime de mods ([wasmtime] 51): módulos WebAssembly
//! con *fuel* como límite duro de instrucciones.
//!
//! Este es el segundo backend detrás de la puerta [`ModRuntime`]: el mismo
//! contrato (cola de comandos, capacidades, lifecycle) que
//! [`LuauRuntime`](crate::luau::LuauRuntime), pero ejecutando módulos
//! `.wasm` en vez de scripts Luau.
//!
//! # Modelo de aislamiento
//!
//! "El módulo solo da órdenes y Rust las ejecuta" (mismo contrato que Luau):
//!
//! - El sandbox es el propio WebAssembly: el módulo no tiene syscalls, no
//!   ve disco ni red, y solo toca su memoria lineal. Todo efecto pasa por
//!   las dos funciones host del ABI ([`abi::HOST_COMMAND`] /
//!   [`abi::HOST_QUERY`]).
//! - [`abi::HOST_COMMAND`] parsea y ENCOLA un [`ModCommand`] (con su
//!   [`Capability`]) en la cola del mod; el servidor la drena
//!   ([`ModInstance::drain_commands`]) y la ejecuta fuera del módulo en el
//!   tick. Un comando sin su capacidad se deniega, se loguea y NO se encola
//!   (código [`abi::CMD_DENIED`]).
//! - [`abi::HOST_QUERY`] ejecuta una consulta síncrona vía
//!   [`ModHostAccess::query`] con chequeo de capacidad (denegada → código
//!   [`abi::QUERY_DENIED`] + log; vía Rust → [`ModQueryResult::Denied`]).
//! - Capacidades: la segunda barrera es idéntica a la de la cola de comandos
//!   de Luau — el host revalida al drenar
//!   ([`ModHostAccess::execute_command`]).
//!
//! # Fuel (límite duro de instrucciones)
//!
//! El engine se crea con [`Config::consume_fuel`]; cada llamada de nivel
//! superior (carga de `_start`, cada evento despachado) fija el presupuesto
//! con [`Store::set_fuel`] antes de llamar. Cuando el fuel se agota,
//! wasmtime produce un trap [`Trap::OutOfFuel`] que se mapea a
//! [`Error::BudgetExhausted`]: la llamada aborta pero el mod NO muere (el
//! `Store` sigue vivo y las órdenes ya encoladas sobreviven, porque viven en
//! Rust). El presupuesto por defecto es
//! [`WasmConfig::DEFAULT_INSTRUCTION_BUDGET`] = 10 000 000 (espeja a
//! [`LuauConfig::DEFAULT_INSTRUCTION_BUDGET`](crate::luau::LuauConfig::DEFAULT_INSTRUCTION_BUDGET)).
//!
//! Límites documentados: la COMPILACIÓN del módulo (`Module::new`) no está
//! acotada por fuel (solo la ejecución); un módulo deliberadamente gigante
//! puede costar tiempo/memoria al compilar — mismo modelo de confianza que
//! los scripts Luau (los mods los provee el administrador del servidor).
//!
//! # Fuente de scripts
//!
//! [`WasmRuntime`] acepta solo [`ScriptSource::Wasm`]: el
//! [`ModRegistry`](crate::registry::ModRegistry) lee los archivos del mod y
//! clasifica por extensión (`*.wasm` → binario). Un script de texto aquí es
//! error claro (el backend de texto es [`LuauRuntime`](crate::luau::LuauRuntime)),
//! y viceversa.
//!
//! # ABI y lifecycle
//!
//! Ver el módulo [`abi`] para el contrato completo (firmas, formato de
//! bytes, códigos de retorno). Resumen:
//!
//! - Imports del módulo: `env.host_command(name_ptr, name_len, args_ptr,
//!   args_len) -> i32` y `env.host_query(name_ptr, name_len, args_ptr,
//!   args_len, out_ptr, out_cap) -> i32`. El módulo DEBE exportar una
//!   memoria lineal llamada `memory`.
//! - Exports opcionales: `on_init () -> i32`, `on_shutdown () -> i32`,
//!   `on_reload () -> i32`, `on_timer (i32, i32, i32) -> i32` —
//!   [`ModInstance::dispatch_event`] los invoca si existen (ausente →
//!   no-op); un retorno distinto de 0 falla la llamada (el mod sigue vivo).
//! - `on_timer` recibe la posición del timer como `(x, y, z)`.
//! - `_start ()`: si el módulo lo exporta, se ejecuta UNA vez al crearse la
//!   instancia (equivalente al chunk de nivel superior de Luau: código que
//!   encola órdenes al cargar). Un fallo aquí hace fallar la carga del mod
//!   (todo o nada).
//!
//! # Hilos
//!
//! [`WasmRuntime`] es `Send + Sync` (fábrica). [`WasmInstance`] posee un
//! `Store<()>` de wasmtime (estado `Send`), por lo que en principio también
//! es `Send` — a diferencia de [`LuauInstance`](crate::luau::LuauInstance)
//! (que usa `Rc` internos). [`ModRegistry`](crate::registry::ModRegistry)
//! sigue sin ser `Send` (posee instancias Luau); relajar esa restricción
//! para registros solo-WASM quedó para el futuro.
//!
//! [wasmtime]: https://docs.rs/wasmtime

use std::sync::{Arc, Mutex};

use wasmtime::{
    Caller, Config, Engine, Func, Instance, Linker, Module, ResourceLimiter, Store, Trap, TypedFunc,
};

use lcore::V3S;

use crate::api::{ModCommand, ModEvent, ModQuery, ModQueryResult};
use crate::error::{Error, Result};
use crate::manifest::{Capability, ModManifest};
use crate::runtime::{ModHostAccess, ModInstance, ModRuntime, ScriptSource};

/// Límite defensivo de los buffers de nombre/argumentos que un módulo puede
/// pasar a las funciones host (bytes). Protege contra asignaciones
/// descomunales con `len` malicioso: los punteros/largezas válidos acotados
/// por este tope se leen con [`Memory::read`]/[`Memory::write`] (chequeo de
/// límites seguro de wasmtime).
///
/// [`Memory::read`]: wasmtime::Memory::read
/// [`Memory::write`]: wasmtime::Memory::write
pub const MAX_HOST_PAYLOAD: usize = 65_536;

/// Contrato ABI entre el runtime WASM y los módulos de mod.
///
/// Todo lo que un módulo `.wasm` necesita saber para vivir dentro de `lmods`
/// vive aquí: nombres de imports/exports, formato de los argumentos binarios
/// y códigos de retorno. Un módulo que respete este contrato obtiene la
/// misma semántica que un script Luau (cola de comandos, consultas,
/// lifecycle); cualquiera que lo viole recibe un código de error (las
/// funciones host NUNCA trap-ean al módulo: los fallos son códigos).
pub mod abi {
    /// Nombre del módulo de import (`"env"`) de las funciones host.
    pub const IMPORT_MODULE: &str = "env";

    /// Nombre de la memoria lineal que el módulo DEBE exportar.
    ///
    /// Las funciones host leen de ahí (nombres y argumentos) y escriben en
    /// ella (resultados de consultas). Sin esta exportación, toda llamada
    /// host falla con su código de "solicitud inválida".
    pub const MEMORY: &str = "memory";

    /// Función host `env.host_command`:
    ///
    /// ```text
    /// host_command(name_ptr: i32, name_len: i32, args_ptr: i32, args_len: i32) -> i32
    /// ```
    ///
    /// Parsea y encola una orden. `name` es el nombre ASCII de la orden en
    /// la memoria del módulo (`name_ptr..name_ptr+name_len`); `args` es el
    /// blob binario de argumentos (`args_ptr..args_ptr+args_len`), cuyo
    /// formato depende de la orden (todo little-endian):
    ///
    /// | orden            | formato de `args`                                              |
    /// |------------------|----------------------------------------------------------------|
    /// | `set_node`       | `[x: i32][y: i32][z: i32][len: u32][content: UTF-8]`           |
    /// | `chat`           | `[len: u32][message: UTF-8]`                                   |
    /// | `log`            | `[len: u32][message: UTF-8]`                                   |
    /// | `schedule_timer` | `[x: i32][y: i32][z: i32][delay_bits: u32]`                    |
    ///
    /// En `set_node`/`chat`/`log`, `len` cuenta los bytes del string
    /// UTF-8; en `schedule_timer`, `delay` = `f32::from_bits(delay_bits)`
    /// (debe ser finito y > 0). Los `len` deben coincidir EXACTAMENTE con
    /// el tamaño del blob (ni cortos ni largos); las coordenadas se validan
    /// en rango `i16` (son coordenadas de bloque). El nombre debe ser
    /// UTF-8 y `name_len` su largo EXACTO en bytes (sin NUL final: un
    /// `name_len` de más lee bytes adyacentes y el nombre no coincide). Las
    /// longitudes están acotadas por
    /// [`MAX_HOST_PAYLOAD`](crate::wasm::MAX_HOST_PAYLOAD).
    ///
    /// Retorno: [`CMD_ENQUEUED`], [`CMD_DENIED`], [`CMD_UNKNOWN`] o
    /// [`CMD_BAD_ARGS`].
    ///
    /// # Comandos de gameplay (diferidos en este ABI)
    ///
    /// Los comandos del puente de gameplay (`inventory_add`,
    /// `inventory_remove`, `craft` — ver
    /// [`ModCommand::InventoryAdd`](crate::api::ModCommand::InventoryAdd))
    /// NO están en el ABI WASM: un módulo que los pida recibe
    /// [`CMD_UNKNOWN`]. El backend de referencia del puente es Luau
    /// (`host.command`); extender el ABI binario WASM (los argumentos son
    /// planos —strings con prefijo de longitud + `u16`— y la extensión es
    /// mecánica) quedó diferida como decisión mínima de la fase.
    ///
    /// # Comandos visuales (diferidos en este ABI)
    ///
    /// Los comandos de la capa visual 2 (ola A4: `set_texture_pack`,
    /// `set_model`, `set_particle_pack`, `set_ui_form`, `create_camera`,
    /// `update_camera`, `bind_camera_to_entity`, `register_camera_sequence`,
    /// `start_camera_sequence`, `spawn_emitter`, `remove_emitter`,
    /// `open_form`, `close_form`) tampoco están en el ABI WASM: sus
    /// argumentos son tablas/estructuras anidadas (texturas, mallas,
    /// formularios, secuencias) y un módulo que los pida recibe
    /// [`CMD_UNKNOWN`]. El backend de referencia de la capa visual es Luau
    /// (`host.command`); sus eventos (`on_texture_loaded`, `on_model_loaded`,
    /// `on_particle_emitted`, `on_form_event`, `on_camera_moved`) son no-op
    /// en WASM hasta que exista ABI para ellos.
    pub const HOST_COMMAND: &str = "host_command";

    /// Función host `env.host_query`:
    ///
    /// ```text
    /// host_query(name_ptr: i32, name_len: i32, args_ptr: i32, args_len: i32,
    ///           out_ptr: i32, out_cap: i32) -> i32
    /// ```
    ///
    /// Ejecuta una consulta síncrona (mismos nombres que `host.query` de
    /// Luau). El nombre se lee en `name_ptr..name_ptr+name_len`; `name_len`
    /// debe ser su largo EXACTO en bytes (sin NUL final), y todo nombre que
    /// no sea `get_node`/`get_time` es [`QUERY_BAD_REQUEST`]. El resultado se
    /// escribe en `out_ptr..out_ptr+out_cap` (que debe estar dentro de la
    /// memoria del módulo):
    ///
    /// | consulta   | `args`                     | resultado en `out_ptr`            |
    /// |------------|----------------------------|-----------------------------------|
    /// | `get_node` | `[x: i32][y: i32][z: i32]` | nombre UTF-8 (ver códigos `>= 0`) |
    /// | `get_time` | (vacío)                    | `f32` little-endian (4 bytes)     |
    ///
    /// Para `get_time`, `out_cap >= 4`. Retorno: ver la doc de
    /// [`QUERY_NOT_FOUND`].
    ///
    /// # Consulta de gameplay (diferida en este ABI)
    ///
    /// `get_inventory` (ver
    /// [`ModQuery::GetInventory`](crate::api::ModQuery::GetInventory)) NO
    /// está en el ABI WASM: un módulo que la pida recibe
    /// [`QUERY_BAD_REQUEST`]. Su resultado es de longitud variable
    /// (listado de stacks) y necesita un formato de salida propio del ABI
    /// (diferido como decisión mínima de la fase; el backend de referencia
    /// del puente es Luau, que lo entrega como tabla).
    pub const HOST_QUERY: &str = "host_query";

    /// Export opcional `on_init: () -> i32` —
    /// [`ModEvent::Init`](crate::api::ModEvent::Init).
    pub const ON_INIT: &str = "on_init";
    /// Export opcional `on_shutdown: () -> i32` —
    /// [`ModEvent::Shutdown`](crate::api::ModEvent::Shutdown).
    pub const ON_SHUTDOWN: &str = "on_shutdown";
    /// Export opcional `on_reload: () -> i32` —
    /// [`ModEvent::Reload`](crate::api::ModEvent::Reload).
    pub const ON_RELOAD: &str = "on_reload";
    /// Export opcional `on_timer: (x: i32, y: i32, z: i32) -> i32` —
    /// [`ModEvent::Timer`](crate::api::ModEvent::Timer).
    pub const ON_TIMER: &str = "on_timer";
    /// Export opcional `_start: ()`: se ejecuta una vez al crearse la
    /// instancia (código de nivel superior, equivalente al chunk de Luau).
    pub const START: &str = "_start";

    /// [`HOST_COMMAND`] devolvió 0: la orden se encoló.
    pub const CMD_ENQUEUED: i32 = 0;
    /// [`HOST_COMMAND`] devolvió 1: denegada por falta de capacidad (no se
    /// encoló; el runtime lo logueó).
    pub const CMD_DENIED: i32 = 1;
    /// [`HOST_COMMAND`] devolvió -1: nombre de comando desconocido.
    pub const CMD_UNKNOWN: i32 = -1;
    /// [`HOST_COMMAND`] devolvió -2: argumentos malformados (punteros o
    /// longitudes inválidos, formato incorrecto, texto no UTF-8, coordenadas
    /// fuera de rango i16, delay no positivo…).
    pub const CMD_BAD_ARGS: i32 = -2;

    /// [`HOST_QUERY`] devolvió `>= 0`: consulta `get_node` exitosa; el valor
    /// es el número EXACTO de bytes del nombre escritos en `out_ptr`
    /// (truncado a `out_cap` si el nombre es más largo — un trunco se
    /// detecta cuando `len == out_cap`).
    ///
    /// Los códigos negativos de [`HOST_QUERY`] son:
    ///
    /// - [`QUERY_NOT_FOUND`] (-1): `get_node` sin nada en la posición.
    /// - [`QUERY_DENIED`] (-2): el mod no tiene la capacidad de la consulta
    ///   (logueado; el host no fue contactado).
    /// - [`QUERY_TIME`] (-3): `get_time` exitosa; los 4 bytes del `f32`
    ///   (bits little-endian) fueron escritos en `out_ptr`.
    /// - [`QUERY_BAD_REQUEST`] (-4): petición inválida (nombre de consulta
    ///   desconocido, punteros/longitudes inválidos, `out_cap` insuficiente
    ///   para `get_time`, o escritura fuera de la memoria del módulo).
    pub const QUERY_NOT_FOUND: i32 = -1;
    /// Ver la doc de [`QUERY_NOT_FOUND`].
    pub const QUERY_DENIED: i32 = -2;
    /// Ver la doc de [`QUERY_NOT_FOUND`].
    pub const QUERY_TIME: i32 = -3;
    /// Ver la doc de [`QUERY_NOT_FOUND`].
    pub const QUERY_BAD_REQUEST: i32 = -4;
}

/// Estado compartido por los callbacks host de UNA instancia WASM (un mod).
///
/// Vive detrás de un `Arc` que capturan los closures registrados en el
/// `Linker` (mismo patrón que [`LuauInstance`](crate::luau::LuauInstance):
/// la cola de comandos y el host inyectado son compartidos).
struct HostState {
    mod_name: String,
    capabilities: Vec<Capability>,
    host: Arc<dyn ModHostAccess>,
    pending: Arc<Mutex<Vec<(ModCommand, Capability)>>>,
}

/// Handlers de ciclo de vida de una instancia, ya validados. (`_start` no
/// vive aquí: se ejecuta una sola vez al cargar y se descarta.)
#[derive(Default)]
struct WasmHandlers {
    on_init: Option<TypedFunc<(), i32>>,
    on_shutdown: Option<TypedFunc<(), i32>>,
    on_reload: Option<TypedFunc<(), i32>>,
    on_timer: Option<TypedFunc<(i32, i32, i32), i32>>,
}

/// Configuración de [`WasmRuntime`].
#[derive(Clone, Debug)]
pub struct WasmConfig {
    /// Presupuesto de fuel (instrucciones wasm) por llamada de nivel superior.
    instruction_budget: u64,
    /// Límite de memoria lineal del módulo, en páginas de wasmtime (1 página =
    /// 64 KiB). `None` = sin límite adicional más allá del tamaño declarado
    /// por el módulo. Capacidad peligrosa: se combina con el consentimiento
    /// de `raw_shaders`/`engine_hooks` del host para acotar el uso de memoria
    /// de un mod WASM.
    memory_max_pages: Option<u32>,
}

impl Default for WasmConfig {
    fn default() -> Self {
        Self {
            instruction_budget: WasmConfig::DEFAULT_INSTRUCTION_BUDGET,
            memory_max_pages: None,
        }
    }
}

impl WasmConfig {
    /// Presupuesto de instrucciones por defecto: 10 millones de unidades de
    /// fuel por llamada de nivel superior. Espeja a
    /// [`LuauConfig::DEFAULT_INSTRUCTION_BUDGET`](crate::luau::LuauConfig::DEFAULT_INSTRUCTION_BUDGET);
    /// con wasmtime el fuel cuenta instrucciones wasm ejecutadas (la
    /// granularidad nativa del límite duro).
    pub const DEFAULT_INSTRUCTION_BUDGET: u64 = 10_000_000;

    /// Crea una configuración con valores por defecto.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fija el presupuesto de fuel (instrucciones wasm) por llamada de nivel
    /// superior. Valores muy bajos/falsean módulos legítimos; valores muy
    /// altos relajan el límite anti-bucle infinito.
    #[must_use]
    pub fn with_instruction_budget(mut self, budget: u64) -> Self {
        self.instruction_budget = budget;
        self
    }

    /// Presupuesto de instrucciones por llamada actual.
    pub fn instruction_budget(&self) -> u64 {
        self.instruction_budget
    }

    /// Fija el límite de memoria lineal del módulo, en páginas de wasmtime
    /// (1 página = 64 KiB). Un módulo que intente crecer su memoria más allá
    /// de este tope recibe un trap (línea de defensa contra memoria
    /// desbocada). `None` desactiva el límite adicional.
    #[must_use]
    pub fn with_memory_max_pages(mut self, pages: u32) -> Self {
        self.memory_max_pages = Some(pages);
        self
    }

    /// Límite de memoria actual, en páginas (None = sin límite adicional).
    pub fn memory_max_pages(&self) -> Option<u32> {
        self.memory_max_pages
    }
}

/// Runtime de mods respaldado por WebAssembly (wasmtime 51 + fuel).
///
/// Fábrica sin estado de mods: cada mod recibe su propio [`WasmInstance`]
/// (su propio `Store` de wasmtime), aislado de los demás. Es `Send + Sync`,
/// al igual que [`LuauRuntime`](crate::luau::LuauRuntime).
///
/// # Ejemplo
///
/// ```
/// use std::sync::Arc;
///
/// use lmods::runtime::{ModRuntime, ScriptSource};
/// use lmods::wasm::WasmRuntime;
/// use lmods::ModManifest;
///
/// /// Host mínimo para el ejemplo.
/// struct NullHost;
/// impl lmods::ModHostAccess for NullHost {
///     fn execute_command(
///         &self,
///         _mod_name: &str,
///         _cmd: lmods::ModCommand,
///     ) -> lmods::Result<()> {
///         Ok(())
///     }
///     fn query(
///         &self,
///         _mod_name: &str,
///         _q: &lmods::ModQuery,
///     ) -> lmods::ModQueryResult {
///         lmods::ModQueryResult::NotFound
///     }
/// }
///
/// let manifest = ModManifest::from_toml("name = \"demo\"\nscripts = [\"init.wasm\"]")?;
/// let runtime = WasmRuntime::new();
/// assert_eq!(runtime.name(), "wasm");
///
/// // Un módulo inválido hace fallar la creación (todo o nada; el resto de
/// // mods no se ve afectado). Para el flujo completo (host_command, fuel,
/// // consultas) ver los tests de integración con `wat`.
/// let error = runtime
///     .create_instance(
///         &manifest,
///         &[("init.wasm".into(), ScriptSource::Wasm(b"esto no es wasm".to_vec()))],
///         Arc::new(NullHost),
///     )
///     .err()
///     .expect("un módulo inválido debe fallar");
/// assert!(matches!(error, lmods::Error::Wasm { .. }));
/// # Ok::<_, lmods::Error>(())
/// ```
/// Estado del `Store` de wasmtime que lleva los límites de recursos
/// (memoria lineal) de un módulo WASM. Implementa [`ResourceLimiter`] para
/// rechazar el crecimiento de memoria más allá de `memory_max_pages`.
#[derive(Clone, Default)]
struct WasmStoreState {
    limits: wasmtime::StoreLimits,
}

impl WasmStoreState {
    fn new(memory_max_pages: Option<u32>) -> Self {
        let mut builder = wasmtime::StoreLimitsBuilder::new();
        if let Some(pages) = memory_max_pages {
            // 1 página de wasmtime = 64 KiB = 65536 bytes.
            builder = builder.memory_size(pages as usize * 65536);
        }
        Self {
            limits: builder.build(),
        }
    }
}

impl ResourceLimiter for WasmStoreState {
    fn memory_growing(
        &mut self,
        _current: usize,
        _desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        // El `StoreLimits` (configurado vía `memory_size` en el builder) ya
        // rechaza el crecimiento más allá del tope.
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        _desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(true)
    }
}

#[derive(Clone, Default)]
pub struct WasmRuntime {
    config: WasmConfig,
}

impl WasmRuntime {
    /// Crea un runtime con la configuración por defecto.
    pub fn new() -> Self {
        Self::default()
    }

    /// Crea un runtime con la configuración dada.
    pub fn with_config(config: WasmConfig) -> Self {
        Self { config }
    }

    /// Configuración del runtime.
    pub fn config(&self) -> &WasmConfig {
        &self.config
    }
}

impl ModRuntime for WasmRuntime {
    fn name(&self) -> &str {
        "wasm"
    }

    fn create_instance(
        &self,
        manifest: &ModManifest,
        scripts: &[(String, ScriptSource)],
        host: Arc<dyn ModHostAccess>,
    ) -> Result<Box<dyn ModInstance>> {
        WasmInstance::new(&self.config, manifest, scripts, host)
            .map(|instance| Box::new(instance) as Box<dyn ModInstance>)
    }
}

/// Instancia WASM de un mod: un `Store` de wasmtime con los módulos del mod
/// instanciados y sus handlers validados.
///
/// Posee la cola de comandos compartida con los callbacks host. Está atado
/// al hilo que lo creó solo por composición del registro (las instancias
/// WASM en sí son `Send`: el `Store<()>` de wasmtime lo es con estado
/// `Send`); véase la doc del módulo para los hilos.
pub struct WasmInstance {
    mod_name: String,
    capabilities: Vec<Capability>,
    store: Store<WasmStoreState>,
    handlers: WasmHandlers,
    /// Cola de órdenes encoladas por `host_command` (compartida con los
    /// callbacks del módulo).
    pending: Arc<Mutex<Vec<(ModCommand, Capability)>>>,
    host: Arc<dyn ModHostAccess>,
    budget: u64,
}

impl WasmInstance {
    fn new(
        config: &WasmConfig,
        manifest: &ModManifest,
        scripts: &[(String, ScriptSource)],
        host: Arc<dyn ModHostAccess>,
    ) -> Result<Self> {
        let mod_name = manifest.name.clone();

        // 1. Este backend solo carga módulos binarios: un script de texto
        //    aquí es error de configuración (el backend correcto es
        //    `LuauRuntime`). Se valida TODO antes de compilar (todo o nada).
        let modules: Vec<(&str, &[u8])> = scripts
            .iter()
            .map(|(script_name, source)| match source {
                ScriptSource::Wasm(bytes) => Ok((script_name.as_str(), bytes.as_slice())),
                ScriptSource::Luau(_) => Err(Error::Wasm {
                    mod_name: mod_name.clone(),
                    message: format!(
                        "script '{script_name}' is a text script; WasmRuntime only loads .wasm modules (use LuauRuntime)"
                    ),
                }),
            })
            .collect::<Result<_>>()?;

        // 2. Engine con fuel habilitado. Se crea por instancia de mod para
        //    mantener la fábrica infalible y `Default`-able (`Engine::new`
        //    devuelve `Result`); compartir un engine entre runtimes es una
        //    optimización de compilación diferida (documentada).
        let mut engine_config = Config::new();
        engine_config.consume_fuel(true);
        let engine = Engine::new(&engine_config).map_err(|error| Error::Wasm {
            mod_name: mod_name.clone(),
            message: format!("engine creation: {error}"),
        })?;

        // 3. Estado compartido con los callbacks host (cola + capacidades +
        //    host inyectado).
        let pending: Arc<Mutex<Vec<(ModCommand, Capability)>>> = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new(HostState {
            mod_name: mod_name.clone(),
            capabilities: manifest.capabilities.clone(),
            host: Arc::clone(&host),
            pending: Arc::clone(&pending),
        });

        // 4. Linker con las dos funciones host del ABI (ver `abi`).
        let mut linker: Linker<WasmStoreState> = Linker::new(&engine);
        linker
            .func_wrap(abi::IMPORT_MODULE, abi::HOST_COMMAND, {
                let state = Arc::clone(&state);
                move |caller: Caller<'_, WasmStoreState>,
                      name_ptr: i32,
                      name_len: i32,
                      args_ptr: i32,
                      args_len: i32|
                      -> i32 {
                    handle_host_command(&state, caller, name_ptr, name_len, args_ptr, args_len)
                }
            })
            .map_err(|error| Error::Wasm {
                mod_name: mod_name.clone(),
                message: format!("registering '{}': {error}", abi::HOST_COMMAND),
            })?;
        linker
            .func_wrap(abi::IMPORT_MODULE, abi::HOST_QUERY, {
                let state = Arc::clone(&state);
                move |caller: Caller<'_, WasmStoreState>,
                      name_ptr: i32,
                      name_len: i32,
                      args_ptr: i32,
                      args_len: i32,
                      out_ptr: i32,
                      out_cap: i32|
                      -> i32 {
                    handle_host_query(
                        &state, caller, name_ptr, name_len, args_ptr, args_len, out_ptr, out_cap,
                    )
                }
            })
            .map_err(|error| Error::Wasm {
                mod_name: mod_name.clone(),
                message: format!("registering '{}': {error}", abi::HOST_QUERY),
            })?;

        // 5. Store del mod + instanciación de cada módulo (todos comparten
        //    el store: una cola de comandos y capacidades por MOD, no por
        //    archivo). Varios scripts del mismo mod pueden definir el mismo
        //    handler: el último gana (igual que Luau; se loguea).
        let budget = config.instruction_budget;
        let store_state = WasmStoreState::new(config.memory_max_pages);
        let mut store = Store::new(&engine, store_state);
        store.limiter(|state| &mut state.limits);
        let mut handlers = WasmHandlers::default();
        for (script_name, bytes) in modules {
            let module_context = format!("module '{script_name}'");
            let module = Module::new(&engine, bytes)
                .map_err(|error| map_wasm_error(&mod_name, &module_context, error))?;

            // El fuel rige también la sección `start` de la instantación
            // (si el módulo la tuviera).
            store
                .set_fuel(budget)
                .map_err(|error| map_wasm_error(&mod_name, &module_context, error))?;
            let instance = linker
                .instantiate(&mut store, &module)
                .map_err(|error| map_wasm_error(&mod_name, &module_context, error))?;

            // Handlers de lifecycle: validación de firma en la creación
            // (fallo claro y pronto si el export existe pero no coincide).
            if let Some(func) = find_func(&instance, &mut store, abi::ON_INIT) {
                let typed = typed_func::<(), i32>(
                    func,
                    &mut store,
                    &mod_name,
                    script_name,
                    abi::ON_INIT,
                    "() -> i32",
                )?;
                install(
                    &mut handlers.on_init,
                    Some(typed),
                    &mod_name,
                    script_name,
                    abi::ON_INIT,
                );
            }
            if let Some(func) = find_func(&instance, &mut store, abi::ON_SHUTDOWN) {
                let typed = typed_func::<(), i32>(
                    func,
                    &mut store,
                    &mod_name,
                    script_name,
                    abi::ON_SHUTDOWN,
                    "() -> i32",
                )?;
                install(
                    &mut handlers.on_shutdown,
                    Some(typed),
                    &mod_name,
                    script_name,
                    abi::ON_SHUTDOWN,
                );
            }
            if let Some(func) = find_func(&instance, &mut store, abi::ON_RELOAD) {
                let typed = typed_func::<(), i32>(
                    func,
                    &mut store,
                    &mod_name,
                    script_name,
                    abi::ON_RELOAD,
                    "() -> i32",
                )?;
                install(
                    &mut handlers.on_reload,
                    Some(typed),
                    &mod_name,
                    script_name,
                    abi::ON_RELOAD,
                );
            }
            if let Some(func) = find_func(&instance, &mut store, abi::ON_TIMER) {
                let typed = typed_func::<(i32, i32, i32), i32>(
                    func,
                    &mut store,
                    &mod_name,
                    script_name,
                    abi::ON_TIMER,
                    "(i32, i32, i32) -> i32",
                )?;
                install(
                    &mut handlers.on_timer,
                    Some(typed),
                    &mod_name,
                    script_name,
                    abi::ON_TIMER,
                );
            }

            // `_start`: código de nivel superior, equivalente al chunk de
            // Luau que se ejecuta al cargar. Se ejecuta UNA vez, con fuel
            // propio; un fallo aquí hace fallar la carga del mod.
            if let Some(func) = find_func(&instance, &mut store, abi::START) {
                let start = typed_func::<(), ()>(
                    func,
                    &mut store,
                    &mod_name,
                    script_name,
                    abi::START,
                    "() -> ()",
                )?;
                let context = format!("script '{script_name}' _start");
                store
                    .set_fuel(budget)
                    .map_err(|error| map_wasm_error(&mod_name, &context, error))?;
                start
                    .call(&mut store, ())
                    .map_err(|error| map_wasm_error(&mod_name, &context, error))?;
            }
        }

        Ok(Self {
            mod_name,
            capabilities: manifest.capabilities.clone(),
            store,
            handlers,
            pending,
            host,
            budget,
        })
    }

    /// Nombre del mod de esta instancia.
    pub fn mod_name(&self) -> &str {
        &self.mod_name
    }
}

impl ModInstance for WasmInstance {
    fn dispatch_event(&mut self, event: &ModEvent) -> Result<()> {
        let context = format!("event {}", event.name());
        match event {
            ModEvent::Timer { pos } => {
                let Some(handler) = self.handlers.on_timer.as_ref() else {
                    return Ok(()); // Script sin este handler: no-op.
                };
                self.store
                    .set_fuel(self.budget)
                    .map_err(|error| map_wasm_error(&self.mod_name, &context, error))?;
                let code = handler
                    .call(
                        &mut self.store,
                        (i32::from(pos.x), i32::from(pos.y), i32::from(pos.z)),
                    )
                    .map_err(|error| map_wasm_error(&self.mod_name, &context, error))?;
                check_handler_code(&self.mod_name, &context, code)
            }
            ModEvent::Init => call_plain_handler(
                &mut self.store,
                self.handlers.on_init.as_ref(),
                &self.mod_name,
                &context,
                self.budget,
            ),
            ModEvent::Shutdown => call_plain_handler(
                &mut self.store,
                self.handlers.on_shutdown.as_ref(),
                &self.mod_name,
                &context,
                self.budget,
            ),
            ModEvent::Reload => call_plain_handler(
                &mut self.store,
                self.handlers.on_reload.as_ref(),
                &self.mod_name,
                &context,
                self.budget,
            ),
            // Ola A2b: los hooks de generación/cambio de nodo aún no tienen
            // ABI WASM (el backend Luau los soporta). No-op seguro: el mod
            // WASM sigue vivo y el resto de eventos funcionan igual.
            ModEvent::Generate { .. } | ModEvent::NodeChange { .. } => Ok(()),
            // Ola A3: los eventos de entidad (IA/daño) tampoco tienen ABI
            // WASM todavía (el backend Luau los soporta; los comandos de
            // entidad/sonido tampoco están en el ABI binario, ver la doc del
            // módulo). No-op seguro.
            ModEvent::EntityTick { .. } | ModEvent::EntityDamage { .. } => Ok(()),
            // Ola A3: engine hooks tampoco tienen ABI WASM todavía (el
            // backend Luau las soporta). No-op seguro: el módulo WASM sigue
            // vivo y el resto de eventos funcionan igual.
            ModEvent::EngineHook { .. } => Ok(()),
            // Ola A4: capa visual 2. Los eventos visuales no tienen ABI
            // WASM todavía (el backend Luau los despacha a sus handlers; los
            // comandos visuales tampoco están en el ABI binario, ver
            // [`abi::HOST_COMMAND`]). No-op seguro: el módulo WASM sigue
            // vivo y el resto de eventos funcionan igual.
            ModEvent::TextureLoaded { .. }
            | ModEvent::ModelLoaded { .. }
            | ModEvent::ParticleEmitted { .. }
            | ModEvent::FormEvent { .. }
            | ModEvent::CameraMoved { .. }
            // Fase 13: eventos de metadatos y clima, no-op en WASM.
            | ModEvent::NodeMetadataChange { .. }
            | ModEvent::WeatherChange { .. } => Ok(()),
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

/// Invoca un handler `() -> i32`; `None` (script sin el handler) es no-op.
///
/// Fija el presupuesto (fuel) antes de la llamada: el `Store` arranca con 0
/// fuel (trap inmediato), así que esta fijación es obligatoria.
fn call_plain_handler(
    store: &mut Store<WasmStoreState>,
    handler: Option<&TypedFunc<(), i32>>,
    mod_name: &str,
    context: &str,
    budget: u64,
) -> Result<()> {
    let Some(handler) = handler else {
        return Ok(());
    };
    store
        .set_fuel(budget)
        .map_err(|error| map_wasm_error(mod_name, context, error))?;
    let code = handler
        .call(store, ())
        .map_err(|error| map_wasm_error(mod_name, context, error))?;
    check_handler_code(mod_name, context, code)
}

/// Un handler que devuelve `!= 0` falla la llamada (el contrato del ABI
/// reserva 0 para éxito); la instancia sigue viva.
fn check_handler_code(mod_name: &str, context: &str, code: i32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(Error::Wasm {
            mod_name: mod_name.to_string(),
            message: format!(
                "{context}: handler returned code {code} (the ABI reserves 0 for success)"
            ),
        })
    }
}

/// Busca un export de función en la instancia (sin validar la firma).
///
/// `None` si el módulo no exporta ese nombre (handlers opcionales).
fn find_func(instance: &Instance, store: &mut Store<WasmStoreState>, field: &str) -> Option<Func> {
    instance.get_func(store, field)
}

/// Valida la firma de un export encontrado y lo convierte a [`TypedFunc`].
///
/// `Err` si la firma no coincide (fallo claro y pronto, en la creación de
/// la instancia).
fn typed_func<Params, Results>(
    func: Func,
    store: impl wasmtime::AsContext,
    mod_name: &str,
    script: &str,
    field: &str,
    expected: &str,
) -> Result<TypedFunc<Params, Results>>
where
    Params: wasmtime::WasmParams,
    Results: wasmtime::WasmResults,
{
    func.typed::<Params, Results>(store)
        .map_err(|error| Error::Wasm {
            mod_name: mod_name.to_string(),
            message: format!(
            "script '{script}' export '{field}': wrong signature (expected {expected}): {error}"
        ),
        })
}

/// Sustituye el slot de un handler por el recién validado (último gana, con
/// log en `debug`, igual que los handlers de Luau).
fn install<T>(slot: &mut Option<T>, handler: Option<T>, mod_name: &str, script: &str, field: &str) {
    if let Some(handler) = handler {
        if slot.is_some() {
            tracing::debug!(mod = mod_name, script, field, "handler replaced by a later script");
        }
        *slot = Some(handler);
    }
}

/// Implementación de `env.host_command` (contrato completo en
/// [`abi::HOST_COMMAND`]).
fn handle_host_command(
    state: &HostState,
    mut caller: Caller<'_, WasmStoreState>,
    name_ptr: i32,
    name_len: i32,
    args_ptr: i32,
    args_len: i32,
) -> i32 {
    if !(0..=MAX_HOST_PAYLOAD as i32).contains(&name_len)
        || !(0..=MAX_HOST_PAYLOAD as i32).contains(&args_len)
    {
        return abi::CMD_BAD_ARGS;
    }
    let Some(name_bytes) = read_caller_memory(&mut caller, name_ptr, name_len as usize) else {
        return abi::CMD_BAD_ARGS;
    };
    let Ok(name) = std::str::from_utf8(&name_bytes) else {
        return abi::CMD_BAD_ARGS;
    };
    let Some(args) = read_caller_memory(&mut caller, args_ptr, args_len as usize) else {
        return abi::CMD_BAD_ARGS;
    };

    let command = match parse_command(name, &args) {
        Ok(command) => command,
        Err(ParseError::Unknown) => return abi::CMD_UNKNOWN,
        Err(ParseError::Malformed(reason)) => {
            tracing::debug!(
                mod = %state.mod_name,
                command = name,
                reason = %reason,
                "host_command: malformed arguments"
            );
            return abi::CMD_BAD_ARGS;
        }
    };

    let capability = command.capability();
    if !state.capabilities.contains(&capability) {
        tracing::warn!(
            mod = %state.mod_name,
            command = name,
            capability = %capability,
            "command denied: missing capability (not enqueued)"
        );
        return abi::CMD_DENIED;
    }
    let mut queue = state
        .pending
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    queue.push((command, capability));
    abi::CMD_ENQUEUED
}

/// Implementación de `env.host_query` (ver la doc de [`abi::HOST_QUERY`]).
// La firma plana (estado, caller, 3 pares ptr+len y out) es la del ABI
// host de wasm: los argumentos llegan planos desde el guest y agruparlos
// en un struct no simplificaría el boundary FFI (clippy::too_many_arguments).
#[allow(clippy::too_many_arguments)]
fn handle_host_query(
    state: &HostState,
    mut caller: Caller<'_, WasmStoreState>,
    name_ptr: i32,
    name_len: i32,
    args_ptr: i32,
    args_len: i32,
    out_ptr: i32,
    out_cap: i32,
) -> i32 {
    if !(0..=MAX_HOST_PAYLOAD as i32).contains(&name_len)
        || !(0..=MAX_HOST_PAYLOAD as i32).contains(&args_len)
        || out_ptr < 0
        || out_cap < 0
    {
        return abi::QUERY_BAD_REQUEST;
    }
    let Some(name_bytes) = read_caller_memory(&mut caller, name_ptr, name_len as usize) else {
        return abi::QUERY_BAD_REQUEST;
    };
    let Ok(name) = std::str::from_utf8(&name_bytes) else {
        return abi::QUERY_BAD_REQUEST;
    };
    let Some(args) = read_caller_memory(&mut caller, args_ptr, args_len as usize) else {
        return abi::QUERY_BAD_REQUEST;
    };

    let query = match parse_query(name, &args) {
        Ok(query) => query,
        Err(ParseError::Unknown) => return abi::QUERY_BAD_REQUEST,
        Err(ParseError::Malformed(reason)) => {
            tracing::debug!(
                mod = %state.mod_name,
                query = name,
                reason = %reason,
                "host_query: malformed request"
            );
            return abi::QUERY_BAD_REQUEST;
        }
    };
    if matches!(query, ModQuery::GetTime) && out_cap < 4 {
        return abi::QUERY_BAD_REQUEST;
    }

    if let Some(capability) = query.capability() {
        if !state.capabilities.contains(&capability) {
            tracing::warn!(
                mod = %state.mod_name,
                query = name,
                capability = %capability,
                "query denied: missing capability"
            );
            return abi::QUERY_DENIED;
        }
    }

    match state.host.query(&state.mod_name, &query) {
        ModQueryResult::Node(content) => {
            let content = content.as_bytes();
            let len = content.len().min(out_cap as usize);
            if !write_caller_memory(&mut caller, out_ptr, &content[..len]) {
                return abi::QUERY_BAD_REQUEST;
            }
            i32::try_from(len).unwrap_or(abi::QUERY_BAD_REQUEST)
        }
        ModQueryResult::NotFound => abi::QUERY_NOT_FOUND,
        ModQueryResult::Denied(capability) => {
            // Segunda barrera: el runtime ya chequeó, pero un host defensivo
            // puede volver a negar. Se loguea y se propaga la denegación.
            tracing::warn!(
                mod = %state.mod_name,
                capability = %capability,
                "query denied by the host (second barrier)"
            );
            abi::QUERY_DENIED
        }
        ModQueryResult::Time(seconds) => {
            if !write_caller_memory(&mut caller, out_ptr, &seconds.to_bits().to_le_bytes()) {
                return abi::QUERY_BAD_REQUEST;
            }
            abi::QUERY_TIME
        }
        // Consulta de gameplay diferida en el ABI WASM (ver la doc de
        // [`abi::HOST_QUERY`]): `parse_query` de este backend no produce
        // `GetInventory`, así que el host WASM nunca devuelve este caso —
        // el brazo es defensa (el match es exhaustivo) y reporta la
        // petición como no soportada en vez de paniquear.
        ModQueryResult::Inventory(_) => abi::QUERY_BAD_REQUEST,
        // Ola A3: `get_entity` tampoco está en el ABI WASM (mismo patrón que
        // Inventory): el host WASM nunca devuelve Entity; brazo defensivo.
        ModQueryResult::Entity(_) => abi::QUERY_BAD_REQUEST,
        // Fase 13: metadatos de nodo y clima no están en el ABI WASM.
        ModQueryResult::NodeMetadata(_) => abi::QUERY_BAD_REQUEST,
        ModQueryResult::Weather(_) => abi::QUERY_BAD_REQUEST,
        // Fase 14: ítems no están en el ABI WASM.
        ModQueryResult::Item(_) => abi::QUERY_BAD_REQUEST,
        ModQueryResult::ItemDrop(_) => abi::QUERY_BAD_REQUEST,
        // Fase 16: versión de API no está en el ABI WASM.
        ModQueryResult::ApiVersion(_) => abi::QUERY_BAD_REQUEST,
    }
}

/// Lee `len` bytes de la memoria lineal del módulo llamador en `ptr`.
///
/// `None` si el módulo no exporta la memoria [`abi::MEMORY`], si `ptr` es
/// negativo, o si `ptr..ptr+len` queda fuera de los límites actuales de la
/// memoria (chequeo seguro de wasmtime; sin `unsafe`).
fn read_caller_memory(
    caller: &mut Caller<'_, WasmStoreState>,
    ptr: i32,
    len: usize,
) -> Option<Vec<u8>> {
    if ptr < 0 {
        return None;
    }
    let memory = caller.get_export(abi::MEMORY)?.into_memory()?;
    let mut buffer = vec![0u8; len];
    // `caller` se mueve al contexto de la lectura (último uso); el chequeo
    // de límites de `Memory::read` devuelve Err si el rango cae fuera.
    memory.read(caller, ptr as usize, &mut buffer).ok()?;
    Some(buffer)
}

/// Escribe `bytes` en la memoria lineal del módulo llamador en `ptr`.
///
/// `false` si no hay memoria exportada, `ptr` es negativo, o el destino
/// queda fuera de los límites actuales de la memoria.
fn write_caller_memory(caller: &mut Caller<'_, WasmStoreState>, ptr: i32, bytes: &[u8]) -> bool {
    if ptr < 0 {
        return false;
    }
    let Some(memory) = caller
        .get_export(abi::MEMORY)
        .and_then(|exported| exported.into_memory())
    else {
        return false;
    };
    // `caller` se mueve al contexto de la escritura (último uso).
    memory.write(caller, ptr as usize, bytes).is_ok()
}

/// Error al parsear una orden o consulta desde los bytes del ABI.
#[derive(Debug)]
enum ParseError {
    /// El nombre (comando/consulta) es desconocido.
    Unknown,
    /// Argumentos malformados (motivo descriptivo para el log).
    Malformed(String),
}

/// Parsea una orden desde el nombre + blob de argumentos del ABI.
fn parse_command(name: &str, args: &[u8]) -> std::result::Result<ModCommand, ParseError> {
    match name {
        "set_node" => {
            let pos = parse_pos(args, 0)?;
            let content = parse_length_prefixed(args, 12, "set_node")?;
            Ok(ModCommand::SetNode { pos, content })
        }
        "chat" => Ok(ModCommand::Chat {
            message: parse_length_prefixed(args, 0, "chat")?,
        }),
        "log" => Ok(ModCommand::Log {
            message: parse_length_prefixed(args, 0, "log")?,
        }),
        "schedule_timer" => {
            let pos = parse_pos(args, 0)?;
            let delay_bits = read_u32_le(args, 12).ok_or_else(|| {
                ParseError::Malformed("schedule_timer expects 16 bytes of arguments".into())
            })?;
            let delay = f32::from_bits(delay_bits);
            if !delay.is_finite() || delay <= 0.0 {
                return Err(ParseError::Malformed(
                    "schedule_timer expects a finite delay > 0".into(),
                ));
            }
            Ok(ModCommand::ScheduleTimer { pos, delay })
        }
        _ => Err(ParseError::Unknown),
    }
}

/// Parsea una consulta desde el nombre + blob de argumentos del ABI.
fn parse_query(name: &str, args: &[u8]) -> std::result::Result<ModQuery, ParseError> {
    match name {
        "get_node" => Ok(ModQuery::GetNode {
            pos: parse_pos(args, 0)?,
        }),
        "get_time" => {
            if !args.is_empty() {
                return Err(ParseError::Malformed(
                    "get_time expects no arguments".into(),
                ));
            }
            Ok(ModQuery::GetTime)
        }
        // Fase 14: `get_item` lee la definición de un ítem por nombre.
        "get_item" => {
            let name = parse_length_prefixed(args, 0, "get_item")?;
            Ok(ModQuery::GetItem { name })
        }
        // Fase 16: `get_api_version` lee la versión de la API del motor.
        "get_api_version" => {
            if !args.is_empty() {
                return Err(ParseError::Malformed(
                    "get_api_version expects no arguments".into(),
                ));
            }
            Ok(ModQuery::GetApiVersion)
        }
        _ => Err(ParseError::Unknown),
    }
}

/// Lee tres coordenadas enteras little-endian desde `args[at..]` y las
/// valida en rango `i16` (las coordenadas de bloque son `i16`).
fn parse_pos(args: &[u8], at: usize) -> std::result::Result<V3S, ParseError> {
    let mut coords = [0i16; 3];
    for (index, slot) in coords.iter_mut().enumerate() {
        let value = read_i32_le(args, at + index * 4).ok_or_else(|| {
            ParseError::Malformed(format!(
                "expected an integer coordinate at argument {}",
                index + 1
            ))
        })?;
        *slot = i16::try_from(value).map_err(|_| {
            ParseError::Malformed(format!(
                "coordinate {value} is out of range for an i16 position"
            ))
        })?;
    }
    Ok(V3S::new(coords[0], coords[1], coords[2]))
}

/// Lee un string con prefijo de longitud u32 little-endian desde `args[at..]`.
///
/// El prefijo debe coincidir EXACTAMENTE con el tamaño restante del blob
/// (ni cortos ni largos) y el contenido debe ser UTF-8 válido.
fn parse_length_prefixed(
    args: &[u8],
    at: usize,
    what: &str,
) -> std::result::Result<String, ParseError> {
    let len = read_u32_le(args, at)
        .ok_or_else(|| ParseError::Malformed(format!("{what} expects a length-prefixed string")))?;
    let start = at
        .checked_add(4)
        .ok_or_else(|| ParseError::Malformed(format!("{what} expects a length-prefixed string")))?;
    let end = start
        .checked_add(usize::try_from(len).unwrap_or(usize::MAX))
        .ok_or_else(|| ParseError::Malformed(format!("{what} length prefix overflows")))?;
    let text = args.get(start..end).ok_or_else(|| {
        ParseError::Malformed(format!(
            "{what} length prefix does not match the argument size"
        ))
    })?;
    if end != args.len() {
        return Err(ParseError::Malformed(format!(
            "{what} expects exactly [len][bytes], got trailing bytes"
        )));
    }
    String::from_utf8(text.to_vec())
        .map_err(|error| ParseError::Malformed(format!("{what} expects a UTF-8 string: {error}")))
}

/// Lee un `i32` little-endian en `bytes[at..]` (con aritmética checked).
fn read_i32_le(bytes: &[u8], at: usize) -> Option<i32> {
    let end = at.checked_add(4)?;
    let slice = bytes.get(at..end)?;
    Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Lee un `u32` little-endian en `bytes[at..]` (con aritmética checked).
fn read_u32_le(bytes: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    let slice = bytes.get(at..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Convierte un error de wasmtime en [`Error`] de `lmods`, distinguiendo el
/// agotamiento de fuel (trap [`Trap::OutOfFuel`] →
/// [`Error::BudgetExhausted`], el mod NO muere).
fn map_wasm_error(mod_name: &str, context: &str, error: wasmtime::Error) -> Error {
    if is_out_of_fuel(&error) {
        return Error::BudgetExhausted {
            mod_name: mod_name.to_string(),
            context: context.to_string(),
        };
    }
    Error::Wasm {
        mod_name: mod_name.to_string(),
        message: format!("{context}: {error}"),
    }
}

/// ¿El error (o su causa raíz) es un trap por fuel agotado?
fn is_out_of_fuel(error: &wasmtime::Error) -> bool {
    matches!(
        error.root_cause().downcast_ref::<Trap>(),
        Some(Trap::OutOfFuel)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn config_builder() {
        let config = WasmConfig::new().with_instruction_budget(1_000);
        assert_eq!(config.instruction_budget(), 1_000);
        assert_eq!(WasmConfig::default().instruction_budget(), 10_000_000);
    }

    #[test]
    fn runtime_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<WasmRuntime>();
    }

    #[test]
    fn parse_set_node_command() {
        let mut args = Vec::new();
        args.extend_from_slice(&1i32.to_le_bytes());
        args.extend_from_slice(&(-2i32).to_le_bytes());
        args.extend_from_slice(&3i32.to_le_bytes());
        args.extend_from_slice(&5u32.to_le_bytes());
        args.extend_from_slice(b"stone");
        assert_eq!(
            parse_command("set_node", &args).expect("parse"),
            ModCommand::SetNode {
                pos: V3S::new(1, -2, 3),
                content: "stone".into(),
            }
        );
    }

    #[test]
    fn parse_chat_and_log_commands() {
        let mut args = 5u32.to_le_bytes().to_vec();
        args.extend_from_slice(b"hello");
        assert_eq!(
            parse_command("chat", &args).expect("parse"),
            ModCommand::Chat {
                message: "hello".into()
            }
        );
        assert_eq!(
            parse_command("log", &args).expect("parse"),
            ModCommand::Log {
                message: "hello".into()
            }
        );
    }

    #[test]
    fn parse_schedule_timer_command() {
        let mut args = Vec::new();
        args.extend_from_slice(&0i32.to_le_bytes());
        args.extend_from_slice(&0i32.to_le_bytes());
        args.extend_from_slice(&0i32.to_le_bytes());
        args.extend_from_slice(&2.5f32.to_bits().to_le_bytes());
        assert_eq!(
            parse_command("schedule_timer", &args).expect("parse"),
            ModCommand::ScheduleTimer {
                pos: V3S::ZERO,
                delay: 2.5,
            }
        );
        // Delay no positivo → error.
        args[12..16].copy_from_slice(&(-1.0f32).to_bits().to_le_bytes());
        assert!(parse_command("schedule_timer", &args).is_err());
        // Delay infinito → error.
        args[12..16].copy_from_slice(&f32::INFINITY.to_bits().to_le_bytes());
        assert!(parse_command("schedule_timer", &args).is_err());
    }

    #[test]
    fn parse_command_errors() {
        // Comando desconocido.
        assert!(matches!(
            parse_command("fly", &[]),
            Err(ParseError::Unknown)
        ));
        // Faltan coordenadas.
        assert!(parse_command("set_node", &[]).is_err());
        // Coordenada fuera de rango i16.
        let mut args = Vec::new();
        args.extend_from_slice(&40_000i32.to_le_bytes());
        args.extend_from_slice(&0i32.to_le_bytes());
        args.extend_from_slice(&0i32.to_le_bytes());
        args.extend_from_slice(&5u32.to_le_bytes());
        args.extend_from_slice(b"stone");
        assert!(parse_command("set_node", &args).is_err());
        // Prefijo de longitud que no cuadra con el blob.
        let mut args = 5u32.to_le_bytes().to_vec();
        args.extend_from_slice(b"hel"); // 3 bytes, prefijo dice 5.
        assert!(parse_command("chat", &args).is_err());
        // Bytes sobrantes después del string.
        let mut args = 2u32.to_le_bytes().to_vec();
        args.extend_from_slice(b"hi!");
        assert!(parse_command("log", &args).is_err());
        // schedule_timer con blob corto.
        assert!(parse_command("schedule_timer", &[0u8; 12]).is_err());
    }

    #[test]
    fn parse_queries() {
        let mut args = Vec::new();
        args.extend_from_slice(&1i32.to_le_bytes());
        args.extend_from_slice(&2i32.to_le_bytes());
        args.extend_from_slice(&3i32.to_le_bytes());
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
        assert!(matches!(
            parse_query("get_everything", &[]),
            Err(ParseError::Unknown)
        ));
        assert!(parse_query("get_time", &[0u8; 4]).is_err());
        assert!(parse_query("get_node", &[0u8; 8]).is_err());
    }

    #[test]
    fn handler_nonzero_code_is_an_error() {
        let error = check_handler_code("demo", "event Init", 7).expect_err("code != 0");
        assert!(matches!(error, Error::Wasm { .. }), "{error}");
        assert!(check_handler_code("demo", "event Init", 0).is_ok());
    }

    /// Host nulo para los tests de WASM (no ejecuta comandos ni consultas).
    struct NullHost;

    impl ModHostAccess for NullHost {
        fn execute_command(&self, _mod_name: &str, _cmd: ModCommand) -> Result<()> {
            Ok(())
        }
        fn query(&self, _mod_name: &str, _q: &ModQuery) -> ModQueryResult {
            ModQueryResult::NotFound
        }
    }

    #[test]
    fn wasm_memory_max_pages_round_trip() {
        let config = WasmConfig::new().with_memory_max_pages(4);
        assert_eq!(config.memory_max_pages(), Some(4));
        assert_eq!(WasmConfig::default().memory_max_pages(), None);
    }

    #[test]
    fn wasm_memory_max_rejects_oversized_initial_memory() {
        // Un módulo que declara 100 páginas (6.4 MiB) de memoria inicial con
        // un tope de 1 página (64 KiB) debe fallar al instanciar.
        let wat = r#"(module (memory (export "memory") 100))"#;
        let wasm = wat::parse_str(wat).expect("WAT válido");
        let manifest = ModManifest::from_toml("name = \"demo\"\nscripts = [\"init.wasm\"]")
            .expect("manifiesto válido");
        let config = WasmConfig::new().with_memory_max_pages(1);
        let runtime = WasmRuntime::with_config(config);
        let result = runtime.create_instance(
            &manifest,
            &[("init.wasm".into(), ScriptSource::Wasm(wasm))],
            Arc::new(NullHost),
        );
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("esperaba error por exceder el tope de memoria, se obtuvo Ok"),
        };
        assert!(matches!(error, Error::Wasm { .. }), "{error}");
    }
}
