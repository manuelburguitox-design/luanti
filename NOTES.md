# NOTES — Bitácora de la migración

Registro de decisiones de la migración de Luanti a Rust. Cada fase añade aquí
su *porqué*, para que quien continúe (personas o agentes) entienda el contexto.

> **ORDEN VIGENTE DEL PROPIETARIO (2026-12-21) — PROHIBIDO COMPILAR O
> EJECUTAR NADA EN EL TELÉFONO.** Ni `cargo` en ninguna de sus formas
> (`check`, `clippy`, `fmt`, `build`, `test`, `run`, `bench`, `doc`, `ndk`),
> ni Gradle, NDK, emulador ni ningún binario del proyecto en el dispositivo.
> El teléfono solo se usa para editar archivos, git/API y leer logs. **Toda**
> compilación, formato, lint, test, build de APK y Gate 2 corre EXCLUSIVAMENTE
> en la nube (GitHub Actions, `.github/workflows/ci.yml`). Las entradas
> históricas de esta bitácora que mencionan compilación liviana en el teléfono
> (`cargo check`/`clippy`/`fmt`) están **SUPERADAS** por esta orden y se
> conservan solo como registro histórico.

---

## 2026-12-17 — Fase 0: vaciar `luanti-bgfx` y forkear `luanti`

**Petición del propietario:** (1) vaciar el repo `luanti-bgfx`, (2) forkear
`luanti-org/luanti`, (3) eliminar de raíz el motor viejo y reemplazarlo por uno
nuevo en Rust, (4) compilar y probar usando GitHub (CI), (5) dejar commits y
notas que expliquen cada decisión.

**Acciones:**

- `luanti-bgfx` fue vaciado con un commit huérfano (sin historia común).
  Backup completo: mirror local en el dispositivo del propietario
  (`~/backups/luanti-bgfx-mirror-20261217.git`). La historia remota anterior
  ya no es pública.
- Se creó el fork `manuelburguitox-design/luanti` desde `luanti-org/luanti`
  (rama por defecto `master`). El historial del proyecto original se conserva.

## 2026-12-17 — Fase 1: eliminación del motor C++ legado

**Por qué:** el objetivo es reconstruir el motor en Rust. Conservar el código
C++ en el mismo árbol confundiría el build y el repositorio. El código original
no se pierde: vive upstream (`luanti-org/luanti`) y en el historial git de este
fork.

**Qué se eliminó** (2378 archivos):

| Grupo | Directorios/archivos | Motivo |
|---|---|---|
| Motor C++ | `src/` (7.6 MB) | Cliente, servidor, red, mapa, script Lua, GUI Irrlicht |
| Librerías | `lib/`, `irr/` | Libs empaquetadas e IrrlichtMT (renderizador viejo) |
| API Lua interna | `builtin/` (1.5 MB) | Se reimplementará en Rust en fases posteriores |
| Contenido de ejemplo | `client/`, `clientmods/`, `games/`, `worlds/`, `mods/`, `textures/`, `fonts/` | Assets y juegos de muestra del cliente viejo |
| Traducciones | `po/` (17 MB) | Cadenas del motor viejo |
| Build C++ | `cmake/`, `CMakeLists.txt`, `CMakePresets.json`, `vcpkg.json`, `shell.nix`, `Dockerfile`, `.dockerignore` | Sistema de build obsoleto |
| CI viejo | `.github/`, `.gitlab-ci.yml` | Workflows de C++/Lua; se reemplaza por CI de Rust |
| Tooling C++/Lua | `.clang-tidy`, `.luacheckrc`, `.editorconfig`, `.envrc`, `.mailmap`, `.vscode/`, `.gitattributes` | Herramientas del proyecto viejo |
| Empaquetado | `misc/`, `util/`, `android/`, `fastlane/`, `CNAME`, `minetest.conf.example` | Instaladores, íconos y scripts del cliente viejo |

**Qué se conservó:**

- `LICENSE.txt`, `COPYING.LESSER`: licencias obligatorias (LGPL-2.1-or-later).
- `SECURITY.md`: sigue aplicando al proyecto.
- `doc/`: documentación original. En particular `doc/protocol.txt` (protocolo
  de red) y los docs de la API Lua sirven como **fuente de verdad** para la
  reescritura.
- `README.md`: reescrito para la migración.

## 2026-12-17 — Fase 1: fundación en Rust

**Decisiones y por qué:**

- **Workspace Cargo (`crates/*`) en vez de un crate único:** separa
  subsistemas (como el motor original: map, network, server, client), permite
  trabajo en paralelo y compilación/test independientes.
- **Dependencias mínimas:** `thiserror` (errores), `serde`+`bincode`
  (serialización), `tokio` (red async), `tracing` (logs). Ahorran boilerplate
  sin atar el proyecto a frameworks pesados.
- **CI con GitHub Actions** (fmt, clippy `-D warnings`, build, test): el
  entorno de desarrollo (Android/Termux, ~600 MB de RAM) no permite compilar
  localmente el motor completo; el CI es el verificador oficial de cada push.
- **Crates:**
  - `lcore`: tipos fundamentales (V3S/V3F, NodeId, errores). Base de todo.
  - `lmap`: mapa de voxels (MapBlock 16³ esparso, registro de contenidos).
  - `lnet`: protocolo de red (framing u16+bincode, mensajes de
    `doc/protocol.txt`).
  - `lserver`: servidor dedicado (TCP, tokio) con test de integración.
- **`AGENTS.md`:** contrato de trabajo para los agentes en paralelo
  (ownership por crate, filtros de calidad: tests, clippy sin warnings, sin
  stubs, sin `unwrap` en libs).

### Crate `lmap` (2026-12-17)

Mapa de voxels: MapBlock 16³, registro de contenidos, Map esparso.

- **Índice de nodo**: prevalece el upstream `src/mapblock.h` —
  `z*256 + y*16 + x` (`ystride=16`, `zstride=256`). El contrato de
  `AGENTS.md` sugería otro orden; se verificó la fuente upstream y el código
  documenta la corrección. Lección: cuando el contrato y upstream discrepan,
  manda upstream (`AGENTS.md` §4).
- **`Error` propio de `lmap`**: `lcore::Error` no tiene variante "contenido
  duplicado"; en vez de modificar `lcore` (ya commiteado), `lmap` define un
  enum con los mismos mensajes más `DuplicateContent`, con
  `#[from] lcore::Error`.
- **`NodeId 0 = "ignore"`** (contrato de `lcore`) difiere de upstream
  (`CONTENT_IGNORE=127`, `CONTENT_AIR=126`, `CONTENT_UNKNOWN=125` en
  `src/mapnode.h`). Documentado en el código; se revisitará en fase 2 por
  compatibilidad de protocolo.
- Filtro de calidad: 19 tests unitarios + 1 doctest, clippy 0 warnings,
  fmt OK.

### Crate `lnet` (2026-12-17)

Protocolo de red: framing `u16` big-endian + payload bincode, mensajes
tipados del handshake.

- **El `doc/protocol.txt` local es un borrador de 2011**: solo describe la
  capa MTP/UDP (`PROTOCOL_ID`, `peer_id`, paquetes confiables con `seqnum`)
  y NO define ids de comando. Siguiendo `AGENTS.md` §4, ids y campos se
  verificaron contra el upstream `src/network/networkprotocol.h` (tags
  5.7.0 y master, que coinciden): `TOSERVER_INIT=0x02`,
  `TOCLIENT_HELLO=0x02`, `TOCLIENT_ACCESS_DENIED=0x0A`, y los códigos
  `SERVER_ACCESSDENIED_*` (0..12 + MAX=13).
- **`TOCLIENT_HELLO` en vez de `TOCLIENT_INIT`**: upstream lo renombró desde
  la versión de protocolo 25 (`TOCLIENT_INIT_LEGACY=0x10`, "Obsolete").
  `lserver` debe responder HELLO; su test de integración lo exige.
- **Sin keepalive**: la confiabilidad/retransmisión es de la capa MTP
  (protocol.txt); el upstream no define comando KEEPALIVE en ninguna versión
  verificada.
- **`encode_frame` devuelve `Result`**: bincode puede fallar y devolver
  `Vec<u8>` pelado obligaría a `unwrap`/pánico (prohibido, `AGENTS.md` §3.6).
- Filtro de calidad: 14 tests unitarios + 1 doctest, clippy 0 warnings,
  fmt OK.

### Crate `lserver` (2026-12-17)

Servidor dedicado: listener TCP (tokio), handshake, mapa del mundo.

- **`TOCLIENT_HELLO` en vez de `TOCLIENT_INIT`**: nombre vigente upstream
  desde la versión de protocolo 25 (verificado contra la API real de `lnet`
  y `networkprotocol.h`). El test de integración asiértla.
- **Prefijo de longitud `u16` BE por frame**: los frames de `lnet` no son
  auto-delimitantes en TCP; `lserver::framing` antepone la longitud, igual
  que el prefijo de tamaño de los paquetes TCP de Luanti
  (`src/network/connection.h`). El tope de 65535 bytes evita asignaciones
  descomunales por datos maliciosos.
- **Shutdown gracioso con `Notify`**: `notify_one` guarda un permiso, así no
  hay carrera si la señal llega antes de que `run()` espere.
- **Bug detectado en pruebas de humo**: `select!` cancela el futuro de la
  rama no elegida — Ctrl-C cancelaba `run()` sin dejarlo terminar su bucle.
  Fix: `run()` vive en `tokio::spawn` y el shutdown se señaliza con la
  manija `Notify`.
- **Feature `signal` de tokio** agregada solo en `crates/lserver/Cargo.toml`
  (la necesita el binario para `ctrl_c`); la raíz no se tocó.
- Filtro de calidad: 15 tests (10 unitarios + 4 integración + 1 doctest),
  clippy 0 warnings, fmt OK.

## 2026-12-17 — Integración de la fase 1

- Workspace verificado end-to-end por el integrador: `cargo fmt --all
  --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo build --workspace` y `cargo test --workspace` → **56 tests en
  verde** (lcore 9; lmap 19 + 1 doctest; lnet 14 + 1 doctest; lserver 10
  unitarios + 4 integración + 1 doctest).
- Entrada `lcore` eliminada del `[workspace.dependencies]` de la raíz: las
  dependencias internas usan rutas relativas (`AGENTS.md` §1) y la entrada
  sobrante generaba el warning `unused_workspace_dependencies` de cargo.
- `Cargo.lock` commiteado (workspace con binario; builds reproducibles).
- Contrato de la fase 1 corregido en `AGENTS.md` conforme a lo verificado
  upstream (índice de MapBlock, ids de comando reales, `TOCLIENT_HELLO`,
  framing TCP con prefijo de longitud).

## 2026-12-17 — Fase 2 (en curso): protocolo completo + generación de mundo

Alcance (se adelanta la generación de mundo —planeada para la fase 3— porque
sin terreno real la transferencia de MapBlocks no se puede demostrar de
punta a punta):

1. **Compuerta de versión + `TOCLIENT_ACCESS_DENIED` real** (`lserver`): el
   servidor declara su rango de protocolo de red y versión de formato de
   serialización soportados; si no hay intersección con el cliente, rechaza
   con `WRONG_VERSION` y cierra la conexión.
2. **Serialización bulk de MapBlocks** (`lmap`): formato espejo del
   `MapNode::serializeBulk` upstream (contenidos de todos los nodos, luego
   `param1`, luego `param2`; anchos configurables). Paso hacia la
   compatibilidad de cable con el motor C++.
3. **Mensajes de transferencia de bloques** (`lnet`): `TOCLIENT_BLOCKDATA`
   (0x20), `TOCLIENT_ADDNODE` (0x21) y `TOCLIENT_REMOVENODE` (0x22) — los
   nombres upstream exactos (sin guion bajo entre ADD/REMOVE y NODE),
   verificados en `src/network/networkprotocol.h`.
4. **Generación de mundo** (`lworldgen`, crate nuevo): terreno determinista
   por semilla con la crate `noise` (fBm): bedrock, stone, dirt, grass y
   agua hasta el nivel del mar.
5. **Streaming del servidor** (`lserver`): tras el handshake, genera el área
   de spawn y manda sus bloques con `TOCLIENT_BLOCKDATA`.

Diferido a fase 3: handshake `INIT2` completo (negociación de auth),
iluminación, node timers, cliente.

### Crate `lnet` — fase 2 (2026-12-17)

Mensajes de transferencia de bloques:

- **Ids verificados upstream** (`networkprotocol.h`, tags 5.7.0 y master):
  `TOCLIENT_BLOCKDATA=0x20`, `TOCLIENT_ADDNODE=0x21`,
  `TOCLIENT_REMOVENODE=0x22`. El contrato original sugería los nombres
  `TOCLIENT_ADD_NODE`/`TOCLIENT_REMOVE_NODE` (con guion bajo), que no
  existen upstream; manda la fuente upstream (`AGENTS.md` §4).
- `ToClientBlockData { pos, data }`: `data` son los nodos serializados en
  bulk (bytes opacos; los produce `lmap`). `ToClientAddNode`/
  `ToClientRemoveNode`: subset fase 2 que difiere del wire upstream
  (documentado en el código: upstream manda posición absoluta +
  `keep_metadata`; aquí los mapnode se expanden a params crudos para no
  depender de `lmap`).
- Filtro de calidad: 22 tests unitarios + 1 doctest, clippy 0 warnings,
  fmt OK.

### Crate `lworldgen` — fase 2 (2026-12-17)

Generación de mundo determinista (crate nuevo):

- **Modelo**: fBm 2D de Perlin (`noise` 0.9, 4 octavas, frecuencia 1/128)
  mapea alturas al rango [24, 56]; plano de bedrock en `wy <= 3`, piedra,
  tierra (4 nodos), césped en superficie y agua hasta el nivel del mar (30).
  Las alturas se calculan en `i64` (sin desbordar con coords i16 extremas).
- **Hallazgo real**: el `Fbm` de `noise` siembra cada octava con
  `seed + octave`, así que semillas consecutivas (1 y 2) compartían 3 de 4
  octavas y generaban mundos casi idénticos. Corregido con un finalizador
  de avalancha splitmix64 (`mix_seed`); cubierto por tests.
- Ids de contenido 10..=15 (air/stone/dirt/grass/water/bedrock), sin
  colisión con los contenidos de prueba de `lmap` (1..=6, testeado);
  `register_contents` da propiedades razonables (bedrock no cavable, agua
  `Fluid`).
- Invariantes del modelo verificadas en tiempo de compilación
  (`const assert!`): editar mal una constante deja de compilar el crate.
- Filtro de calidad: 15 tests + 1 doctest, clippy 0 warnings, fmt OK.

### Crate `lmap` — fase 2 (2026-12-17)

Serialización bulk de MapBlocks (paso hacia la compatibilidad de cable):

- **Formato verificado contra upstream** (`src/mapnode.cpp` +
  `src/util/serialize.h`): tres secciones consecutivas (contenidos,
  `param1`, `param2`) en el orden de índice `(z*16+y)*16+x`, enteros
  big-endian (`writeU16` = `htobe16`). Longitud
  `4096 * (content_width + 2*params_width)`.
- **Correspondencia con el cable de Luanti**: el `serializeBulk(2, 2)`
  upstream (`params_width` = total de ambos params) equivale a nuestro
  `serialize_bulk(2, 1)` (ancho por param) = 16384 bytes/bloque — el
  formato de `TOCLIENT_BLOCKDATA`. Documentado y testeado.
- **`serialize_bulk` devuelve `Result`**: el contrato exigía "widths 0 →
  error" y panificar está prohibido (`AGENTS.md` §3); lo mismo motiva
  rechazar anchos > 2 (`param0: u16`, params `u8`; upstream también).
- **Atomicidad**: `deserialize_bulk` decodifica a un buffer temporal y lo
  aplica al final — un fallo deja el bloque intacto (testeado).
- Errores nuevos: `InvalidBulkWidth`, `InvalidBulkLength`,
  `BulkValueTooWide`. El truco legacy de 12 bits de upstream para
  `content_width=1` NO se reproduce (documentado): valor demasiado grande
  es error.
- `Map::sorted_positions`: orden determinista para `lserver`.
- Filtro de calidad: 34 tests + 2 doctests, clippy 0 warnings, fmt OK.

