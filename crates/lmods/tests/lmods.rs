//! Tests end-to-end de `lmods`: runtime Luau, cola de comandos, sandbox,
//! capacidades, presupuesto de instrucciones, consultas, hot reload, watcher
//! y un runtime alternativo (echo) que demuestra que la puerta `ModRuntime`
//! es intercambiable.
//!
//! Los scripts Luau van inline (sin dependencias de archivos cuando se
//! puede); los tests de registro/watcher usan directorios temporales.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lcore::V3S;
use lmods::api::{ModCommand, ModEvent, ModQuery, ModQueryResult};
use lmods::luau::{LuauConfig, LuauRuntime};
use lmods::runtime::{ModHostAccess, ModInstance, ModRuntime};
use lmods::{Capability, Error, ModManifest, ModRegistry};

// ---------------------------------------------------------------------------
// Host de prueba: registra comandos y sirve datos de mundo fijos.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct TestHost {
    executed: Mutex<Vec<(String, ModCommand)>>,
    nodes: Mutex<HashMap<(i16, i16, i16), String>>,
    time_bits: AtomicU32,
}

impl TestHost {
    fn set_time(&self, seconds: f32) {
        self.time_bits.store(seconds.to_bits(), Ordering::Relaxed);
    }

    fn set_node(&self, pos: V3S, content: &str) {
        self.nodes
            .lock()
            .expect("lock")
            .insert((pos.x, pos.y, pos.z), content.to_string());
    }

    fn executed(&self) -> Vec<(String, ModCommand)> {
        self.executed.lock().expect("lock").clone()
    }
}

impl ModHostAccess for TestHost {
    fn execute_command(&self, mod_name: &str, cmd: ModCommand) -> lmods::Result<()> {
        if let ModCommand::SetNode { pos, content } = &cmd {
            self.nodes
                .lock()
                .expect("lock")
                .insert((pos.x, pos.y, pos.z), content.clone());
        }
        self.executed
            .lock()
            .expect("lock")
            .push((mod_name.to_string(), cmd));
        Ok(())
    }

    fn query(&self, _mod_name: &str, q: &ModQuery) -> ModQueryResult {
        match q {
            ModQuery::GetNode { pos } => self
                .nodes
                .lock()
                .expect("lock")
                .get(&(pos.x, pos.y, pos.z))
                .map_or(ModQueryResult::NotFound, |name| {
                    ModQueryResult::Node(name.clone())
                }),
            ModQuery::GetTime => {
                ModQueryResult::Time(f32::from_bits(self.time_bits.load(Ordering::Relaxed)))
            }
            // Puente de gameplay (lo consume lserver): este host de test no
            // simula inventarios, así que la consulta responde "sin datos".
            ModQuery::GetInventory { .. } => ModQueryResult::NotFound,
            // Ola A3: este host de test no simula entidades.
            ModQuery::GetEntity { .. } => ModQueryResult::NotFound,
            // Fases 13/14: metadatos, clima e ítems no simulados aquí.
            ModQuery::GetNodeMetadata { .. } | ModQuery::GetWeather | ModQuery::GetItem { .. } => {
                ModQueryResult::NotFound
            }
            // Fase 16: versión de API del motor.
            ModQuery::GetApiVersion => ModQueryResult::ApiVersion(lcore::API_VERSION),
        }
    }
}

// ---------------------------------------------------------------------------
// Utilidades de directorios temporales.
// ---------------------------------------------------------------------------

fn temp_mods_dir(test_name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lmods-integration-{}-{}",
        test_name,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_mod(dir: &Path, name: &str, manifest: &str, scripts: &[(&str, &str)]) {
    let mod_dir = dir.join(name);
    std::fs::create_dir_all(&mod_dir).expect("create mod dir");
    std::fs::write(mod_dir.join("mod.toml"), manifest).expect("write manifest");
    for (script, code) in scripts {
        let path = mod_dir.join(script);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create script dir");
        }
        std::fs::write(path, code).expect("write script");
    }
}

fn registry(dir: &Path, host: Arc<TestHost>) -> ModRegistry {
    ModRegistry::new(Arc::new(LuauRuntime::new()), host, dir)
}

// ---------------------------------------------------------------------------
// Cola de comandos end-to-end.
// ---------------------------------------------------------------------------

