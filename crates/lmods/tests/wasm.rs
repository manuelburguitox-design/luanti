//! Tests del backend WASM (`WasmRuntime`): cola de comandos vía
//! `host_command`, consultas vía `host_query`, fuel (bucle infinito →
//! trap → `Error::BudgetExhausted` sin colgar), capacidades, handlers de
//! lifecycle, `_start` al cargar, módulos inválidos y carga desde disco.
//!
//! Los módulos wasm se construyen inline con la crate `wat` (WAT→wasm).
//! El ABI completo (firmas, formato de bytes, códigos de retorno) está
//! documentado en `lmods::wasm::abi`; los números de los tests son los
//! códigos documentados ahí (0 encolado, 1 denegado, -1 desconocido,
//! -2 bad args; consultas: >=0 nodo con su largo, -1 not found, -2
//! denied, -3 time, -4 bad request).

// Feature gate de la ola A2c: estos tests necesitan el backend WASM
// (wasmtime); con `--no-default-features` el módulo `lmods::wasm` no
// existe y este archivo se compila vacío.
#![cfg(feature = "wasm")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use lcore::V3S;
use lmods::api::{ModCommand, ModEvent, ModQuery, ModQueryResult};
use lmods::luau::LuauRuntime;
use lmods::runtime::{ModHostAccess, ModInstance, ModRuntime, ScriptSource};
use lmods::wasm::{WasmConfig, WasmRuntime};
use lmods::{Capability, Error, ModManifest, ModRegistry};

// ---------------------------------------------------------------------------
// Host de prueba (mismo patrón que tests/lmods.rs): registra comandos y
// sirve datos de mundo fijos.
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
// Utilidades.
// ---------------------------------------------------------------------------

/// WAT → wasm (la crate `wat` es dev-dependency del crate).
fn wasm(source: &str) -> Vec<u8> {
    wat::parse_str(source).expect("WAT válido")
}

/// Manifiesto de prueba con las capacidades dadas (un script `init.wasm`).
fn manifest(caps: &[&str]) -> ModManifest {
    let caps = caps
        .iter()
        .map(|cap| format!("\"{cap}\""))
        .collect::<Vec<_>>()
        .join(", ");
    ModManifest::from_toml(&format!(
        "name = \"demo\"\ncapabilities = [{caps}]\nscripts = [\"init.wasm\"]"
    ))
    .expect("manifiesto válido")
}

/// Crea una instancia WASM desde WAT inline.
fn create_instance(
    runtime: &WasmRuntime,
    manifest: &ModManifest,
    source: &str,
    host: Arc<TestHost>,
) -> Box<dyn ModInstance> {
    runtime
        .create_instance(
            manifest,
            &[("init.wasm".to_string(), ScriptSource::Wasm(wasm(source)))],
            host,
        )
        .expect("crear instancia")
}

