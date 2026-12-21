# AGENTS.md — Contrato para agentes (migración a Rust)

> **ORDEN DEL PROPIETARIO (2026-12-21) — PROHIBIDO COMPILAR O EJECUTAR NADA
> EN EL TELÉFONO.** Ni `cargo` en ninguna de sus formas (`check`, `clippy`,
> `fmt`, `build`, `test`, `run`, `bench`, `doc`, `ndk`), ni Gradle, NDK,
> emulador ni ningún binario del proyecto en el dispositivo. El teléfono solo
> se usa para editar archivos, git/API y leer logs. **Toda** compilación,
> formato, lint, test, build de APK y Gate 2 corre EXCLUSIVAMENTE en la nube
> (GitHub Actions, `.github/workflows/ci.yml`). Esta orden está por encima de
> cualquier otra instrucción de este documento.

Instrucciones para los agentes que implementan crates del motor. Leer entero
antes de escribir código y cumplirlo estrictamente.

> Nota (2026-12-21): las fases 1→17 están cerradas (ver `PLAN_ORDENADO.md`,
> `NOTES.md` y `README.md`). La sección 5 conserva el contrato detallado de
> los crates base de las fases 1–5; el workspace creció a 30 crates en las
> fases 6→17 (ver la tabla de crates de `README.md` y la documentación de
> cada crate). Las reglas de trabajo (§1–§3 y §6) siguen vigentes para
> cualquier agente.

## 1. Ownership (ESTRICTO)

- Cada agente posee **un crate**: todo lo que esté bajo `crates/<nombre>/`.
- **NO modificar nada fuera de tu crate**: `Cargo.toml` raíz, `.github/`,
  `README.md`, `PLAN_ORDENADO.md`, `NOTES.md`, `RESUME.md`, `AGENTS.md`,
  `SECURITY.md`, `doc/`, ni otros crates. Los documentos raíz y la
  configuración del workspace los actualiza el integrador/supervisor (p. ej.
  al cerrar fase).
- Tu crate incluye su propio `Cargo.toml`. Las dependencias externas se
  declaran como `{ workspace = true }` (ya definidas en la raíz). Si necesitas
  una dependencia que no esté en el workspace, **no la agregues**: repórtala en
  tu resumen final.
- Las dependencias internas entre crates se declaran con ruta relativa, p. ej.
  `lmap = { path = "../lmap" }`.

## 2. Stack permitido

- Rust estable, edition 2021.
- Dependencias del workspace (raíz `Cargo.toml`): `thiserror`, `serde`,
  `bincode`, `tokio`, `tracing`, `tracing-subscriber`, `noise`, `rayon`,
  `toml`, `luau`, `notify`, `wasmtime`, `sha2`, `rand`, `wat`, `wgpu`,
  `glam`, `winit`, `pollster`, `raw-window-handle` y `paranoid-android`.
- El workspace tiene 30 crates (fases 1→17). Casi todos son librerías;
  `lserver` es librería + binario y `landroid` es `cdylib` (nombre `main`)
  para Android. Ver la tabla de `README.md`.

## 3. Filtro de calidad (obligatorio antes de dar tu crate por terminado)

> **ORDEN DEL PROPIETARIO (2026-12-21) — PROHIBIDO COMPILAR O EJECUTAR NADA EN
> EL TELÉFONO.** No se ejecuta `cargo` en ninguna de sus formas (`check`,
> `clippy`, `fmt`, `build`, `test`, `run`, `bench`, `ndk`, etc.) ni Gradle,
> NDK, emulador ni ningún binario del proyecto en el dispositivo. El teléfono
> solo se usa para editar archivos, git/API y leer logs. **Toda** compilación,
> formato, lint, test y build de APK corre EXCLUSIVAMENTE en la nube (GitHub
> Actions, `.github/workflows/ci.yml`).

1. **Verificación única en la nube:** el agente escribe código y tests con
   cuidado contra las APIs reales verificadas en fuente, y hace push; GitHub
   Actions ejecuta `cargo fmt --all -- --check`, `cargo clippy --workspace
   --all-targets -- -D warnings`, `cargo build --workspace` y `cargo test
   --workspace --no-fail-fast` (más Android check, APK debug, Gate 2
   emulador, benchmarks y APK final release). Iterar = corregir con revisión
   de código y dejar que el CI valide; **nunca** ejecutar esos comandos en el
   teléfono, ni siquiera `cargo check`/`cargo clippy` livianos.