#[test]
fn script_commands_are_drained_and_executed_by_the_host() {
    let dir = temp_mods_dir("queue");
    write_mod(
        &dir,
        "builder",
        r#"
name = "builder"
capabilities = ["node_read", "node_edit", "chat", "server_log", "timers"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
host.command("set_node", 1, 2, 3, "stone")
host.command("chat", "hello")
host.command("log", "built something")
host.command("schedule_timer", 4, 5, 6, 2.5)
return {
    on_init = function()
        host.command("chat", "init done")
    end,
}
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, Arc::clone(&host));
    assert_eq!(registry.load_all().expect("load_all"), 1);
    assert_eq!(registry.runtime_name(), "luau");

    // Al cargar, el chunk encola 4 órdenes (el contenido viaja por nombre).
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 4);
    assert_eq!(drained[0].0, "builder");
    assert!(matches!(
        &drained[0].1,
        ModCommand::SetNode { pos, content }
            if *pos == V3S::new(1, 2, 3) && content == "stone"
    ));
    assert_eq!(drained[0].2, Capability::NodeEdit);
    assert!(matches!(&drained[1].1, ModCommand::Chat { message } if message == "hello"));
    assert_eq!(drained[1].2, Capability::Chat);
    assert!(matches!(&drained[2].1, ModCommand::Log { message } if message == "built something"));
    assert_eq!(drained[2].2, Capability::ServerLog);
    assert!(matches!(
        &drained[3].1,
        ModCommand::ScheduleTimer { pos, delay }
            if *pos == V3S::new(4, 5, 6) && (*delay - 2.5).abs() < f32::EPSILON
    ));
    assert_eq!(drained[3].2, Capability::Timers);

    // Tras el drenaje, la cola queda vacía.
    assert!(registry.drain_all_commands().is_empty());

    // El servidor ejecuta las órdenes drenadas (fuera del VM).
    for (name, cmd, _capability) in drained {
        host.execute_command(&name, cmd).expect("execute");
    }
    let executed = host.executed();
    assert_eq!(executed.len(), 4);
    assert!(matches!(
        &executed[0].1,
        ModCommand::SetNode { content, .. } if content == "stone"
    ));

    // El nodo quedó en el mundo: la consulta lo lee de vuelta.
    let result = registry
        .run_query(
            "builder",
            &ModQuery::GetNode {
                pos: V3S::new(1, 2, 3),
            },
        )
        .expect("query");
    assert_eq!(result, ModQueryResult::Node("stone".into()));

    // Despachar Init encola una orden más (desde el handler).
    registry.dispatch_event(&ModEvent::Init).expect("dispatch");
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "init done"
    ));
}

// ---------------------------------------------------------------------------
// Hooks de generación / cambio de nodo (ola A2b).
// ---------------------------------------------------------------------------

