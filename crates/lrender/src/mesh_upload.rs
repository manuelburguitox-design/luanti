//! De [`BlockMesh`] (lmesh) a bytes de GPU.
//!
//! Lógica **pura** (testeable headless: la CI la ejecuta sin GPU). `lmesh`
//! entrega la malla de un bloque en coordenadas **locales** (el nodo
//! `(x, y, z)` ocupa `[x, x+1]³`, ver `crates/lmesh/src/mesh.rs`); para
//! dibujar un chunk en el mundo hay que desplazar sus vértices por el offset
//! del bloque (`16 · pos`, ver [`chunk_offset`] — se hornea en los vértices
//! al subir, así no hace falta una matriz model por chunk).
//!
//! # Layout de vértice en GPU (stride 40, NO 37)
//!
//! `lmesh` serializa cada vértice a [`lmesh::VERTEX_BYTES`] = **37** bytes
//! little-endian sin padding (layout documentado en `crates/lmesh/src/vertex.rs`):
//!
//! ```text
//! offset  0..12 : position (3 × f32 LE)
//! offset 12..24 : normal   (3 × f32 LE)
//! offset 24..32 : uv       (2 × f32 LE)
//! offset     32 : ao       (u8)
//! offset     33 : light    (u8)
//! offset 34..37 : color    (3 × u8, rgb del contenido)
//! ```
//!
//! Pero el layout de GPU difiere: wgpu exige que `array_stride` sea múltiplo
//! de `wgpu::VERTEX_ALIGNMENT` = **4** (fuente: wgpu 31.0.1, `wgpu-types`
//! `src/lib.rs`, `VERTEX_ALIGNMENT: BufferAddress = 4`) y que CADA offset de
//! atributo también lo sea (wgpu-core 31.0.1 src/command/draw.rs: "Vertex
//! attribute at location N has invalid offset O"). Además wgpu 31 NO tiene
//! `VertexFormat::Uint8x3` (solo Uint8/Uint8x2/Uint8x4 — naga-types 31.0.1
//! src/lib.rs:141-145, igual que WebGPU). Resultado: [`pack_vertices`]
//! empaqueta **40** bytes por vértice así:
//!
//! ```text
//! offset  0..34 : position, normal, uv, ao, light (tal cual lmesh)
//! offset 34..36 : padding (2 bytes a cero)
//! offset 36..40 : color Uint8x4 (rgb del contenido + alpha 255 fijo)
//! ```
//!
//! El color vive en 36 (alínea 4: 34 no vale para un atributo de 4 bytes —
//! bug del primer intento, Validation Error "invalid offset 34" en cada
//! frame, smoke del emulador 2026-12-19). Los offsets de atributo: posición
//! 0, normal 12, uv 24, ao 32, light 33, color 36.
//!
//! `MeshVertex` es un tipo foráneo (de `lmesh`): no puede implantar
//! `bytemuck::Pod` aquí (orphan rule), así que el empaquetado usa
//! [`lmesh::MeshVertex::to_bytes`] (la API pública de serialización de lmesh)
//! y rellena a mano. *Reporte al orquestador*: convendría que `lmesh`
//! expusiera un layout de GPU alineado (p. ej. `GPU_VERTEX_BYTES = 40` con
//! padding documentado) o `repr(C)` + `bytemuck` en su propio crate.
//!
//! # Índices
//!
//! [`lmesh::BlockMesh::indices`] son `u32` (6 por quad:
//! `[b, b+1, b+2, b, b+2, b+3]`, garantía de orden de lmesh); se suben tal
//! cual como `u32` little-endian ([`wgpu::IndexFormat::Uint32`]).

use lcore::{MAP_BLOCK_SIZE, V3S};
use lmesh::BlockMesh;

/// Stride del buffer de vértices en GPU: 40 bytes = posición..light (34,
/// prefijo de [`lmesh::VERTEX_BYTES`]) + 2 de padding + color Uint8x4 (4),
/// múltiplo de `wgpu::VERTEX_ALIGNMENT` (4). Ver la documentación del módulo.
pub const VERTEX_STRIDE: u64 = 40;