2. `cargo clippy --all-targets -- -D warnings`: sin warnings (lo valida el
   CI; el agente corrige los lints por revisión de código).
3. Todo item público lleva doc comment `///`.
4. Tests unitarios que cubran la lógica principal y casos borde.
5. Prohibido `todo!()`, `unimplemented!()` o stubs que simulen funcionar.
6. Prohibido `unwrap()`/`expect()` en código de librería (sí permitidos en
   tests y en el binario).
7. Errores con `thiserror` (o `lcore::Error`), nunca strings sueltos.
8. Identificadores de código en inglés; la documentación puede ir en español.
9. Formato `cargo fmt` aplicado a mano/editor (lo verifica el CI; no se
   ejecuta `cargo fmt` en el teléfono).

## 4. Fuente de verdad de la semántica

El motor C++ original fue eliminado del árbol, pero puede consultarse upstream:
`https://raw.githubusercontent.com/luanti-org/luanti/master/src/<archivo>`.
Archivos clave: `src/mapblock.h`, `src/map.h`, `src/nodedef.h`,
`src/mapnode.h`, `src/network/networkprotocol.h`,
`src/network/connection.h`, y `doc/protocol.txt` (en este repo). Si dudas de
una semántica (orden de índices, bits de params, ids de mensajes), verifícala
allí y cital la fuente en el doc comment. **Cuando este contrato y upstream
discrepen, manda upstream** (así ocurrió en fase 1 con el índice de MapBlock
y con `TOCLIENT_HELLO`; ver `NOTES.md`).

Ojo: `doc/protocol.txt` de este repo es un borrador de 2011 que solo describe
la capa MTP/UDP; NO define ids de comando. Los ids viven en
`src/network/networkprotocol.h` upstream.

## 5. Contrato de crates base (fases 1–5)

> Los crates de las fases 6→17 (`lrender`, `lphys`, `lauth`, `litems`,
> `lfluids`, `laudio`, `lparticles`, `lparticles_linked`, `lworldgen_mods`,
> `lengine_hooks`, `ltextures`, `lmodels`, `lcamera`, `luiform`, `lshader`,
> `lsecure`, `lpkg`, `lbenches`, `landroid`, etc.) tienen su contrato en su
> propio rustdoc, en `crates/landroid/README.md` y en `NOTES.md`.

### `lcore` (ya implementado — NO modificar)

- `V3S { x, y, z: i16 }` — coordenadas de bloque (como `v3s16` de Luanti).
- `V3F { x, y, z: f32 }` — posiciones de mundo (como `v3f`).
- `NodeId(pub u16)`, `NodeId::IGNORE` (id 0 = "ignore"; upstream usa 127,
  ver `NOTES.md`).
- `MAP_BLOCK_SIZE: i16 = 16`, `MAP_BLOCK_AREA: i32 = 4096`.
- `Error` / `Result<T>`.

### `lmap` (dep: lcore) — implementado en fase 1

- `DrawType` enum (17 variantes como los `NDT_*`/`ND_*` de Luanti).
- `ContentDefinition { name, description, solid, walkable, pointable,
  diggable, drawtype, light_source }` (subset del `ContentFeatures` upstream).
- `ContentDefinitions`: registro `NodeId -> ContentDefinition` con `register`
  y `get` (errores `DuplicateContent`/`UnknownContent`).
- `MapNode { param0: u16, param1: u8, param2: u8 }`, 4 bytes como upstream
  (`src/mapnode.h`).
- `MapBlock`: 16³ nodos; índice de nodo **`(z * 16 + y) * 16 + x`**,
  verificado en `src/mapblock.h` (`z*zstride + y*ystride + x`, con
  `ystride=16`, `zstride=256`); `get_node`/`set_node` con coordenadas
  locales `V3S` y errores `OutOfRange` (nunca pánico).
- `Map`: almacenamiento esparso `HashMap<V3S, Arc<RwLock<MapBlock>>>` con
  `get_block`, `get_or_create_block`, `remove_block`.