/// Regresión del bug A2b: en este VM el `==` es estricto con la etiqueta
/// del valor — los literales de los scripts son `NUMBER` (f64) y un
/// `Value::Integer` de Rust entra como `INTEGER` —, así que los argumentos
/// de los handlers deben llegar como `f64`. Si llegaran como enteros, todo
/// `x == 3` de un script sería falso en silencio y un `host.command`
/// condicional (p. ej. el `SetNode` de `on_generate` que cava un bloque)
/// nunca se encolaría. Verificado también full-stack en
/// `crates/lserver/tests/mods_integration.rs`.
#[test]
fn generate_and_node_change_hooks_receive_comparable_numbers() {
    let dir = temp_mods_dir("hooks-a2b");
    write_mod(
        &dir,
        "hooks",
        r#"
name = "hooks"
capabilities = ["node_edit", "generation", "node_events", "server_log"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
return {
    on_generate = function(bx, by, bz)
        host.command("log", "GEN " .. tostring(bx) .. "," .. tostring(by) .. "," .. tostring(bz))
        if bx == 0 and by == 0 and bz == 0 then
            host.command("set_node", 8, 8, 8, "air")
        end
    end,
    on_node_change = function(x, y, z, old, new, player)
        if x == 4 and z == 4 then
            host.command("set_node", 5, 60, 5, "marker")
            host.command("log", "cambio de " .. player)
        end
    end,
}
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, Arc::clone(&host));
    assert_eq!(registry.load_all().expect("load_all"), 1);

    // `on_generate` del bloque (0,0,0): la condición `bx == 0 and by == 0
    // and bz == 0` debe dar true y el SetNode encolarse (además del log).
    registry
        .dispatch_event(&ModEvent::Generate { pos: V3S::ZERO })
        .expect("dispatch Generate");
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 2, "log + set_node encolados por on_generate");
    assert!(matches!(
        &drained[0].1,
        ModCommand::Log { message } if message == "GEN 0,0,0"
    ));
    assert!(matches!(
        &drained[1].1,
        ModCommand::SetNode { pos, content }
            if *pos == V3S::new(8, 8, 8) && content == "air"
    ));
    assert_eq!(drained[1].2, Capability::NodeEdit);

    // Bloque que NO es (0,0,0): solo el log (la condición no aplica).
    registry
        .dispatch_event(&ModEvent::Generate {
            pos: V3S::new(1, 0, 0),
        })
        .expect("dispatch Generate");
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Log { message } if message == "GEN 1,0,0"
    ));

    // `on_node_change` en (4,60,4): el mod reacciona con otro SetNode.
    registry
        .dispatch_event(&ModEvent::NodeChange {
            pos: V3S::new(4, 60, 4),
            old: 11,
            new: 12,
            player: "tester".to_string(),
        })
        .expect("dispatch NodeChange");
    let drained = registry.drain_all_commands();
    assert_eq!(
        drained.len(),
        2,
        "set_node + log encolados por on_node_change"
    );
    assert!(matches!(
        &drained[0].1,
        ModCommand::SetNode { pos, content }
            if *pos == V3S::new(5, 60, 5) && content == "marker"
    ));
    assert!(matches!(
        &drained[1].1,
        ModCommand::Log { message } if message == "cambio de tester"
    ));

    // `on_node_change` en otra posición: el mod no reacciona.
    registry
        .dispatch_event(&ModEvent::NodeChange {
            pos: V3S::new(9, 60, 9),
            old: 10,
            new: 11,
            player: "tester".to_string(),
        })
        .expect("dispatch NodeChange");
    assert!(registry.drain_all_commands().is_empty());
}

/// Ola A2b (filtro por capacidad): `ModRegistry::dispatch_event` solo
/// despacha `Generate`/`NodeChange` a los mods que declaran `generation`/
/// `node_events`; los mods sin la capacidad no reciben el evento (su handler
/// ni se ejecuta).
#[test]
fn generate_and_node_change_events_are_filtered_by_capability() {
    let dir = temp_mods_dir("hooks-cap-filter");
    // Mod CON las capacidades de los hooks.
    write_mod(
        &dir,
        "listener",
        r#"
name = "listener"
capabilities = ["generation", "node_events", "server_log"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
return {
    on_generate = function()
        host.command("log", "gen")
    end,
    on_node_change = function()
        host.command("log", "change")
    end,
}
"#,
        )],
    );
    // Mod SIN ninguna de las dos (solo log): no debe recibir ninguno.
    write_mod(
        &dir,
        "bystander",
        r#"
name = "bystander"
capabilities = ["server_log"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
return {
    on_generate = function()
        host.command("log", "gen")
    end,
    on_node_change = function()
        host.command("log", "change")
    end,
}
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, Arc::clone(&host));
    assert_eq!(registry.load_all().expect("load_all"), 2);

    // Init va a TODOS (sin capacidad requerida): ningún handler de hooks
    // se ejecuta, pero el evento sí se despacha (sin fallos).
    registry
        .dispatch_event(&ModEvent::Init)
        .expect("dispatch Init");
    assert!(registry.drain_all_commands().is_empty());

    // Generate: solo el `listener` reacciona.
    registry
        .dispatch_event(&ModEvent::Generate { pos: V3S::ZERO })
        .expect("dispatch Generate");
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1, "solo el mod con `generation` reacciona");
    assert_eq!(drained[0].0, "listener");
    assert!(matches!(&drained[0].1, ModCommand::Log { message } if message == "gen"));

    // NodeChange: solo el `listener` reacciona.
    registry
        .dispatch_event(&ModEvent::NodeChange {
            pos: V3S::ZERO,
            old: 10,
            new: 11,
            player: "tester".to_string(),
        })
        .expect("dispatch NodeChange");
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1, "solo el mod con `node_events` reacciona");
    assert_eq!(drained[0].0, "listener");
    assert!(matches!(
        &drained[0].1,
        ModCommand::Log { message } if message == "change"
    ));
}

// ---------------------------------------------------------------------------
// Sandbox: globals peligrosas nil, tables protegidas, print funciona.
// ---------------------------------------------------------------------------