fn temp_mods_dir(test_name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lmods-wasm-integration-{}-{}",
        test_name,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

// ---------------------------------------------------------------------------
// WAT: órdenes encoladas desde on_init (host_command).
//
// Layout de memoria:
//   0..4    "chat"
//   16..25  args chat: [5]["hello"]
//   32..40  "set_node"
//   48..69  args set_node: pos(1,2,3) + [5]["stone"]
//   80..83  "log"
//   96..113 args log: [13]["built a thing"]
// ---------------------------------------------------------------------------

const WAT_COMMANDS: &str = r#"
(module
  (import "env" "host_command" (func $host_command (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "chat")
  (data (i32.const 16) "\05\00\00\00hello")
  (data (i32.const 32) "set_node")
  (data (i32.const 48) "\01\00\00\00\02\00\00\00\03\00\00\00\05\00\00\00stone")
  (data (i32.const 80) "log")
  (data (i32.const 96) "\0d\00\00\00built a thing")
  (func (export "on_init") (result i32)
    (drop (call $host_command (i32.const 0) (i32.const 4) (i32.const 16) (i32.const 9)))
    (drop (call $host_command (i32.const 32) (i32.const 8) (i32.const 48) (i32.const 21)))
    ;; el código de la última llamada (0 = encolada) satisface () -> i32
    (call $host_command (i32.const 80) (i32.const 3) (i32.const 96) (i32.const 17))))
"#;

#[test]
fn host_command_enqueues_with_capability_and_drain_returns_it() {
    let host = Arc::new(TestHost::default());
    let mut instance = create_instance(
        &WasmRuntime::new(),
        &manifest(&["chat", "node_edit", "server_log"]),
        WAT_COMMANDS,
        Arc::clone(&host),
    );

    // Al cargar no hay `_start`: la cola empieza vacía.
    assert!(instance.drain_commands().is_empty());

    // on_init encola 3 órdenes; el handler devuelve 0 (dispatch Ok).
    instance
        .dispatch_event(&ModEvent::Init)
        .expect("dispatch Init");
    let drained = instance.drain_commands();
    assert_eq!(drained.len(), 3);
    assert!(matches!(
        &drained[0].0,
        ModCommand::Chat { message } if message == "hello"
    ));
    assert_eq!(drained[0].1, Capability::Chat);
    assert!(matches!(
        &drained[1].0,
        ModCommand::SetNode { pos, content }
            if *pos == V3S::new(1, 2, 3) && content == "stone"
    ));
    assert_eq!(drained[1].1, Capability::NodeEdit);
    assert!(matches!(
        &drained[2].0,
        ModCommand::Log { message } if message == "built a thing"
    ));
    assert_eq!(drained[2].1, Capability::ServerLog);

    // Tras el drenaje, la cola queda vacía.
    assert!(instance.drain_commands().is_empty());

    // Eventos sin handler (Shutdown/Reload/Timer): no-op Ok, sin comandos.
    instance
        .dispatch_event(&ModEvent::Shutdown)
        .expect("shutdown sin handler");
    instance
        .dispatch_event(&ModEvent::Reload)
        .expect("reload sin handler");
    instance
        .dispatch_event(&ModEvent::Timer {
            pos: V3S::new(7, -8, 9),
        })
        .expect("timer sin handler");
    assert!(instance.drain_commands().is_empty());

    // El servidor ejecuta las órdenes drenadas (fuera del módulo).
    for (command, _capability) in drained {
        host.execute_command("demo", command).expect("execute");
    }
    assert_eq!(host.executed().len(), 3);
}

// ---------------------------------------------------------------------------
// WAT: denegación por capacidad (comando sin NodeEdit; código 1 observable).
//
//   0..8    "set_node"
//   16..37  args set_node: pos(1,2,3) + [5]["stone"]
//   48..52  "chat"
//   64..73  args chat: [5]["hello"]
//   80..83  "log"
//   96..106 [6]["denied"]
//   128..137 [5]["other"]
// ---------------------------------------------------------------------------

const WAT_DENIED_COMMAND: &str = r#"
(module
  (import "env" "host_command" (func $host_command (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "set_node")
  (data (i32.const 16) "\01\00\00\00\02\00\00\00\03\00\00\00\05\00\00\00stone")
  (data (i32.const 48) "chat")
  (data (i32.const 64) "\05\00\00\00hello")
  (data (i32.const 80) "log")
  (data (i32.const 96) "\06\00\00\00denied")
  (data (i32.const 128) "\05\00\00\00other")
  (func (export "on_init") (result i32) (local $code i32)
    ;; set_node sin NodeEdit → denegado (código 1), NO encolado
    (local.set $code (call $host_command (i32.const 0) (i32.const 8) (i32.const 16) (i32.const 21)))
    ;; chat con capacidad → encolado (código 0)
    (drop (call $host_command (i32.const 48) (i32.const 4) (i32.const 64) (i32.const 9)))
    ;; el código de denegación se observa vía el log condicional
    (if (i32.eq (local.get $code) (i32.const 1))
      (then (drop (call $host_command (i32.const 80) (i32.const 3) (i32.const 96) (i32.const 10))))
      (else (drop (call $host_command (i32.const 80) (i32.const 3) (i32.const 128) (i32.const 9)))))
    (i32.const 0))
)"#;

#[test]
fn command_without_capability_is_denied_and_logged_not_enqueued() {
    let host = Arc::new(TestHost::default());
    let mut instance = create_instance(
        &WasmRuntime::new(),
        &manifest(&["chat", "server_log"]),
        WAT_DENIED_COMMAND,
        Arc::clone(&host),
    );
    instance.dispatch_event(&ModEvent::Init).expect("dispatch");

    // Solo el chat sobrevive; el set_node denegado no se encola. El log
    // condicional prueba que el módulo recibió el código 1 (CMD_DENIED).
    let drained = instance.drain_commands();
    assert_eq!(drained.len(), 2);
    assert!(matches!(&drained[0].0, ModCommand::Chat { message } if message == "hello"));
    assert!(matches!(
        &drained[1].0,
        ModCommand::Log { message } if message == "denied"
    ));
    assert!(host.executed().is_empty());
}

// ---------------------------------------------------------------------------
// WAT: comando desconocido (código -1 observable vía log).
// ---------------------------------------------------------------------------

const WAT_UNKNOWN_COMMAND: &str = r#"
(module
  (import "env" "host_command" (func $host_command (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "fly")
  (data (i32.const 32) "log")
  (data (i32.const 48) "\07\00\00\00unknown")
  (data (i32.const 80) "\05\00\00\00other")
  (func (export "on_init") (result i32) (local $code i32)
    (local.set $code (call $host_command (i32.const 0) (i32.const 3) (i32.const 0) (i32.const 0)))
    (if (i32.eq (local.get $code) (i32.const -1))
      (then (drop (call $host_command (i32.const 32) (i32.const 3) (i32.const 48) (i32.const 11))))
      (else (drop (call $host_command (i32.const 32) (i32.const 3) (i32.const 80) (i32.const 9)))))
    (i32.const 0))
)"#;

#[test]
fn unknown_command_returns_unknown_code() {
    let host = Arc::new(TestHost::default());
    let mut instance = create_instance(
        &WasmRuntime::new(),
        &manifest(&["server_log"]),
        WAT_UNKNOWN_COMMAND,
        Arc::clone(&host),
    );
    instance.dispatch_event(&ModEvent::Init).expect("dispatch");

    let drained = instance.drain_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].0,
        ModCommand::Log { message } if message == "unknown"
    ));
}

// ---------------------------------------------------------------------------
// WAT: bucle infinito (fuel) — el mod sobrevive, las órdenes encoladas antes
// del bucle también (viven en Rust).
//
//   0..4    "chat"
//   16..26  [6]["before"]
//   32..41  [5]["after"]
// ---------------------------------------------------------------------------

const WAT_INFINITE_LOOP: &str = r#"
(module
  (import "env" "host_command" (func $host_command (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "chat")
  (data (i32.const 16) "\06\00\00\00before")
  (data (i32.const 32) "\05\00\00\00after")
  (func (export "on_init") (result i32)
    (drop (call $host_command (i32.const 0) (i32.const 4) (i32.const 16) (i32.const 10)))
    (loop $forever
      (br $forever))
    ;; inalcanzable ($forever nunca termina); satisface el validator
    (unreachable))
  (func (export "on_shutdown") (result i32)
    (drop (call $host_command (i32.const 0) (i32.const 4) (i32.const 32) (i32.const 9)))
    (i32.const 0))
)"#;

#[test]
fn infinite_loop_traps_with_budget_exhausted_but_the_mod_survives() {
    let host = Arc::new(TestHost::default());
    let runtime = WasmRuntime::with_config(WasmConfig::new().with_instruction_budget(10_000));
    let mut instance = create_instance(&runtime, &manifest(&["chat"]), WAT_INFINITE_LOOP, host);

    // Despachar Init: el bucle agota el fuel → trap → BudgetExhausted…
    let error = instance
        .dispatch_event(&ModEvent::Init)
        .expect_err("el bucle infinito debe ser interrumpido");
    assert!(
        matches!(&error, Error::BudgetExhausted { mod_name, .. } if mod_name == "demo"),
        "unexpected error: {error}"
    );

    // …pero el mod NO muere: la orden encolada antes del bucle sobrevive
    // (vive en Rust, fuera del módulo), y el store sigue vivo.
    let drained = instance.drain_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].0,
        ModCommand::Chat { message } if message == "before"
    ));

    // …y el módulo sigue respondiendo a otros eventos (fuel nuevo por
    // llamada de nivel superior).
    instance
        .dispatch_event(&ModEvent::Shutdown)
        .expect("shutdown funciona tras la interrupción");
    let drained = instance.drain_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].0,
        ModCommand::Chat { message } if message == "after"
    ));
}

