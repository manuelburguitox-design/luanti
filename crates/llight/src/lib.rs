//! # llight — iluminación mínima (fase 3)
//!
//! Crate de luz solar mínima de la migración a Rust de Luanti: calcula qué
//! nodos de un [`lmap::MapBlock`] reciben luz solar directa, paralelizando
//! el barrido por columnas con [`rayon`] (todos los núcleos lógicos; ver
//! `NOTES.md`, fase 3).
//!
//! * [`SunlightMask`]: máscara de 4096 bits de nodos iluminados, indexada
//!   por el índice de nodo de MapBlock (`(z * 16 + y) * 16 + x`, verificado
//!   en `src/mapblock.h` upstream).
//! * [`compute_sunlight`]: barrido por columna (Y de 15 hacia 0, hasta el
//!   primer nodo opaco), paralelo sobre las 256 columnas del bloque sin
//!   races y determinista.
//! * [`is_opaque_from_contents`]: predicado de opacidad derivado del
//!   registro de contenidos (`solid`; los contenidos no registrados son
//!   opacos por default seguro).
//!
//! ## Subset (documentado)
//!
//! Es luz solar **mínima** (`NOTES.md`, fase 3):
//!
//! * El barrido NO considera el bloque de encima: voladizos en otros bloques
//!   no sombrean.
//! * Opacidad == [`lmap::ContentDefinition::solid`] (upstream usa
//!   `light_propagates`/`sunlight_propagates` y levels de luz en `param1`).
//! * Sin día/noche, sin propagación lateral y sin actualizar `param1`; el
//!   formato de cable no cambia en esta fase.
//!
//! La iluminación completa de Luanti (param1, propagación, día/noche) se
//! difiere a una fase posterior.
//!
//! ## Ejemplo
//!
//! ```
//! use lcore::{NodeId, V3S};
//! use llight::{compute_sunlight, is_opaque_from_contents, SunlightMask};
//! use lmap::{ContentDefinitions, MapBlock, MapNode};
//!
//! let defs = ContentDefinitions::with_test_contents();
//! let is_opaque = is_opaque_from_contents(&defs);
//!
//! // Bloque nuevo: todos los nodos son NodeId::IGNORE (no registrado →
//! // opaco), así que ningún nodo recibe luz solar.
//! let mask: SunlightMask = compute_sunlight(&MapBlock::new(), &is_opaque);
//! assert_eq!(mask.count(), 0);
//! assert!(!mask.is_set(0, 0, 0));
//!
//! // Bloque todo-aire: la luz solar llega a todos los nodos.
//! let mut block = MapBlock::new();
//! let air = MapNode::new(NodeId(1));
//! for z in 0..16i16 {
//!     for y in 0..16i16 {
//!         for x in 0..16i16 {
//!             block.set_node(V3S::new(x, y, z), air).unwrap();
//!         }
//!     }
//! }
//! let mask = compute_sunlight(&block, &is_opaque);
//! assert_eq!(mask.count(), 4096);
//! assert!(mask.is_set(15, 15, 15));
//! ```

pub mod mask;
pub mod sunlight;

pub use mask::SunlightMask;
pub use sunlight::{compute_sunlight, is_opaque_from_contents};