#[test]
fn sandbox_blocks_dangerous_globals_and_keeps_print() {
    let dir = temp_mods_dir("sandbox");
    write_mod(
        &dir,
        "probe",
        r#"
name = "probe"
capabilities = ["server_log"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
local function flag(ok) return ok and "1" or "0" end
local summary = table.concat({
    flag(os == nil),          -- librería os: no cargada
    flag(io == nil),          -- Luau no tiene io
    flag(debug == nil),       -- librería debug: no cargada
    flag(load == nil),        -- Luau no tiene load
    flag(loadstring == nil),  -- Luau no tiene loadstring
    flag(require == nil),     -- Luau no tiene require
    flag(dofile == nil),      -- Luau no tiene dofile
    flag(type(print) == "function"),
    flag(not pcall(function() host.command = nil end)),  -- host: solo lectura
    flag(not pcall(function() host.query = nil end)),
    flag(not pcall(function() math.max = nil end)),      -- libs: protegidas
    flag(not pcall(function() _G.sneaky = 1 end)),       -- globales base: protegidas
}, ",")
return { on_init = function() host.command("log", summary) end }
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, host);
    registry.load_all().expect("load_all");
    registry.dispatch_event(&ModEvent::Init).expect("dispatch");

    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    let ModCommand::Log { message } = &drained[0].1 else {
        panic!("expected a log command, got {:?}", drained[0].1);
    };
    // Orden: os,io,debug,load,loadstring,require,dofile,print,host.command,
    // host.query,math,_G — todas deben dar "1".
    assert_eq!(message, "1,1,1,1,1,1,1,1,1,1,1,1");
}

#[test]
fn print_output_reaches_the_configured_hook() {
    let printed = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&printed);
    let runtime = LuauRuntime::with_config(LuauConfig::new().with_print_hook(move |text| {
        sink.lock().expect("lock").push(text.to_string());
    }));

    let dir = temp_mods_dir("print");
    write_mod(
        &dir,
        "talker",
        "name = \"talker\"\nscripts = [\"init.luau\"]",
        &[(
            "init.luau",
            r#"
print("hello from mod")
print("second line")
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = ModRegistry::new(Arc::new(runtime), host, &dir);
    registry.load_all().expect("load_all");

    let lines = printed.lock().expect("lock").clone();
    assert_eq!(lines, vec!["hello from mod", "second line"]);
}

// ---------------------------------------------------------------------------
// Capacidades: denegación de comandos y consultas.
// ---------------------------------------------------------------------------

#[test]
fn commands_and_queries_without_capability_are_denied() {
    let dir = temp_mods_dir("caps");
    write_mod(
        &dir,
        "limited",
        r#"
name = "limited"
capabilities = ["chat"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
host.command("set_node", 0, 0, 0, "stone") -- sin NodeEdit: denegado
host.command("chat", "allowed")
return {
    on_init = function()
        host.command("schedule_timer", 0, 0, 0, 1.0) -- sin Timers: denegado
    end,
}
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, Arc::clone(&host));
    registry.load_all().expect("load_all");

    // Solo el chat sobrevive; el set_node denegado no se encola.
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(&drained[0].1, ModCommand::Chat { .. }));

    // El timer del handler también se deniega.
    registry.dispatch_event(&ModEvent::Init).expect("dispatch");
    assert!(registry.drain_all_commands().is_empty());
    assert!(host.executed().is_empty());

    // Consulta sin NodeRead → Denied (consultable).
    let result = registry
        .run_query("limited", &ModQuery::GetNode { pos: V3S::ZERO })
        .expect("query");
    assert_eq!(result, ModQueryResult::Denied(Capability::NodeRead));

    // GetTime no requiere capacidad.
    host.set_time(7.5);
    let result = registry
        .run_query("limited", &ModQuery::GetTime)
        .expect("query");
    assert_eq!(result, ModQueryResult::Time(7.5));
}

#[test]
fn denied_queries_return_nil_to_scripts() {
    let dir = temp_mods_dir("caps-query");
    write_mod(
        &dir,
        "reader",
        r#"
name = "reader"
capabilities = ["server_log"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
local node = host.query("get_node", 0, 0, 0) -- sin NodeRead: nil
return { on_init = function() host.command("log", tostring(node)) end }
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    // Ni con datos en el host: la capacidad se chequea antes.
    host.set_node(V3S::ZERO, "stone");
    let mut registry = registry(&dir, host);
    registry.load_all().expect("load_all");
    registry.dispatch_event(&ModEvent::Init).expect("dispatch");

    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Log { message } if message == "nil"
    ));
}

// ---------------------------------------------------------------------------
// Presupuesto de instrucciones: bucle infinito interrumpido, mod vivo.
// ---------------------------------------------------------------------------

#[test]
fn infinite_loop_is_interrupted_but_the_mod_survives() {
    let dir = temp_mods_dir("budget");
    write_mod(
        &dir,
        "loop",
        r#"
name = "loop"
capabilities = ["chat"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
host.command("chat", "before the loop")
return {
    on_init = function()
        host.command("chat", "entered")
        while true do
        end
    end,
    on_shutdown = function()
        host.command("chat", "after")
    end,
}
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    let runtime = LuauRuntime::with_config(LuauConfig::new().with_instruction_budget(100_000));
    let mut registry = ModRegistry::new(Arc::new(runtime), host, &dir);
    registry.load_all().expect("load_all");

    // Despachar Init: la llamada aborta con BudgetExhausted…
    let error = registry
        .instance_mut("loop")
        .expect("mod loaded")
        .dispatch_event(&ModEvent::Init)
        .expect_err("must be interrupted");
    assert!(
        matches!(&error, Error::BudgetExhausted { mod_name, .. } if mod_name == "loop"),
        "unexpected error: {error}"
    );

    // …pero el mod NO muere: las órdenes encoladas antes del bucle (la del
    // chunk y la del handler, encolada justo antes de entrar) sobreviven,
    // porque viven en Rust, fuera del VM.
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 2);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "before the loop"
    ));
    assert!(matches!(
        &drained[1].1,
        ModCommand::Chat { message } if message == "entered"
    ));

    // …y el VM sigue vivo para otros eventos.
    registry
        .instance_mut("loop")
        .expect("mod loaded")
        .dispatch_event(&ModEvent::Shutdown)
        .expect("shutdown works after interruption");
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "after"
    ));
}