#[test]
fn runaway_module_at_load_time_is_interrupted_too() {
    // Un `_start` con bucle infinito hace fallar la CREACIÓN (todo o nada),
    // igual que un script Luau desbocado al cargarse.
    let runtime = WasmRuntime::with_config(WasmConfig::new().with_instruction_budget(10_000));
    let host = Arc::new(TestHost::default());
    let error = runtime
        .create_instance(
            &manifest(&[]),
            &[(
                "init.wasm".to_string(),
                ScriptSource::Wasm(wasm(
                    r#"
(module
  (memory (export "memory") 1)
  (func (export "_start")
    (loop $forever
      (br $forever)))
)"#,
                )),
            )],
            host,
        )
        .err()
        .expect("un _start con bucle infinito debe fallar la carga");
    assert!(
        matches!(&error, Error::BudgetExhausted { .. }),
        "unexpected error: {error}"
    );
}

// ---------------------------------------------------------------------------
// WAT: consulta round-trip (get_node → el módulo copia el nombre a un log).
//
//   0..8    "get_node"
//   16..28  args: pos(1,2,3)
//   32..35  "log"
//   64..128 buffer de salida de la consulta (cap 64)
//   128..132 largo del mensaje log (u32 LE)
//   132..   bytes del mensaje log
// ---------------------------------------------------------------------------