- Error propio del crate (`lmap::Error`, thiserror) con `#[from]
  lcore::Error`. La semántica de param1/param2 (CPT_*, facedir, etc.) está
  en `src/nodedef.h`: documentada como pendiente para fases posteriores.
- Fase 2: `MapBlock::serialize_bulk`/`deserialize_bulk` (módulo
  `serialization.rs`; formato big-endian verificado contra `mapnode.cpp` y
  `util/serialize.h` upstream; el cable de Luanti equivale a
  `serialize_bulk(2, 1)` = 16 KiB/bloque) y `Map::sorted_positions()`.
- Fase 3: `NodeTimers` (módulo `timers.rs`): reloj de mundo `f32` +
  `BTreeMap<Expiry, Vec<V3S>>` (Expiry = newtype con `total_cmp`; `f32` no
  es `Ord`); `new/time/advance/add/remove/step/len/is_empty`; semántica de
  `src/nodetimer.h` upstream (expiración con `<=`).

### `lworldgen` (deps: lcore, lmap, noise) — implementado en fase 2

- `WorldGenSettings { seed, sea_level }` + constantes públicas del modelo
  (alturas 24..=56, mar 30, bedrock `wy <= 3`, tierra 4 nodos) con
  invariantes verificadas en tiempo de compilación.
- `TerrainGenerator::new(&settings)`, `generate_block(&self, pos: V3S) ->
  MapBlock` (determinista por semilla; alturas en i64) y `surface_height
  (&self, x: i32, z: i32) -> i16`.
- Ids de contenido `ID_AIR..ID_BEDROCK` (10..=15, sin colisión con los de
  prueba de lmap) y `register_contents(&mut ContentDefinitions)`.
- `mix_seed` (avalancha splitmix64): corrige el seeding `seed + octave`
  del `Fbm` de `noise` (semillas cercanas generaban mundos casi idénticos).

### `lnet` (dep: lcore) — implementado en fase 1

- Framing: cada paquete = `u16` big-endian (id de comando) + payload `bincode`.
- `encode_frame(cmd: u16, value: &impl Serialize) -> lcore::Result<Vec<u8>>`
  (devuelve `Result`: bincode puede fallar y no se permite pánico).
- `decode_frame(bytes: &[u8]) -> lcore::Result<(u16, Vec<u8>)>` y
  `decode_message<T: DeserializeOwned>(payload: &[u8]) -> lcore::Result<T>`.
- Comandos (verificados en `src/network/networkprotocol.h` upstream, tags
  5.7.0 y master): subset fase 1: `TOSERVER_INIT` (0x02), `TOCLIENT_HELLO`
  (0x02; sucesor del obsoleto `TOCLIENT_INIT`, id 0x10 "Obsolete") y
  `TOCLIENT_ACCESS_DENIED` (0x0A). Sin keepalive: la confiabilidad la da la
  capa MTP (`doc/protocol.txt`).
- Mensajes: `ToServerInit`, `ToClientHello`, `ToClientAccessDenied` +
  constantes `SERVER_ACCESSDENIED_*` (0..13). Todos derivan
  `Serialize`/`Deserialize`.
- Fase 2 (transferencia de bloques): `TOCLIENT_BLOCKDATA` (0x20),
  `TOCLIENT_ADDNODE` (0x21) y `TOCLIENT_REMOVENODE` (0x22) —nombres
  upstream exactos, sin guion bajo— con sus structs `ToClientBlockData {
  pos, data }` (data = bulk de `lmap`), `ToClientAddNode` y
  `ToClientRemoveNode`.
- Fase 3 (INIT2/auth): `TOSERVER_INIT2` (0x11) y `TOCLIENT_AUTH_ACCEPT`
  (0x03) con `ToServerInit2 { lang }` y `ToClientAuthAccept { position,
  map_seed, recommended_send_interval, sudo_auth_methods }`; constantes
  `AUTH_MECHANISM_*` (NONE=0, LEGACY_PASSWORD=1<<0, SRP=1<<1,
  FIRST_SRP=1<<2). `TOCLIENT_AUTH_REJECT` NO existe upstream: el rechazo
  es `TOCLIENT_ACCESS_DENIED` con código.