#[test]
fn runaway_script_at_load_time_is_interrupted_too() {
    let dir = temp_mods_dir("budget-load");
    write_mod(
        &dir,
        "runaway",
        "name = \"runaway\"\nscripts = [\"init.luau\"]",
        &[(
            "init.luau",
            r#"
while true do
end
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    let runtime = LuauRuntime::with_config(LuauConfig::new().with_instruction_budget(100_000));
    let mut registry = ModRegistry::new(Arc::new(runtime), host, &dir);

    // La carga también está acotada: el mod no se carga, el registro sigue.
    let error = registry.load("runaway").expect_err("must be interrupted");
    assert!(matches!(error, Error::BudgetExhausted { .. }), "{error}");
    assert!(!registry.contains("runaway"));
}

// ---------------------------------------------------------------------------
// Consultas vía host inyectado (callback Lua y ruta Rust).
// ---------------------------------------------------------------------------

#[test]
fn host_query_returns_world_data_to_scripts() {
    let dir = temp_mods_dir("query");
    write_mod(
        &dir,
        "reader",
        r#"
name = "reader"
capabilities = ["node_read", "server_log"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
local node = host.query("get_node", 1, 2, 3)
local missing = host.query("get_node", 9, 9, 9)
local moment = host.query("get_time")
return {
    on_init = function()
        host.command("log", "node=" .. tostring(node))
        host.command("log", "missing=" .. tostring(missing))
        host.command("log", "time=" .. string.format("%.2f", moment))
    end,
}
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    host.set_node(V3S::new(1, 2, 3), "stone");
    host.set_time(2.5);

    let mut registry = registry(&dir, Arc::clone(&host));
    registry.load_all().expect("load_all");
    registry.dispatch_event(&ModEvent::Init).expect("dispatch");

    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 3);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Log { message } if message == "node=stone"
    ));
    assert!(matches!(
        &drained[1].1,
        ModCommand::Log { message } if message == "missing=nil"
    ));
    assert!(matches!(
        &drained[2].1,
        ModCommand::Log { message } if message == "time=2.50"
    ));
}

#[test]
fn malformed_host_calls_raise_luau_errors_catchable_by_pcall() {
    let dir = temp_mods_dir("bad-call");
    write_mod(
        &dir,
        "strict",
        r#"
name = "strict"
capabilities = ["chat", "server_log"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
local ok = pcall(function() host.command("fly") end)          -- comando desconocido
local ok2 = pcall(function() host.command("chat", 42) end)    -- argumento no texto
local ok3 = pcall(function() host.query("get_everything") end) -- consulta desconocida
return {
    on_init = function()
        host.command("log", string.format("%d%d%d", ok and 1 or 0, ok2 and 1 or 0, ok3 and 1 or 0))
    end,
}
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, host);
    registry.load_all().expect("load_all");
    registry.dispatch_event(&ModEvent::Init).expect("dispatch");

    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    // Las tres llamadas malformadas deben fallar (pcall → false).
    assert!(matches!(
        &drained[0].1,
        ModCommand::Log { message } if message == "000"
    ));
}

// ---------------------------------------------------------------------------
// Hot reload: el VM es desechable, el mundo vive en Rust.
// ---------------------------------------------------------------------------

#[test]
fn hot_reload_replaces_the_vm_and_keeps_the_world() {
    let dir = temp_mods_dir("reload");
    let manifest = r#"
name = "chatty"
capabilities = ["chat"]
scripts = ["init.luau"]
"#;
    write_mod(
        &dir,
        "chatty",
        manifest,
        &[(
            "init.luau",
            "return { on_init = function() host.command(\"chat\", \"version 1\") end }",
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, Arc::clone(&host));
    registry.load_all().expect("load_all");
    registry.dispatch_event(&ModEvent::Init).expect("init v1");
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "version 1"
    ));

    // Editar el script y recargar: VM nuevo, mismo registro.
    write_mod(
        &dir,
        "chatty",
        manifest,
        &[(
            "init.luau",
            "return { on_init = function() host.command(\"chat\", \"version 2\") end }",
        )],
    );
    registry.reload("chatty").expect("reload");
    registry.dispatch_event(&ModEvent::Init).expect("init v2");
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "version 2"
    ));

    // Las órdenes pendientes de la instancia vieja se pierden al recargar
    // (el VM es desechable; el servidor drena cada tick).
    registry
        .instance_mut("chatty")
        .expect("mod")
        .dispatch_event(&ModEvent::Init)
        .expect("init (pending)");
    assert_eq!(registry.drain_all_commands().len(), 1); // pendiente: v2
    registry.reload("chatty").expect("reload again");
    assert!(registry.drain_all_commands().is_empty()); // la pendiente murió con el VM viejo

    // Un reload con script roto deja el mod anterior intacto.
    write_mod(
        &dir,
        "chatty",
        manifest,
        &[("init.luau", "this is not valid luau !!!")],
    );
    assert!(registry.reload("chatty").is_err());
    assert!(registry.contains("chatty"));
    registry
        .instance_mut("chatty")
        .expect("old instance survives")
        .dispatch_event(&ModEvent::Init)
        .expect("old vm still works");
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "version 2"
    ));
}