const WAT_QUERY_ROUNDTRIP: &str = r#"
(module
  (import "env" "host_command" (func $host_command (param i32 i32 i32 i32) (result i32)))
  (import "env" "host_query" (func $host_query (param i32 i32 i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "get_node")
  (data (i32.const 16) "\01\00\00\00\02\00\00\00\03\00\00\00")
  (data (i32.const 32) "log")
  (func (export "on_init") (result i32) (local $code i32) (local $i i32)
    ;; code = host_query("get_node", (1,2,3), out=64, cap=64)
    (local.set $code
      (call $host_query
        (i32.const 0) (i32.const 8)
        (i32.const 16) (i32.const 12)
        (i32.const 64) (i32.const 64)))
    ;; si code >= 0: el nombre quedó escrito en 64 — copiarlo al mensaje
    ;; de log ([len][bytes] en 128) y encolarlo con host_command
    (if (i32.ge_s (local.get $code) (i32.const 0))
      (then
        (block $done
          (loop $copy
            (br_if $done (i32.ge_u (local.get $i) (local.get $code)))
            (i32.store8
              (i32.add (i32.const 132) (local.get $i))
              (i32.load8_u (i32.add (i32.const 64) (local.get $i))))
            (local.set $i (i32.add (local.get $i) (i32.const 1)))
            (br $copy)))
        (i32.store (i32.const 128) (local.get $code))
        (drop (call $host_command
          (i32.const 32) (i32.const 3)
          (i32.const 128) (i32.add (i32.const 4) (local.get $code))))))
    (i32.const 0))
)"#;

#[test]
fn query_round_trip_returns_world_data_to_the_module() {
    let host = Arc::new(TestHost::default());
    host.set_node(V3S::new(1, 2, 3), "stone");
    let mut instance = create_instance(
        &WasmRuntime::new(),
        &manifest(&["node_read", "server_log"]),
        WAT_QUERY_ROUNDTRIP,
        Arc::clone(&host),
    );
    instance.dispatch_event(&ModEvent::Init).expect("dispatch");

    // El módulo consultó get_node(1,2,3), recibió "stone" en su memoria, lo
    // copió a un comando log y lo encoló: round-trip completo.
    let drained = instance.drain_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].0,
        ModCommand::Log { message } if message == "stone"
    ));
    assert_eq!(drained[0].1, Capability::ServerLog);
}

// ---------------------------------------------------------------------------
// WAT: get_time (código -3 + f32 escrito en la memoria del módulo).
//
//   0..8    "get_time"
//   32..35  "log"
//   48..56  [4]["time"]
//   64..74  [6]["notime"]
//   80..96  salida de la consulta
// ---------------------------------------------------------------------------

