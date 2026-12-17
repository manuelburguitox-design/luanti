//! # lmap — mapa de voxels del motor
//!
//! Crate del mapa de voxels de la migración a Rust de Luanti:
//!
//! * [`MapBlock`]: bloque cúbico de 16³ nodos con `param0`/`param1`/`param2`
//!   como `MapNode` de Luanti, indexados `(z * 16 + y) * 16 + x`.
//! * [`MapBlock::serialize_bulk`] / [`MapBlock::deserialize_bulk`]
//!   (módulo [`serialization`]): serialización bulk de bloques espejo del
//!   `MapNode::serializeBulk` upstream (`src/mapnode.cpp`), el formato de
//!   cable de `TOCLIENT_BLOCKDATA`.
//! * [`Map`]: almacenamiento esparso `HashMap<V3S, Arc<RwLock<MapBlock>>>`,
//!   con [`Map::sorted_positions`] para iteración determinista.
//! * [`ContentDefinitions`]: registro `NodeId` → [`ContentDefinition`], con
//!   [`DrawType`]s como los `NDT_*` (antes `ND_*`) de Luanti.
//! * [`NodeTimers`] (módulo [`timers`]): timers temporizados por posición
//!   de nodo, subset del `NodeTimerList` upstream (`src/nodetimer.h`) con
//!   reloj de mundo en segundos (`f32`).
//!
//! La fuente de verdad de la semántica es el motor C++ original
//! (`luanti-org/luanti` upstream); los doc comments citan los archivos
//! relevantes (`src/mapblock.h`, `src/mapnode.h`, `src/nodedef.h`). La
//! bitácora de la migración está en `NOTES.md` y el contrato de crates en
//! `AGENTS.md`.
//!
//! Pendiente para fases posteriores (ver `NOTES.md`): metadatos de nodos,
//! iluminación y persistencia del mapa. La serialización bulk de bloques
//! (módulo [`serialization`]) y los node timers ([`NodeTimers`], fase 3) ya
//! están implementados.
//!
//! Ejemplo de uso básico:
//!
//! ```
//! use lcore::{NodeId, V3S};
//! use lmap::{ContentDefinitions, Map, MapNode};
//!
//! // Registro de contenidos de prueba.
//! let contents = ContentDefinitions::with_test_contents();
//! assert!(contents.contains(NodeId(2)));
//!
//! // Mapa esparso: crear un bloque y escribir un nodo.
//! let mut map = Map::new();
//! let block = map.get_or_create_block(V3S::new(0, 0, 0));
//! let mut guard = match block.write() {
//!     Ok(guard) => guard,
//!     Err(poisoned) => poisoned.into_inner(),
//! };
//! assert!(guard.set_node(V3S::new(1, 2, 3), MapNode::new(NodeId(2))).is_ok());
//! drop(guard);
//!
//! // El bloque sigue accesible a través del mapa.
//! assert!(map.get_block(V3S::new(0, 0, 0)).is_ok());
//! ```

pub mod block;
pub mod content;
pub mod error;
pub mod map;
pub mod serialization;
pub mod timers;

pub use block::{MapBlock, MapNode};
pub use content::{ContentDefinition, ContentDefinitions, DrawType};
pub use error::{Error, Result};
pub use map::Map;
pub use timers::NodeTimers;