/// Offset del atributo `position` (3 × f32 LE) dentro del vértice empaquetado.
pub const POSITION_OFFSET: u64 = 0;
/// Offset del atributo `normal` (3 × f32 LE).
pub const NORMAL_OFFSET: u64 = 12;
/// Offset del atributo `uv` (2 × f32 LE).
pub const UV_OFFSET: u64 = 24;
/// Offset del atributo `ao` (u8, 0..=[`lmesh::MAX_AO`]).
pub const AO_OFFSET: u64 = 32;
/// Offset del atributo `light` (u8, 0..=[`lmesh::LIGHT_MAX`]).
pub const LIGHT_OFFSET: u64 = 33;
/// Offset del atributo `color` (Uint8x4: rgb cuantizado del contenido +
/// alpha 255 fijo — wgpu 31 no tiene Uint8x3 y exige offset alínea a 4:
/// 36, no 34; ver el módulo).
pub const COLOR_OFFSET: u64 = 36;

/// Offset de mundo (en unidades de bloque) del chunk en `pos`.
///
/// El bloque `V3S(bx, by, bz)` ocupa `[16·bx, 16·bx+16]³` (los vértices de
/// `lmesh` son locales 0..16). [`pack_vertices`] suma este offset a la
/// posición de cada vértice al empaquetar.
#[must_use]
pub fn chunk_offset(pos: V3S) -> [f32; 3] {
    let size = MAP_BLOCK_SIZE as f32;
    [
        pos.x as f32 * size,
        pos.y as f32 * size,
        pos.z as f32 * size,
    ]
}

/// Empaqueta los vértices de `mesh` al layout de GPU (stride
/// [`VERTEX_STRIDE`]), sumando `world_offset` a la posición de cada vértice
/// (de local a mundo).
///
/// Devuelve `vertices.len() * VERTEX_STRIDE` bytes: por vértice, los
/// [`lmesh::VERTEX_BYTES`] = 37 de [`lmesh::MeshVertex::to_bytes`] (posición con el
/// offset ya aplicado, normal, uv, ao, light, color) + 3 bytes de padding a
/// cero. Una malla vacía produce un `Vec` vacío (el llamador no sube buffers
/// de tamaño cero; ver [`crate::gpu::ChunkMeshes::upload_chunk`]).
#[must_use]
pub fn pack_vertices(mesh: &BlockMesh, world_offset: [f32; 3]) -> Vec<u8> {
    let mut out = Vec::with_capacity(mesh.vertex_count() * VERTEX_STRIDE as usize);
    for vertex in &mesh.vertices {
        // Layout de lmesh (37 bytes, LE, sin padding): posición, normal, uv,
        // ao, light, color(rgb). Se reescribe la posición con el offset de
        // mundo y el color se expande a Uint8x4 (rgb + alpha 255: wgpu 31 no
        // tiene Uint8x3).
        let mut bytes = vertex.to_bytes();
        for axis in 0..3 {
            let world = vertex.position[axis] + world_offset[axis];
            let start = axis * 4;
            bytes[start..start + 4].copy_from_slice(&world.to_le_bytes());
        }
        // Posición..light (34 bytes, prefijo exacto de to_bytes).
        out.extend_from_slice(&bytes[..(LIGHT_OFFSET + 1) as usize]);
        // Padding a alínea 4 (el color Uint8x4 exige offset múltiplo de 4).
        out.extend_from_slice(&[0, 0]);
        // Color Uint8x4: rgb del vértice + alpha opaco (offset 36..40).
        out.extend_from_slice(&vertex.color);
        out.push(255);
    }
    out
}