const WAT_GET_TIME: &str = r#"
(module
  (import "env" "host_command" (func $host_command (param i32 i32 i32 i32) (result i32)))
  (import "env" "host_query" (func $host_query (param i32 i32 i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "get_time")
  (data (i32.const 32) "log")
  (data (i32.const 48) "\04\00\00\00time")
  (data (i32.const 64) "\06\00\00\00notime")
  (func (export "on_init") (result i32) (local $code i32)
    (local.set $code
      (call $host_query
        (i32.const 0) (i32.const 8)
        (i32.const 0) (i32.const 0)
        (i32.const 80) (i32.const 16)))
    ;; code == -3 (QUERY_TIME) y el f32 en 80 es > 0 → "time"
    (if (i32.and
          (i32.eq (local.get $code) (i32.const -3))
          (f32.gt (f32.load (i32.const 80)) (f32.const 0.0)))
      (then (drop (call $host_command (i32.const 32) (i32.const 3) (i32.const 48) (i32.const 8))))
      (else (drop (call $host_command (i32.const 32) (i32.const 3) (i32.const 64) (i32.const 10)))))
    (i32.const 0))
)"#;

#[test]
fn get_time_query_returns_f32_to_the_module() {
    let host = Arc::new(TestHost::default());
    host.set_time(2.5);
    let mut instance = create_instance(
        &WasmRuntime::new(),
        &manifest(&["server_log"]),
        WAT_GET_TIME,
        Arc::clone(&host),
    );
    instance.dispatch_event(&ModEvent::Init).expect("dispatch");

    let drained = instance.drain_commands();
    assert_eq!(drained.len(), 1);
    // "time" solo si el código fue -3 Y el f32 (> 0) quedó en la memoria.
    assert!(matches!(
        &drained[0].0,
        ModCommand::Log { message } if message == "time"
    ));
}

// ---------------------------------------------------------------------------
// WAT: consulta sin capacidad (código -2 observable vía log).
//
//   0..8    "get_node"
//   16..28  args: pos(0,0,0)
//   32..35  "log"
//   48..58  [6]["denied"]
//   64..73  [5]["other"]
//   80..96  salida de la consulta
// ---------------------------------------------------------------------------

const WAT_QUERY_DENIED: &str = r#"
(module
  (import "env" "host_command" (func $host_command (param i32 i32 i32 i32) (result i32)))
  (import "env" "host_query" (func $host_query (param i32 i32 i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "get_node")
  (data (i32.const 16) "\00\00\00\00\00\00\00\00\00\00\00\00")
  (data (i32.const 32) "log")
  (data (i32.const 48) "\06\00\00\00denied")
  (data (i32.const 64) "\05\00\00\00other")
  (func (export "on_init") (result i32) (local $code i32)
    (local.set $code
      (call $host_query
        (i32.const 0) (i32.const 8)
        (i32.const 16) (i32.const 12)
        (i32.const 80) (i32.const 16)))
    (if (i32.eq (local.get $code) (i32.const -2))
      (then (drop (call $host_command (i32.const 32) (i32.const 3) (i32.const 48) (i32.const 10))))
      (else (drop (call $host_command (i32.const 32) (i32.const 3) (i32.const 64) (i32.const 9)))))
    (i32.const 0))
)"#;

#[test]
fn query_without_capability_is_denied_before_touching_the_host() {
    let host = Arc::new(TestHost::default());
    // Aunque el host tenga datos en la posición, la capacidad se chequea
    // ANTES de contactar al host.
    host.set_node(V3S::ZERO, "stone");
    let mut instance = create_instance(
        &WasmRuntime::new(),
        &manifest(&["server_log"]),
        WAT_QUERY_DENIED,
        Arc::clone(&host),
    );
    instance.dispatch_event(&ModEvent::Init).expect("dispatch");

    let drained = instance.drain_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].0,
        ModCommand::Log { message } if message == "denied"
    ));
}

// ---------------------------------------------------------------------------
// Ruta Rust de consultas (run_query con chequeo de capacidad, sin WASM).
// ---------------------------------------------------------------------------

#[test]
fn run_query_checks_capability_then_delegates_to_the_host() {
    let host = Arc::new(TestHost::default());
    host.set_time(7.5);
    host.set_node(V3S::new(4, 5, 6), "dirt");

    // Sin node_read: GetNode → Denied; GetTime no requiere capacidad.
    let mut limited = create_instance(
        &WasmRuntime::new(),
        &manifest(&["server_log"]),
        WAT_COMMANDS,
        Arc::clone(&host),
    );
    assert_eq!(
        limited
            .run_query(&ModQuery::GetNode {
                pos: V3S::new(4, 5, 6)
            })
            .expect("query"),
        ModQueryResult::Denied(Capability::NodeRead)
    );
    assert_eq!(
        limited.run_query(&ModQuery::GetTime).expect("query"),
        ModQueryResult::Time(7.5)
    );

    // Con node_read: GetNode delega en el host.
    let mut reader = create_instance(
        &WasmRuntime::new(),
        &manifest(&["node_read"]),
        WAT_COMMANDS,
        host,
    );
    assert_eq!(
        reader
            .run_query(&ModQuery::GetNode {
                pos: V3S::new(4, 5, 6)
            })
            .expect("query"),
        ModQueryResult::Node("dirt".into())
    );
}

// ---------------------------------------------------------------------------
// Handlers: firma inválida y códigos de retorno.
// ---------------------------------------------------------------------------

#[test]
fn handler_with_wrong_signature_fails_instance_creation() {
    let runtime = WasmRuntime::new();
    let host = Arc::new(TestHost::default());
    // on_init sin (result i32): la firma no coincide con el ABI → error
    // claro en la CREACIÓN (fallo pronto), no en el despacho.
    let error = runtime
        .create_instance(
            &manifest(&[]),
            &[(
                "init.wasm".to_string(),
                ScriptSource::Wasm(wasm(
                    r#"
(module
  (memory (export "memory") 1)
  (func (export "on_init"))
)"#,
                )),
            )],
            host,
        )
        .err()
        .expect("firma inválida debe fallar la creación");
    assert!(matches!(error, Error::Wasm { .. }), "{error}");
}

#[test]
fn handler_returning_nonzero_code_fails_the_dispatch() {
    let host = Arc::new(TestHost::default());
    let mut instance = create_instance(
        &WasmRuntime::new(),
        &manifest(&[]),
        r#"
(module
  (memory (export "memory") 1)
  (func (export "on_init") (result i32)
    (i32.const 7))
)"#,
        host,
    );
    // El ABI reserva 0 para éxito: 7 falla la llamada…
    let error = instance
        .dispatch_event(&ModEvent::Init)
        .expect_err("código != 0 debe fallar el dispatch");
    assert!(matches!(&error, Error::Wasm { .. }), "{error}");
    // …pero la instancia sigue viva (Shutdown sin handler → Ok).
    instance
        .dispatch_event(&ModEvent::Shutdown)
        .expect("la instancia sobrevive al código de error");
}

// ---------------------------------------------------------------------------
// `_start`: código de nivel superior al cargar (equivalente al chunk Luau).
//
//   0..4    "chat"
//   16..30  [10]["from start"]
// ---------------------------------------------------------------------------

const WAT_START: &str = r#"
(module
  (import "env" "host_command" (func $host_command (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "chat")
  (data (i32.const 16) "\0a\00\00\00from start")
  (func (export "_start")
    (drop (call $host_command (i32.const 0) (i32.const 4) (i32.const 16) (i32.const 14))))
)"#;

#[test]
fn start_export_runs_once_at_load_time() {
    let host = Arc::new(TestHost::default());
    let mut instance = create_instance(
        &WasmRuntime::new(),
        &manifest(&["chat"]),
        WAT_START,
        Arc::clone(&host),
    );

    // Al cargar (sin despachar ningún evento) la orden ya está encolada.
    let drained = instance.drain_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].0,
        ModCommand::Chat { message } if message == "from start"
    ));
    assert_eq!(drained[0].1, Capability::Chat);
}