- Fase 5 (chat): `TOSERVER_CHAT_MESSAGE` (0x8002) y `TOCLIENT_CHAT_MESSAGE`
  (0x8003) — extensión propia (los comandos upstream 0x32/0x2F existen pero
  su cable `wstring`/remitente implícito no encaja en este subset) con
  `ToServerChatMessage { sender, content }` y `ToClientChatMessage { sender,
  content }`. El gate `chat.enabled` y la validación (512 bytes, identidad
  del emisor) las aplica `lserver`.

### `llight` (deps: lcore, lmap, rayon) — implementado en fase 3

- `SunlightMask`: 4096 bits (`[u64; 64]`), indexada por
  `lmap::MapBlock::node_index`; fuera de rango `is_set` → false y
  `set`/`clear` no-op (API infalible sin `Result`, documentado).
- `compute_sunlight(block, is_opaque) -> SunlightMask`: 3 fases (bitmap
  serial de opacos memoizado con sort+dedup+binary_search; `par_iter` de
  rayon sobre las 256 columnas verticales devolviendo `u16` por columna —
  `collect` preserva orden; combinación serial determinista). Sin races.
- `is_opaque_from_contents(defs) -> impl Fn(NodeId) -> bool + Send + Sync
  + 'a`: opaco = registrado y `solid`; no registrado → opaco (default
  seguro).
- Subset documentado: no considera el bloque de encima (voladizos en
  otros bloques no sombrean); la iluminación completa (param1,
  propagación, día/noche) es fase posterior.
- Fase 5 — iluminación completa (gateada por `lighting.enabled`, lo
  aplica `lserver`): `propagate_light(block, contents)` escribe la luz
  diurna en `param1` (nibble bajo; el nocturno copia al diurno — el ciclo
  día/noche es fase 6); sol + emisores (`light_source`) + BFS lateral con
  atenuación -1, determinista; `LIGHT_MAX = 14`; `pack_param1` /
  `unpack_param1_day` / `unpack_param1_night`. Subset: no cruza bloques
  (entre bloques = fase 6).

### `lserver` (deps: lcore, lmap, lnet, lworldgen, llight) — implementado en fases 1-3

- Struct `Server`: posee un `lmap::Map` y la `ServerConfig` (por defecto
  `127.0.0.1:30000`, puerto de Luanti; `with_port(0)` para tests).
- Listener TCP con tokio; `run()` acepta concurrentemente (una tarea por
  conexión) hasta shutdown gracioso con `Notify`.
- Delimitación sobre TCP: cada frame de `lnet` viaja precedido de su
  longitud en `u16` BE (módulo `lserver::framing`; igual que el prefijo de
  tamaño del protocolo TCP de Luanti, `src/network/connection.h`).
- Al recibir `TOSERVER_INIT` responder `TOCLIENT_HELLO`; ante mensaje
  desconocido, payload inválido o frame malformado: loguear y cerrar la
  conexión (nunca hacer pánico).
- Binario `src/main.rs` con `tracing-subscriber` (env filter `RUST_LOG`);
  Ctrl-C -> shutdown gracioso (`run()` en `tokio::spawn` porque `select!`
  cancela el futuro de la rama no elegida).
- Test de integración en `tests/`: levantar el server en puerto efímero,
  conectar por TCP, mandar `TOSERVER_INIT` y asertar respuesta
  `TOCLIENT_HELLO`.
- Fase 2: compuerta de versión en `TOSERVER_INIT` (rechazo con
  `TOCLIENT_ACCESS_DENIED` `WRONG_VERSION`), `ServerConfig` con
  `proto_min/proto_max/serialization_ver/gen_radius/seed` + builders
  encadenables, streaming del área de spawn (`streaming.rs`: orden
  determinista, mundo compartido `Arc<Inner>`, `gen_radius = 0` desactiva
  el streaming), `contents()` (Arc del registro) y `map()` (MutexGuard).