#[test]
fn timer_and_reload_events_reach_handlers() {
    let dir = temp_mods_dir("timer");
    write_mod(
        &dir,
        "timer_mod",
        r#"
name = "timer_mod"
capabilities = ["server_log"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            r#"
return {
    on_timer = function(x, y, z)
        host.command("log", string.format("timer at %d,%d,%d", x, y, z))
    end,
    on_reload = function()
        host.command("log", "reloaded")
    end,
}
"#,
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, host);
    registry.load_all().expect("load_all");

    // ModEvent::Timer entrega la posición como tres enteros (x, y, z).
    registry
        .dispatch_event(&ModEvent::Timer {
            pos: V3S::new(7, -8, 9),
        })
        .expect("dispatch timer");
    // ModEvent::Reload no lleva datos.
    registry
        .dispatch_event(&ModEvent::Reload)
        .expect("dispatch reload");

    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 2);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Log { message } if message == "timer at 7,-8,9"
    ));
    assert!(matches!(
        &drained[1].1,
        ModCommand::Log { message } if message == "reloaded"
    ));
}

#[test]
fn unload_dispatches_shutdown_and_removes_the_mod() {
    let dir = temp_mods_dir("unload");
    write_mod(
        &dir,
        "bye",
        r#"
name = "bye"
capabilities = ["chat"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            "return { on_init = function() host.command(\"chat\", \"hi\") end }",
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, host);
    registry.load_all().expect("load_all");
    assert!(registry.contains("bye"));

    registry.unload("bye").expect("unload");
    assert!(!registry.contains("bye"));
    assert!(registry.is_empty());
    assert!(matches!(registry.unload("bye"), Err(Error::ModNotFound(_))));
}

// ---------------------------------------------------------------------------
// Aislamiento: un mod roto no bloquea a los demás.
// ---------------------------------------------------------------------------

#[test]
fn one_failing_mod_does_not_block_the_others() {
    let dir = temp_mods_dir("isolation");
    write_mod(
        &dir,
        "aaa_broken",
        r#"
name = "aaa_broken"
capabilities = ["chat"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            "return { on_init = function() error(\"boom\") end }",
        )],
    );
    write_mod(
        &dir,
        "bbb_healthy",
        r#"
name = "bbb_healthy"
capabilities = ["chat"]
scripts = ["init.luau"]
"#,
        &[(
            "init.luau",
            "return { on_init = function() host.command(\"chat\", \"healthy\") end }",
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, host);
    assert_eq!(registry.load_all().expect("load_all"), 2);

    // El mod roto falla, pero el sano recibió el evento igualmente.
    let error = registry
        .dispatch_event(&ModEvent::Init)
        .expect_err("aggregate error");
    assert!(matches!(error, Error::DispatchFailed { .. }), "{error}");

    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].0, "bbb_healthy");
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "healthy"
    ));
}

