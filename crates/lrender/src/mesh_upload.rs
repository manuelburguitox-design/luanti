//! De [`BlockMesh`] (lmesh) a bytes de GPU.
//!
//! Lógica **pura** (testeable headless: la CI la ejecuta sin GPU). `lmesh`
//! entrega la malla de un bloque en coordenadas **locales** (el nodo
//! `(x, y, z)` ocupa `[x, x+1]³`, ver `crates/lmesh/src/mesh.rs`); para
//! dibujar un chunk en el mundo hay que desplazar sus vértices por el offset
//! del bloque (`16 · pos`, ver [`chunk_offset`] — se hornea en los vértices
//! al subir, así no hace falta una matriz model por chunk).
//!
//! # Layout de vértice en GPU (stride 36, NO 34)
//!
//! `lmesh` serializa cada vértice a [`lmesh::VERTEX_BYTES`] = **34** bytes
//! little-endian sin padding (layout documentado en `crates/lmesh/src/vertex.rs`):
//!
//! ```text
//! offset  0..12 : position (3 × f32 LE)
//! offset 12..24 : normal   (3 × f32 LE)
//! offset 24..32 : uv       (2 × f32 LE)
//! offset     32 : ao       (u8)
//! offset     33 : light    (u8)
//! ```
//!
//! Pero wgpu exige que `VertexBufferLayout::array_stride` sea múltiplo de
//! `wgpu::VERTEX_ALIGNMENT` = **4** (fuente: wgpu 31.0.1, `wgpu-types`
//! `src/lib.rs`, `VERTEX_ALIGNMENT: BufferAddress = 4`; el doc de
//! `VertexBufferLayout::array_stride` lo reitera). 34 NO es múltiplo de 4,
//! así que [`pack_vertices`] empaqueta **36** bytes por vértice: los 34 de
//! `lmesh` tal cual + 2 bytes de padding a cero. Los offsets de atributo se
//! conservan (posición 0, normal 12, uv 24, ao 32, light 33); el padding no
//! se pisa.
//!
//! `MeshVertex` es un tipo foráneo (de `lmesh`): no puede implantar
//! `bytemuck::Pod` aquí (orphan rule), así que el empaquetado usa
//! [`lmesh::MeshVertex::to_bytes`] (la API pública de serialización de lmesh)
//! y rellena a mano. *Reporte al orquestador*: convendría que `lmesh`
//! expusiera un layout de GPU alineado (p. ej. `GPU_VERTEX_BYTES = 36` con
//! padding documentado) o `repr(C)` + `bytemuck` en su propio crate.
//!
//! # Índices
//!
//! [`lmesh::BlockMesh::indices`] son `u32` (6 por quad:
//! `[b, b+1, b+2, b, b+2, b+3]`, garantía de orden de lmesh); se suben tal
//! cual como `u32` little-endian ([`wgpu::IndexFormat::Uint32`]).

use lcore::{MAP_BLOCK_SIZE, V3S};
use lmesh::BlockMesh;