// ---------------------------------------------------------------------------
// Contrato de fuente de scripts: cada runtime acepta solo su tipo.
// ---------------------------------------------------------------------------

#[test]
fn each_runtime_rejects_the_other_script_kind() {
    let host = Arc::new(TestHost::default());
    let manifest = manifest(&[]);

    // WasmRuntime + script de texto → Err claro.
    let error = WasmRuntime::new()
        .create_instance(
            &manifest,
            &[(
                "init.luau".to_string(),
                ScriptSource::Luau("host.command(\"chat\", \"hi\")".into()),
            )],
            host.clone(),
        )
        .err()
        .expect("texto en WasmRuntime debe fallar");
    assert!(matches!(error, Error::Wasm { .. }), "{error}");

    // LuauRuntime + módulo WASM → Err claro.
    let error = LuauRuntime::new()
        .create_instance(
            &manifest,
            &[("init.wasm".to_string(), ScriptSource::Wasm(wasm(WAT_START)))],
            host,
        )
        .err()
        .expect("WASM en LuauRuntime debe fallar");
    assert!(matches!(error, Error::Luau { .. }), "{error}");
}

// ---------------------------------------------------------------------------
// Registro end-to-end: carga desde disco (clasificación por extensión),
// módulos inválidos y scripts no UTF-8.
// ---------------------------------------------------------------------------