/// Empaqueta los índices de `mesh` como `u32` little-endian (para
/// [`wgpu::IndexFormat::Uint32`]): `indices.len() * 4` bytes, orden preservado.
#[must_use]
pub fn pack_indices(mesh: &BlockMesh) -> Vec<u8> {
    let mut out = Vec::with_capacity(mesh.index_count() * 4);
    for &index in &mesh.indices {
        out.extend_from_slice(&index.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use lmesh::{MeshVertex, VERTEX_BYTES};

    use super::*;

    fn sample_mesh() -> BlockMesh {
        let mut mesh = BlockMesh::default();
        let mut v0 = MeshVertex::new([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0], 3, 14);
        v0.color = [96, 170, 64]; // verde césped: se verifica el empaquetado
        mesh.vertices.push(v0);
        mesh.vertices.push(MeshVertex::new(
            [1.5, -2.25, 3.125],
            [0.0, 1.0, 0.0],
            [0.25, 0.75],
            1,
            7,
        ));
        mesh.vertices.push(MeshVertex::new(
            [16.0, 8.0, 4.0],
            [0.0, 0.0, -1.0],
            [1.0, 0.0],
            0,
            0,
        ));
        // Índices de un quad: [b, b+1, b+2, b, b+2, b+3].
        mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
        mesh
    }

    #[test]
    fn stride_is_aligned_to_wgpu_vertex_alignment() {
        // wgpu 31 exige array_stride múltiplo de VERTEX_ALIGNMENT (= 4);
        // VERTEX_BYTES de lmesh (37) NO lo cumple → stride 40 con padding.
        assert_eq!(VERTEX_STRIDE % wgpu::VERTEX_ALIGNMENT, 0);
        assert_eq!(VERTEX_STRIDE as usize % 4, 0);
        assert!(VERTEX_STRIDE as usize > VERTEX_BYTES);
        assert_eq!(VERTEX_STRIDE as usize - VERTEX_BYTES, 3);
    }

    #[test]
    fn packed_length_is_exact() {
        let mesh = sample_mesh();
        let bytes = pack_vertices(&mesh, [0.0; 3]);
        assert_eq!(bytes.len(), mesh.vertex_count() * VERTEX_STRIDE as usize);
        assert_eq!(bytes.len(), 3 * 40);
        let indices = pack_indices(&mesh);
        assert_eq!(indices.len(), mesh.index_count() * 4);
        assert_eq!(indices.len(), 24);
    }

    /// Lee un `f32` little-endian en `offset` (helper de tests del layout GPU).
    fn gpu_f32(bytes: &[u8], offset: usize) -> f32 {
        f32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    }

    #[test]
    fn field_order_matches_the_gpu_layout() {
        // Layout de GPU (documentado en el módulo): posición..light en
        // 0..34 (prefijo exacto de to_bytes de lmesh), padding 34..36,
        // color Uint8x4 (rgb + alpha 255) en 36..40. El color va en 36 (no
        // 34) porque wgpu exige offsets de atributo múltiplos de 4.
        let mesh = sample_mesh();
        let bytes = pack_vertices(&mesh, [0.0; 3]);
        for (i, vertex) in mesh.vertices.iter().enumerate() {
            let start = i * VERTEX_STRIDE as usize;
            // Prefijo posición..light == los 34 primeros bytes de to_bytes.
            assert_eq!(
                &bytes[start..start + 34],
                &vertex.to_bytes()[..34],
                "vértice {i}: prefijo lmesh"
            );
            assert_eq!(bytes[start + 32], vertex.ao);
            assert_eq!(bytes[start + 33], vertex.light);
            // Padding a cero (34..36).
            assert_eq!(bytes[start + 34], 0, "padding 0");
            assert_eq!(bytes[start + 35], 0, "padding 1");
            // Color Uint8x4 en 36..40: rgb + alpha 255 fijo.
            assert_eq!(bytes[start + 36], vertex.color[0]);
            assert_eq!(bytes[start + 37], vertex.color[1]);
            assert_eq!(bytes[start + 38], vertex.color[2]);
            assert_eq!(bytes[start + 39], 255, "alpha del color");
        }
        // El color del vértice 0 (verde césped) viaja en 36..40.
        assert_eq!(bytes[36..40], [96, 170, 64, 255]);
        // Orden de campos verificable a mano (vértice 1: posición 1.5, -2.25,
        // 3.125 LE en 0..12; normal 0,1,0 en 12..24; uv 0.25,0.75 en 24..32).
        let start = VERTEX_STRIDE as usize;
        assert_eq!(&bytes[start..start + 4], &1.5f32.to_le_bytes());
        assert_eq!(&bytes[start + 4..start + 8], &(-2.25f32).to_le_bytes());
        assert_eq!(&bytes[start + 8..start + 12], &3.125f32.to_le_bytes());
        assert_eq!(&bytes[start + 12..start + 16], &0.0f32.to_le_bytes());
        assert_eq!(&bytes[start + 16..start + 20], &1.0f32.to_le_bytes());
        assert_eq!(&bytes[start + 20..start + 24], &0.0f32.to_le_bytes());
        assert_eq!(&bytes[start + 24..start + 28], &0.25f32.to_le_bytes());
        assert_eq!(&bytes[start + 28..start + 32], &0.75f32.to_le_bytes());
    }

    #[test]
    fn world_offset_is_added_to_position() {
        let mesh = sample_mesh();
        let offset = [16.0, -32.0, 48.0];
        let bytes = pack_vertices(&mesh, offset);
        // Parseo EXPLÍCITO del layout de GPU (el prefixo 0..34 coincide con
        // to_bytes, pero el color se movió a 36: from_bytes de lmesh ya no
        // sirve sobre el buffer empaquetado).
        for (i, vertex) in mesh.vertices.iter().enumerate() {
            let start = i * VERTEX_STRIDE as usize;
            for ((axis, pos), off) in vertex.position.iter().enumerate().zip(offset) {
                let parsed = gpu_f32(&bytes, start + axis * 4);
                assert!(
                    (parsed - (pos + off)).abs() < 1e-6,
                    "vértice {i} eje {axis}"
                );
            }
            for (axis, &normal_component) in vertex.normal.iter().enumerate() {
                assert_eq!(gpu_f32(&bytes, start + 12 + axis * 4), normal_component);
            }
            for (axis, &uv_component) in vertex.uv.iter().enumerate() {
                assert!((gpu_f32(&bytes, start + 24 + axis * 4) - uv_component).abs() < 1e-6);
            }
            assert_eq!(bytes[start + 32], vertex.ao);
            assert_eq!(bytes[start + 33], vertex.light);
            assert_eq!(bytes[start + 36..start + 39], vertex.color);
            assert_eq!(bytes[start + 39], 255);
        }
    }

    #[test]
    fn indices_are_u32_little_endian_in_order() {
        let mesh = sample_mesh();
        let bytes = pack_indices(&mesh);
        assert_eq!(bytes.len(), mesh.indices.len() * 4);
        for (i, &index) in mesh.indices.iter().enumerate() {
            let start = i * 4;
            let parsed = u32::from_le_bytes([
                bytes[start],
                bytes[start + 1],
                bytes[start + 2],
                bytes[start + 3],
            ]);
            assert_eq!(parsed, index, "índice {i}");
        }
        // Caso borde: el máximo u32 (no se trunca ni endianness invertida).
        let mut mesh = BlockMesh::default();
        mesh.indices.extend_from_slice(&[u32::MAX, 0, 1]);
        let bytes = pack_indices(&mesh);
        assert_eq!(bytes[0..4], u32::MAX.to_le_bytes());
        assert_eq!(bytes[0..4], [0xff, 0xff, 0xff, 0xff]);
    }

    #[test]
    fn empty_mesh_packs_to_empty() {
        let mesh = BlockMesh::default();
        assert!(mesh.is_empty());
        assert!(pack_vertices(&mesh, [0.0; 3]).is_empty());
        assert!(pack_indices(&mesh).is_empty());
        // Offset irrelevante con malla vacía.
        assert!(pack_vertices(&mesh, [1e6, -1e6, 0.0]).is_empty());
    }

    #[test]
    fn chunk_offset_scales_by_block_size() {
        assert_eq!(chunk_offset(V3S::ZERO), [0.0, 0.0, 0.0]);
        assert_eq!(chunk_offset(V3S::new(1, -2, 3)), [16.0, -32.0, 48.0]);
        assert_eq!(chunk_offset(V3S::new(-1, 0, 1)), [-16.0, 0.0, 16.0]);
        // Coherencia con MAP_BLOCK_SIZE.
        let size = MAP_BLOCK_SIZE as f32;
        let pos = V3S::new(5, 6, 7);
        assert_eq!(chunk_offset(pos), [5.0 * size, 6.0 * size, 7.0 * size]);
    }

    #[test]
    fn end_to_end_with_a_real_lmesh_block() {
        // Cadena completa lmap → lmesh → lrender: se malla un bloque real con
        // los contenidos de prueba de lmap y se empaqueta.
        use lcore::NodeId;
        use lmap::{ContentDefinitions, MapBlock, MapNode};
        use lmesh::mesh_block;

        let contents = ContentDefinitions::with_test_contents();
        let mut block = MapBlock::new();
        block
            .set_node(V3S::new(8, 8, 8), MapNode::new(NodeId(2)))
            .expect("coordenada en rango");

        // Nadie es opaco: las 6 caras del nodo de piedra se emiten. La luz
        // sale del nodo vecino (aquí oscura: el test verifica empaquetado).
        let mesh = mesh_block(&block, &contents, &|_x, _y, _z| false, &|_x, _y, _z| 0);
        assert_eq!(mesh.vertex_count(), 24);
        assert_eq!(mesh.index_count(), 36);

        let offset = chunk_offset(V3S::new(1, 0, 0));
        let vertices = pack_vertices(&mesh, offset);
        let indices = pack_indices(&mesh);
        assert_eq!(vertices.len(), 24 * VERTEX_STRIDE as usize);
        assert_eq!(indices.len(), 36 * 4);

        // El primer vértice del layout de GPU: posición desplazada al mundo
        // + campos intactos. Parseo EXPLÍCITO del stride 40 (el color vive en
        // 36..39 con alpha, no en el prefijo de lmesh: from_bytes no aplica
        // sobre el buffer empaquetado).
        let v0 = &mesh.vertices[0];
        for ((axis, pos), off) in v0.position.iter().enumerate().zip(offset) {
            assert!(
                (gpu_f32(&vertices, axis * 4) - (pos + off)).abs() < 1e-6,
                "eje {axis}"
            );
        }
        for (axis, &normal_component) in v0.normal.iter().enumerate() {
            assert_eq!(gpu_f32(&vertices, 12 + axis * 4), normal_component);
        }
        for (axis, &uv_component) in v0.uv.iter().enumerate() {
            assert!((gpu_f32(&vertices, 24 + axis * 4) - uv_component).abs() < 1e-6);
        }
        assert_eq!(vertices[32], v0.ao);
        assert_eq!(vertices[33], v0.light);
        // El color horneado por mesh_block (color del contenido de prueba).
        assert_eq!(vertices[36..39], v0.color);
        assert_eq!(vertices[39], 255, "alpha del Uint8x4");
        // Los índices preservan el patrón de quad de lmesh
        // [b, b+1, b+2, b, b+2, b+3]: el quad 0 (base b = 0) y el quad 1
        // (base b = 4, el segundo quad de la primera cara).
        let first_quad: Vec<u32> = indices[..24]
            .chunks(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        assert_eq!(first_quad, vec![0, 1, 2, 0, 2, 3]);
        let second_quad: Vec<u32> = indices[24..48]
            .chunks(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        assert_eq!(second_quad, vec![4, 5, 6, 4, 6, 7]);
    }
}