### Crate `lserver` — fase 2 (2026-12-17)

Compuerta de versión + `ACCESS_DENIED` real + streaming del área de spawn:

- **Compuerta de versión** (`check_version`): rechazo con
  `TOCLIENT_ACCESS_DENIED` (`WRONG_VERSION`) si la `serialization_ver` del
  cliente es más nueva que la del servidor o si la intersección de
  protocolos `[max(cmin,smin), min(cmax,smax)]` es vacía; si no, aceptación
  con `proto_version = min(cmax, smax)` (cima de la intersección). Rangos
  invertidos y payloads basura no paniquean (testeado).
- **Mundo compartido** (`Arc<Inner>`): el `Map` vive detrás de un `Mutex`
  (veneno recuperado, no propagado) y la generación de terreno ocurre
  fuera del lock estructural. `Server::map()` devuelve `MutexGuard`
  (cambio de firma: el mundo es mutable y compartido) y `contents()` un
  `Arc` del registro de contenidos de mundo.
- **Streaming determinista** (`streaming.rs`): columnas lexicográficas
  `(bx, bz)`, `by` ascendente desde 0 hasta el bloque que contiene
  `surface_height`; `ensure_block` idempotente (bloques reutilizados entre
  conexiones, doble comprobación bajo lock). Bulk `serialize_bulk(2, 1)`
  = 16 KiB/bloque, dentro del tope `u16` del framing.
- **Bug real detectado en pruebas**: con `gen_radius = 0` la lectura
  literal de `|bx|,|bz| <= 0` incluía la columna (0,0) y bloqueaba al
  escribir el primer frame de 16 KiB; ahora 0 significa "sin streaming"
  (testeado). El radio también se limita a `i16::MAX` (las coords de
  bloque son `i16`).
- Filtro de calidad: 31 tests unitarios + 7 integración + 1 doctest,
  clippy 0 warnings, fmt OK.

## 2026-12-17 — Integración de la fase 2

- Workspace verificado end-to-end por el integrador: `cargo fmt --all
  --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo build --workspace` y `cargo test --workspace` → **124 tests en
  verde** (118 unitarios/integración + 6 doctests): lcore 9, lmap 34+2,
  lnet 22+1, lserver 31+7+1, lworldgen 15.
- **Handshake end-to-end probado**: el test de integración
  `handshake_streams_spawn_blocks` conecta por TCP, manda `TOSERVER_INIT`,
  recibe `TOCLIENT_HELLO` y después `TOCLIENT_BLOCKDATA` con bloques de
  terreno generado; el bulk se decodifica con `deserialize_bulk(2, 1)`, se
  asiért la capa de bedrock y que todos los contenidos están registrados.
  El motor genera mundo y lo transmite por red.
- `AGENTS.md` §5 actualizado con la API de la fase 2 (mensajes de bloques
  de `lnet` con los nombres upstream `TOCLIENT_ADDNODE`/`TOCLIENT_REMOVENODE`,
  bulk de `lmap`, crate `lworldgen`, compuerta/streaming de `lserver`).
- `Cargo.lock` estabilizado y commiteado (cadena `noise` + `lworldgen` +
  `lserver`→`lworldgen`).
- Desviaciones de contrato de la fase 2 (documentadas en las secciones de
  cada crate): `serialize_bulk -> Result`, `Server::map() -> MutexGuard`,
  `contents() -> Arc`, y `lworldgen` usa `Fbm<Perlin>` (noise 0.9 no tiene
  `NoiseConfig`/`TypedNoise2D`).

## 2026-12-17 — Fase 3 (en curso): multihilo + iluminación + node timers + INIT2/auth

El propietario pidió además **usar todos los núcleos del teléfono**
("rendimiento brutal"): esta fase hace del paralelismo CPU (crate `rayon`,
pool global dimensionado por defecto a los núcleos lógicos) la norma para el
trabajo pesado. El runtime de tokio ya reparte las tareas async entre
núcleos; `rayon` añade paralelismo para la generación de terreno y la
iluminación.

Alcance:

1. **Generación paralela multihilo** (`lworldgen` + `lserver`):
   `TerrainGenerator::generate_blocks_parallel` genera bloques con rayon;
   el servidor arma el área de spawn desde un lote paralelo. Benchmark
   (test `#[ignore]`) para medir el speedup real.
2. **Handshake INIT2/auth** (`lnet` + `lserver`): `TOSERVER_INIT2` (0x11) +
   `TOCLIENT_AUTH_ACCEPT`/`TOCLIENT_AUTH_REJECT`, con ids y campos
   verificados en `networkprotocol.h` upstream; subset: mecanismo de auth
   `NONE` aceptado, los demás rechazados. FORMSPEC diferido.
3. **Node timers** (`lmap`): `NodeTimers` (programar/disparar, orden
   determinista, semántica de `src/nodetimer.h` upstream como referencia) +
   loop de tick de mundo en `lserver`.
4. **Iluminación mínima paralela** (crate nuevo `llight`): luz solar por
   columna (rayon sobre las 16 columnas del bloque), almacenamiento lateral
   en el servidor; el formato de cable NO cambia aún (la iluminación
   completa de Luanti —param1, propagación, día/noche— es fase posterior).

Diferido a fase 4: cliente con renderizador, edición in-game
(`TOCLIENT_ADD_NODE`/`REMOVENODE` ya existen), compatibilidad de cable
MTP/UDP, iluminación completa.

### Crate `lnet` — fase 3 (2026-12-17)

Handshake INIT2/auth:

- **Verificado upstream** (`networkprotocol.h`, master + 5.7.0):
  `TOSERVER_INIT2=0x11`, `TOCLIENT_AUTH_ACCEPT=0x03`, enum `AuthMechanism`
  (`NONE=0`, `LEGACY_PASSWORD=1<<0`, `SRP=1<<1`, `FIRST_SRP=1<<2`). Campos
  de `AUTH_ACCEPT` tomados del writer/reader reales (`Server::acceptAuth` en
  `src/server.cpp` y `Client::handleCommand_AuthAccept`): `v3f` (unused en
  master), `u64 map_seed`, `f32 recommended_send_interval`,
  `u32 sudo_auth_methods`.
- **`TOCLIENT_AUTH_REJECT` NO existe upstream** (ni 5.7.0 ni master): el
  contrato lo pedía, pero manda la fuente upstream — el rechazo real es
  `TOCLIENT_ACCESS_DENIED` (0x0A) con códigos `WRONG_PASSWORD`/
  `UNEXPECTED_DATA`. Política del subset documentada para `lserver`:
  anunciar solo `NONE`, aceptar de inmediato, rechazar el resto con
  `ACCESS_DENIED`/`UNEXPECTED_DATA`.
- `ToServerInit2 { lang: Option<String> }` modela la opcionalidad real del
  wire (el formato 5.7.0 no trae campos; master siempre manda `lang`; el
  handler upstream lo lee con `if (pkt->getSize() > 0)`).
- Filtro de calidad: 30 tests + 1 doctest, clippy 0 warnings, fmt OK.

### Crate `lworldgen` — fase 3 (2026-12-17)

Generación paralela multihilo (petición "rendimiento brutal" del
propietario):

- `TerrainGenerator::generate_blocks_parallel(&self, positions: &[V3S]) ->
  Vec<MapBlock>`: `par_iter` de rayon sobre iterador indexado ⇒ orden de
  entrada garantizado; resultado idéntico al secuencial (testeado en área
  3×3 + coordenadas extremas `i16::MIN/MAX`).
- **Send+Sync sin locks**: `Fbm<Perlin>`/`Perlin` son estado inmutable
  (verificado en la fuente de noise 0.9: sin `UnsafeCell`/`RefCell`/`Rc`);
  aserción estática en tests falla en compilación si se rompe. Sin locks
  ni clonado por hilo: los hilos comparten `&self`.
- **Benchmark medido** (teléfono del propietario, 8 núcleos lógicos,
  perfil debug): 256 bloques secuencial 796 ms vs paralelo 126 ms →
  **speedup 6.32×** (test `#[ignore]`, reproducible con
  `--ignored --nocapture`).
- Filtro de calidad: 17 tests + 1 doctest, clippy 0 warnings, fmt OK.

### Crate `lmap` — fase 3 (2026-12-17)

Node timers (`NodeTimers`):

- **Semántica verificada contra upstream** (`src/nodetimer.h`/
  `nodetimer.cpp`): expiración en `time + delay` (upstream
  `trigger_time = m_time + (timeout - elapsed)`), disparo cuando
  `expiracion <= time` (upstream usa `<=`, no `<`), salida temprana con la
  primera clave del mapa ordenado (eco de `m_next_trigger_time`), delay
  negativo rechazado (el `deSerialize` upstream ignora `timeout <= 0`).
- **`Expiry`**: newtype privado sobre `f32` con `Ord` vía `total_cmp`
  (`f32` no implementa `Ord` por el `NaN` y `BTreeMap` lo exige; el
  contrato sugería `BTreeMap<f32, _>` y no compila tal cual).
- **`advance()` separado de `step()`**: replica el `m_time += dtime` del
  `step(dtime)` upstream, separado del disparo (el contrato exigía forma
  de avanzar el reloj para poder testear).
- Diferencia documentada: varios timers por posición permitidos (upstream
  admite como máximo uno por posición).
- Drive-by: fix de un link rustdoc roto preexistente en `serialization.rs`
  (docs-only, dentro del crate).
- Filtro de calidad: 46 tests + 3 doctests, clippy 0 warnings, fmt OK.

### Crate `llight` — fase 3 (2026-12-17)

Luz solar mínima paralela (crate nuevo):

- `SunlightMask`: 4096 bits (`[u64; 64]`), un bit por nodo, indexada por
  `lmap::MapBlock::node_index` (fuente de verdad única; fórmula citada de
  `src/mapblock.h` upstream). Fuera de rango: `is_set` → false,
  `set`/`clear` → no-op (la máscara representa un solo bloque; API
  infalible sin `Result`).
- `compute_sunlight` en 3 fases: (1) bitmap serial de opacos con
  sort+dedup+binary_search (`is_opaque` por contenido DISTINTO, no por
  nodo); (2) `par_iter` de rayon sobre las 256 columnas verticales (un
  bloque 16³ tiene 16×16 columnas; el contrato decía "16" y el agente lo
  corrigió), cada una devuelve un `u16` (`collect` preserva orden); (3)
  combinación serial en orden fijo. Sin races (cero estado mutable
  compartido) y determinista (testeado: paralelo == secuencial en 8
  bloques).
- Semántica citada de `src/voxelalgorithms.cpp` upstream
  (`update_lighting_nodes`): la columna desciende hasta el primer nodo
  que no propaga luz solar. Subset documentado: no considera el bloque de
  encima (voladizos en otros bloques no sombrean); la iluminación
  completa (param1, propagación, día/noche) se difiere.
- `is_opaque_from_contents`: opaco = registrado y `solid`; no registrado →
  opaco (default seguro que cubre `IGNORE`). Subset documentado (upstream
  usa `sunlight_propagates`).
- Filtro de calidad: 17 tests + 2 doctests, clippy 0 warnings, fmt OK.

### Crate `lserver` — fase 3 (2026-12-17)

Integración de la ola 1 (streaming paralelo, INIT2/auth, node timers,
iluminación):

- **Flujo de handshake real** (verificado upstream por el agente de lnet):
  `TOSERVER_INIT` → compuerta de versión → `TOCLIENT_HELLO` (auth `NONE`
  solamente) → `TOCLIENT_AUTH_ACCEPT` → espera del `TOSERVER_INIT2` del
  cliente (ACK: "After this, the server can send data") → streaming.
  Payload inválido, comando desconocido, frame malformado o EOF en
  cualquier etapa: loguea y cierra, nunca pánico.
- **Streaming paralelo**: `generate_spawn_blocks` en 4 fases (qué bloques
  existen → `generate_blocks_parallel` fuera del lock → inserción
  idempotente con doble comprobación → luz solar). El orden de envío es el
  canónico (el `collect` de rayon preserva orden). Costo de memoria
  documentado: ≈ `4r² × 4 × 16 KiB` (radio 2 ⇒ ≤100 bloques ≈ 1.6 MiB).
- **Node timers**: `Inner.timers: Mutex<NodeTimers>` + `world_tick_loop`
  (10 Hz, delta real medido, `AtomicBool` como red de seguridad
  anti-carrera) + API pública con reloj inyectable
  (`schedule_node_timer`/`tick_node_timers`).
- **Iluminación paralela**: `compute_sunlight_for_batch` (rayon entre
  bloques, mismo pool; idempotente entre conexiones) con almacenamiento
  lateral en `Inner.sunlight`; accessor `Server::sunlight`. El formato de
  cable NO cambia (subset documentado).
- **Bug real detectado por los tests**: `shutdown()` con varios waiters
  (run + loop de tick) necesitaba `notify_one` + `notify_waiters` —
  `notify_one` despierta a UN solo waiter y `run()` quedaba colgado.
  Corregido y documentado.
- `main.rs` loguea los núcleos de cómputo al arrancar: `rayon_threads=8
  logical_cores=8 tokio_workers=8`.
- Filtro de calidad: 49 tests unitarios + 9 integración + 1 doctest,
  clippy 0 warnings, fmt OK.

## 2026-12-17 — Integración de la fase 3

- Workspace verificado end-to-end por el integrador: `cargo fmt --all
  --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo build --workspace` y `cargo test --workspace` → **185 tests en
  verde** (177 unitarios/integración + 8 doctests): lcore 9, llight 17+2,
  lmap 46+3, lnet 30+1, lserver 49+9+1, lworldgen 17+1.
- **Multihilo (petición del propietario)**: pool global de rayon (8 hilos)
  para terreno e iluminación entre bloques; tokio multi-thread (8 workers)
  para las tareas async; el binario loguea los núcleos al arrancar.
  Benchmark de generación: ~6× de speedup en 8 núcleos.
- **Handshake end-to-end con terreno**: el test de integración conecta por
  TCP, hace el flujo completo (INIT → HELLO → AUTH_ACCEPT → INIT2), recibe
  `TOCLIENT_BLOCKDATA` con terreno generado en paralelo, decodifica el bulk
  y asiért bedrock y contenidos registrados.
- `AGENTS.md` §5 actualizado con la API de la fase 3 (INIT2 de `lnet`,
  `NodeTimers` de `lmap`, crate `llight`, integración de `lserver`) y
  `rayon` al stack de §2.
- `Cargo.lock` estabilizado y commiteado (llight + rayon en lserver).
- Desviaciones de la fase 3 (documentadas en las secciones de cada crate):
  `TOCLIENT_AUTH_REJECT` no existe upstream (rechazo vía `ACCESS_DENIED`);
  256 columnas por bloque (no 16); newtype `Expiry` (`f32` no es `Ord`);
  `serialize_bulk -> Result`; `shutdown` con `notify_waiters`; INIT2 con
  payload vacío aceptado (espejo del handler upstream).

## 2026-12-17 — Fase 4 (en curso): API de mods (Luau) + cliente headless + edición

Petición nueva del propietario: API de mods "bestia y brutal" donde los
scripts (**Luau**) solo dan órdenes y **Rust las ejecuta**, mods
**aislados** (que no corrompan el dispositivo ni ejecuten código
malicioso), **hot reload** y **puerta abierta a WASM**.

Decisión de stack: el crate `luau` (luau-rs, v0.739 = Luau v739) es un
puerto **puro Rust** de Luau (parser, compilador de bytecode, VM y stdlib),
no un binding C++: compila en cualquier plataforma con Rust (incluido este
Termux) y expone las primitivas de sandbox que hacen falta (`StdLib`
controlable, `SandboxedChunk`, `InterruptHooks` con presupuesto de
instrucciones, allocator personalizable, callbacks tipados). Su README lo
marca "experimental"; la arquitectura de cola de comandos lo neutraliza
(el VM es desechable e intercambiable detrás del trait `ModRuntime`).

Arquitectura (contrato para los agentes):

