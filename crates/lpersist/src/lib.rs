//! # lpersist — persistencia del mapa del motor Luanti en Rust
//!
//! Guardado y carga del mundo en disco, un archivo por bloque
//! ([`WorldStorage`]), gateada por el ajuste `world.save_enabled`
//! (default `false`: política de fase 5 de `NOTES.md`, toda funcionalidad
//! nueva viene apagada por defecto). El gate lo aplica `lserver` (wave-2);
//! este crate es el mecanismo, no la política.
//!
//! * **Formato** (documentado en [`storage`]): un archivo por bloque en
//!   `<world_dir>/blocks/<x>_<y>_<z>.bin` con magic `u32` big-endian
//!   `0x4C525331` ("LRS1" = Luanti Rust Save v1) + payload bulk
//!   `serialize_bulk(2, 1)` de `lmap` (16384 bytes) = 16388 bytes por
//!   archivo. Coordenadas decimales con signo en el nombre (negativas
//!   válidas; el parseo inverso es [`parse_block_name`]).
//! * **Atomicidad**: [`WorldStorage::save_block`] y
//!   [`WorldStorage::save_all`] escriben `<file>.tmp` + `fs::rename`
//!   (atómico en el mismo filesystem): un lector nunca ve un archivo a
//!   medias.
//! * **Tolerancia**: [`WorldStorage::load_all`] salta y loguea los archivos
//!   corruptos o con nombres basura (robustez); un `blocks/` inexistente
//!   produce un [`lmap::Map`] vacío sin error.
//! * **Perezoso**: [`WorldStorage::new`] nunca toca el filesystem; el
//!   directorio `blocks/` se crea con `create_dir_all` en el primer
//!   guardado.
//!
//! La fuente de verdad de la semántica de los bloques es `lmap` (cuyo bulk
//! verifica contra `src/mapnode.cpp` y `src/util/serialize.h` upstream); la
//! bitácora de la migración está en `NOTES.md` y el contrato de crates en
//! `AGENTS.md`.
//!
//! Ejemplo (solo construcción de rutas; el I/O real necesita un directorio
//! existente y gateado por settings):
//!
//! ```
//! use lcore::V3S;
//! use lpersist::WorldStorage;
//!
//! // new() nunca toca el filesystem: el directorio blocks/ es perezoso.
//! let storage = WorldStorage::new("/tmp/mundo-ejemplo");
//!
//! let path = storage.block_file(V3S::new(-1, 2, -3));
//! assert_eq!(
//!     path.file_name().and_then(|n| n.to_str()),
//!     Some("-1_2_-3.bin")
//! );
//! assert_eq!(
//!     path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()),
//!     Some("blocks")
//! );
//! ```

pub mod error;
pub mod storage;

pub use error::{Error, Result};
pub use storage::{parse_block_name, WorldStorage};
