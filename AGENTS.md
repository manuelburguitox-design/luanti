# AGENTS.md — Contrato para agentes (migración a Rust)

Instrucciones para los agentes que implementan crates del motor. Leer entero
antes de escribir código y cumplirlo estrictamente.

## 1. Ownership (ESTRICTO)

- Cada agente posee **un crate**: todo lo que esté bajo `crates/<nombre>/`.
- **NO modificar nada fuera de tu crate**: `Cargo.toml` raíz, `.github/`,
  `README.md`, `NOTES.md`, `AGENTS.md`, `doc/`, ni otros crates.
- Tu crate incluye su propio `Cargo.toml`. Las dependencias externas se
  declaran como `{ workspace = true }` (ya definidas en la raíz). Si necesitas
  una dependencia que no esté en el workspace, **no la agregues**: repórtala en
  tu resumen final.
- Las dependencias internas entre crates se declaran con ruta relativa, p. ej.
  `lmap = { path = "../lmap" }`.

## 2. Stack permitido

- Rust estable, edition 2021.
- Dependencias del workspace: `thiserror`, `serde`, `bincode`, `tokio`,
  `tracing`, `tracing-subscriber`.
- `lcore`, `lmap`, `lnet` son librerías; `lserver` es librería + binario.

## 3. Filtro de calidad (obligatorio antes de dar tu crate por terminado)

1. `cargo build -p <crate>` y `cargo test -p <crate>`: 0 errores, 0 warnings.
   Si `cargo` no está disponible en tu entorno, dilo explícitamente en el
   resumen final.
2. `cargo clippy -p <crate> --all-targets -- -D warnings`: sin warnings.
3. Todo item público lleva doc comment `///`.
4. Tests unitarios que cubran la lógica principal y casos borde.
5. Prohibido `todo!()`, `unimplemented!()` o stubs que simulen funcionar.
6. Prohibido `unwrap()`/`expect()` en código de librería (sí permitidos en
   tests y en el binario).
7. Errores con `thiserror` (o `lcore::Error`), nunca strings sueltos.
8. Identificadores de código en inglés; la documentación puede ir en español.
9. `cargo fmt` aplicado.

## 4. Fuente de verdad de la semántica

El motor C++ original fue eliminado del árbol, pero puede consultarse upstream:
`https://raw.githubusercontent.com/luanti-org/luanti/master/src/<archivo>`.
Archivos clave: `src/mapblock.h`, `src/map.h`, `src/nodedef.h`,
`src/network/connection.h`, y `doc/protocol.txt` (en este repo). Si dudas de
una semántica (orden de índices, bits de params, ids de mensajes), verifícala
allí y cital la fuente en el doc comment.

## 5. Contrato de crates (API que cada uno debe expone)

### `lcore` (ya implementado — NO modificar)

- `V3S { x, y, z: i16 }` — coordenadas de bloque (como `v3s16` de Luanti).
- `V3F { x, y, z: f32 }` — posiciones de mundo (como `v3f`).
- `NodeId(pub u16)`, `NodeId::IGNORE` (id 0 = "ignore").
- `MAP_BLOCK_SIZE: i16 = 16`, `MAP_BLOCK_AREA: i32 = 4096`.
- `Error` / `Result<T>`.

### `lmap` (dep: lcore)

- `DrawType` enum (mínimo: `Air`, `Solid`, `Simple`, `Fluid`, `Glasslike`,
  como los drawtypes `ND_*` de Luanti).
- `ContentDefinition { name, description, solid, walkable, pointable,
  diggable, drawtype, .. }` (subset del `ContentDefinition` de Luanti).
- `ContentDefinitions`: registro `NodeId -> ContentDefinition` con `register`
  y `get`.
- `MapBlock`: 16³ nodos con 3 capas de parámetros (param0/1/2) como Luanti;
  índice de nodo `(z * 16 + x) * 16 + y` (verificar en `src/mapblock.h`);
  `get_node`/`set_node` con coordenadas locales `V3S`.
- `Map`: almacenamiento esparso `HashMap<V3S, Arc<RwLock<MapBlock>>>` con
  `get_block`, `get_or_create_block`, `remove_block`.
- La semántica de param1/param2 (CPT_*, facedir, etc.) está en
  `src/nodedef.h`: implementar lo básico y documentar lo pendiente.

### `lnet` (dep: lcore)

- Framing: cada paquete = `u16` big-endian (id de comando) + payload `bincode`.
- `encode_frame(cmd: u16, value: &impl Serialize) -> Vec<u8>`.
- `decode_frame(bytes: &[u8]) -> Result<(u16, Vec<u8>)>` (separa cabecera) y
  decoding tipado `decode_message<T: DeserializeOwned>(...)`.
- Comandos (usar los ids de `doc/protocol.txt`, verificarlos allí): subset fase
  1: `TOSERVER_INIT`, `TOCLIENT_INIT`, `TOCLIENT_ACCESS_DENIED`, keepalive.
- Los structs de mensajes derivan `Serialize`/`Deserialize`.
- Tests round-trip: encode → decode → igualdad.

### `lserver` (deps: lcore, lmap, lnet)

- Struct `Server`: posee un `Map` y la configuración (dirección de bind, puerto).
- Listener TCP con tokio, por defecto `127.0.0.1:30000` (puerto de Luanti).
- Por conexión: leer frames; al recibir `TOSERVER_INIT` responder
  `TOCLIENT_INIT`; ante mensaje desconocido o frame malformado: loguear y
  cerrar la conexión (nunca hacer pánico).
- Binario `src/main.rs` con `tracing-subscriber` (env filter).
- Test de integración en `tests/`: levantar el server en puerto efímero,
  conectar por TCP, mandar `TOSERVER_INIT` y asertar respuesta `TOCLIENT_INIT`.

## 6. Reporte final

Cada agente debe reportar al terminar:

- Archivos creados y resumen de la API pública.
- Resultado de `cargo build` / `test` / `clippy` (o por qué no pudo correrlos).
- Desviaciones pendientes del contrato (con motivo).