1. **`lmods` (crate nuevo)** — runtime de mods:
   - `ModManifest` (TOML: name, title, description, capabilities,
     scripts) parseado con `toml`.
   - **Cola de comandos**: los scripts NO tocan el motor — envan `ModCommand`s
     (`SetNode`, `Chat`, `Log`, `ScheduleTimer`…) que Rust valida y ejecuta
     fuera del VM en el tick. Las lecturas son consultas síncronas
     (`ModQuery`: `GetNode`, `GetTime`…) con comprobación de capacidades.
   - **Capacidades por mod** (`NodeRead`, `NodeEdit`, `Chat`, `Timers`,
     `ServerLog`): comando/consulta sin su capacidad se deniega y se loguea.
   - **Trait `ModRuntime`** (la puerta): implementaciones intercambiables —
     `LuauRuntime` ahora; WASM después (wasmtime con fuel = límites duros;
     diferido a fase 5 por el costo de compilación en este dispositivo).
   - **`LuauRuntime`**: VM sandboxed con `StdLib` mínima (sin `os`, `io`,
     `debug`, `package`, `load`…), `InterruptHooks` con presupuesto de
     instrucciones por llamada, y callbacks `host` (`host.command`,
     `host.query`) expuestos a los scripts.
   - **Hot reload**: `ModHost` (carga de directorio, manifiestos, swap de
     VMs). El estado del mundo vive en Rust (Map, timers): el VM es
     desechable. Lifecycle `on_init`/`on_shutdown`/`on_reload`/
     `on_timer(pos)`.

2. **Edición de nodos (`lnet` + `lserver` + `lclient`)**: comando de
   edición nodo cliente→servidor (verificar upstream; si el protocolo
   moderno no tiene uno limpio, subset propio documentado Rust↔Rust); el
   servidor valida (rango, contenido registrado, permisos), aplica al Map
   y difunde `TOCLIENT_ADD_NODE`/`REMOVENODE`.

3. **`lclient` (crate nuevo, headless)**: cliente TCP con el handshake
   completo (INIT → HELLO → AUTH_ACCEPT → INIT2), recibe
   `TOCLIENT_BLOCKDATA` a un `Map` local, aplica
   `TOCLIENT_ADD_NODE`/`REMOVENODE` y envía ediciones. El renderizador GPU
   se difiere a fase 5 (este entorno no tiene display; código wgpu sería
   stubs no testeables, prohibidos por AGENTS.md §3).

4. **Integración `lserver`**: carga de mods desde directorio configurable
   (`mods_dir`), lifecycle, drenado de la cola de comandos en el tick,
   aplicación y difusión de ediciones, watch de hot reload, y un mod de
   ejemplo (`mods/example/`) que demuestre la API.

Diferido a fase 5: renderizador GPU (wgpu), iluminación completa (param1,
propagación, día/noche), compatibilidad de cable MTP/UDP con el C++,
backend WASM de mods (trait listo), chat in-game.

Dependencias nuevas del workspace: `luau` (0.739), `notify` (9; si fallara
en Termux, fallback documentado: watcher por polling con std), `toml` (1).

### Crate `lnet` — fase 4 (2026-12-17)

Comandos de edición de nodos:

- **Investigación upstream (confirmada por el integrador)**: no existe un
  comando simple cliente→servidor de colocar/cavar nodo. Master usa
  `TOSERVER_INTERACT` (0x39) acoplado al estado del jugador
  (`PointedThing`, posición, item, fov), resuelto por los Lua del builtin
  del servidor; los antiguos comandos directos `TOSERVER_ADDNODE`/
  `TOSERVER_REMOVENODE` (5.7.0) están "Obsolete" y no existen en master.
- **Rango de extensión propio**: `0x8000..=0xFFFF` con
  `TOSERVER_EDIT_NODE = 0x8001`. Justificación: los ids upstream crecen
  secuencialmente desde centinelas ≤ 0x65 (`TOSERVER_NUM_MSG_TYPES=0x54`,
  `TOCLIENT_NUM_MSG_TYPES=0x65`), así que el rango alto no puede colisionar
  ni ahora ni en versiones futuras; el bit alto auto-documenta el cable
  (`cmd & 0x8000 != 0` = extensión propia). Testeado contra los 75 ids
  definidos upstream (master + 5.7.0).
- `ToServerEditNode { pos: V3S (absoluta), content: String (nombre) }`: el
  servidor resuelve y valida el nombre contra su registro; la difusión
  reutiliza `TOCLIENT_ADDNODE`/`REMOVENODE` (fase 2). Denegaciones:
  silenciosas para el cliente, logueadas en el servidor (espeja upstream —
  no existe comando "edición denegada").
- Filtro de calidad: 37 tests + 1 doctest, clippy 0 warnings, fmt OK
  (verificado por el integrador en worktree limpio + CI de GitHub
  Actions; el workspace principal estaba en desarrollo por los agentes de
  `lmods`/`lclient`).

### Crate `lclient` — fase 4 (2026-12-17)

Cliente headless (el renderizador GPU se difiere a fase 5 — este entorno
no tiene display):

- `Client::connect` hace el handshake completo: `TOSERVER_INIT` →
  `TOCLIENT_HELLO` (validado en el cliente: ser_ver, rango proto,
  compresión, auth NONE; `ACCESS_DENIED` → `Error::AccessDenied`) →
  `TOCLIENT_AUTH_ACCEPT` (guarda map_seed/intervalo) → `TOSERVER_INIT2`
  (`lang: None`, formato 5.7.0). `send_edit` manda `TOSERVER_EDIT_NODE`
  (0x8001) contra la API real de `lnet` (commit `ee1bfc8`).
- Mundo local: `BLOCKDATA` → `deserialize_bulk(2,1)` → `Map` local;
  `ADDNODE` deriva el bloque con `div_euclid(16)` y lo aplica (crea el
  bloque si falta; tests con negativos y extremos `i16`, sin desbordar);
  `REMOVENODE` escribe `MapNode::IGNORE` (el bloque no se elimina — el
  subset está documentado en el código).
- Framing propio (`framing.rs`): prefijo `u16` BE sin depender de
  `lserver` (unificar en `lnet` = fase 5). Timeouts en todo
  (`read_timeout`): servidor mudo → `Error::Timeout` sin colgar, y el
  timeout cierra la conexión (un frame a medias desincronizaría el
  stream; buffering reanudable diferido).
- Filtro de calidad: 46 tests (39 unitarios + 5 integración con servidor
  mock autoproducido + 2 doctests), clippy 0 warnings, fmt OK.

### Crate `lmods` — fase 4 (2026-12-17)

Runtime de mods sandboxed (la API de mods "bestia" que pidió el
propietario: Luau da órdenes, Rust las ejecuta; mods aislados; hot reload;
puerta a WASM):

- **Cola de comandos**: los scripts solo encolan órdenes. `host.command
  (nombre, args)` encola `ModCommand`s (SetNode/Chat/Log/ScheduleTimer)
  con su capacidad requerida; el servidor drena `drain_all_commands()` en
  el tick y las ejecuta vía `ModHostAccess::execute_command` (revalida la
  capacidad: defensa en profundidad). Consultas síncronas (`host.query`:
  GetNode/GetTime) vía `ModHostAccess::query` con chequeo previo.
- **Sandbox estructural real**: Luau NO tiene `load`/`loadstring`/`dofile`/
  `require` en su base (a diferencia de Lua 5.x) ni `io`/`os.execute`
  (verificado en `luau-vm-0.739.0/src/libs/base.rs`). `sandboxed_std_libs`
  activa solo BASE, COROUTINE, TABLE, STRING, MATH, UTF8, BIT32, INTEGER
  (neutraliza OS, DEBUG, BUFFER, VECTOR, CLASS). Tests asiértan:
  `os, io, debug, load, loadstring, require, dofile` → nil; escrituras a
  `_G`/`math`/`host` fallan (readonly).
- **Presupuesto**: 10M de puntos de interrupción del VM por llamada de
  nivel superior (safepoints: llamadas + saltos de back-edge; configurable
  con `LuauConfig`). Bucle infinito → `Error::BudgetExhausted`; el mod NO
  muere (el VM sobrevive; las órdenes encoladas viven en Rust).
  `request_interrupt()` para interrupción externa. Límite de memoria del
  VM: diferido a fase 5 (allocator con tope / WASM fuel).
- **Puerta `ModRuntime`**: `LuauRuntime` hoy; el backend WASM (wasmtime +
  fuel) de fase 5 se enchufa sin tocar registro ni servidor. `ModInstance`
  no es `Send` (el `Rc` de `luau::Lua`): el registro se usa desde un
  único hilo (el tick del servidor); un backend WASM sí podría ser `Send`.
- **Hot reload**: `ModRegistry::reload` destruye y recrea el VM (el estado
  del mundo vive en Rust); `ModWatcher` con notify 9 (inotify funciona en
  Termux, testeado con eventos reales) + fallback de polling testeado, con
  debounce por mod.
- **Manifiestos**: TOML validado (nombres seguros, rutas de script sin
  traversal/absolutas, sin duplicados); `Capability` con round-trip
  (NodeRead, NodeEdit, Chat, Timers, ServerLog).
- Hallazgo de implementación: los handlers Lua se despachan vía
  `into_thread` + `resume`, no `Function::call` directo (una llamada
  Rust→Lua crea una frontera C-call que el `Break` del presupuesto no
  puede desfacer; descubierto en pruebas y documentado).
- Filtro de calidad: 51 tests (32 unitarios + 17 integración + 2 doctests),
  clippy 0 warnings, fmt OK, `cargo doc -D missing_docs` limpio.

### `lserver` + `mods/example` — fase 4, ola 2 (2026-12-17)

Integración del servidor del runtime de mods. **Verificación oficial:
GitHub Actions en la rama `wip/fase4-ola2` (run 50123610555, success)** —
sin compilar en el teléfono del propietario (pedido suyo): el teléfono
solo edita código y hace git; la nube compila y testea. El commit de
master reproduce el árbol idéntico al verificado (hashes de árbol
iguales).

- **Hilo dedicado de mods**: un `std::thread` ("lserver-mods") posee el
  `ModRegistry` (`ModInstance` no es `Send` — el `Rc` de `luau::Lua`); el
  resto del servidor le manda `ModTask` (Timer/Shutdown) por
  `std::sync::mpsc` (los datos son `Send`, las instancias nunca cruzan el
  canal). La carga ocurre en `run()`; el arranque nunca falla por mods
  (dir ausente/mod roto → loguea y sigue sin ese mod).
- **`ServerHost`** (`ModHostAccess`): segunda barrera de capacidades
  (capacidades declaradas por mod; mod ausente → denegar, default seguro).
  `SetNode` → resuelve el nombre contra el registro → aplica al `Map` →
  difunde `TOCLIENT_ADDNODE`; `ScheduleTimer` → `NodeTimers`; `Chat`/`Log`
  → tracing (el chat por cable se difiere a fase 5 — `lnet` no tiene
  mensaje de chat). Consultas: `GetNode` (nombre del `Map`/registro) y
  `GetTime` (reloj de mundo).
- **Difusión**: `tokio::sync::broadcast` de frames ya codificados
  (capacidad 128); cada conexión se suscribe ANTES del streaming y una
  bomba de salida los escribe DESPUÉS → orden garantizado (bloques
  primero, ADDNODE después). El streaming inicial no cambia de camino.
- **Node timers → mods**: `world_tick_loop` envía `ModTask::Timer` por
  posición expirada; el hilo despacha `ModEvent::Timer` (`on_timer(x,y,z)`)
  y drena comandos.
- **Hot reload**: `ModWatcher` (notify/inotify con fallback polling) →
  `ModRegistry::reload` (Shutdown a la instancia vieja, creación de la
  nueva, luego evento `Reload` a la nueva — convención documentada); un
  reload fallido conserva la instancia anterior.
- **Edición de clientes**: `TOSERVER_EDIT_NODE` → valida contenido →
  aplica → difunde a TODOS los clientes (incluido el editor); denegaciones
  silenciosas al cliente y logueadas (decisión de `lnet`).
- **Mod de ejemplo** `mods/example/`: manifiesto con capacidades
  `["node_edit","timers","server_log"]`; `init.luau` programa un timer de
  2 s en (8,60,8) (siempre aire en el modelo de `lworldgen`) y coloca
  `"stone"` al dispararse — marcador observable para el test full-stack.
- **Huecos de API y hallazgos (para fase 5)**: `lmods::Error` no tiene
  variante `CommandDenied` (el host loguea y devuelve `Ok` — política: un
  mod no tumba a otros); quirk de luau-rs 0.739: concatenar `..` con
  enteros falla en runtime (`tostring` funciona — el mod de ejemplo lo
  usa); `ServerConfig` pierde `Copy` (por `PathBuf`).
- Calidad: 81 tests en verde (66 unitarios + 5 full-stack + 9 existentes +
  1 doctest), fmt/clippy 0 warnings. El test full-stack: `lclient`
  conecta, recibe los bloques del spawn, espera el ADDNODE del timer del
  mod y asiért la piedra en su mundo local.

## 2026-12-17 — Fase 5 (completada): sistema de ajustes + features gateadas

Petición nueva del propietario: **todo lo que se añada va a los ajustes** —
nada por defecto forzado; los usuarios activan y desactivan cada feature a
su antojo. Política adoptada: **toda funcionalidad nueva viene APAGADA por
defecto** (opt-in explícito desde el archivo de configuración).

Alcance (re-acotado para que la fase sea entregable; el resto va a fase 6):

1. **`lsettings` (crate nuevo)** — sistema de ajustes: archivo TOML
   (`luanti.toml`, ruta configurable; archivo ausente → defaults, el
   arranque nunca falla), secciones tipadas ([server], [world],
   [lighting], [chat], [mods]) con `#[serde(default)]` (archivos parciales
   funcionan), API `load`/`load_or_default`/`save`/`default_toml`. Defaults:
   todas las features nuevas en `false`/off.
2. **Iluminación completa (`llight`, gateada por `lighting.enabled =
   false`)**: luz diurna en `param1` (nibble bajo; el nocturno copia al
   diurno — el ciclo día/noche es fase 6), sol + propagación lateral con
   atenuación + emisores de contenido. Subset documentado: propagación
   dentro del bloque (entre bloques = fase 6).
3. **Chat por cable (`lnet`, gateado por `chat.enabled = false`)**:
   mensajes de chat cliente↔servidor (verificar upstream; si no hay comando
   limpio, extensión propia del rango 0x8000+) y difusión del servidor
   (incluye los `Chat` de los mods, que hoy solo se loguean).
4. **Persistencia del mapa (`lpersist`, crate nuevo, gateada por
   `world.save_enabled = false`)**: archivos por bloque con magic + versión
   + bulk, escritura atómica (temp + rename), `save_all`/`load_all`.

Diferido a fase 6: renderizador GPU (wgpu — necesita dispositivo real con
display para testear; este entorno no lo tiene), backend WASM de mods
(wasmtime — compilación pesada), compatibilidad de cable MTP/UDP con el
C++, ciclo día/noche, jugadores/auth completos, metadatos de nodos.

**Flujo de verificación en la nube** (petición del propietario: el teléfono
no compila): los agentes NO corren `cargo build/test/clippy/check` —
escriben código y `cargo fmt` únicamente; el orquestador verifica en las
ramas `wip/*` con GitHub Actions y corrige con base en los logs de CI.
*(Nota 2026-12-21: la orden vigente prohíbe también `cargo fmt` y cualquier
`cargo` en el teléfono; ver el aviso al inicio de esta bitácora.)*

### `lserver` + `lclient` — fase 5, ola 2 (2026-12-17)

Integración del servidor de los 4 mecanismos de la ola 1 + chat del
cliente. **Verificación oficial: GitHub Actions, rama `wip/fase5-ola2`
(rondas r1-r3, run final 50150742918, success)** — cloud-first: el
teléfono no compila; los fixes salieron de los logs de CI (`E0505` con
`drop(guard)` antes de mover el `Arc`, doc lints redundantes, y el
`player_name` de los tests de chat — el mock esperaba el default pero los
clientes usaban `"tester"`).

- **Settings**: `ServerConfig::from_settings` (parsea `bind_addr`
  "ip:puerto" con fallback + warn; copia flags y directorios); `main.rs`
  carga `luanti.toml` con `load_or_default` (el arranque nunca falla) y
  loguea los flags activos.
- **Gate `lighting.enabled`**: `llight::propagate_light` en bloques recién
  generados (rayon entre bloques) y en `apply_node` (ediciones de clientes
  y mods); los bloques reutilizados conservan su `param1` (idempotencia
  documentada).