// ---------------------------------------------------------------------------
// Watcher de hot reload (polling determinista + event-driven best effort).
// ---------------------------------------------------------------------------

#[test]
fn polling_watcher_reports_changed_mods() {
    let dir = temp_mods_dir("watch-poll");
    write_mod(&dir, "observed", "name = \"observed\"\nscripts = []", &[]);

    let watcher = lmods::watcher::ModWatcher::spawn_polling(dir.clone(), Duration::from_millis(30))
        .expect("spawn polling watcher");

    // Cambio 1: archivo nuevo.
    std::fs::write(dir.join("observed").join("init.luau"), "return {}").expect("write script");
    assert_eq!(
        watcher.recv_timeout(Duration::from_secs(10)).as_deref(),
        Some("observed")
    );

    // Cambio 2: reescritura.
    std::fs::write(dir.join("observed").join("init.luau"), "return { x = 1 }")
        .expect("rewrite script");
    assert_eq!(
        watcher.recv_timeout(Duration::from_secs(10)).as_deref(),
        Some("observed")
    );

    // Sin cambios: no hay notificaciones.
    assert_eq!(watcher.recv_timeout(Duration::from_millis(300)), None);
}

#[test]
fn polling_watcher_end_to_end_hot_reload() {
    let dir = temp_mods_dir("watch-e2e");
    let manifest = "name = \"watched\"\ncapabilities = [\"chat\"]\nscripts = [\"init.luau\"]";
    write_mod(
        &dir,
        "watched",
        manifest,
        &[(
            "init.luau",
            "return { on_init = function() host.command(\"chat\", \"v1\") end }",
        )],
    );

    let host = Arc::new(TestHost::default());
    let mut registry = registry(&dir, Arc::clone(&host));
    registry.load_all().expect("load_all");

    let watcher = lmods::watcher::ModWatcher::spawn_polling(dir.clone(), Duration::from_millis(30))
        .expect("spawn polling watcher");

    // El "editor" cambia el mod.
    write_mod(
        &dir,
        "watched",
        manifest,
        &[(
            "init.luau",
            "return { on_init = function() host.command(\"chat\", \"v2\") end }",
        )],
    );

    // El watcher avisa → el servidor recarga → nuevo comportamiento.
    assert_eq!(
        watcher.recv_timeout(Duration::from_secs(10)).as_deref(),
        Some("watched")
    );
    registry.reload("watched").expect("reload on change");
    registry.dispatch_event(&ModEvent::Init).expect("dispatch");

    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "v2"
    ));
}

#[test]
fn event_watcher_works_when_inotify_is_available() {
    let dir = temp_mods_dir("watch-event");
    write_mod(&dir, "demo", "name = \"demo\"\nscripts = []", &[]);

    match lmods::watcher::ModWatcher::spawn(dir.clone()) {
        Ok(watcher) => {
            std::fs::write(dir.join("demo").join("init.luau"), "return {}").expect("write script");
            assert_eq!(
                watcher.recv_timeout(Duration::from_secs(15)).as_deref(),
                Some("demo"),
                "inotify disponible debería reportar el cambio"
            );
        }
        Err(error) => {
            // Entorno sin inotify: el fallback de polling (testeado arriba)
            // cubre este caso; se loguea para el reporte.
            println!("event watcher unavailable here ({error}); polling fallback covers it");
        }
    }
}

