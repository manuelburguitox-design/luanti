//! # llight — iluminación del motor (fases 3 y 5)
//!
//! Iluminación de la migración a Rust de Luanti. Conviven dos mecanismos:
//! la máscara solar mínima (fase 3, almacenamiento lateral del servidor) y
//! la iluminación completa en `param1` (fase 5).
//!
//! ## Iluminación completa (fase 5) — `param1`, propagación y emisores
//!
//! * [`propagate_light`]: calcula la luz diurna de todos los nodos de un
//!   [`lmap::MapBlock`] y la escribe en `param1` (ambos nibbles = día; el
//!   ciclo día/noche es fase 6). Luz solar por columnas + propagación
//!   lateral con atenuación `-1` por paso + emisores de contenido
//!   (`light_source`). Determinista y sin panicos.
//! * [`LIGHT_MAX`], [`pack_param1`], [`unpack_param1_day`],
//!   [`unpack_param1_night`]: empaquetado de la luz en `param1`, con el
//!   layout verificado en `src/mapnode.h` y `src/light.h` upstream.
//!
//! **Gate por settings**: la iluminación completa solo se aplica si el
//! ajuste `lighting.enabled` está activado (default `false`, opt-in —
//! `NOTES.md`, fase 5). El gate lo aplica `lserver` en wave-2; este crate
//! es únicamente el mecanismo y no lee ajustes.
//!
//! ## Luz solar mínima (fase 3) — máscara lateral
//!
//! * [`SunlightMask`]: máscara de 4096 bits de nodos iluminados, indexada
//!   por el índice de nodo de MapBlock (`(z * 16 + y) * 16 + x`, verificado
//!   en `src/mapblock.h` upstream).
//! * [`compute_sunlight`]: barrido por columna (Y de 15 hacia 0, hasta el
//!   primer nodo opaco), paralelo sobre las 256 columnas del bloque sin
//!   races y determinista. [`propagate_light`] lo reutiliza como fase
//!   solar de su cálculo.
//! * [`is_opaque_from_contents`]: predicado de opacidad derivado del
//!   registro de contenidos (`solid`; los contenidos no registrados son
//!   opacos por default seguro).
//!
//! ## Subset (documentado)
//!
//! * La propagación de [`propagate_light`] NO cruza bloques: los bordes se
//!   oscurecen (la propagación entre bloques es fase 6; el paralelismo
//!   entre bloques lo aporta `lserver`).
//! * Sin ciclo día/noche: ambos nibbles de `param1` llevan la luz diurna
//!   (fase 6). El sol directo se guarda como [`LIGHT_MAX`] (upstream usa
//!   `LIGHT_SUN` = 15 reservado al sol; documentado en [`lighting`]).
//! * Opacidad == [`lmap::ContentDefinition::solid`] (upstream usa
//!   `light_propagates`/`sunlight_propagates`/`has_light` por contenido y
//!   levels de luz en `param1`).
//! * El barrido solar NO considera el bloque de encima: voladizos en otros
//!   bloques no sombrean.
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

pub mod lighting;
pub mod mask;
pub mod sunlight;

pub use lighting::{
    pack_param1, propagate_light, unpack_param1_day, unpack_param1_night, LIGHT_MAX,
};
pub use mask::SunlightMask;
pub use sunlight::{compute_sunlight, is_opaque_from_contents};