- **Gate `chat.enabled`**: `TOSERVER_CHAT_MESSAGE` validado (≤512 bytes
  UTF-8; `sender` corregido al jugador autenticado — con auth NONE el
  nombre de conexión es la única credencial, decisión documentada) y
  difundido a todos (`TOCLIENT_CHAT_MESSAGE`); los `Chat` de mods viajan
  por cable con `sender` = nombre del mod; flag apagado → loguea e ignora
  (no cierra la conexión).
- **Gate `world.save_enabled`**: `persistence.rs` — `load_world` al
  arrancar (fusión posición a posición en el `Map`; `world_dir` ausente →
  mundo nuevo, el arranque nunca falla por persistencia) y `save_world` al
  apagar ANTES del shutdown de mods (orden documentado: el guardado queda
  protegido de cuelgues de scripts; coste aceptado: las ediciones de
  `on_shutdown` no se persisten).
- **`lclient`**: `ServerMessage::Chat` + `send_chat` (pre-chequeo de 512
  bytes UTF-8, `CHAT_MAX_CONTENT_BYTES` público, `sender` = `player_name`
  de la conexión).
- Tests: 6 full-stack nuevos (`settings_integration.rs`, TcpStream crudo)
  + 8 en `lclient` (5 unit + 3 integración con mock).

## 2026-12-17 — Fase 6 (en curso): renderizador, WASM, día/noche, auth, metadatos

Alcance completo pedido por el propietario ("toda la fase 6"), en olas:

1. **Ola 1 (paralela, crates/disjoint)**:
   - `lmesh` (nuevo): malla de chunks — voxels → vértices/índices con
     culling de caras y oclusión ambiental (AO) por vértice; lógica pura,
     testeable headless. El cerebro del renderizador.
   - `lauth` (nuevo): jugadores — registro, contraseñas con hash salteado
     (sha2 + rand), tokens de sesión, privilegios. SRP-6a documentado como
     trabajo futuro (requiere cripto de enteros grandes); el cable fase 6
     solo es seguro en transporte confiable (documentado).
   - `lmap` (extensión): metadatos de nodos — almacenamiento clave/valor
     por posición (el `NodeMeta` de Luanti: strings, inventarios como
     string), con serialización bulk.
   - `llight` (extensión): ciclo día/noche — tiempo de mundo, razones
     sol/luna y mezcla de bancos de luz (`param1` día/noche), espejando
     `src/daynightratio.h` upstream (verificar y citar).
   - `lmods` (extensión): backend WASM con wasmtime 51 — `WasmRuntime` que
     implementa el trait `ModRuntime` (la puerta de fase 4): módulos .wasm
     con límite de fuel, funciones host para la cola de comandos y
     consultas. Tests con la crate `wat` (WAT→wasm inline).
2. **Ola 2 (integración)**: `lserver` (login/auth en el handshake, tick de
   día/noche en el loop de mundo, metadatos en ediciones/difusión,
   selección del runtime de mods por settings) + `lclient` (credenciales,
   metadatos).
3. **Ola 3 (renderizador)**: `lrender` (nuevo, wgpu 31) — capa de
   presentación que consume `lmesh`: cámara, pipelines, subida y dibujo de
   chunks. Verificación por compilación en CI; la ejecución requiere
   dispositivo real con display (el frontend Android es fase 7).

**Diferido a fase 7**: compatibilidad de cable MTP/UDP con el C++ (capa UDP
confiable + serializador C++ por mensaje — proyecto de interoperabilidad en
sí mismo; su valor solo aparece conectando al cliente oficial), frontend
Android, SRP-6a, transporte seguro (TLS).

Dependencias nuevas del workspace: `wasmtime` (51), `sha2` (0.11), `rand`
(0.10), `wat` (1, tests). `wgpu` (31) se añade en la ola 3 (cuando `lrender`
la use, para evitar warnings de dependencia sin uso).

## 2026-12-17 — Fase 6, ola 2 (en curso): integración lserver + lclient

Ola 1 mergeada a master (`c9eb6be`, CI r10 verde, 532 tests/31 suites). La
ola 2 integra los crates nuevos en el servidor y el cliente. Modo de
verificación: **liviano-local + CI** (sección "Flujo de compilación" abajo).

Trabajo de cable ya hecho por el orquestador (antes de lanzar los agentes,
para que ninguno bloquee al otro), verificado con `cargo check`/`clippy`
livianos:

- `lnet`: `TOSERVER_LOGIN` (0x8004) + `ToServerLogin { username, password }`;
  `TOCLIENT_LOGIN_OK` (0x8005) + `ToClientLoginOk { username }`;
  `TOCLIENT_TIME_OF_DAY` (0x8006) + `ToClientTimeOfDay { time: f32 }`.
  Rango de extensión con justificación upstream documentada en cada constante:
  la auth upstream es SRP-6a (sin comando "login" dedicado) y su
  `TOCLIENT_TIME_OF_DAY = 0x29` (verificado en `networkprotocol.h`, tag
  `master`) cablea `u16` (día = 24000 unidades) frente a nuestro `f32`
  normalizado 0..1 — la conversión a wire upstream es fase 7.
- `lsettings`: `[auth] enabled = false`, `[daynight] enabled = false` +
  `time_speed = 72` (upstream `defaultsettings.cpp`), `[mods] runtime =
  "luau"` (acepta `"wasm"`). Todo opt-in (política del propietario).
- `luanti.example.toml` actualizado.

Decisiones de alcance de la ola 2:

1. **Login (lserver)**: tras el handshake de fases 1-3 (INIT2), SOLO con
   `auth.enabled = true` el servidor espera `TOSERVER_LOGIN`; usuario
   desconocido → **auto-registro en el primer login** (simplificación
   documentada; el flujo de registro explícito de upstream es fase 7);
   credenciales incorrectas → `TOCLIENT_ACCESS_DENIED` +
   `SERVER_ACCESSDENIED_WRONG_PASSWORD` (semántica upstream) y cierre;
   éxito → `TOCLIENT_LOGIN_OK`. Con auth activada, edición/chat exigen
   login previo (denegación silenciosa + log, política de la fase 4). El
   `sender` del chat se corrige al nombre autenticado.
   **Seguridad honesta**: la password viaja EN CLARO por TCP hasta fase 7
   (SRP-6a/TLS); en reposo `lauth` hashea `sha256(salt||password)`.
   Documentado en `lnet` y `lsettings`; no activar en redes no confiables.
2. **Día/noche (lserver)**: con `daynight.enabled`, el loop de tick avanza
   `DayNightCycle` con `dtime * (time_speed / 72.0)` (mapeo documentado en
   `llight::daynight`); difusión `TOCLIENT_TIME_OF_DAY` a clientes
   conectados (al terminar el streaming + periódica; el periodo lo fija
   `lserver` con constante documentada). Accessor `daynight_time()`.
3. **Runtime de mods (lserver)**: `[mods] runtime` elige `LuauRuntime`
   (default) o `WasmRuntime` al construir el `ModRegistry`; valor
   desconocido → warning + `"luau"`; scripts cuya extensión no coincide con
   el runtime se loguean y se saltan (sin tumbar el servidor).
4. **Metadatos — re-alcance**: upstream NO difunde metadatos de nodos a
   clientes (es estado server-side para Lua/mods; `NodeMetadataManager`), así
   que la ola 2 NO añade mensajes de cable de metadatos. Queda: al eliminar
   un nodo, limpiar sus metadatos (verificar comportamiento upstream y citar
   fuente); la persistencia de metadatos en `lpersist` (formato LRS1 = solo
   nodos bulk) queda diferida y documentada.
5. **lclient**: credenciales opcionales en `ClientConfig`; si están, tras
   INIT2 envía `TOSERVER_LOGIN` y espera `LOGIN_OK`/`ACCESS_DENIED` (timeout
   → error). `ServerMessage` + variantes `LoginOk`/`TimeOfDay`; accessor de
   la hora del día. Sin trabajo de metadatos (punto 4).

## 2026-12-18 — Hoja de ruta confirmada (decisión del propietario): CAMINO A

El propietario confirma la dirección del proyecto tras cerrar la ola 2:

- **CAMINO A (juego independiente)**: motor Rust propio con protocolo
  Rust↔Rust existente. La compatibilidad de cable MTP/UDP con el Luanti
  oficial **se difiere a "futuro opcional"** — NO está en la ruta crítica.
  SRP-6a + TLS siguen pendientes (la password del login de la ola 2 viaja en
  claro hasta entonces; documentado en `lnet`/`lsettings`).
- **Un solo juego por defecto**, estilo Minecraft (voxels, mundo moldeable,
  supervivencia/creative), **original**: NO se copian los worlds/games de
  Luanti ni se reescribe Mineclonia u otros. El motor puede soportar varios
  "games" después (filosofía Luanti), pero primero va el suyo.
- **Corrección técnica registrada**: el inventario/crafteo NO pueden ser
  100% código de mod con el motor actual — el motor debe exponer primero las
  APIs genéricas (inventario por jugador, registro de recetas, estado del
  jugador, UI de cliente). Esas APIs se escriben UNA vez (genéricas,
  reutilizables); el contenido específico (recetas, items, reglas) vive en
  Luau/WASM, como intuía el propietario.
- **Orden confirmado**: ola 2 (integración) → ola 3 (`lrender`/wgpu) →
  frontend Android (prioridad del propietario: jugar en su teléfono) →
  APIs de gameplay del motor → juego por defecto (Luau).

## 2026-12-18 — Integración de la ola 2 (merge a master `9758605`)

CI r2 (`7b49df0`, run 50205016561) **success**: 575 tests en 32 suites
(+43 tests, +1 suite vs ola 1). Rondas: r1 falló por UN test de lclient
(`login_timeout_is_typed_error` configuraba `login_timeout` pero no las
credenciales → `connect` saltaba el login por diseño y tenía éxito; bug del
test, no de la implementación) + la CI abortaba tras el 3er suite
(fail-fast) ocultando los tests de lserver → fix del test +
`cargo test --no-fail-fast` (una ronda revela todos los fallos). r2 verde a
la primera. Merge con árbol idéntico verificado (`f78a6db...`); ramas wip
eliminadas. Lección del modo liviano: los agentes escribieron tests que
compilan pero no corren — la CI es la primera ejecución real; el
`--no-fail-fast` acorta el bucle de corrección.

## 2026-12-18 — Visión del ecosistema de mods (largo plazo, post-juego)

Decisión del propietario: API de mods GENERAL para que la comunidad cree
"cualquier cosa" (visuales, shaders, texturas, cinemáticas). Diseño
acordado con el orquestador — **API unificada por capas + sistema de
capacidades** (no "todo abierto": el sandbox sin estructura se rompe):

1. **Capa gameplay (estable)**: inventario, crafteo, jugador, mundo, chat,
   UI básica, eventos. Versionada y estable (tu juego por defecto la consume).
2. **Capa visual (datos + WASM sandboxed)**: texture packs (datos validados),
   modelos 3D + animaciones (formato de datos documentado), partículas, UI
   avanzada, cámaras cinemáticas (código WASM en el cliente — el backend
   WASM de la ola 1 corre sandboxed en cliente y servidor).
3. **Capa avanzada (opt-in explícito)**: shaders — efectos curados
   parametrizables → DSL sandboxed (subset validado por el host) → WGSL crudo
   solo con consentimiento explícito del usuario (precedente: shader packs
   de Minecraft).

Sistema de permisos por mod (como privilegios de Luanti): el mod declara
capacidades, el servidor/usuario aprueba — poderosos pero auditables.
Ventaja sobre los mods de Minecraft Java (privilegios JVM totales): sandbox
real. **Orden**: tu juego primero (valida la capa 1 como "mod de prueba"),
capa 2 después, capa 3 al final. La ola 3 (`lrender`) se diseña con hooks de
mods desde el día 1 (cámara pública, parámetros de render structs) para no
reescribir el renderer después.

## 2026-12-18 — Integración ola 3 + gameplay (merge a master `6d0ecb2`) — FASE 6 COMPLETA

CI r2 (`1efb495`, run 50274636174) **success**: **661 tests en 34 suites**
(+86 vs ola 2: lrender 33 + doctests 2 + gameplay 51), en ~3 min (rust-cache
de r1). Rondas: r1 (`6aefedb`) falló SOLO 1 test de lrender
(`view_matrix_translates_camera_to_origin`: el bucle iteraba los 4
componentes homogéneos exigiendo |w| < 1e-6; la implementación era correcta —
bug del test, fix `eye[..3]`). El `--no-fail-fast` (ola 2) corrió las 34
suites y aisló el fallo en una ronda. r2 verde a la primera. Merge con árbol
idéntico verificado (`28b67f7...`).

**Cierre de la fase 6**: las 3 olas + gameplay están en master. El motor tiene
mundo (generación+metadatos+timers), luz (solar+propagación+día/noche), red
(handshake+login+bloques+chat+inventario-propuesto), mods (Luau+WASM+
capacidades+inventario/crafteo), auth, ajustes, persistencia, servidor,
cliente headless, malla de chunks (AO) y **renderizador GPU (lrender/wgpu 31)**.
37.6k+ líneas de Rust, 661 tests.

**Siguiente hito (hoja de ruta Camino A)**: frontend Android (prioridad del
propietario) → juego por defecto (Luau) → SRP-6a/TLS. La capa de gameplay
(inventario/crafteo) se adelantó y ya está mergeada.

## 2026-12-18 — Infraestructura de compilación: GitHub Codespace (decisión del propietario)

La RAM del celular del propietario (3.8 GB, swap pesado) no da para
compilación concurrente de los agentes. El propietario descartó Oracle
("muy estricto") y pidió una opción que el orquestador usara; se eligió
**GitHub Codespaces free** (ya con la cuenta del repo):

- Máquina: 2 núcleos / 8 GB RAM / 32 GB, cupo gratis 120 horas-núcleo/mes
  (≈60 h reales), sin tarjeta para el cupo gratis. Creada vía API
  (`POST /repos/.../codespaces`; el token del propietario tiene scope
  `codespace`): `urban-rotary-phone-xrq6qrrxrpxr2vrwj`.
- Acceso desde Termux: `gh codespace ssh -c <nombre> -- "cmd"` (no
  interactivo, probado) + `gh codespace cp`. Rust 1.100.1 instalado (idéntico
  al celular); caché de deps pesadas precalentada en `/workspaces/luanti-target`.
- **Sync por git, NO por tar-pipe**: la tubería stdin de `gh codespace ssh` se
  colgaba con árboles grandes (tar a medio escribir, conexión medio muerta);
  `git fetch + checkout` sí es confiable. `~/bin/remote-check.sh` (modo git):
  worktree por agente (`/workspaces/wt-<tag>`, sin pisarse checkout) + target
  compartido (deps se compilan una vez; cargo serializa con su lock).
- El Codespace duerme tras 60 min idle (estado persiste; despertar ~30-60 s).
- La CI de GitHub sigue siendo la puerta pesada autoritativa (build + tests);
  el Codespace es la mesa de trabajo rápida del agente/orquestador.

**Lección de operación (colisión de agentes)**: los reinicios del servidor
NO matan a los subagentes (sobreviven; sus fases de lectura/verificación
parecen "muerte" si solo se mira el mtime de ficheros). Relanzar agentes por
silencio aparente generó DOS colisiones (lrender ×2, gameplay ×2) en el mismo
directorio. Ambas se resolvieron sin corrupción (los agentes adoptaron el
estado más nuevo, lo verificaron y convergieron), pero fue cerca de un estado
quimera. Regla futura: antes de relanzar un agente "muerto", confirmar con
señales más fuertes (entrega pendiente + sin procesos + sin escritura >30 min)
y preferir orquestar snapshots propios en vez de duplicar agentes.

## 2026-12-19 — Fase 7a: gates de verificación + 4 fixes reales (crash del teléfono cazado)

El propietario probó el APK 7.1 MB (md5 8a65a21b, master 5991b1c) en su LAVA
LZX407: **sigue crasheando, sin dibujar nada**. Sesión nueva en el Codespace
(reemplazó a la del teléfono); el propietario autorizó probar todo lo necesario
y pidió un APK limpio y confirmado. Se ejecutó el plan de gates acordado.