// ---------------------------------------------------------------------------
// La puerta ModRuntime es intercambiable: runtime echo (sin Luau).
// ---------------------------------------------------------------------------

/// Runtime alternativo que demuestra que `ModRegistry` y el servidor no
/// dependen de Luau: no parsea scripts, solo registra actividad.
#[derive(Default)]
struct EchoRuntime {
    log: Arc<Mutex<Vec<String>>>,
}

struct EchoInstance {
    log: Arc<Mutex<Vec<String>>>,
    commands: Vec<(ModCommand, Capability)>,
}

impl ModInstance for EchoInstance {
    fn dispatch_event(&mut self, event: &ModEvent) -> lmods::Result<()> {
        self.log
            .lock()
            .expect("lock")
            .push(format!("event:{}", event.name()));
        Ok(())
    }

    fn run_query(&mut self, query: &ModQuery) -> lmods::Result<ModQueryResult> {
        self.log.lock().expect("lock").push("query".to_string());
        match query {
            ModQuery::GetTime => Ok(ModQueryResult::Time(42.0)),
            ModQuery::GetNode { .. } => Ok(ModQueryResult::Node("echo-node".into())),
            // Puente de gameplay (lo consume lserver): el runtime echo no
            // simula inventarios.
            ModQuery::GetInventory { .. } => Ok(ModQueryResult::NotFound),
            // Ola A3: el runtime echo no simula entidades.
            ModQuery::GetEntity { .. } => Ok(ModQueryResult::NotFound),
            // Fases 13/14: metadatos, clima e ítems no simulados aquí.
            ModQuery::GetNodeMetadata { .. } | ModQuery::GetWeather | ModQuery::GetItem { .. } => {
                Ok(ModQueryResult::NotFound)
            }
            // Fase 16: versión de API del motor.
            ModQuery::GetApiVersion => Ok(ModQueryResult::ApiVersion(lcore::API_VERSION)),
        }
    }

    fn drain_commands(&mut self) -> Vec<(ModCommand, Capability)> {
        std::mem::take(&mut self.commands)
    }
}

impl ModRuntime for EchoRuntime {
    fn name(&self) -> &str {
        "echo"
    }

    fn create_instance(
        &self,
        manifest: &ModManifest,
        _scripts: &[(String, lmods::runtime::ScriptSource)],
        _host: Arc<dyn ModHostAccess>,
    ) -> lmods::Result<Box<dyn ModInstance>> {
        self.log
            .lock()
            .expect("lock")
            .push(format!("create:{}", manifest.name));
        Ok(Box::new(EchoInstance {
            log: Arc::clone(&self.log),
            commands: vec![(
                ModCommand::Chat {
                    message: "echo".into(),
                },
                Capability::Chat,
            )],
        }))
    }
}

#[test]
fn echo_runtime_demonstrates_the_swappable_gate() {
    let dir = temp_mods_dir("echo");
    // Script que ni siquiera es Luau válido: el runtime echo no lo parsea.
    write_mod(
        &dir,
        "echo_mod",
        "name = \"echo_mod\"\nscripts = [\"anything.luau\"]",
        &[("anything.luau", "not even luau syntax ???")],
    );

    let echo = EchoRuntime::default();
    let log = Arc::clone(&echo.log);
    let host = Arc::new(TestHost::default());
    let mut registry = ModRegistry::new(Arc::new(echo), host, &dir);
    assert_eq!(registry.load_all().expect("load_all"), 1);
    assert_eq!(registry.runtime_name(), "echo");

    registry.dispatch_event(&ModEvent::Init).expect("dispatch");
    registry
        .dispatch_event(&ModEvent::Shutdown)
        .expect("dispatch");

    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].0, "echo_mod");
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "echo"
    ));
    assert_eq!(drained[0].2, Capability::Chat);

    let entries = log.lock().expect("lock").clone();
    assert!(entries.iter().any(|entry| entry == "create:echo_mod"));
    assert!(entries.iter().any(|entry| entry == "event:Init"));
    assert!(entries.iter().any(|entry| entry == "event:Shutdown"));
}