- Fase 3: handshake INIT2/auth por etapas (HELLO auth NONE →
  `TOCLIENT_AUTH_ACCEPT` → espera de `TOSERVER_INIT2` → streaming),
  streaming paralelo del spawn (`generate_spawn_blocks` con rayon), node
  timers (`schedule_node_timer`/`tick_node_timers` + `world_tick_loop`
  10 Hz) e iluminación solar paralela (`lighting.rs`, accessor
  `sunlight`); `shutdown` despierta a todos los waiters (`notify_one` +
  `notify_waiters`).
- Fase 4: integración de mods — hilo dedicado ("lserver-mods") que posee el
  `ModRegistry` (`ModInstance` no es `Send`); `ServerHost`
  (`ModHostAccess`) con segunda barrera de capacidades; difusión de
  `TOCLIENT_ADDNODE`/`REMOVENODE` (`tokio::sync::broadcast` + bomba de
  salida después del streaming); manejo de `TOSERVER_EDIT_NODE` (validar →
  aplicar → difundir; denegaciones silenciosas + log); `mods_dir` en la
  config; hot reload con `ModWatcher`; mod de ejemplo en `mods/example/`.
- Fase 5: `ServerConfig::from_settings` (bind_addr/flags/dirs desde
  `lsettings::Settings`); gates `lighting_enabled` (`propagate_light` en
  bloques generados y en `apply_node`), `chat_enabled`
  (`TOSERVER_CHAT_MESSAGE` validado ≤512 B + `sender` corregido al
  autenticado + difusión; chat de mods por cable con sender = nombre del
  mod), `save_enabled` (`persistence.rs`: `load_world` al arrancar con
  fusión posición a posición, `save_world` al apagar antes del shutdown de
  mods). `main.rs` carga `luanti.toml` con `load_or_default` y loguea los
  flags activos.

### `lclient` — implementado en fases 4-5

- Cliente headless (el renderizador GPU es fase 6): `Client::connect`
  completa el handshake (INIT → HELLO validado → AUTH_ACCEPT → INIT2);
  `read_message`/`apply_message` pueblan un `Map` local con `BLOCKDATA`
  (bulk 2/1) y aplican `ADDNODE`/`REMOVENODE`; `send_edit` y `send_chat`
  emiten `TOSERVER_EDIT_NODE`/`TOSERVER_CHAT_MESSAGE`.
- `ServerMessage` (enum decodificado) + `CHAT_MAX_CONTENT_BYTES` (512;
  pre-chequeo UTF-8 del cliente — la validación autoritativa es del
  servidor). Framing propio (prefijo u16 BE) sin depender de `lserver`.

### `lsettings` — implementado en fase 5

- Sistema de ajustes: archivo TOML (`luanti.toml` por defecto,
  `DEFAULT_CONFIG_PATH`), secciones `[server]`, `[world]`, `[lighting]`,
  `[chat]`, `[mods]` con `#[serde(default)]` (archivos parciales funcionan).
- **Política del propietario: toda funcionalidad nueva viene APAGADA por
  defecto** (`save_enabled`, `lighting.enabled`, `chat.enabled` = `false`).
- `Settings::load` (estricta: ausente → `Err`), `load_or_default`
  (tolerante: el arranque nunca falla), `save`, `default_toml()`.
- Los valores de política usan `#[serde(default = "fn")]` por campo (los
  defaults del tipo serían 0/"" — no son la política): al agregar campos de
  política, seguir ese patrón y compartir la fuente con el `Default`
  manual del struct.

### `lpersist` — implementado en fase 5

- Persistencia del mapa: un archivo por bloque
  (`<world_dir>/blocks/<x>_<y>_<z>.bin`) con magic `LRS1` (u32 BE) +
  `serialize_bulk(2, 1)` de lmap (16388 bytes).
- `WorldStorage`: `save_block` (atómico: temp + `sync_all` + rename),
  `load_block`, `save_all(map)`, `load_all() -> Map` (tolerante: archivo
  corrupto → loguea + salta), `has_block`, `block_file`, `parse_block_name`.
- El gate `world.save_enabled` (default `false`) lo aplica `lserver`.

## 6. Reporte final

Cada agente debe reportar al terminar:

- Archivos creados y resumen de la API pública.
- Commit/rama pusheada y estado del run de CI que valida build/test/clippy
  (no se ejecuta nada en el teléfono).
- Desviaciones pendientes del contrato (con motivo).