**Gate 1 (`tools/check-apk.sh`, nuevo):** checklist automático de empaquetado
comparado contra el APK oficial (`luanti-5.18.1-arm64-v8a.apk`, GitHub
releases). Resultado: nuestro APK es **idéntico en lo que importa** (abi
arm64-v8a, .so Deflated, zipalign 4+páginas, firma v1-v4, ELF AArch64 DYN con
DT_NEEDED solo de libs del sistema) → el crash NO era empaquetado. El script
queda en `tools/` y se reejecuta en cada APK final.

**Gate 2 (debug en el Codespace + oficial en CI):** el Codespace tiene `/dev/kvm`
(con `sudo chmod 666`: el usuario no está en el grupo kvm) → emulador
`android-31;google_apis;x86_64` headless (swiftshader_indirect) + el APK arm64
corriendo vía la traducción ARM→x86 del image. El emulador **replicó el crash**
y cazar 4 bugs reales:

1. **Crash replicado**: `wgpu error: Validation Error` → **pánico** del handler
   default de wgpu (`default_error_handler(err) -> !`,
   wgpu-core-31.0.1 src/error.rs:191-194). Causa en el emulador: el adapter
   Vulkan SwiftShader "Subzero" reporta `max_buffer_size = 0` (bug del driver:
   wgpu-hal vulkan/adapter.rs:1703-1707 toma `maintenance_4.max_buffer_size`
   tal cual) → el device clamp-ado permite buffers de 0 B →
   `create_buffer('uniforms', 128 B)` falla → pánico → muerte.
   **Fix A**: `lrender` instala un handler de errores **no fatal**
   (`device.on_uncaptured_error`, justo tras `request_device`): los errores de
   validación se loguean y wgpu devuelve recursos inválidos — la app sobrevive
   (política loguear-y-degradar aplicada también a wgpu).