/// Stride del buffer de vértices en GPU: 36 bytes = [`lmesh::VERTEX_BYTES`] (34, el
/// layout de `lmesh`) + 2 de padding, múltiplo de `wgpu::VERTEX_ALIGNMENT`
/// (4). Ver la documentación del módulo.
pub const VERTEX_STRIDE: u64 = 36;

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
/// [`lmesh::VERTEX_BYTES`] = 34 de [`lmesh::MeshVertex::to_bytes`] (posición con el
/// offset ya aplicado, normal, uv, ao, light) + 2 bytes de padding a cero.
/// Una malla vacía produce un `Vec` vacío (el llamador no sube buffers de
/// tamaño cero; ver [`crate::gpu::ChunkMeshes::upload_chunk`]).
#[must_use]
pub fn pack_vertices(mesh: &BlockMesh, world_offset: [f32; 3]) -> Vec<u8> {
    let mut out = Vec::with_capacity(mesh.vertex_count() * VERTEX_STRIDE as usize);
    for vertex in &mesh.vertices {
        // Layout de lmesh (34 bytes, LE, sin padding): posición, normal, uv,
        // ao, light. Se reescribe la posición con el offset de mundo.
        let mut bytes = vertex.to_bytes();
        for axis in 0..3 {
            let world = vertex.position[axis] + world_offset[axis];
            let start = axis * 4;
            bytes[start..start + 4].copy_from_slice(&world.to_le_bytes());
        }
        out.extend_from_slice(&bytes);
        // Padding a stride 36 (múltiplo de wgpu::VERTEX_ALIGNMENT = 4).
        out.extend_from_slice(&[0, 0]);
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
        mesh.vertices.push(MeshVertex::new(
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0],
            3,
            14,
        ));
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
        // VERTEX_BYTES de lmesh (34) NO lo cumple → stride 36 con padding.
        assert_eq!(VERTEX_STRIDE % wgpu::VERTEX_ALIGNMENT, 0);
        assert_eq!(VERTEX_STRIDE as usize % 4, 0);
        assert!(VERTEX_STRIDE as usize > VERTEX_BYTES);
        assert_eq!(VERTEX_STRIDE as usize - VERTEX_BYTES, 2);
    }

    #[test]
    fn packed_length_is_exact() {
        let mesh = sample_mesh();
        let bytes = pack_vertices(&mesh, [0.0; 3]);
        assert_eq!(bytes.len(), mesh.vertex_count() * VERTEX_STRIDE as usize);
        assert_eq!(bytes.len(), 3 * 36);
        let indices = pack_indices(&mesh);
        assert_eq!(indices.len(), mesh.index_count() * 4);
        assert_eq!(indices.len(), 24);
    }

    #[test]
    fn field_order_matches_lmesh_layout() {
        let mesh = sample_mesh();
        let bytes = pack_vertices(&mesh, [0.0; 3]);
        // Cada vértice: los 34 primeros bytes == to_bytes() de lmesh.
        for (i, vertex) in mesh.vertices.iter().enumerate() {
            let start = i * VERTEX_STRIDE as usize;
            assert_eq!(
                &bytes[start..start + VERTEX_BYTES],
                &vertex.to_bytes(),
                "vértice {i}: layout lmesh"
            );
            // Padding a cero.
            assert_eq!(bytes[start + 32], vertex.ao);
            assert_eq!(bytes[start + 33], vertex.light);
            assert_eq!(bytes[start + 34], 0, "padding 0");
            assert_eq!(bytes[start + 35], 0, "padding 1");
        }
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
        // Round-trip por MeshVertex::from_bytes (los 34 primeros bytes de
        // cada vértice): la posición es la original + offset.
        for (i, vertex) in mesh.vertices.iter().enumerate() {
            let start = i * VERTEX_STRIDE as usize;
            let parsed = MeshVertex::from_bytes(&bytes[start..start + VERTEX_BYTES])
                .expect("chunk de 34 bytes");
            for axis in 0..3 {
                assert!(
                    (parsed.position[axis] - (vertex.position[axis] + offset[axis])).abs() < 1e-6,
                    "vértice {i} eje {axis}"
                );
            }
            // El resto de campos intactos.
            assert_eq!(parsed.normal, vertex.normal);
            assert_eq!(parsed.uv, vertex.uv);
            assert_eq!(parsed.ao, vertex.ao);
            assert_eq!(parsed.light, vertex.light);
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

        // El primer vértice round-tripea con su posición desplazada al mundo.
        let parsed = MeshVertex::from_bytes(&vertices[..VERTEX_BYTES]).expect("chunk");
        assert_eq!(parsed.normal, mesh.vertices[0].normal);
        assert_eq!(parsed.ao, mesh.vertices[0].ao);
        assert_eq!(parsed.light, mesh.vertices[0].light);
        for axis in 0..3 {
            assert!(
                (parsed.position[axis] - (mesh.vertices[0].position[axis] + offset[axis])).abs()
                    < 1e-6,
                "eje {axis}"
            );
        }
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
