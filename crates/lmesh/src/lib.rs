//! # lmesh — malla de chunks del motor (cerebro del renderizador)
//!
//! Crate de la migración a Rust de Luanti (fase 6, ola 1): transforma
//! [`lmap::MapBlock`]s en mallas de triángulos listas para el renderizador
//! (ola 3, `lrender`/wgpu). Lógica pura y determinista, testeable headless:
//! no toca la GPU ni el reloj.
//!
//! * [`mesh_block`]: voxels → vértices/índices con culling de caras (el
//!   closure `opaque_at` lo aporta el llamador y resuelve la adyacencia,
//!   incluidas bloques vecinos) y oclusión ambiental (AO) por vértice estilo
//!   Luanti (nivel 0..=3 desde los 2 lados + la esquina del vértice).
//! * [`mesh_blocks_parallel`]: lo mismo para lotes de bloques con rayon,
//!   preservando el orden de entrada.
//! * [`BlockMesh`]: vértices ([`MeshVertex`]) + índices `u32`.
//! * [`MeshVertex::to_bytes`] / [`MeshVertex::from_bytes`]: layout de bytes
//!   little-endian (`VERTEX_BYTES` = 34, sin padding) para la subida a GPU.
//! * [`Face`] y [`FACE_NEIGHBOR_OFFSETS`]: las 6 direcciones axiales y la
//!   tabla de desplazamientos de vecino.
//!
//! ## Determinismo
//!
//! Orden fijo documentado en [`mesh`]: nodos en índice lineal
//! (`(z * 16 + y) * 16 + x`, el de `lmap`), caras en [`Face::ORDER`]
//! (`+x, -x, +y, -y, +z, -z`), vértices v0..v3 por cara e índices por quad
//! (`[b, b+1, b+2, b, b+2, b+3]`). Dos llamadas iguales producen mallas
//! idénticas (testeado).
//!
//! ## Subset de culling (documentado)
//!
//! Opaco = contenido registrado `solid`; no registrado → opaco (default
//! seguro, mismo criterio que `llight::is_opaque_from_contents`). Los
//! matices de drawtype (glasslike, superficies de fluidos, nodeboxes...) son
//! trabajo futuro: todo contenido registrado no-aire emite cubo completo.
//!
//! ## Ejemplo
//!
//! ```
//! use lcore::{NodeId, V3S};
//! use lmap::{ContentDefinitions, MapBlock, MapNode};
//! use lmesh::mesh_block;
//!
//! let contents = ContentDefinitions::with_test_contents();
//! let mut block = MapBlock::new();
//! // Todo el bloque en aire salvo un nodo de piedra en (8, 8, 8).
//! for z in 0..16i16 {
//!     for y in 0..16i16 {
//!         for x in 0..16i16 {
//!             block
//!                 .set_node(V3S::new(x, y, z), MapNode::new(NodeId(1)))
//!                 .unwrap();
//!         }
//!     }
//! }
//! block.set_node(V3S::new(8, 8, 8), MapNode::new(NodeId(2))).unwrap();
//!
//! // Nadie es opaco: las 6 caras del nodo de piedra se emiten. La luz de
//! // las caras sale del nodo vecino (aquí: todo oscuro, el doctest solo
//! // verifica geometría).
//! let mesh = mesh_block(&block, &contents, &|_x, _y, _z| false, &|_x, _y, _z| 0);
//! assert_eq!(mesh.vertex_count(), 24); // 6 caras × 4 vértices
//! assert_eq!(mesh.index_count(), 36); // 6 caras × 6 índices
//! ```

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod face;
pub mod mesh;
pub mod vertex;

pub use face::{Face, FACE_NEIGHBOR_OFFSETS};
pub use mesh::{mesh_block, mesh_blocks_parallel, BlockMesh};
pub use vertex::{MeshVertex, LIGHT_MAX, MAX_AO, VERTEX_BYTES};