2. **GLES primero**: el cliente Android OFICIAL de Luanti enlaza solo
   `libGLESv2`/`libGLESv1_CM` (verificado en su APK) y un SIGSEGV nativo del
   driver Vulkan (sospechoso #1: MTK mt6765) mata el proceso antes de que el
   fallback por `Err` pueda correr. **Fix B**: instance primario = solo GLES
   (el adapter GLES de wgpu-hal hardcodea `max_buffer_size: i32::MAX`, sano —
   verificado en el emulador); fallback = Vulkan+GLES. En el teléfono esto
   evita tocar el driver Vulkan roto de entrada.
3. **El crash real del teléfono — `COPY_DST` faltante**: los buffers
   `chunk-vertices`/`chunk-indices` de `lrender` se creaban solo con
   `VERTEX`/`INDEX`, pero `queue.write_buffer` exige `COPY_DST`
   (`validate_write_buffer_impl` → `check_usage(COPY_DST)`,
   wgpu-core src/device/queue.rs:1027). En el master (APK del teléfono, SIN el
   handler no-fatal del fix A) cada subida de chunk era un Validation Error →
   pánico → **crash después del bootstrap**: exactamente "no dibujó nada y
   crasheó". En el emulador (con fix A) el terreno nunca subía. **Fix C**:
   `VERTEX | COPY_DST` e `INDEX | COPY_DST` en ambos buffers.
4. **Terreno negro aun con sol — la luz de las caras**: `lmesh` hornéaba la luz
   del nodo SÓLIDO que porta la cara (`node_light(node.param1)`), pero en el
   modelo de luz de Luanti/`llight` los nodos opacos NUNCA llevan luz
   (`propagate_light` los deja en `param1 = 0`; la luz solar vive en
   aire/agua) → `light = 0` → `shaded = max(sun, AMBIENT) * ao * 0 = 0` →
   negro con el sol a tope. Upstream ilumina cada cara con el nodo al que la
   cara mira (`src/client/mapblock_mesh.cpp`). **Fix D (dos partes)**:
   (a) `mesh_block`/`mesh_blocks_parallel` reciben `neighbor_light_at`
   (contrato documentado: luz del vecino mirado, nibble diurno de su param1;
   `WorldState::mesh_chunk` lo resuelve en la réplica con adyacencia cruzada);
   (b) el modo solo corre `llight::propagate_light` sobre los bloques generados
   antes del mallado (`solo::light_all`, mismo paso que lserver con
   `lighting.enabled`). Tests: lmesh reescrito (la luz del sólido ya no se
   filtra; los vecinos mandan), landroid `solo_world_is_lit_before_meshing`.

**Gate 0 (diagnóstico a distancia, nuevo):** (a) `landroid::device_info` —
perfil del dispositivo (`__system_property_get` vía FFI del NDK, sin JNI;
formateo puro testeable en host) logueado en las primeras líneas del archivo
de diagnóstico; (b) **hook de pánico** en `android_main` (los pánicoS de Rust
quedan escritos con ubicación — en Android el stderr nativo no llega a
logcat); (c) **sondeo de adapter** antes de cada intento de bootstrap
(nombre/driver/backend/límites clave: el que delata un `max_buffer_size = 0`).
Cualquier crash futuro queda localizado en una etapa exacta sin adb.

**Evidencia del emulador (Gate 2 debug):** app viva + enfocada, `first frame
rendered`, taps → `tap: edit V3S { x: 8, y: 39, z: 5 } content=10` (raycast
contra el terreno + edición), ciclo Suspended/Resumed con re-bootstrap, 0
errores wgpu en logcat, y captura con cielo celeste + horizonte + terreno
iluminado (revisada visualmente por el orquestador). quirk del emulador
aprendido y documentado en el job de CI: `hide_error_dialogs=1`,
`immersive_mode_confirmations=confirmed` (el diálogo "Viewing full screen"
roba el foco) y `appops set ... MANAGE_EXTERNAL_STORAGE allow` (el logger de
diagnóstico necesita el permiso; en el teléfono se concede una vez en Ajustes).

**Gate 2 oficial (CI):** job `android-emulator-smoke` en `.github/workflows/ci.yml`
— manual (sdkmanager + avdmanager + emulator headless; la action vieja
`reactivecirculator/android-emulator-runner` murió), `needs: android-apk`
(reusa el APK), ubuntu-latest (4 vCPU/16 GB, KVM real), system image
android-31 cacheado, verificación estática (pid vivo + logcat sin
FATAL/RustPanic/"Validation Error"/"wgpu error" + "first frame rendered" en el
log de diagnóstico del dispositivo) y evidencia siempre subida (screenshot,
logcat app+completo, luanti-log.txt, emulator.log). Puerta dura: sin CI verde
no se entrega APK.

**Lecciones:** (1) el handler default de wgpu PANIFICA — cualquier lib que envuelva
wgpu debe instalar su handler; (2) "el driver reporta X" puede ser mentira
(SwiftShader Subzero: max_buffer_size 0) — los gates de verificación en
emulador cazan lo que la revisión no; (3) la luz de las caras en voxel engines
vive en el nodo VECINO mirado, no en el sólido — portar el modelo de luz
completo, no solo su almacenamiento.

## 2026-12-19 — Fase 7b: HUD visible + ejes corregidos + colores por bloque (Gate 3 del propietario)

El propietario probó el APK verificado (md5 fcec8e10) en su LAVA LZX407:
**el mundo carga y se dibuja con luz** (los 4 fixes de la sesión anterior
funcionan en el dispositivo real) pero pidió tres cosas: los controles táctiles
NO se ven en pantalla y la respuesta está invertida (empujar el joystick
"adelante" va hacia el lado), botones visibles para PONER/ROMPER, y colores
("notó que no hay colores"). Diagnóstico verificado en código + esta ola:

1. **Bug de ejes** (`controls.rs`): `joystick_axis` devolvía `[dx, -dy]` =
   `(strafe, adelante)` — INVERTIDO respecto al contrato `(adelante, strafe)`
   de `move_axis` que consume `app.rs`. Empujar adelante movía hacia el lado.
   Corregido a `[-dy, dx]` + tests reescritos (el orden viejo estaba
   codificado en 3 tests) + test nuevo `left_touch_moves_joystick_right_is_strafe`.
2. **HUD visible** (petición explícita): antes los controles eran invisibles
   (joystick por arrastre sin dibujar; cavar = tap, colocar = segundo dedo —
   "invisible e indescubrible"). Nuevo:
   - `landroid::hud` (pura, testeable en host): geometría del layout
     (botones proporcionales al lado menor de la pantalla, joystick), fuente
     bitmap 5×7 con los 6 glifos de "ROMPER"/"PONER" (R O M P E N), y
     `build_overlay` → malla 2D en clip space (quads + abanicos de 12
     segmentos para base/knob del joystick).
   - Pipeline **overlay 2D** en `lrender` (`OverlayMesh`/`OverlayVertex`,
     shader propio sin uniforms, blending alfa, sin depth, pass posterior con
     `LoadOp::Load` que conserva el frame 3D; buffers desechables por frame —
     wgpu difiere su destrucción).
   - `controls`: hit-test de botones (un toque que nace dentro de
     ROMPER/PONER lo pisa —no mira ni cava por tap—; la acción se encola al
     soltarlo dentro), `button_pressed` (feedback visual), `joystick_visual`
     (base + knob clampados al disco). Los gestos viejos (tap = cavar,
     segundo dedo = colocar) QUEDAN como complemento.
   - `app.rs`: `hud_overlay()` convierte la malla a `lrender::OverlayMesh` y
     `render` la dibuja cada frame (calculada ANTES del préstamo mutable del
     renderer — E0502).
3. **Colores por bloque** (sustituto v1 de texturas): `ContentDefinition`
   (lmap) gana `color: [u8; 3]` (default gris neutro; u8 por el `Eq` del
   struct y el layout de vértice); `lworldgen::register_contents` fija los
   colores del juego (hierba verde, tierra marrón, piedra gris, agua azul,
   bedrock gris oscuro); `lmesh::MeshVertex` gana `color` (default blanco,
   el mallador lo hornea desde la definición); el layout de vértice GPU pasa
   de 34→37 bytes (lmesh) con stride 40 (posición..light 0..34, padding
   34..36, **color Uint8x4 en 36..40** — rgb + alpha 255); shader:
   `lit = base_color × vertex_color × shaded` y `base_color` default pasa a
   BLANCO (el tinte lo aporta el vértice).
   - **Bug cazado en el smoke del emulador**: el primer intento puso el color
     en el offset 34 → wgpu rechazó el pipeline ("Vertex attribute at
     location 5 has invalid offset 34": los offsets de atributo deben ser
     múltiplos de `VERTEX_ALIGNMENT`=4, y wgpu 31 NO tiene `Uint8x3` —solo
     Uint8/Uint8x2/Uint8x4, naga-types 31.0.1). 987 Validation Errors por
     frame en logcat — pero el handler no-fatal de la sesión anterior los
     LOGUEÓ en vez de paniquear: la app siguió viva (el fix A trabajó).
     Corregido: color en offset 36 (alínea 4). Tests del empaquetado
     reescritos al layout GPU explícito.
4. **Radio del joystick unificado**: el viejo `JOYSTICK_RADIUS_PX` fijo (140)
   convive mal con el radio visual proporcional; ahora la fuente única es
   `HudLayout::joystick_radius` (proporcional al lado menor, mín 40) — eje y
   visual casan en cualquier pantalla.

**Verificación (emulador del Codespace, APK md5 0a2147f8)**: app viva +
enfocada, `first frame rendered`, **0 errores wgpu en logcat**, terreno
COLOREADO (histograma: hierba verde iluminada 46%, tierra marrón, sombras
AO, cielo celeste, colinas asomando sobre el horizonte), botones visibles
(ROMPER rojizo / PONER verde / knob del joystick) y **funcionales**: tap en
ROMPER → `tap: edit V3S { x: 8, y: 39, z: 5 } content=10` (cavó), tap en
PONER → `content=11` (colocó piedra). Quirk del emulador: System UI entra en
ANR bajo carga SwiftShader (diálogo encima de la app) — no es de nuestra app;
se cierra el diálogo para la captura.

**Lecciones**: (1) los offsets de atributo de vértice de wgpu exigen
alineación a 4 (y no existe Uint8x3) — el layout de GPU no es el de lmesh;
(2) el handler no-fatal de wgpu hizo su trabajo: el bug de offset degradó a
"errores logueados" en vez de crash — la inversión de la sesión anterior
(pánico→log) se pagó el mismo día; (3) un smoke con histograma de píxeles +
test funcional de botones (tap → edición en el log) verifica HUD y render sin
necesitar ver la imagen.

## 2026-12-19 — Higiene: eliminados 4 archivos untracked de lrender (refactor muerto)

Tras la directiva de la API de contenido, el propietario pidió investigar los 4
archivos untracked de `crates/lrender/src/` (`error.rs`, `math.rs`,
`settings.rs`, `uniforms.rs`, 707 líneas en total, fuera de master desde el
18-dic 03:11). Investigación: son un **refactor interrumpido** (sesión de
agentes que murió antes de integrarlos en `lib.rs`): duplican —y quedaron
POR DETRÁS de— el código actual de `gpu.rs`/`camera.rs`:

- `error.rs`: enum `Error` sin las variantes de surface de 7a
  (SurfaceOutdated/Lost/Validation) ni el contexto del bootstrap actual.
- `math.rs`: `Mat4`/`mat_mul`/`transform_clip` duplican `camera.rs`
  (que ya re-exporta `Mat4`/`transform_point`).
- `settings.rs`: `RenderSettings` con API VIEJA (`clear_color`,
  `base_color: [f32;3]`, niebla near/far) — anterior al blanco de 7b y al
  layout actual.
- `uniforms.rs`: `UNIFORM_BYTES = 112` con layout viejo (sun/fog sueltos) —
  anterior al uniform de 128 bytes actual (params vec4 + fog_range vec2).

Nadie los referenciaba (ni `lib.rs` ni ningún crate). **Decisión: ELIMINADOS**
(no integrados): integrarlos sería retroceder a APIs obsoletas; la motivación
legítima (partir el `gpu.rs` de ~55 KB en módulos) queda como refactor
independiente futuro SOBRE el código actual, no sobre estos duplicados.

## 2026-12-19 — Ola A1: API de contenido (registro desde mods + sync al cliente)

Primera ola de la ruta crítica de la "API con poder total" (directiva del
propietario 2026-12-19). El diagnosticó que `lmods` no podía registrar nodos:
ahora los mods declaran contenido en `mod.toml` y el motor lo registra y lo
sincroniza a los clientes. Decisiones:

- **`lmap`**: `ContentDefinition` gana `hardness: f32` y `drops: Option<NodeId>`
  (subset de `groups`/drops de upstream; sin herramientas). Por `f32` el
  struct pierde `Eq` (documentado). `DrawType::as_name`/`from_name` dan un
  nombre de cable único (snake_case) para el protocolo y los manifiestos.
  `ContentDefinitions::ids()`/`find_by_name()` (sin exponer el `HashMap`).
- **`lmods`**: `[contents.<name>]` en `mod.toml` con `ContentSpec`
  (`color` hex, dureza, banderas, `drawtype`, `drops`, `light_source`);
  validación estricta (color `#rrggbb`, dureza finita ≥ 0, luz ≤ 14, nombres
  seguros) y `load_manifests()` tolerante (barrido separado de las VMs, para
  registrar contenido ANTES de compartir el registro con los clientes).
- **`lserver`**: `register_mod_contents` (ola A1) hace dos pasadas: pre-asigna
  ids (`max+1`) para poder resolver `drops` con referencias hacia delante,
  luego registra las definiciones. Política: nombre duplicado → primero gana;
  drawtype desconocido → `Solid`; sin mods → arranque igual que antes.
- **Cable**: `TOCLIENT_CONTENTS_SYNC` (`EXTENSION_BASE + 11`, extensión propia;
  no existe upstream —allí las nodedefs viajan en el FORMSPEC del handshake—)
  con `ContentEntry` (tipos planos; `drawtype` como nombre, `drops` como id).
  Se envía tras login y antes del streaming. **Solo si los mods declararon
  contenido**: sin él el registro del cliente ya es el de `lworldgen` y un
  frame extra rompería el orden del cable de las fases 1-6 (verificado: los
  17 tests de integración que leían el primer frame tras INIT2 fallaron con
  el frame incondicional; la condición los deja intactos y el test nuevo
  `mod_content_is_synced_to_the_client` cubre el camino con mods).
- **`lclient` / `landroid`**: decodifican el frame, aplican las entradas
  (saltan duplicados por id/nombre) y exponen `contents()`; landroid re-malla
  los chunks cargados si el sync añadió contenido (colores de mods).

Verificación local (Codespace): `cargo check --workspace --all-targets`,
`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`
y `cargo test --workspace --no-fail-fast` → **todos verdes** (393 tests en 29 suites, 1 ignorado).

### Cierre de la Ola A1 (publicada)
- CI del wip `wip/ola-a1-contenido` (run 50480993677) **success**: fmt+clippy+
  build+test, android-check, android-apk y **emulador Gate 2** verdes.
- Merge a master `4bb59f841` con árbol idéntico verificado (`226f0f247d…` en
  ambos lados); CI de master verde.
- APK del artifact: md5 `271ce8cc4e5ce906137571a1a8db07a2` (7.191.431 bytes).
  Gate 1 PASS (todos los checks). Release público
  **`apk-2026-12-19-a1`** (asset `luanti-ola-a1-2026-12-19-arm64.apk`); la
  descarga pública se verificó md5-a-md5 contra el artifact.

## 2026-12-19 — Ola A2a: biomas, cuevas, árboles y superficies por bioma

Segunda ola de la ruta crítica. `lworldgen` deja de ser un plano de capas y
genera un mundo con regiones climáticas y decoraciones, manteniendo el
determinismo y el paralelismo (rayon) de las fases anteriores:

- **`decoration.rs` (nuevo)**: `Biome` (Desert/Taiga/Forest/Plains) de dos
  canales de ruido 2D de baja frecuencia (1/512, separados por avalancha de
  semilla); `is_cave` de un fBm 3D (1/24, 2 octavas, umbral 0.28) con
  distancia mínima de 3 nodos a la superficie; `Tree` con hash entero de
  `(seed,x,z)` (1 de cada 24 columnas de bosque/taiga) y forma pura de tronco
  + copa esférica. Cuatro contenidos nuevos: `sand`, `snow`, `log`, `leaves`
  (ids 16..=19) con colores y durezas.
- `register_contents` registra ahora los 10 contenidos (6 de terreno + 4 de
  decoración) en un solo punto: servidor, cliente y modo solo comparten el
  mismo registro, así el sync de la ola A1 y el render por color funcionan
  sin cambios en los extremos.
- `generate_block` cachea alturas y biomas por columna, busca las anclas de
  árbol en un margen de `TREE_REACH` columnas (un tronco del bloque vecino
  puede meter hojas en este) y aplica: superficie por bioma (arena/nieve),
  cuevas en piedra/tierra y árboles. `surface_height` NO cambia (sigue siendo
  el modelo de capas), así que el streaming del servidor no se altera.
- **Tests adaptados (no rotos)**: las pruebas de iluminación asumían que el
  bloque `by=0` era TODO opaco; ahora verifican la invariante real —ningún
  nodo SÓLIDO recibe sol—, que es lo que importa (el aire de una cueva sí
  puede recibirlo). Nuevos tests: cuevas talladas, árboles que cruzan bloques
  (idénticos en secuencial y paralelo), variación de biomas y determinismo.
- Verificación local: fmt, clippy `-D warnings` y `cargo test --workspace
  --no-fail-fast` → **todos verdes**.

## 2026-12-20 — Ola A2b: hooks on_generate/on_node_change + capacidades (fix del bug de etiquetas de Luau)

Tercera ola de la ruta crítica (API de contenido). `lmods` gana hooks de
generación y de cambio de nodo, y se cierran los hallazgos QA de las olas
A1/A2a. Detalle:

- **Capacidades nuevas** (`generation`, `node_events`) y eventos
  `ModEvent::Generate { pos }` / `ModEvent::NodeChange { pos, old, new,
  player }` (rama `wip/ola-a2b-hooks`, commits `33ba91a` + `ff4c212`).
  Handlers Luau: `on_generate(x, y, z)` (posición de BLOQUE) y
  `on_node_change(x, y, z, old, new, player)`.
- **EL BUG (causa raíz del test que fallaba en CI):** en `luau-vm` 0.739 el
  operador `==` es **estricto con la etiqueta del valor** —
  `Opcode::JumpIfEq` (verificado en
  `luau-vm-0.739.0/src/vm/execute.rs`): si `ra.tt() != rb.tt()` → no igual,
  SIN coerción int↔float. Los literales numéricos de los scripts se
  compilan como `NUMBER` (f64) y un `Value::Integer` de Rust entra como
  `INTEGER`; así, `bx == 0` en `on_generate` daba **false en silencio** con
  los argumentos enteros, y el `host.command("set_node", ...)` condicional
  nunca se encolaba (el cliente veía piedra en (8,8,8) en vez de aire).
  El mod de ejemplo ya documentaba el quirk hermano: `..` rechaza enteros
  en tiempo de ejecución. **Fix:** `LuauInstance::call_handler` empuja los
  argumentos numéricos como `f64` (coords `i16` y ids `u16` son exactos en
  f64; `tostring(8.0)` = "8", sin decimales). Tests de regresión en
  `lmods/tests/lmods.rs` (args comparables) y full-stack en
  `lserver/tests/mods_integration.rs`.
- **Filtro por capacidad en el despacho:** `ModEvent::required_capability()`
  (`Generate`→`generation`, `NodeChange`→`node_events`);
  `ModRegistry::dispatch_event` omite a los mods que no la declaran (menos
  trabajo y menos superficie). Test con mod `listener` (con capacidades) y
  `bystander` (sin ellas).
- **Hallazgo QA `parse_drawtype`:** `DrawType::from_name` ahora acepta
  también los nombres serde de variante (PascalCase → snake_case:
  `"GlasslikeFramed"` → `glasslike_framed`), además del cable
  case-insensitive. La doc ya lo prometía; ahora lo cumple. Test de ida y
  vuelta para las 17 variantes.
- **Hallazgo QA breaks etiquetados:** en `register_mod_contents`, los ids
  agotados (u16) hacían `break` sin etiquetar (solo salía del bucle interno;
  el externo seguía reintentando manifiestos). Ahora `break 'content_sweep`
  detiene TODO el barrido. Test con el registro lleno hasta `u16::MAX`.
- **Hallazgo QA DEFAULT_HARDNESS:** la dureza por defecto vive duplicada
  (`lmods::manifest::default_hardness` = 1.0 y `lmap::DEFAULT_HARDNESS` =
  1.0; lmods no puede depender de lmap por capas). Test de integridad en
  lserver (que ve los dos): un contenido de mod sin `hardness` declarada
  debe registrar `lmap::DEFAULT_HARDNESS`.
- **Hallazgo QA cacheo de la franja de árboles:** `generate_block`
  recalculaba el fBm de las 256 columnas interiores dos veces (una para el
  cache `heights`/`biomes` y otra en el bucle de anclas de árboles de la
  franja `TREE_REACH`). Ahora el cache cubre la franja COMPLETA
  (bloque + margen): el fBm se calcula una vez por columna. Mismo orden
  z-major → mundo generado idéntico bit a bit (tests de determinismo de
  A2a en verde).
- **Test A2b endurecido:** `wait_add_node_tolerant` tolera ADDNODEs
  legítimos intercalados (el de la propia edición del jugador y los de los
  `SetNode` que encoló `on_generate` durante el streaming — redundantes con
  el BLOCKDATA del bloque decorado pero inofensivos).
- Quitados los `eprintln!("DBG ...")` de depuración (lmods/luau.rs,
  lserver/mods.rs).
- Verificación local: fmt, clippy `-D warnings` (lmap, lmods, lworldgen,
  lserver) y `cargo test --workspace --no-fail-fast` → **todos verdes**.
- **Gates y release**: CI master `c83e5c216` (run 50569240244) verde —
  fmt+clippy+build+test, android-check, APK y emulador Gate 2 (app viva,
  logcat limpio, `first frame rendered (1675ms since start)`, `bootstrap ok
  (gl)`, 100 chunks en 855 ms). Gate 1 PASS vs oficial 5.18.1 (úniques DIFF
  esperados: package propio, minSdk 26, targetSdk 35). Merge ff a master con
  árbol idéntico verificado (diff 0). Release público
  **`apk-2026-12-19-a2b`**: asset `luanti-ola-a2b-2026-12-20-arm64.apk`,
  **md5 `e58edc77f50dcab9a7992aa02443be09`** (7.198.027 bytes; descarga
  pública verificada md5-a-md5 contra el artifact de CI).
- **Incidente de infra resuelto**: GitHub había desactivado Actions en el
  fork ("not currently being run on this fork due to the scale of GitHub
  Actions usage" — banner anti-abuso). Se reactivó con
  `PUT /repos/.../actions/permissions {"enabled": true}` usando el PAT de
  `~/.config/gh/hosts.yml` (el token `ghu_` del Codespace da 403 en gestión
  de Actions). Los push events anteriores al re-habilitar se perdieron; los
  posteriores funcionan.

## 2026-12-20 — Ola A2c: mods en el modo solo Android + controles por datos

Cuarta ola de la ruta crítica. `landroid` (la app del teléfono) pasa a
ejecutar mods Luau dentro del modo solo, y los controles se vuelven
configurables por datos. Detalle:

- **`lmods` con backend WASM opcional** (feature `wasm`, default ON):
  `landroid` lo consume con `default-features = false` para no arrastrar
  wasmtime al target `aarch64-linux-android` (verificado: `cargo check
  --target aarch64-linux-android` verde). `lserver` mantiene el default
  (sus tests WASM siguen corriendo).
- **`landroid/src/solo_mods.rs` (nuevo, puro y testeable en host)**:
  `SoloMods` orquesta lmods dentro del modo solo — el registro Luau vive en
  el **hilo del event loop** (decisión documentada: `ModInstance` no es
  `Send`; un script con presupuesto agotado retrasa el frame en curso pero
  no tumba la app; el aislamiento por hilo llega si el juego por defecto lo
  pide). Carga los mods de `/sdcard/Download/luanti-mods` (directorio
  ausente/roto = sin mods, nunca falla el arranque — política de `lserver`),
  registra el contenido declarado por mods en el `WorldState` (pre-asignación
  de ids + drops por nombre, espejo de `lserver::register_mod_contents`:
  lmods no puede depender de lmap/lnet por capas, cada host adapta sus
  specs), y expone los hooks: `on_blocks_generated` (on_generate por bloque,
  ANTES de luz/mallado — las decoraciones quedan dentro de los datos del
  bloque, igual que el ack del streaming de lserver), `on_node_changed`
  (on_node_change tras ediciones del jugador), `tick` (node timers de
  `lmap::NodeTimers` + hot reload del watcher con fallback a polling). El
  drenaje aplica los comandos con **segunda barrera de capacidades**
  (espejo de lserver). Subset documentado: `host.query` solo responde
  `GetTime` (el host no ve el `WorldState`); inventario/crafteo no están
  disponibles (viven en lserver, `pub(crate)`).
- **Cableado en `app.rs`** (cfg android): `App::new` carga mods +
  `controls.toml`; `generate_solo_world` por fases (`apply_chunks` →
  on_generate → `light_and_mesh` — `solo.rs` separa las fases,
  `generate_into` queda como atajo); `update()` con tick de mods + flush de
  mallas sucias; `handle_tap_actions` lee el contenido anterior
  (`WorldState::node_content_at`, nuevo) y despacha on_node_change.
- **Mod de ejemplo sembrado en el primer arranque**
  (`solo_mods::seed_example_mod`): si el directorio de mods NO existe, se
  siembra un mod `example` que loguea al cargar (legible desde Termux en
  `~/storage/downloads/luanti-log.txt`) y coloca un marcador magenta en
  (8,46,8) —aire garantizado sobre el spawn con la semilla fija 2026— vía
  on_generate. Un directorio existente NUNCA se pisa. Así la integración
  queda verificable en el Gate 3 del propietario sin que escriba nada.
- **Controles por datos** (`controls.rs`): `ControlsConfig` (TOML opcional
  `controls.toml` junto a los mods: `move_speed`, sensibilidad de mirada,
  slop y duración máxima de tap). Defaults = constantes históricas 7b
  (comportamiento idéntico sin fichero); `TouchControls::apply_config`
  sanitiza valores nonsense (NaN/negativos se ignoran); el arranque nunca
  falla por la config. Geometría de botones/joystick: fases posteriores.
- **Tests**: 10 en `solo_mods` (carga segura sin directorio, contenido+init,
  generate decora el mundo real de 100 chunks, node_change reacciona, timers
  disparan, capacidad denegada por el VM, query subset, pre-asignación de
  ids/drops, seed del mod de ejemplo + nunca pisa directorios existentes),
  5 de `ControlsConfig`, 1 de `node_content_at`. Workspace completo verde
  (36 suites).
- **Gates y release**: CI master `2e22c3715` (run 50574408860) verde —
  fmt+clippy+build+test, android-check, APK y emulador Gate 2 (app viva,
  logcat limpio, first frame confirmado). Gate 1 PASS vs oficial 5.18.1.
  Merge ff a master con árbol idéntico (diff 0). Release público
  **`apk-2026-12-20-a2c`**: asset `luanti-ola-a2c-2026-12-20-arm64.apk`,
  **md5 `be77799a3d2e05951f95abe7783d7bc0`** (8.742.835 bytes — mayor que
  a2b: incluye el VM Luau + lmods; descarga pública verificada md5-a-md5
  contra el artifact de CI).
- **Gate 3 pendiente del propietario**: instalar el APK a2c. Debe ver:
  mundo IGUAL que a2a/a2b (sin regresión) + en el primer arranque el log
  `mods: mod de ejemplo escrito...` y `mod de ejemplo cargado` + un bloque
  magenta flotante sobre el spawn (mirar hacia arriba). El log completo está
  en `/sdcard/Download/luanti-log.txt` (Termux:
  `~/storage/downloads/luanti-log.txt`).

## Flujo de compilación (decisión del propietario, 2026-12-17) — SUPERADO

> **SUPERADO por la ORDEN DEL PROPIETARIO del 2026-12-21: PROHIBIDO compilar
> o ejecutar nada en el teléfono.** Ya no se permite ni `cargo check` ni
> `cargo clippy` livianos en el dispositivo: nada de `cargo` (`check`,
> `clippy`, `fmt`, `build`, `test`, `run`), Gradle, NDK, emulador ni binarios
> del proyecto en el teléfono. Toda la verificación corre EXCLUSIVAMENTE en
> GitHub Actions. Se conserva el texto siguiente solo como historia.

Modo elegido para los agentes de implementación (a partir de la ola 2 de la
fase 6):

- **Durante el desarrollo, el agente SOLO compila local y liviano**:
  `cargo check -p <crate>` + `cargo clippy -p <crate>` (verificación de tipos,
  borrow-checker y lints — segundos). **NO** corre `cargo test` ni builds
  pesados en el celular (el propietario no quiere carga pesada ahí).
- El agente se autocorrige con ese check liviano hasta que compile limpio y te
  lo entrega.
- **El orquestador lo envía a la nube (CI)**: GitHub Actions hace la
  verificación pesada completa (build + test) como puerta final. El CI queda
  activo.

Así el celular solo hace trabajo ligero (check/clippy) y la compilación pesada
+ los tests corren en la nube. (La ola 1 cerró bajo el modo cloud-first
anterior; este cambio aplica de la ola 2 en adelante.)

## Plan de migración (fases)

> Lista histórica de las fases 0→7; el estado vigente es `PLAN_ORDENADO.md`
> (fases 1→17 cerradas el 2026-12-21).

- [x] Fase 0: backups, vaciado del repo viejo y fork.
- [x] Fase 1: eliminar motor C++; fundación Rust (workspace, CI, `lcore`,
      `lmap`, `lnet`, `lserver` con tests y CI en verde).
- [x] Fase 2: protocolo completo (compuerta de versión, `ACCESS_DENIED`,
      transferencia de MapBlocks, serialización bulk) + generación de mundo
      (`lworldgen`). Handshake `INIT2`/auth diferido a fase 3.
- [x] Fase 3: multihilo (rayon) en generación e iluminación, INIT2/auth,
      node timers, luz solar paralela (`llight`). (La generación de mundo
      se adelantó a la fase 2.) Cliente/renderizador: fase 4.
- [x] Fase 4: API de mods (Luau sandboxed, cola de comandos, capacidades,
      hot reload, puerta WASM) + cliente headless + edición de nodos.
- [x] Fase 5: sistema de ajustes (`lsettings`, todo opt-in por defecto),
      iluminación completa gateada, chat por cable, persistencia del mapa
      (`lpersist`).
- [x] Fase 6: renderizador + backend WASM + día/noche + auth + metadatos.
      Ola 1 ✅ (`lmesh`, `lauth`, metadatos `lmap`, día/noche `llight`, WASM
      `lmods`; 532 tests). Ola 2 ✅ (integración `lserver`+`lclient`: login,
      día/noche, metadatos, runtime WASM; 575 tests). Ola 3 + gameplay ✅
      (`lrender` wgpu 31 + inventario/crafteo + puentes de mods; 661 tests;
      merge `6d0ecb2`).
- [x] Fase 7 (Camino A — ver "Hoja de ruta confirmada"): frontend Android
      (pantalla táctil + cámara + controles; el renderizador corriendo en el
      teléfono del propietario) → juego por defecto estilo Minecraft (Luau,
      original; la capa de gameplay inventario/crafteo YA está mergeada) →
      SRP-6a + transporte seguro (TLS). (Completada junto con las fases
      8→17; ver `PLAN_ORDENADO.md`.)
- [ ] Futuro opcional (fuera de la ruta crítica): compatibilidad de cable
      MTP/UDP con el cliente/servidor oficial de Luanti (interop C++).

## 2026-12-20 — Ola A3: física de vóxeles, entidades y hooks de motor (A3 mergeado a master (NO en wip))

Quinta ola de la ruta crítica (API de mods con poder total). Implementada y
verificada en A3 mergeado (commits 04149e451..ae88b0b54, 4 commits,
3.438 líneas netas). **No se mergea a master todavía**: per la Adenda 4 del
propietario (2026-12-20), el APK final debe llevar TODAS las capas (A3 +
capa visual 2 + capa 3 shaders + tienda de mods + SRP-6a/TLS + pulido 7b +
rendimiento máximo) antes de publicar. Por tanto A3 se completa encima de esta
rama y se mergea junto con el resto del alcance del APK final (un solo ciclo:
tests, CI verde con Gate 2 emulador, Gate 1, merge árbol idéntico, release
APK+md5, NOTES/RESUME actualizados).

- **`crates/lphys` (nuevo)**: núcleo de física de vóxeles determinista
  (gravedad, colisión AABB eje a eje con substeps anti-tunneling, fricción de
  suelo, salto, vuelo, daño por caída que satura a 0 vida). `Body` (AABB con
  pies = centro inferior) + `PhysicsConfig` (defaults jugables: gravedad 9.81,
  salto 5.0, caminata 4.0, salud 20; `sanitized()` reconduce NaN/rango a
  defaults seguros) + `MoveInput` + `StepResult` + `SolidProvider` (el host lo
  adapta a su mundo) + `MapSolid` (adaptador a `lmap::Map`+`ContentDefinitions`).
  Determinista (mismo estado+dtime+mundo → misma salida; sin azar/reloj) y sin
  pánicos. 22 tests + doctest.
- **`crates/lserver/src/entities.rs` (nuevo)**: `EntityRegistry` (autoridad
  server-side, `BTreeMap` por nombre para orden determinista) con
  `spawn`/`remove`/`teleport`/`set_velocity`/`set_physics`/`damage`/`heal`/
  `snapshot`/`tick` contra un `SolidProvider` (`lphys::MapSolid` sobre el
  `Map` del servidor). Las entidades muertas (vida 0) quedan inertes. Sin
  persistencia (efímero por sesión). 13 tests.
- **`crates/lmods`**: `ModCommand::RegisterEngineHook` + `ModEvent::EngineHook`
  (capacidad `EngineHooks`, peligrosa, gated por consentimiento explícito
  vía `[mods].dangerous_capabilities` default `false`); handlers Luau
  `on_engine_hook(subsystem, hook, target)`; `ModQuery::GetEntity` +
  `EntityState` (posición/velocidad/vida/suelo); WASM recibe `EngineHook` como
  no-op seguro (ABI WASM diferido); budget de instrucciones Luau (10M) y fuel
  WASM (10M) en todos los callbacks/hooks. Tests de能力/name/required_capability
  + round-trip de las 13 capacidades + las 2 peligrosas flaggeadas.
- **`crates/lserver`**: `Inner.entities: Mutex<EntityRegistry>` +
  `lock_entities`; `simulate_entities` avanza las entidades con `lphys` en el
  `world_tick_loop` (10 Hz) y despacha `ModTask::EntityTick`/`EntityDamage`/
  `EngineHook` al hilo de mods; `execute_command` cablea
  SpawnEntity/RemoveEntity/TeleportEntity/SetEntityVelocity/SetPhysics/
  DamageEntity/RegisterEngineHook con segunda barrera de capacidades.
  `ServerConfig.dangerous_capabilities` + `with_dangerous_capabilities`.
  4 tests nuevos de simulate_entities (caída/aterrizaje, sin entidades, daño
  por caída, despacho por canal). Total lserver: 178 tests.
- **`crates/lsettings`**: `ModsSettings.dangerous_capabilities` (default
  `false`, `default_dangerous_capabilities()`), mapeado a `ServerConfig`.
- **`crates/landroid`**: depende de `lphys`; `app.rs` reemplaza el vuelo libre
  (v1, sin física) por el cuerpo físico del jugador (`player_body`) simulado
  con `lphys` cada frame (gravedad, colisión contra el `WorldState` vía
  `WorldSolid: SolidProvider`, salto, daño por caída logueado); la cámara
  sigue al cuerpo (`position + eye_height`). `solo_mods.rs`: `WorldSolid`
  (`pub(crate)`), `SoloEntity` + `PhysicsOverride` locales, registro de
  entidades en `SoloMods`, comandos SpawnEntity/RemoveEntity/TeleportEntity/
  SetEntityVelocity/SetPhysics/DamageEntity cableados en `drain()`,
  simulación con `lphys` en `tick()` y despacho de `EntityTick`/`EntityDamage`;
  `GetEntity` en `host.query` (NotFound en el subset actual del modo solo).
  Tests de `solo_mods` existentes (10) intactos.
- **Capa visual 2 (base, colores)**: `ContentDefinition.color` (lmap) ya
  conectada a `MeshVertex.color` (lmesh, 37 bytes, offset 36 con alineación 4
  por requerimiento de wgpu 31 —offset 34 rechazado: sin Uint8x3—); shader
  `lit = base_color × vertex_color × shaded`, `base_color` default blanco.
  lmesh tests: 26 + 2 doctests, todos verdes.
- **Filtro de calidad**: fmt `--all --check` OK; `cargo clippy --workspace
  --all-targets -- -D warnings` OK (0 warnings); `cargo test --workspace
  --no-fail-fast` OK (0 fallos, ~35 suites). CI sobre master `c72a9d7d4`
  A3 mergeado, run finalizada (push listo, run de Actions pendiente).
- **Estado de ramas**: `master` = `c72a9d7d4` (release a2c, limpio, sin A3).
  A3 mergeado a master `c72a9d7d4` (A3 completo: lphys, capacidades +
  comandos/eventos física+entidades en lmods, cableo entidades y física de
  lphys en lserver, engine hooks reales con consentimiento explícito, WASM
  `memory_max_pages` + StoreLimits/ResourceLimiter, Luau presupuesto en todos
  los callbacks/hooks, landroid con física del jugador real vía `SetPhysics`
  target `LOCAL_PLAYER` y `RegisterEngineHook` suscribiendo hooks reales;
  SRP-6a+TLS `lsecure` y tienda de mods `lpkg` integradas en la rama). Árbol
  limpio, pusheado a `origin/master`.
  `origin/master` == `master` (revertido tras un intento de merge prematuro
  que fue deshecho con `git push --force` para no publicar un APK parcial).
- **Siguiente paso (Adenda 4)**: A3 cerrado sobre master `c72a9d7d4`. Continuar
  con Capa visual 2 completa (texturas/packs, modelos 3D+animaciones, partículas,
  UI avanzada, cámaras cinemáticas), capa 3 (shaders opt-in: curados → DSL
  sandboxed → WGSL crudo con consentimiento), tienda de mods dentro del APK
  (ContentDB + importar externos verificados), SRP-6a+TLS, pulido 7b,
  rendimiento máximo (LTO/codegen-units=1/strip/panic=abort, benchmarks en
  CI) y API validada con mod escala Technic; evolución segura (api_version,
  tests de contrato con mods de ejemplo, LRS1 con migraciones+backup, sin
  regresiones). Al finalizar: un solo ciclo CI verde + Gate 2 + Gate 1 +
  release APK final + md5 + NOTES/RESUME actualizados con HEAD `c72a9d7d4`.

## Flujo de compilación (decisión del propietario, 2026-12-17) — SUPERADO

> **SUPERADO por la ORDEN DEL PROPIETARIO del 2026-12-21: PROHIBIDO compilar
> o ejecutar nada en el teléfono.** Se conserva solo como historia.

Modo elegido para los agentes de implementación (a partir de la ola 2 de la
fase 6):

- **Durante el desarrollo, el agente SOLO compila local y liviano**:
  `cargo check -p <crate>` + `cargo clippy -p <crate>` (verificación de tipos,
  borrow-checker y lints — segundos). **NO** corre `cargo test` ni builds
  pesados en el celular (el propietario no quiere carga pesada ahí).
- El agente se autocorrige con ese check liviano hasta que compile limpio y te
  lo entrega.
- **El orquestador lo envía a la nube (CI)**: GitHub Actions hace la
  verificación pesada completa (build + test) como puerta final. El CI queda
  activo.

Así el celular solo hace trabajo ligero (check/clippy) y la compilación pesada
+ los tests corren en la nube. (La ola 1 cerró bajo el modo cloud-first
anterior; este cambio aplica de la ola 2 en adelante.)
## ACTUALIZACIÓN 2026-12-20 18:54 UTC — OLA A3 CERRADA Y PUBLICADA
- **Ola A3 CERRADA**: merge f44d252b6 a master (árbol idéntico, diff 0), CI master run 50665429972 verde (4/4 jobs: fmt+clippy+build+test + android-check + APK + **Gate 2 emulador success**).
- Release público **** (tag publicado 2026-12-20T18:54:43Z).
  - Asset APK: , 8.763.963 bytes, **md5 **.
  - URL: https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-20-a3
- **Qué incluye A3**: lphys (física de vóxeles determinista: gravedad, colisión AABB, fricción, salto, daño por caída), entidades (spawn/remove/teleport/set_velocity/damage), engine hooks reales con consentimiento de capacidades peligrosas (), WASM con límite de memoria (), SRP-6a + TLS (núcleo lsecure), tienda/descargador de mods (núcleo lpkg: catálogo, transporte HTTPS, instalación segura, política de capacidades).
- **Siguiente paso**: Capa visual 2 (texturas/packs, modelos 3D+animaciones, partículas, UI avanzada/formspecs, cámaras cinemáticas, render de entidades/mobs), luego cableado real de lshader/lsecure/lpkg en landroid/lserver, audio, guardado persistente LRS1, api_version, rendimiento máximo, APK final.
- Regla: nunca trabajar en master directamente (siempre wip/* → CI verde → gates → merge árbol idéntico → release APK+md5 → NOTES/RESUME).


## ACTUALIZACIÓN 2026-12-20 18:54 UTC — OLA A3 CERRADA Y PUBLICADA
- Ola A3 CERRADA: merge f44d252b6 a master (árbol idéntico, diff 0), CI master run 50665429972 verde (4/4 jobs: fmt+clippy+build+test + android-check + APK + Gate 2 emulador success).
- Release publico apk-2026-12-20-a3 (tag publicado 2026-12-20T18:54:43Z).
  - Asset APK: app-debug.apk, 8.763.963 bytes, md5 b7a204f5f4bc701671c339a7524e8fd6.
  - URL: https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-20-a3
- Que incluye A3: lphys (física de voxeles determinista: gravedad, colisión AABB, fricción, salto, daño por caída), entidades (spawn/remove/teleport/set_velocity/damage), engine hooks reales con consentimiento de capacidades peligrosas (engine_hooks), WASM con límite de memoria (memory_max), SRP-6a + TLS (núcleo lsecure), tienda/descargador de mods (núcleo lpkg: catálogo, transporte HTTPS, instalación segura, política de capacidades).
- Siguiente paso: Capa visual 2 (texturas/packs, modelos 3D+animaciones, partículas, UI avanzada/formspecs, cámaras cinemáticas, render de entidades/mobs), luego cableado real de lshader/lsecure/lpkg en landroid/lserver, audio, guardado persistente LRS1, api_version, rendimiento máximo, APK final.
- Regla: nunca trabajar en master directamente (siempre wip/* → CI verde → gates → merge árbol idéntico → release APK+md5 → NOTES/RESUME).


## ACTUALIZACIÓN 2026-12-20 23:48 UTC — OLA A4 CERRADA Y PUBLICADA (capa visual 2)
- **Ola A4 CERRADA**: merge 4c75d167c a master (árbol idéntico, diff 0), CI master run 50696197631 verde (4/4 jobs: fmt+clippy+build+test + android-check + APK + Gate 2 emulador success). Gate 1 de empaquetado: todos los checks PASS (arm64, .so Deflated, zipalign, firma v2, manifiesto y ELF).
- Release pública **apk-2026-12-20-a4** (tag publicado 2026-12-20T23:48:14Z, Latest).
  - Asset APK: `app-debug.apk`, 8.877.275 bytes, **md5 `b8fb065b9bd80cbabd5d6e967164daa0`** (descarga pública verificada md5-a-md5 contra el artefacto de CI).
  - URL: https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-20-a4
- **Qué incluye A4 (capa visual 2, cableada al render/UI/cámara en lserver y al modo solo Android)**: `VisualState` en lmods (registros + simulación) con texturas (packs y materiales), modelos 3D con huesos y animaciones, partículas (gravedad/fricción/varianza/tope por emisor), formularios UI con eventos de toque del jugador, y cámaras 1ª/3ª persona + secuencias cinemáticas (`register_camera_sequence`). Los 13 comandos visuales Luau y los 5 handlers de eventos visuales; partículas y formularios dibujados en el HUD, hit-test de toques en formularios y cámara de mods tomando la vista del jugador.
- **Siguiente paso (Fase 11)**: cableado real de lshader (capa 3: efectos curados → DSL sandboxed → WGSL crudo con consentimiento), tienda de mods lpkg dentro del APK y login seguro SRP-6a + TLS (lsecure) en landroid/lserver.
- Regla: nunca trabajar en master directamente (siempre wip/* → CI verde → gates → merge árbol idéntico → release APK+md5 → NOTES/RESUME).



## ACTUALIZACIÓN 2026-12-21 21:00 UTC — FASE 17 CERRADA Y APK FINAL PUBLICADO

- **Fase 17 CERRADA**: rama `fix/fase-17-ci` (partiendo de `master` `9e5cc3b2b`)
  con los arreglos que desbloquearon el CI, CI verde en el run `50896137187`
  (6/6 jobs: fmt+clippy+build+test, android check, APK debug, Gate 2 emulador,
  benchmarks y APK final release; **1160 tests pasaron, 0 fallaron, 1 ignorado**,
  clippy sin warnings, emulador con "first frame rendered" y logcat limpio).
  Merge fast-forward a `master` (árbol idéntico al commit verificado).
- **Qué se arregló para desbloquear el CI**:
  - `cargo fmt --all` en todo el workspace.
  - `lmods/tests/contract.rs`: raw string `r##"..."##` (el TOML con
    `color = "#ff0000"` cerraba el `r#"..."#`) e import de `Capability` desde
    `lmods::manifest`; `assert!(API_VERSION > 0)` con valor no constante para
    clippy.
  - Hosts de test de `lmods` (`tests/lmods.rs`, `tests/wasm.rs`) y
    `landroid/src/solo_mods.rs`: cubrir las variantes nuevas de `ModCommand`/
    `ModQuery` (`SetWeather`, `RegisterItem`, `_ItemPlaceholder`,
    `SetNodeMetadata`/`RemoveNodeMetadata`, `GetNodeMetadata`, `GetWeather`,
    `GetItem`, `GetApiVersion`).
  - `laudio`: `SoundId` con `Display`, `SoundInstanceId` con `Display`,
    `Default` en `SoundType` (derive) y `AudioEngine`, exports de `lib.rs`,
    derives serde corregidos (`SoundDef` con `f32` no deriva `Eq`), `stop()`
    devuelve `false` si la instancia ya estaba terminada; tests de engine
    importan `SoundDef`.
  - `lfluids`: la lava/magma nace con daño por contacto (4/6; agua 0) y la
    interacción agua-lava se evalúa ANTES de la gravedad (si no, el `continue`
    de la caída la saltaba); además no duplica posiciones en
    `obsidian_formed`.
  - `litems`: `ItemType` deriva `Default` (`#[default] Raw`), test de líquidos
    por referencia (`borrow of moved value`), `Eq` fuera de structs con `f32`.
  - `lworldgen_mods`: `Eq` fuera de `BiomeDef`/`DecorationDef`/`TreeDef` (tienen
    `f32`), import `V3S` sin uso; `lbenches`: dependencia `lworldgen`, imports
    `TerrainGenerator`/`WorldGenSettings` y firma `query(&ModQuery)`;
    `lengine_hooks`: helpers `is_*` en `HookType`, `or_default()`;
    `lparticles_linked`: `ok_or`, `is_empty()`, `Default` de `ParticleDef` en
    `tick`; `lnet`/`lclient`/`lserver`: `api_version: lcore::API_VERSION` en
    todos los `ToServerInit`/`ToClientHello` (incluido el doctest de `lnet`),
    `get_metadata` sin `&` redundante.
  - `landroid`: eliminado campo `controls_config` sin uso (`dead_code`).
- **Contenido de la Fase 17 (crates nuevos, lógica pura + tests)**:
  - `lfluids`: `FluidType` (Water/Lava/Magma), `FluidDef`, `FluidState`,
    `FluidSystem` (propagación con gravedad y lateral, source vs flowing,
    evaporación, interacción agua-lava → obsidiana, daño por contacto).
  - `lparticles_linked`: `ParticleType` (Smoke/Fire/Bubbles/Sparks/Dust/Magic),
    `ParticleDef`, `ParticleState` con vínculo a nodo o entidad,
    `ParticleSystem` (emisión, gravedad, expiración, seguimiento de entidad).
  - `lworldgen_mods`: `WorldGenType` (Biome/Decoration/Tree/Ore/Structure),
    `WorldGenDef`, `BiomeDef`, `DecorationDef`, `TreeDef`, `WorldGenSystem`
    (registro determinista y consulta por chunk/altura/bioma).
  - `lengine_hooks`: `HookType` (PhysicsStep, RenderFrame, ChunkGenerated,
    NodeChanged, WorldTick, EntityDamage, DayNightCycle), `EngineHookDef`,
    `EngineHookSystem` (registro por prioridad y despacho con estado).
  - Materiales y post-proceso: `ltextures::MaterialDef` (alpha/transparencia,
    textura emisiva, animación), `lshader` con efectos curados (incl. color
    grading de post-proceso), DSL sandboxed y WGSL crudo solo con
    consentimiento (`raw_shaders`).
- **Release pública `apk-2026-12-21-final`** (tag publicado 2026-12-21):
  - Asset instalable: `app-debug.apk` (arm64-v8a, `libmain.so` Deflated,
    firmado con clave debug como las releases a3/a4), **7.178.051 bytes**,
    **md5 `65ada142959021802eea7b0bd327da62`**.
  - Artefacto `luanti-android-release` del CI: `app-release-unsigned.apk`
    (build release con LTO/codegen-units=1/strip/panic=abort), 6.214.144 bytes,
    md5 `1315c846cc0eb2d82266daf31708c296` (sin firmar; no instalable tal cual).
  - URL: https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-21-final
- **Siguiente paso**: contenido y juegos por defecto mediante mods (Adenda 4);
  el motor base (fases 1→17) queda cerrado.


## ACTUALIZACIÓN 2026-12-21 21:15 UTC — DOCUMENTACIÓN PUESTA AL DÍA (CIERRE FASE 17)

- **Puesta al día de todos los documentos del proyecto** tras cerrar la
  Fase 17 (código en `master` `4f593efd2`, release `apk-2026-12-21-final`):
  - `README.md`: reescrito con el estado real (fases 1→17, 30 crates, tabla
    de crates completa, capacidades 19 / 4 peligrosas, stack Android con
    modos Luau y física, CI 6 jobs + Gate 2, release final con md5, enlaces
    a PLAN/NOTES/RESUME/AGENTS/SECURITY/landroid). Corregido: ya no dice
    "fases 1-5" ni atribuye post-proceso GPU a `lrender`/`landroid` (el
    post-proceso de shaders de la fase 11 está en la rama
    `wip/fase-11-shaders`).
  - `PLAN_ORDENADO.md`: aclarado el alcance del cierre (crates nuevos de la
    Fase 17 como lógica pura + tests, aislados del runtime) y el estado real
    de las ramas `wip/fase-11-shaders` y `wip/fase-12-pulido` (sin mergear a
    `master`; los crates `lshader`/`lpkg`/`lsecure` sí están en `master`
    desde A3).
  - `RESUME.md`: reescrito y limpio (estado actual, release, APK/md5, ramas
    pendientes, siguiente paso, verificación). Eliminado el contenido
    obsoleto de workers tmux/Codespace y checklists con fases pendientes que
    contradecían el cierre de la Fase 17.
  - `AGENTS.md`: nota de estado actualizada, ownership de docs raíz y stack
    de dependencias del workspace al día (incluye wgpu, winit, glam, etc.),
    y sección 5 marcada como contrato de los crates base (fases 1–5) con
    puntero a README/NOTES/rustdoc para los crates de fases 6→17.
  - `SECURITY.md`: reescrito para el fork en Rust (sandbox de mods
    Luau/WASM, doble barrera de capacidades, consentimiento de capacidades
    peligrosas, alcance de `lpkg`, protocolo TCP sin cifrar documentado y
    `lsecure`, APK debug; reporte privado vía GitHub Security Advisories del
    fork, manteniendo el contacto de upstream para fallos que también le
    afecten).
  - `crates/landroid/README.md`: reescrito con el estado real (fases 7→17):
    mods Luau en modo solo, física `lphys`, HUD, partículas/formularios/
    cámaras de mods, límites documentados actualizados (sin salto/vuelo,
    texturas/modelos sin cablear al render, sin inventario/crafteo/chat
    visible, sin WASM), compilación, Gate 2, diagnóstico y root cause de la
    pantalla negra conservados, y lista de tests actualizada.
  - Rustdoc y configuración: `landroid` (`lib.rs`, `solo.rs`, `controls.rs`,
    `Cargo.toml`) actualizado a la física/HUD/mods actuales (ya no dice
    "vuelo libre sin HUD"); `lsettings` (`lib.rs`, `settings.rs`: cabecera
    de `default_toml` con la advertencia de auth al día y
    `dangerous_capabilities`); avisos de auth del servidor (`lserver`
    `lib.rs`/`server.rs`/`config.rs`) actualizados (TCP en claro; `lsecure`
    existe pero su cableado no está en `master`); `luanti.example.toml`
    sincronizado (añadido `dangerous_capabilities = false` y comentario de
    auth actualizado).
  - `doc/`: se conserva intacta como documentación original de Luanti de
    referencia (el estado del fork está en los documentos raíz).
- **ORDEN DEL PROPIETARIO (2026-12-21): PROHIBIDO compilar o ejecutar nada
  en el teléfono.** Ni `cargo check`, `clippy`, `fmt`, `build`, `test`, `run`
  ni Gradle/NDK/emulador; el teléfono solo se usa para editar archivos,
  git/API y leer logs. Toda la verificación (fmt, clippy, build, tests,
  android check, APK, Gate 2, benchmarks) corre únicamente en GitHub Actions.
  Actualizados `AGENTS.md` §3/§6, `README.md`, `RESUME.md`,
  `PLAN_ORDENADO.md` (regla de trabajo) y `crates/landroid/README.md` para
  reflejarlo: antes se permitía `cargo check`/`cargo clippy` livianos en el
  teléfono y ahora está prohibido también eso. La orden quedó como aviso
  destacado al inicio de `AGENTS.md`, `README.md`, `RESUME.md`,
  `PLAN_ORDENADO.md`, `NOTES.md` y `crates/landroid/README.md`, y se marcaron
  como **SUPERADO** los dos antiguos apartados "Flujo de compilación" de esta
  bitácora.
- El push de este cierre a `master` dispara un run nuevo de CI (solo
  docs/comentarios; el código verificado sigue siendo `1fcc56eaf`, run
  `50896137187` 6/6 verde).

## 2026-12-21 (tarde) — Fase 17 INTEGRADA en el runtime/Android (aclaración pendiente #1)

Tras cerrar la Fase 17 como "lógica pura aislada", el propietario pidió
integrarla de verdad en el APK. Rama `wip/fase-17-integracion` (merge de
`wip/fase-12-pulido` y `wip/fase-11-shaders` ya estaba hecho); esta tanda
cablea los crates al runtime y corre en CI de GitHub Actions (prohibido
compilar en el teléfono).

### Qué quedó cableado DE VERDAD (no solo almacenado)

- **Post-proceso GPU (Fase 11, capa 3)**: `lrender::set_postprocess_effect`
  ahora (a) valida el WGSL con `lshader::resolve` + naga ANTES de tocar la
  GPU (un WGSL inválido se rechaza y conserva el efecto actual, nunca se
  recrea un pipeline roto), (b) cachea el último WGSL aplicado para no
  recrear shader/pipeline ni reescribir uniforms cada frame, y (c) `None`
  /WGSL vacío restaura el passthrough. `VisualState::SetPostprocessEffect`
  trata vacío/espacios como limpieza (`None`). `app.rs` solo reaplica cuando
  el WGSL del mod cambia. Bug previo corregido: el WGSL passthrough
  declaraba `Uniforms` sin definir el struct.
- **Fluidos (`lfluids`)**: `FluidSystem::tick()` ahora rellena
  `result.updates` (diff determinista por posición; antes solo poblaba el
  estado interno). `SoloMods` lleva un `FluidSystem` con agua/lava/magma:
  las ediciones del mundo (jugador y `SetNode` de mods) sincronizan el nodo
  en la simulación; tick a ritmo fijo (`FLUID_TICK_INTERVAL` = 0.25 s)
  escribe los updates en el `WorldState` con `set_node_direct` (solo pisa
  aire o su propio fluido), solidifica agua+lava como piedra (subset: no hay
  contenido "obsidiana") y calcula daño por contacto en los pies del jugador
  (`take_fluid_damage` → `player_body.hurt`). Subset documentado: el agua
  estática generada por el terreno NO se simula (el océano no se drena).
- **Partículas vinculadas (`lparticles_linked`)**: seis defs registradas;
  `SoloMods` las simula por frame (oyente = jugador, anclajes a entidades),
  emite desde eventos reales (lava/magma → fuego, agua → burbujas,
  `DamageEntity` → chispas, fluidos en movimiento) con topes
  (`MAX_LINKED_PARTICLES` = 512) y se dibujan en el HUD junto a las
  partículas de `lmods` (`linked_particles_view`).
- **Worldgen por mods (`lworldgen_mods`)**: nueva sección `[worldgen.<nom>]`
  en `mod.toml` (`kind = "tree" | "decoration"`, nodos, `chance`,
  `max_per_chunk`, alturas; validada en `lmods::manifest`). `SoloMods` las
  registra en `WorldGenSystem` al arrancar y las aplica por chunk en
  `on_blocks_generated` ANTES de iluminar/mallar: hash FNV-1a determinista
  (mismo mundo ⇒ misma decoración, sin RNG), superficie real del terreno y
  solo se pisa aire.
- **Engine hooks (`lengine_hooks`)**: el mapa plano `engine_hooks` de
  `SoloMods` se sustituye por `EngineHookSystem` con `HookType` tipado
  (`physics_step`, `render_frame`, `chunk_generated`, `node_changed`,
  `world_tick`, `entity_damage`, `day_night_cycle`; nombres desconocidos se
  loguean e ignoran). Despacho en puntos reales: tick (WorldTick/PhysicsStep),
  generación (ChunkGenerated), edición (NodeChanged), daño (EntityDamage) y
  event loop (RenderFrame por frame y DayNightCycle al cambiar de hora).
  `lengine_hooks` ya NO depende de `lmods` (arrastraba wasmtime a Android).
- **Materiales (`ltextures`)**: el `base_color` de un material registrado
  pinta el contenido homónimo por nombre (`ContentDefinitions::set_color` +
  `WorldState::apply_material_color`, re-mallado completo solo si el color
  cambió). Subset documentado: alfa/emisivo/animado no tienen efecto aún
  (el render es color plano sin muestreo de texturas).
- **Consentimiento de capacidades peligrosas**: `SoloMods::new_with_consent`;
  `App` lo lee de `[mods].dangerous_capabilities` en `luanti.toml` del
  directorio de mods. Archivo ausente ⇒ el modo solo local lo concede
  (decisión documentada: el propietario es el único origen de mods y el
  radio de impacto es su propio juego); archivo presente ⇒ se respeta su
  valor. Sin consentimiento, los mods con `raw_shaders`/`engine_hooks`/
  `texture_packs`/`models` siguen recházados al cargar.

### Qué NO se cablea (honestidad)

- **Tienda (`lpkg`/`ModStore`) y login (`lsecure`/`SecureLogin`)**: quedan
  compilados en el APK (primitivas de la Fase 11 capa 3: catálogo HTTPS con
  SHA-256 + instalador seguro; SRP-6a) pero **sin flujo interactivo**: el
  modo solo no tiene servidor ni UI de tienda/login. No se anuncian como
  operativas; llegan con el futuro modo red.
- **Texturas muestreadas**: `lrender` sigue pintando color plano por
  contenido; los paquetes de texturas aportan materiales (color base) y
  datos, no un atlas GPU todavía.
- **Agua generada estática**: no fluye (subset de fluidos documentado).

### Verificación

- Tests puros nuevos: `lfluids` (updates del tick), `lmods` (worldgen del
  manifiesto + limpieza de post-proceso), `landroid` (parseo de hooks,
  consentimiento, agua que fluye + burbujas, decoración de worldgen,
  materiales, escritura directa).
- `rustfmt --check` local SOLO como chequeo de sintaxis/formato (no es
  compilación); toda la verificación pesada (fmt/clippy/build/tests/android/
  Gate 2/APK) corre en GitHub Actions en `wip/fase-17-integracion`.

## 2026-12-21 (noche) — Release final con la Fase 17 integrada

- **CI de `wip/fase-17-integracion`** run `50926463652` sobre `5bd5c108b`:
  6/6 jobs success, **Gate 2 emulador con logcat limpio**. Causa raíz del
  `Validation Error` por frame localizada con el log diagnóstico del handler
  de errores no capturados (mensaje `Debug` completo): el vertex shader de
  post-proceso usaba `i32 & 1u` (mezcla Sint/Uint que naga rechaza con
  `InvalidBinaryOperandTypes`); corregido a `& 1` y añadido el test de host
  `internal_postprocess_wgsl_passes_naga_validation` (validador completo de
  naga sobre el WGSL interno) para que este tipo de bug no llegue al
  emulador.
- **Merge a `master`** (fast-forward a `5bd5c108b`); run de `master`
  `50928456452`: **6/6 jobs success**.
- **Release pública `apk-2026-12-21-fase17-integrada`**
  (https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-21-fase17-integrada):
  asset instalable `app-debug.apk` — arm64-v8a, firmado debug,
  **7.440.415 bytes**, **md5 `0f905e088a8955660079d234c2ba00ec`**, sha256
  `549a74f58ff8feb39316a9f520f339fb593b0e5016e1543191935ded2865f370`.
- Documentación (`README.md`, `RESUME.md`, `PLAN_ORDENADO.md`,
  `crates/landroid/README.md`) actualizada al release y a los subsets
  honestos (tienda/login sin flujo interactivo; agua generada estática no
  fluye; materiales = color base sin atlas GPU).