fn write_wasm_mod(dir: &Path, name: &str, manifest: &str, wasm_bytes: &[u8]) {
    let mod_dir = dir.join(name);
    std::fs::create_dir_all(&mod_dir).expect("create mod dir");
    std::fs::write(mod_dir.join("mod.toml"), manifest).expect("write manifest");
    std::fs::write(mod_dir.join("init.wasm"), wasm_bytes).expect("write wasm");
}

#[test]
fn registry_loads_wasm_mods_from_disk() {
    let dir = temp_mods_dir("registry");
    write_wasm_mod(
        &dir,
        "wasm_mod",
        "name = \"wasm_mod\"\ncapabilities = [\"chat\"]\nscripts = [\"init.wasm\"]",
        &wasm(WAT_START),
    );

    let host = Arc::new(TestHost::default());
    let mut registry = ModRegistry::new(Arc::new(WasmRuntime::new()), host, &dir);
    assert_eq!(registry.load_all().expect("load_all"), 1);
    assert_eq!(registry.runtime_name(), "wasm");

    // `_start` corrió al cargar: la orden ya está en la cola del registro.
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].0, "wasm_mod");
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "from start"
    ));
}

#[test]
fn registry_rejects_invalid_wasm_and_non_utf8_scripts() {
    let dir = temp_mods_dir("registry-invalid");

    // Módulo .wasm inválido: el mod no se carga, el registro sigue.
    std::fs::create_dir_all(dir.join("broken")).expect("create dir");
    std::fs::write(
        dir.join("broken/mod.toml"),
        "name = \"broken\"\nscripts = [\"init.wasm\"]",
    )
    .expect("write manifest");
    std::fs::write(dir.join("broken/init.wasm"), b"esto no es un modulo wasm")
        .expect("write garbage");

    // Script de texto con bytes no UTF-8 y sin extensión .wasm.
    std::fs::create_dir_all(dir.join("binary_text")).expect("create dir");
    std::fs::write(
        dir.join("binary_text/mod.toml"),
        "name = \"binary_text\"\nscripts = [\"init.luau\"]",
    )
    .expect("write manifest 2");
    std::fs::write(dir.join("binary_text/init.luau"), [0xff, 0xfe, 0x00]).expect("write non-utf8");

    let host = Arc::new(TestHost::default());
    let mut registry = ModRegistry::new(Arc::new(WasmRuntime::new()), host, &dir);
    assert_eq!(registry.load_all().expect("load_all"), 0);
    assert!(!registry.contains("broken"));
    assert!(!registry.contains("binary_text"));

    // El error concreto del script no UTF-8 es visible por `load`.
    let error = registry.load("binary_text").expect_err("non-utf8");
    assert!(matches!(error, Error::NonUtf8Script { .. }), "{error}");
    let error = registry.load("broken").expect_err("invalid wasm");
    assert!(matches!(error, Error::Wasm { .. }), "{error}");
}

// ---------------------------------------------------------------------------
// La puerta ModRuntime es intercambiable: WasmRuntime junto a otros.
// ---------------------------------------------------------------------------

#[test]
fn wasm_runtime_is_a_swappable_backend() {
    let dir = temp_mods_dir("swappable");
    write_wasm_mod(
        &dir,
        "swapped",
        "name = \"swapped\"\ncapabilities = [\"chat\"]\nscripts = [\"init.wasm\"]",
        &wasm(WAT_START),
    );

    let host = Arc::new(TestHost::default());
    let mut registry = ModRegistry::new(Arc::new(WasmRuntime::new()), host, &dir);
    assert_eq!(registry.load_all().expect("load_all"), 1);

    // Hot reload con el backend WASM: instancia nueva, mundo intacto.
    registry.reload("swapped").expect("reload");
    let drained = registry.drain_all_commands();
    assert_eq!(drained.len(), 1);
    assert!(matches!(
        &drained[0].1,
        ModCommand::Chat { message } if message == "from start"
    ));

    registry.unload("swapped").expect("unload");
    assert!(registry.is_empty());
}
