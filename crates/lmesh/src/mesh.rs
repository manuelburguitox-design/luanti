//! Malla de un bloque: [`mesh_block`], [`mesh_blocks_parallel`] y
//! [`BlockMesh`].
//!
//! # Algoritmo
//!
//! [`mesh_block`] recorre los 4096 nodos del [`MapBlock`] en orden de índice
//! lineal (`(z * 16 + y) * 16 + x`, el orden de almacenamiento de `lmap`; Z
//! es el eje exterior) y, por cada nodo **dibujable**, evalúa sus seis caras
//! en el orden fijo [`Face::ORDER`] (`+x, -x, +y, -y, +z, -z`). Una cara se
//! emite como un quad (2 triángulos, 4 vértices + 6 índices) salvo que el
//! closure `opaque_at` indique que el nodo vecino es opaco.
//!
//! Un nodo se dibuja solo si su contenido está **registrado** en
//! [`ContentDefinitions`] y su [`DrawType`] no es [`DrawType::Air`]. Los
//! contenidos NO registrados (incluido [`lcore::NodeId::IGNORE`]) no se
//! dibujan: son "huecos" que los vecinos opacos tapan (mismo default seguro
//! que `llight::is_opaque_from_contents`: no registrado → opaco).
//!
//! # Culling (subset documentado)
//!
//! * La opacidad la decide por completo el closure `opaque_at`, que recibe
//!   coordenadas **locales del bloque en el rango -1..=16** (lmesh nunca
//!   consulta fuera de ese rango) y resuelve la adyacencia —incluidos los
//!   nodos de bloques vecinos— quien lo aporta el llamador.
//! * Semántica esperada del closure (documentada, no impuesta): opaco =
//!   contenido registrado `solid`; no registrado → opaco (default seguro,
//!   mismo criterio que `llight::is_opaque_from_contents`).
//! * Subset: solo se distingue aire vs. resto. Matices de drawtype
//!   (glasslike, superficies de fluidos, nodeboxes, plantas, antorchas...)
//!   son trabajo futuro: hoy todo contenido registrado no-aire emite un
//!   cubo completo de 6 caras.
//!
//! # Oclusión ambiental (AO)
//!
//! Estilo Luanti, por vértice: los 3 oclusores de un vértice son los dos
//! vecinos de lado y la esquina, en la capa del nodo vecino de la cara
//! (el plano desplazado un paso en la normal). Nivel 0..=3:
//!
//! * ambos lados oclusores → `0` (plenamente ocluido, la esquina más oscura);
//! * si no, `3 - (lado1 + lado2 + esquina)` (1, 2 o 3 oclusores).
//!
//! Los oclusores se consultan con `opaque_at` (mismo closure del culling),
//! por lo que también pueden caer en bloques vecinos.
//!
//! # Orden determinista (garantía)
//!
//! Dos llamadas con la misma entrada producen mallas idénticas:
//!
//! * nodos en orden de índice lineal (Z exterior, X interior);
//! * caras por nodo en [`Face::ORDER`];
//! * vértices por cara en el orden de [`FACE_CORNERS`] (v0..v3);
//! * índices por quad: `[b, b+1, b+2, b, b+2, b+3]` (dos triángulos que
//!   comparten la diagonal v0-v2), con `b` = primer vértice del quad.
//!
//! El winding de cada quad es antihorario visto desde el exterior de la cara
//! (el producto cruz de las aristas v0→v1 y v0→v2 apunta en la normal de la
//! cara); testeado en `corner_tables_have_correct_winding`.
//!
//! # Geometría
//!
//! El nodo local `(x, y, z)` ocupa el cubo `[x, x+1] × [y, y+1] × [z, z+1]`
//! (las posiciones de los vértices son enteros de bloque convertidos a
//! `f32`). Las uv son el cuadrado unidad de la cara (v0..v3 en el orden de
//! [`FACE_UVS`]); en las caras laterales, `v` crece hacia +Y (la textura
//! queda derecha). El atlas de texturas y el mapeo uv→atlas son de la ola 3.
//!
//! # Luz
//!
//! [`MeshVertex::light`] es el nibble diurno de `param1` del nodo
//! (`param1 & 0x0f`, clamp a [`LIGHT_MAX`]); los cuatro vértices de una cara
//! comparten la luz del nodo (sin suavizado por vértice en este subset). El
//! layout de `param1` está verificado en `src/mapnode.h` upstream (luz diurna
//! en bits 0..3) y replica `llight::unpack_param1_day`; `lmesh` NO depende de
//! `llight`.

use rayon::prelude::*;

use lcore::{MAP_BLOCK_SIZE, V3S};
use lmap::{ContentDefinitions, DrawType, MapBlock};

use crate::face::Face;
use crate::vertex::{MeshVertex, LIGHT_MAX, MAX_AO};

/// Lado del bloque en nodos (16), de [`lcore::MAP_BLOCK_SIZE`].
const SIZE: usize = MAP_BLOCK_SIZE as usize;

/// Esquinas del cubo del nodo para cada cara, en el orden de emisión
/// v0..v3, indexadas por [`Face::index`].
///
/// Desplazamientos dentro del cubo `[0,1]³` del nodo: la cara `+x` vive en
/// el plano `x+1`, etc. El orden de cada cara da el winding antihorario
/// visto desde el exterior (verificado por test con el producto cruz).
const FACE_CORNERS: [[[i16; 3]; 4]; 6] = [
    // PlusX
    [[1, 0, 0], [1, 1, 0], [1, 1, 1], [1, 0, 1]],
    // MinusX
    [[0, 0, 1], [0, 1, 1], [0, 1, 0], [0, 0, 0]],
    // PlusY
    [[0, 1, 0], [0, 1, 1], [1, 1, 1], [1, 1, 0]],
    // MinusY
    [[0, 0, 0], [1, 0, 0], [1, 0, 1], [0, 0, 1]],
    // PlusZ
    [[0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]],
    // MinusZ
    [[1, 0, 0], [0, 0, 0], [0, 1, 0], [1, 1, 0]],
];

/// uv de cada vértice de cada cara, indexadas como [`FACE_CORNERS`].
///
/// Cuadrado unidad por cara (el atlas es de la ola 3). En las caras laterales
/// `v` crece hacia +Y; el sentido de `u` por cara está fijado por esta tabla
/// (y testeado como CCW en el espacio uv, coherente con el winding 3D).
const FACE_UVS: [[[f32; 2]; 4]; 6] = [
    // PlusX
    [[1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]],
    // MinusX
    [[1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]],
    // PlusY
    [[1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]],
    // MinusY
    [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
    // PlusZ
    [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
    // MinusZ
    [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
];

/// Malla de triángulos de un bloque: vértices + índices.
///
/// Los índices referencian `vertices` (índices `u32`); la ola 3 puede
/// subirlos como index buffer tal cual. [`MeshVertex::to_bytes`] da el
/// stride de los vértices para la GPU.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockMesh {
    /// Vértices de la malla, en el orden determinista documentado en el
    /// módulo (cuads por cara en [`Face::ORDER`], v0..v3 por quad).
    pub vertices: Vec<MeshVertex>,
    /// Índices de triángulos (6 por quad: `[b, b+1, b+2, b, b+2, b+3]`).
    pub indices: Vec<u32>,
}

impl BlockMesh {
    /// ¿La malla no contiene geometría (ni vértices ni índices)?
    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty() && self.indices.is_empty()
    }

    /// Número de vértices.
    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    /// Número de índices (múltiplo de 6; cada quad aporta 2 triángulos).
    pub fn index_count(&self) -> usize {
        self.indices.len()
    }
}

/// Luz del nodo para la malla: nibble diurno de `param1` (bits 0..3),
/// clamp a [`LIGHT_MAX`].
///
/// Replica `unpack_param1_day` de `llight` (`param1 & 0x0f`, layout verificado
/// en `src/mapnode.h` upstream); `lmesh` no depende de `llight`, así que la
/// extracción se hace aquí y se documenta. El nibble admite 0..=15; el 15
/// (reservado a `LIGHT_SUN` en upstream) se clamp a [`LIGHT_MAX`] = 14.
fn node_light(param1: u8) -> u8 {
    (param1 & 0x0f).min(LIGHT_MAX)
}

/// Los 3 oclusores de AO de un vértice, como desplazamientos relativos al
/// nodo: `(lado1, lado2, esquina)`, en la capa del vecino de la cara.
///
/// `corner` es el desplazamiento de la esquina del vértice dentro del cubo
/// del nodo (componentes 0/1, de [`FACE_CORNERS`]). En cada eje tangente a la
/// cara, el signo `2 * corner - 1` elige el lado del vecino (0 → -1, 1 → +1).
fn ao_offsets(face: Face, corner: [i16; 3]) -> ([i16; 3], [i16; 3], [i16; 3]) {
    let normal = face.neighbor_offset();
    // Los dos ejes tangentes (los que la normal no atraviesa), en orden.
    let mut tangents = [0usize; 2];
    let mut count = 0;
    for (axis, &component) in normal.iter().enumerate() {
        if component == 0 {
            tangents[count] = axis;
            count += 1;
        }
    }
    debug_assert_eq!(count, 2, "una cara axial tiene dos ejes tangentes");
    let (b, c) = (tangents[0], tangents[1]);
    let tb = 2 * corner[b] - 1;
    let tc = 2 * corner[c] - 1;

    let mut side1 = normal;
    side1[b] += tb;
    let mut side2 = normal;
    side2[c] += tc;
    let mut occluder = normal;
    occluder[b] += tb;
    occluder[c] += tc;
    (side1, side2, occluder)
}

/// Nivel de AO de un vértice (0..=[`MAX_AO`], estilo Luanti).
///
/// Ambos lados oclusores → 0; si no, `MAX_AO - (número de oclusores)`. El
/// caso "ambos lados" acota los oclusores restantes a ≤ 2, así que la resta
/// nunca desborda.
fn vertex_ao(side1: bool, side2: bool, corner: bool) -> u8 {
    if side1 && side2 {
        return 0;
    }
    let occluders = u8::from(side1) + u8::from(side2) + u8::from(corner);
    MAX_AO - occluders
}

/// Genera la malla de un bloque.
///
/// # Contrato de `opaque_at`
///
/// * Recibe coordenadas **locales del bloque** con cualquier componente en
///   `-1..=16`: lmesh consulta el vecino de cada cara y los 3 oclusores de AO
///   de cada vértice, y nunca sale de ese rango (testeado).
/// * El llamador resuelve la adyacencia (bloques vecinos vía su `Map`, o un
///   default seguro). Semántica esperada: opaco = contenido registrado
///   `solid`; no registrado → opaco.
/// * El closure se comparte por referencia; [`mesh_block`] es serial. Para
///   lotes entre bloques usa [`mesh_blocks_parallel`] (que exige `Sync`).
///
/// # Ejemplo
///
/// ```
/// use lcore::{NodeId, V3S};
/// use lmap::{ContentDefinitions, MapBlock, MapNode};
/// use lmesh::mesh_block;
///
/// let contents = ContentDefinitions::with_test_contents();
/// let mut block = MapBlock::new();
/// for z in 0..16i16 {
///     for y in 0..16i16 {
///         for x in 0..16i16 {
///             block
///                 .set_node(V3S::new(x, y, z), MapNode::new(NodeId(1)))
///                 .unwrap();
///         }
///     }
/// }
/// block.set_node(V3S::new(8, 8, 8), MapNode::new(NodeId(2))).unwrap();
///
/// // Nadie es opaco: las 6 caras del nodo de piedra se emiten. La luz de
/// // las caras sale del nodo vecino (aquí: todo oscuro, el doctest solo
/// // verifica geometría).
/// let mesh = mesh_block(&block, &contents, &|_x, _y, _z| false, &|_x, _y, _z| 0);
/// assert_eq!(mesh.vertex_count(), 24); // 6 caras × 4 vértices
/// assert_eq!(mesh.index_count(), 36); // 6 caras × 6 índices
/// ```
/// # Luz de las caras (contrato de `neighbor_light_at`)
///
/// Cada cara se ilumina con la luz del **nodo al que la cara mira hacia
/// afuera** (el vecino no opaco), NO con la del nodo sólido que la porta:
/// así lo hace upstream (`src/client/mapblock_mesh.cpp`: las caras del
/// cliente se iluminan con la luz del nodo adyacente visible) y así DEBE
/// ser, porque en el modelo de luz de Luanti/`llight` los nodos opacos
/// nunca llevan luz (`propagate_light` los deja en `param1 = 0`: la luz
/// solar vive en el aire/agua). Hornear la luz del nodo sólido pintaba el
/// terreno NEGRO aun con el sol a tope (bug del smoke del emulador,
/// 2026-12-19).
///
/// `neighbor_light_at(x, y, z)` devuelve el `param1` del vecino en esas
/// coordenadas LOCALES (pueden caer fuera de 0..16: el llamador resuelve
/// la adyacencia cruzada entre chunks contra su réplica —ver
/// `WorldState::mesh_chunk`—; ausente/no disponible → 0). Aquí se extrae
/// el nibble diurno ([`node_light`]).
pub fn mesh_block(
    block: &MapBlock,
    contents: &ContentDefinitions,
    opaque_at: &dyn Fn(i16, i16, i16) -> bool,
    neighbor_light_at: &dyn Fn(i16, i16, i16) -> u8,
) -> BlockMesh {
    let mut mesh = BlockMesh::default();
    for (index, &node) in block.nodes().iter().enumerate() {
        // Un nodo se dibuja solo si su contenido está registrado y no es
        // aire. No registrado (incluido IGNORE): no se dibuja (default
        // seguro; los vecinos opacos ya tapan el hueco).
        let Ok(definition) = contents.get(node.content()) else {
            continue;
        };
        if definition.drawtype == DrawType::Air {
            continue;
        }

        // Coordenadas locales del nodo (índice lineal (z * 16 + y) * 16 + x).
        let x = (index % SIZE) as i16;
        let y = ((index / SIZE) % SIZE) as i16;
        let z = (index / (SIZE * SIZE)) as i16;
        // Color plano del contenido (sustituto v1 de texturas): se hornea en
        // cada vértice del nodo (fase 7a — el propietario pidió colores).
        let color = definition.color;

        for &face in Face::ORDER.iter() {
            // Culling de la cara: el vecino opaco la oculta.
            let offset = face.neighbor_offset();
            if opaque_at(x + offset[0], y + offset[1], z + offset[2]) {
                continue;
            }
            // La cara se ilumina con el nodo al que mira afuera (ver el
            // contrato de `neighbor_light_at` en la doc del módulo).
            let light = node_light(neighbor_light_at(
                x + offset[0],
                y + offset[1],
                z + offset[2],
            ));

            // Quad: 4 vértices (v0..v3) + 6 índices (2 triángulos).
            let base = mesh.vertices.len() as u32;
            for corner_index in 0..4 {
                let corner = FACE_CORNERS[face.index()][corner_index];
                let (side1, side2, occluder) = ao_offsets(face, corner);
                let ao = vertex_ao(
                    opaque_at(x + side1[0], y + side1[1], z + side1[2]),
                    opaque_at(x + side2[0], y + side2[1], z + side2[2]),
                    opaque_at(x + occluder[0], y + occluder[1], z + occluder[2]),
                );
                let mut vertex = MeshVertex::new(
                    [x + corner[0], y + corner[1], z + corner[2]].map(|value| value as f32),
                    face.normal(),
                    FACE_UVS[face.index()][corner_index],
                    ao,
                    light,
                );
                vertex.color = color;
                mesh.vertices.push(vertex);
            }
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    mesh
}

/// Malla varios bloques en paralelo (rayon), **preservando el orden de
/// entrada**: el resultado posición `i` corresponde a `pairs[i]`.
///
/// Equivalente a llamar [`mesh_block`] bloque a bloque en secuencial
/// (testeado); el paralelismo es entre bloques, sin compartir estado
/// mutable.
///
/// # Desviación documentada del contrato: `+ Sync`
///
/// El contrato pedía `opaque_at: &dyn Fn(i16, i16, i16) -> bool`, pero rayon
/// comparte el closure entre hilos, y `&dyn Fn` a secas no es `Sync` (los
/// trait objects solo son `Send`/`Sync` si se declara). La firma real es por
/// tanto `&(dyn Fn(i16, i16, i16) -> bool + Sync)`. Las closures y funciones
/// concretas (lo normal) satisfacen `Sync` automáticamente y se coerción
/// igual que el contrato pedía; solo falla quien guarde un `&dyn Fn` sin
/// `Sync` (que tampoco podría compartirse entre hilos).
///
/// # Nota sobre las posiciones
///
/// `opaque_at` recibe solo coordenadas locales del bloque (ver
/// [`mesh_block`]); la posición `V3S` de cada par no se le pasa al closure.
/// Quien necesite resolver la adyacencia contra el `Map` global por bloque
/// debe mallar un bloque por llamada (o usar un closure independiente por
/// bloque, como hace [`mesh_block`]).
pub fn mesh_blocks_parallel(
    pairs: &[(V3S, &MapBlock)],
    contents: &ContentDefinitions,
    opaque_at: &(dyn Fn(i16, i16, i16) -> bool + Sync),
    neighbor_light_at: &(dyn Fn(i16, i16, i16) -> u8 + Sync),
) -> Vec<BlockMesh> {
    pairs
        .par_iter()
        .map(|&(_position, block)| mesh_block(block, contents, opaque_at, neighbor_light_at))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use lcore::{NodeId, V3S};
    use lmap::{ContentDefinition, ContentDefinitions, DrawType, MapBlock, MapNode};

    use crate::vertex::VERTEX_BYTES;

    use super::*;

    // Contenidos del registro de prueba de lmap (content.rs):
    // air = 1 (DrawType::Air), stone = 2 (sólido), glass = 5 (Glasslike).
    const AIR: NodeId = NodeId(1);
    const STONE: NodeId = NodeId(2);
    const GLASS: NodeId = NodeId(5);

    fn defs() -> ContentDefinitions {
        ContentDefinitions::with_test_contents()
    }

    fn set(block: &mut MapBlock, x: i16, y: i16, z: i16, content: NodeId) {
        block
            .set_node(V3S::new(x, y, z), MapNode::new(content))
            .unwrap();
    }

    fn fill(block: &mut MapBlock, content: NodeId) {
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    set(block, x, y, z, content);
                }
            }
        }
    }

    fn air_block() -> MapBlock {
        let mut block = MapBlock::new();
        fill(&mut block, AIR);
        block
    }

    /// Bloque mixto determinista (LCG, misma idea que los tests de llight):
    /// ~50 % piedra, ~50 % aire, siempre con piedra en los planos frontera
    /// (garantiza caras emitidas en los tests de determinismo).
    fn mixed_block(seed: u32) -> MapBlock {
        let mut block = MapBlock::new();
        let mut state = seed.wrapping_mul(2654435761) | 1;
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    let content = if state.is_multiple_of(2) { STONE } else { AIR };
                    set(&mut block, x, y, z, content);
                }
            }
        }
        block
    }

    /// Callback de luz para tests de un solo bloque: lee el `param1` del
    /// vecino dentro del MISMO bloque (fuera de 0..16 → 0: sin datos). El
    /// contrato real de adyacencia cruzada entre chunks vive en
    /// `WorldState::mesh_chunk` (landroid).
    fn block_light(block: &MapBlock) -> impl Fn(i16, i16, i16) -> u8 + Sync + '_ {
        move |x: i16, y: i16, z: i16| -> u8 {
            block
                .get_node(V3S::new(x, y, z))
                .map(|node| node.param1)
                .unwrap_or(0)
        }
    }

    /// Producto cruz de desplazamientos i16 (para verificar el winding).
    fn cross_i(a: [i16; 3], b: [i16; 3]) -> [i32; 3] {
        [
            (a[1] as i32) * (b[2] as i32) - (a[2] as i32) * (b[1] as i32),
            (a[2] as i32) * (b[0] as i32) - (a[0] as i32) * (b[2] as i32),
            (a[0] as i32) * (b[1] as i32) - (a[1] as i32) * (b[0] as i32),
        ]
    }

    #[test]
    fn single_node_in_air_block_emits_six_faces() {
        let contents = defs();
        let mut block = air_block();
        set(&mut block, 8, 8, 8, STONE);

        // Nadie es opaco: las 6 caras del único nodo se emiten.
        let mesh = mesh_block(
            &block,
            &contents,
            &|_x: i16, _y: i16, _z: i16| false,
            &block_light(&block),
        );
        assert_eq!(mesh.vertex_count(), 24); // 6 caras × 4 vértices
        assert_eq!(mesh.index_count(), 36); // 6 caras × 6 índices

        // Cada cara aporta exactamente 4 vértices con su normal.
        for face in Face::ORDER {
            let count = mesh
                .vertices
                .iter()
                .filter(|vertex| vertex.normal == face.normal())
                .count();
            assert_eq!(count, 4, "cara {face:?}");
        }

        // Orden de emisión: un quad por cara en Face::ORDER, con índices
        // [b, b+1, b+2, b, b+2, b+3].
        for (quad_index, quad) in mesh.indices.chunks(6).enumerate() {
            let base = (quad_index * 4) as u32;
            assert_eq!(
                quad,
                &[base, base + 1, base + 2, base, base + 2, base + 3][..],
                "quad {quad_index}"
            );
        }

        // Todos los vértices dentro del cubo del nodo (8..9).
        for vertex in &mesh.vertices {
            for axis in 0..3 {
                assert!(
                    (8.0..=9.0).contains(&vertex.position[axis]),
                    "posición {:?}",
                    vertex.position
                );
            }
        }
    }

    #[test]
    fn fully_solid_block_is_empty() {
        let contents = defs();
        let mut block = MapBlock::new();
        fill(&mut block, STONE);
        // Todos los vecinos (dentro y fuera del bloque) son opacos:
        // todas las caras quedan culled.
        let mesh = mesh_block(
            &block,
            &contents,
            &|_x: i16, _y: i16, _z: i16| true,
            &block_light(&block),
        );
        assert!(mesh.is_empty());
        assert_eq!(mesh.vertex_count(), 0);
        assert_eq!(mesh.index_count(), 0);
    }

    #[test]
    fn stone_layer_with_air_above_emits_boundary_faces() {
        let contents = defs();
        let mut block = MapBlock::new();
        fill(&mut block, AIR);
        // Piedra en y = 0..=7, aire arriba.
        for z in 0..16i16 {
            for x in 0..16i16 {
                for y in 0..8i16 {
                    set(&mut block, x, y, z, STONE);
                }
            }
        }
        // Opaco exactamente donde hay piedra (el exterior del bloque se
        // resuelve por la y, así las caras inferiores también se emiten).
        let mesh = mesh_block(
            &block,
            &contents,
            &|_x: i16, y: i16, _z: i16| (0..=7).contains(&y),
            &block_light(&block),
        );

        // Caras emitidas: 256 arriba (y=7 → vecino y=8, aire) + 256 abajo
        // (y=0 → vecino y=-1, no opaco). Los laterales quedan culled (el
        // vecino lateral está en y 0..=7 → opaco).
        assert_eq!(mesh.vertex_count(), 2048); // 512 caras × 4 vértices
        assert_eq!(mesh.index_count(), 3072); // 512 caras × 6 índices

        let mut top = 0;
        let mut bottom = 0;
        for vertex in &mesh.vertices {
            assert_eq!(vertex.normal[0], 0.0);
            assert_eq!(vertex.normal[2], 0.0);
            if vertex.normal[1] == 1.0 {
                assert_eq!(vertex.position[1], 8.0); // plano superior de la capa
                top += 1;
            } else {
                assert_eq!(vertex.normal[1], -1.0);
                assert_eq!(vertex.position[1], 0.0); // plano inferior
                bottom += 1;
            }
        }
        assert_eq!(top, 1024); // 256 caras × 4 vértices
        assert_eq!(bottom, 1024);
    }

    #[test]
    fn ambient_occlusion_darkens_corners_with_occluders() {
        let contents = defs();
        let mut block = air_block();
        set(&mut block, 8, 8, 8, STONE);

        // Dos celdas opacas junto a la cara +x del nodo (plano x=9):
        // (9,7,8) y (9,8,7). La cara +x se emite (su vecino (9,8,8) no es
        // opaco) y el vértice (9,8,8) tiene ambos lados oclusores.
        let mesh = mesh_block(
            &block,
            &contents,
            &|x: i16, y: i16, z: i16| (x == 9 && y == 7 && z == 8) || (x == 9 && y == 8 && z == 7),
            &block_light(&block),
        );

        // La cara +x aporta 4 vértices.
        let plus_x: Vec<&MeshVertex> = mesh
            .vertices
            .iter()
            .filter(|vertex| vertex.normal == [1.0, 0.0, 0.0])
            .collect();
        assert_eq!(plus_x.len(), 4);

        // Vértice (9,8,8): lados (9,7,8) y (9,8,7) oclusores → AO 0.
        // `clone` barato (el Vec son 4 referencias) para no mover `plus_x`
        // antes del segundo `find` de abajo (E0382).
        let dark = plus_x
            .clone()
            .into_iter()
            .find(|vertex| vertex.position == [9.0, 8.0, 8.0])
            .copied()
            .expect("falta el vértice (9,8,8)");
        assert_eq!(dark.ao, 0);

        // Vértice libre (9,9,9): sin oclusores → AO 3 (máximo).
        let free = plus_x
            .into_iter()
            .find(|vertex| vertex.position == [9.0, 9.0, 9.0])
            .copied()
            .expect("falta el vértice (9,9,9)");
        assert_eq!(free.ao, MAX_AO);

        // El contrato: esquina ocluida < vértice libre.
        assert!(dark.ao < free.ao);
    }

    #[test]
    fn vertex_ao_levels() {
        // Ambos lados oclusores → 0 (la esquina es irrelevante).
        assert_eq!(vertex_ao(true, true, false), 0);
        assert_eq!(vertex_ao(true, true, true), 0);
        // Un lado + esquina → 1.
        assert_eq!(vertex_ao(true, false, true), 1);
        assert_eq!(vertex_ao(false, true, true), 1);
        // Un solo oclusor → 2.
        assert_eq!(vertex_ao(true, false, false), 2);
        assert_eq!(vertex_ao(false, true, false), 2);
        // Sin oclusores → 3.
        assert_eq!(vertex_ao(false, false, false), MAX_AO);
    }

    #[test]
    fn mesh_vertices_round_trip_through_bytes() {
        let contents = defs();
        let mut block = air_block();
        set(&mut block, 8, 8, 8, STONE);
        let mesh = mesh_block(
            &block,
            &contents,
            &|_x: i16, _y: i16, _z: i16| false,
            &block_light(&block),
        );

        // Blob de GPU: vértices concatenados, stride VERTEX_BYTES.
        let mut blob = Vec::new();
        for vertex in &mesh.vertices {
            blob.extend_from_slice(&vertex.to_bytes());
        }
        assert_eq!(blob.len(), mesh.vertex_count() * VERTEX_BYTES);

        let parsed: Vec<MeshVertex> = blob
            .chunks(VERTEX_BYTES)
            .map(|chunk| MeshVertex::from_bytes(chunk).expect("chunk completo"))
            .collect();
        assert_eq!(parsed, mesh.vertices);
    }

    #[test]
    fn mesh_is_deterministic_across_calls() {
        let contents = defs();
        let block = mixed_block(42);
        let opaque = |x: i16, y: i16, z: i16| (x * 3 + y * 5 + z * 7) % 11 == 0;

        let first = mesh_block(&block, &contents, &opaque, &block_light(&block));
        let second = mesh_block(&block, &contents, &opaque, &block_light(&block));
        assert_eq!(first, second, "dos llamadas idénticas → mallas iguales");
        // Invariante estructural: cada quad aporta 4 vértices y 6 índices.
        assert_eq!(
            first.index_count(),
            first.vertex_count() / 4 * 6,
            "índices coherentes con vértices"
        );
        assert!(!first.is_empty(), "el bloque mixto debe mallar de verdad");
    }

    #[test]
    fn opaque_at_is_queried_for_neighbors_outside_the_block() {
        let contents = defs();
        let mut block = air_block();
        set(&mut block, 0, 0, 0, STONE);
        set(&mut block, 15, 15, 15, STONE);

        let queries = RefCell::new(Vec::new());
        let mesh = mesh_block(
            &block,
            &contents,
            &|x: i16, y: i16, z: i16| {
                queries.borrow_mut().push((x, y, z));
                false
            },
            &block_light(&block),
        );
        // 2 nodos × 6 caras × 4 vértices (nadie es opaco).
        assert_eq!(mesh.vertex_count(), 48);

        let seen = queries.borrow();
        // Vecinos de cara en -1 (nodo (0,0,0)) y en 16 (nodo (15,15,15)).
        for expected in [
            (-1, 0, 0),
            (0, -1, 0),
            (0, 0, -1),
            (16, 15, 15),
            (15, 16, 15),
            (15, 15, 16),
        ] {
            assert!(seen.contains(&expected), "falta la consulta {expected:?}");
        }
        // Invariante documentada: lmesh solo consulta -1..=16.
        for &(x, y, z) in seen.iter() {
            assert!(
                (-1..=16).contains(&x) && (-1..=16).contains(&y) && (-1..=16).contains(&z),
                "consulta fuera de rango: ({x},{y},{z})"
            );
        }
    }

    #[test]
    fn parallel_matches_sequential_block_by_block() {
        let contents = defs();
        let blocks: Vec<MapBlock> = (0..5u32).map(mixed_block).collect();
        let pairs: Vec<(V3S, &MapBlock)> = blocks
            .iter()
            .enumerate()
            .map(|(i, block)| (V3S::new(i as i16, 0, 0), block))
            .collect();
        // Closures sin capturas: Send + Sync (lo exige rayon). La luz es
        // constante (0): este test verifica equivalencia de GEOMETRÍA
        // paralelo vs secuencial, no la luz.
        let opaque = |x: i16, y: i16, z: i16| (x + 2 * y + 3 * z) % 5 == 0;
        let light = |_x: i16, _y: i16, _z: i16| 0u8;

        let parallel = mesh_blocks_parallel(&pairs, &contents, &opaque, &light);
        assert_eq!(parallel.len(), pairs.len());

        let sequential: Vec<BlockMesh> = pairs
            .iter()
            .map(|&(_position, block)| mesh_block(block, &contents, &opaque, &light))
            .collect();
        assert_eq!(parallel, sequential, "paralelo == secuencial");

        // Entrada vacía: malla vacía, sin pánico.
        assert!(mesh_blocks_parallel(&[], &contents, &opaque, &light).is_empty());
    }

    #[test]
    fn unregistered_and_air_nodes_are_not_meshed() {
        let contents = defs();
        // Bloque nuevo: todo IGNORE (no registrado) → nada se dibuja,
        // incluso con opaque_at siempre falso.
        let fresh = MapBlock::new();
        let mesh = mesh_block(
            &fresh,
            &contents,
            &|_x: i16, _y: i16, _z: i16| false,
            &block_light(&fresh),
        );
        assert!(mesh.is_empty());

        // Bloque todo-aire: nada que dibujar.
        let airy = air_block();
        let mesh = mesh_block(
            &airy,
            &contents,
            &|_x: i16, _y: i16, _z: i16| false,
            &block_light(&airy),
        );
        assert!(mesh.is_empty());
    }

    #[test]
    fn non_air_drawtypes_emit_full_cubes() {
        // Subset documentado: vidrio (Glasslike) emite cubo completo; los
        // matices de drawtype son trabajo futuro.
        let contents = defs();
        let mut block = air_block();
        set(&mut block, 4, 4, 4, GLASS);
        let mesh = mesh_block(
            &block,
            &contents,
            &|_x: i16, _y: i16, _z: i16| false,
            &block_light(&block),
        );
        assert_eq!(mesh.vertex_count(), 24);
        assert_eq!(mesh.index_count(), 36);
    }

    #[test]
    fn face_light_comes_from_the_day_nibble_of_the_facing_node() {
        // Contrato (fix del terreno negro, 2026-12-19): la luz de una cara
        // sale del nibble diurno del param1 del nodo al que la cara MIRA
        // HACIA AFUERA (el vecino), no del nodo sólido que la porta. En el
        // modelo de luz de Luanti/llight los nodos opacos nunca llevan luz
        // (propagate_light los deja en 0): hornear la luz del propio nodo
        // sólido pintaba el terreno negro aun con sol a tope.
        let contents = defs();

        // Piedra en (8,8,8) con sus 6 vecinos faciales a param1 = 0x3a
        // (nibble diurno 10; el nocturno 0x3 se ignora). Las 6 caras se
        // emiten (opaque_at falso) y TODAS llevan luz 10.
        let mut block = air_block();
        set(&mut block, 8, 8, 8, STONE);
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            let mut node = MapNode::new(AIR);
            node.param1 = 0x3a;
            block
                .set_node(V3S::new(8 + dx, 8 + dy, 8 + dz), node)
                .unwrap();
        }
        let mesh = mesh_block(
            &block,
            &contents,
            &|_x: i16, _y: i16, _z: i16| false,
            &block_light(&block),
        );
        assert_eq!(mesh.vertex_count(), 24); // 6 caras × 4 vértices
        assert!(
            mesh.vertices.iter().all(|vertex| vertex.light == 10),
            "las caras deben heredar la luz del nodo vecino mirado"
        );

        // El param1 del nodo SÓLIDO ya no pinta las caras: con vecinos
        // oscuros y el propio nodo a 0xff, todo queda oscuro.
        let mut block = air_block();
        let mut node = MapNode::new(STONE);
        node.param1 = 0xff;
        block.set_node(V3S::new(8, 8, 8), node).unwrap();
        let mesh = mesh_block(
            &block,
            &contents,
            &|_x: i16, _y: i16, _z: i16| false,
            &block_light(&block),
        );
        assert!(
            mesh.vertices.iter().all(|vertex| vertex.light == 0),
            "la luz del nodo sólido no debe filtrarse a sus caras"
        );

        // Nibble diurno 15 en los vecinos (fuera del rango 0..=14): clamp
        // a LIGHT_MAX.
        let mut block = air_block();
        set(&mut block, 8, 8, 8, STONE);
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            let mut node = MapNode::new(AIR);
            node.param1 = 0xff;
            block
                .set_node(V3S::new(8 + dx, 8 + dy, 8 + dz), node)
                .unwrap();
        }
        let mesh = mesh_block(
            &block,
            &contents,
            &|_x: i16, _y: i16, _z: i16| false,
            &block_light(&block),
        );
        assert!(mesh.vertices.iter().all(|vertex| vertex.light == LIGHT_MAX));
    }

    #[test]
    fn face_color_comes_from_the_content_definition() {
        // Fase 7a (colores por bloque): cada vértice hornea el color plano
        // del contenido de su nodo (ContentDefinition::color), no el default
        // blanco de MeshVertex::new.
        let mut contents = defs();
        contents
            .register(
                NodeId(50),
                ContentDefinition {
                    solid: true,
                    walkable: true,
                    pointable: true,
                    diggable: true,
                    color: [255, 0, 0],
                    ..ContentDefinition::new("red", "Red", DrawType::Solid)
                },
            )
            .unwrap();
        let mut block = air_block();
        set(&mut block, 8, 8, 8, NodeId(50));
        let mesh = mesh_block(
            &block,
            &contents,
            &|_x: i16, _y: i16, _z: i16| false,
            &block_light(&block),
        );
        assert_eq!(mesh.vertex_count(), 24); // 6 caras × 4 vértices
        assert!(
            mesh.vertices
                .iter()
                .all(|vertex| vertex.color == [255, 0, 0]),
            "todos los vértices del bloque rojo llevan su color"
        );

        // Los contenidos sin color propio conservan el default del registro
        // (gris neutro de with_test_contents, no el blanco del vértice).
        let mut block = air_block();
        set(&mut block, 8, 8, 8, STONE);
        let mesh = mesh_block(
            &block,
            &contents,
            &|_x: i16, _y: i16, _z: i16| false,
            &block_light(&block),
        );
        assert!(mesh
            .vertices
            .iter()
            .all(|vertex| vertex.color == contents.get(STONE).unwrap().color));
    }

    #[test]
    fn node_light_extracts_day_nibble() {
        assert_eq!(node_light(0x00), 0);
        assert_eq!(node_light(0x0a), 10);
        assert_eq!(node_light(0x3a), 10); // nibble nocturno (0x3) ignorado
        assert_eq!(node_light(0xf0), 0);
        assert_eq!(node_light(0xff), LIGHT_MAX); // 15 → clamp a 14
        assert_eq!(node_light(0x0e), LIGHT_MAX); // 14 ya está en rango
    }

    #[test]
    fn block_mesh_accessors() {
        let mut mesh = BlockMesh::default();
        assert!(mesh.is_empty());
        assert_eq!(mesh.vertex_count(), 0);
        assert_eq!(mesh.index_count(), 0);
        mesh.vertices
            .push(MeshVertex::new([0.0; 3], [1.0, 0.0, 0.0], [0.0; 2], 0, 0));
        mesh.indices.extend_from_slice(&[0, 1, 2]);
        assert!(!mesh.is_empty());
        assert_eq!(mesh.vertex_count(), 1);
        assert_eq!(mesh.index_count(), 3);
    }

    #[test]
    fn corner_tables_have_correct_winding() {
        // cross(v1 - v0, v2 - v0) == normal de la cara: winding
        // antihorario visto desde el exterior (verificado por test para
        // las seis caras).
        for &face in Face::ORDER.iter() {
            let corners = FACE_CORNERS[face.index()];
            let sub = |a: [i16; 3], b: [i16; 3]| [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let normal = [
                face.normal()[0] as i32,
                face.normal()[1] as i32,
                face.normal()[2] as i32,
            ];
            assert_eq!(
                cross_i(sub(corners[0], corners[1]), sub(corners[0], corners[2])),
                normal,
                "cara {face:?}"
            );
        }
    }

    #[test]
    fn uv_tables_are_unit_square_ccw() {
        for &face in Face::ORDER.iter() {
            let uvs = FACE_UVS[face.index()];
            for uv in uvs {
                assert!(uv[0] == 0.0 || uv[0] == 1.0, "cara {face:?}: uv u");
                assert!(uv[1] == 0.0 || uv[1] == 1.0, "cara {face:?}: uv v");
            }
            // Winding CCW en el espacio uv (coherente con el 3D).
            let a = [uvs[1][0] - uvs[0][0], uvs[1][1] - uvs[0][1]];
            let b = [uvs[2][0] - uvs[0][0], uvs[2][1] - uvs[0][1]];
            assert!(a[0] * b[1] - a[1] * b[0] > 0.0, "cara {face:?}: uv no CCW");
        }
    }

    #[test]
    fn ao_offsets_lie_in_the_neighbor_layer() {
        for &face in Face::ORDER.iter() {
            let normal = face.neighbor_offset();
            // El eje que atraviesa la normal.
            let axis = (0..3)
                .find(|&a| normal[a] != 0)
                .expect("una cara axial tiene un eje normal");
            for corner in FACE_CORNERS[face.index()] {
                let (side1, side2, occluder) = ao_offsets(face, corner);
                for offset in [side1, side2, occluder] {
                    // En la capa del vecino: en el eje normal, todos los
                    // oclusores dan exactamente un paso.
                    assert_eq!(offset[axis], normal[axis], "cara {face:?}");
                    // Y solo se apartan ±1 en los ejes tangentes.
                    for component in offset {
                        assert!(component.abs() <= 1, "cara {face:?}");
                    }
                }
                // Los tres oclusores de un vértice son distintos.
                assert_ne!(side1, side2);
                assert_ne!(side1, occluder);
                assert_ne!(side2, occluder);
            }
        }
    }

    #[test]
    fn ao_offsets_of_plus_x_first_corner() {
        // Cara +x, esquina (1,0,0) (vértice v0): oclusores en el plano x+1.
        // Calculado a mano: lados en y-1 y z-1, esquina (y-1, z-1).
        let (side1, side2, occluder) = ao_offsets(Face::PlusX, [1, 0, 0]);
        assert_eq!(side1, [1, -1, 0]);
        assert_eq!(side2, [1, 0, -1]);
        assert_eq!(occluder, [1, -1, -1]);
    }
}
