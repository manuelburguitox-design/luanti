//! Cálculo de luz solar: [`compute_sunlight`] y
//! [`is_opaque_from_contents`].
//!
//! # Algoritmo (subset mínimo de la iluminación de Luanti)
//!
//! Por cada una de las 16×16 = 256 columnas verticales `(x, z)` del bloque
//! se barre el eje Y local de 15 hacia 0: los nodos quedan iluminados hasta
//! encontrar el primer nodo opaco (el opaco NO se ilumina). Es la misma
//! semántica de propagación vertical de upstream: en `src/voxelalgorithms.cpp`
//! (master, `luanti-org/luanti`) `update_lighting_nodes` desciende la columna
//! con `for (s16 y = p.Y - 1;; y--)` y corta en el primer nodo que no
//! propaga luz ("If the node terminates sunlight, stop."), mientras
//! `is_sunlight_above` decide si un nodo recibe luz solar del de encima.
//!
//! Diferencias documentadas con upstream (subset de la fase 3, ver
//! `NOTES.md`):
//!
//! * El barrido NO considera el bloque de encima: voladizos en otros bloques
//!   no sombrean (upstream consulta el bloque vecino en `is_sunlight_above`).
//! * La opacidad se deriva de [`lmap::ContentDefinition::solid`]; upstream
//!   usa flags de iluminación por contenido (`light_propagates`,
//!   `sunlight_propagates` — `src/mapnode.h`) y levels de luz en `param1`.
//! * Sin día/noche, sin propagación lateral y sin actualizar `param1`; el
//!   formato de cable no cambia en esta fase.
//!
//! # Paralelismo (rayon) y por qué no hay races
//!
//! El cálculo ocurre en tres fases:
//!
//! 1. **Serial**: se construye un *bitmap de opacos* (4096 bits, mismo índice
//!    que el bloque) llamando a `is_opaque` como máximo una vez por contenido
//!    DISTINTO del bloque.
//! 2. **Paralela**: `rayon` (`par_iter`) sobre las 256 columnas; cada tarea
//!    barre su columna de forma independiente y devuelve un `u16` (bit `y` =
//!    1 si el nodo está iluminado). Los resultados se colectan en un
//!    `Vec<u16>`, que **preserva el orden** de los índices (contrato de
//!    `IndexedParallelIterator::collect` en rayon).
//! 3. **Serial**: las columnas se combinan en la máscara en orden fijo
//!    (columna = `z * 16 + x`, y dentro de cada columna `y` de 0 a 15).
//!
//! No hay races porque: (a) la fase 1 termina antes de que empiece la fase
//! paralela y el bitmap se comparte de solo lectura (`&[u64; 64]` es
//! `Sync`); (b) cada tarea escribe únicamente su `u16` local en la pila — no
//! existe estado mutable compartido; (c) el orden de combinación es fijo e
//! independiente del scheduling de los hilos, así que el resultado es
//! determinista aunque rayon ejecute las tareas en otro orden o en otros
//! núcleos en cada llamada.
//!
//! Nota: el contrato y `NOTES.md` hablan de "16 columnas"; un bloque 16³
//! tiene en realidad 16×16 = 256 columnas verticales (una por par `(x, z)`).
//! rayon paraleliza las 256 para usar todos los núcleos lógicos (petición del
//! propietario, `NOTES.md` fase 3).

use rayon::prelude::*;

use lcore::{NodeId, MAP_BLOCK_SIZE};
use lmap::{ContentDefinitions, MapBlock};

use crate::mask::{bitmap_get, bitmap_set, SunlightMask, WORDS};

/// Lado del bloque en nodos (16), de [`lcore::MAP_BLOCK_SIZE`].
const SIZE: usize = MAP_BLOCK_SIZE as usize;

/// Columnas verticales `(x, z)` de un bloque: 16 × 16 = 256.
const COLUMNS: usize = SIZE * SIZE;

/// Calcula la máscara de luz solar de un [`MapBlock`].
///
/// Por cada columna vertical `(x, z)` se barre Y local de 15 hacia 0: los
/// nodos quedan iluminados hasta el primer nodo opaco según `is_opaque` (el
/// opaco no se ilumina). El barrido de las 256 columnas se paraleliza con
/// rayon sin races y con resultado determinista (ver la documentación del
/// módulo para la estrategia y su justificación).
///
/// `is_opaque` se invoca como máximo una vez por contenido distinto del
/// bloque, en el hilo que llama; conviene que sea barato (una consulta al
/// registro de contenidos lo es). Para obtenerlo a partir de un registro de
/// contenidos usar [`is_opaque_from_contents`].
///
/// # Subset
///
/// Ver las diferencias documentadas con upstream en la documentación del
/// módulo (no se considera el bloque de encima, opacidad == `solid`, sin
/// día/noche).
///
/// # Ejemplo
///
/// ```
/// use lcore::{NodeId, V3S};
/// use llight::{compute_sunlight, is_opaque_from_contents};
/// use lmap::{ContentDefinitions, MapBlock, MapNode};
///
/// let defs = ContentDefinitions::with_test_contents();
/// let is_opaque = is_opaque_from_contents(&defs);
///
/// // Bloque con una capa de piedra en y = 8: la luz llega de y = 9 a 15.
/// let mut block = MapBlock::new();
/// let air = MapNode::new(NodeId(1));
/// let stone = MapNode::new(NodeId(2));
/// for z in 0..16i16 {
///     for x in 0..16i16 {
///         block.set_node(V3S::new(x, 8, z), stone).unwrap();
///         for y in [0i16, 15] {
///             block.set_node(V3S::new(x, y, z), air).unwrap();
///         }
///     }
/// }
/// let mask = compute_sunlight(&block, &is_opaque);
/// assert!(mask.is_set(0, 15, 0)); // encima de la capa: iluminado
/// assert!(!mask.is_set(0, 8, 0)); // la capa opaca no se ilumina
/// assert!(!mask.is_set(0, 0, 0)); // debajo de la capa: oscuro
/// ```
pub fn compute_sunlight(block: &MapBlock, is_opaque: &dyn Fn(NodeId) -> bool) -> SunlightMask {
    // Fase 1 (serial): bitmap de opacos por índice de nodo.
    let opaque = opaque_bitmap(block, is_opaque);

    // Fase 2 (paralela): una tarea por columna; cada una devuelve su
    // resultado local (u16, bit y = iluminado). `collect` preserva el orden.
    let columns: Vec<u16> = (0..COLUMNS as u64)
        .into_par_iter()
        .map(|col| {
            let x = (col % SIZE as u64) as usize;
            let z = (col / SIZE as u64) as usize;
            let mut lit = 0u16;
            for y in (0..SIZE).rev() {
                // Índice de nodo (z * 16 + y) * 16 + x (ver MapBlock).
                let index = z * SIZE * SIZE + y * SIZE + x;
                if bitmap_get(&opaque, index) {
                    break; // el nodo opaco corta la columna; no se ilumina
                }
                lit |= 1u16 << y;
            }
            lit
        })
        .collect();

    // Fase 3 (serial): combinación determinista en orden fijo.
    let mut mask = SunlightMask::new();
    for (col, &lit) in columns.iter().enumerate() {
        let x = col % SIZE;
        let z = col / SIZE;
        for y in 0..SIZE {
            if lit & (1u16 << y) != 0 {
                mask.set(x as i16, y as i16, z as i16);
            }
        }
    }
    mask
}

/// Construye el bitmap de opacos: el bit `i` está a 1 si el nodo con índice
/// `i` del bloque es opaco según `is_opaque`.
///
/// `is_opaque` se llama como máximo una vez por contenido **distinto** del
/// bloque (típicamente 2–5 llamadas, no 4096): los contenidos se recogen,
/// ordenan y deduplican, y cada nodo busca su resultado con búsqueda
/// binaria. El proceso es determinista (orden fijo de los contenidos) y
/// ocurre en el hilo que llama, antes de cualquier paralelismo.
fn opaque_bitmap(block: &MapBlock, is_opaque: &dyn Fn(NodeId) -> bool) -> [u64; WORDS] {
    let mut ids: Vec<NodeId> = block.nodes().iter().map(|node| node.content()).collect();
    ids.sort_unstable();
    ids.dedup();
    let opaque_of: Vec<bool> = ids.iter().map(|&id| is_opaque(id)).collect();

    let mut bitmap = [0u64; WORDS];
    for (i, node) in block.nodes().iter().enumerate() {
        let opaque = match ids.binary_search(&node.content()) {
            Ok(pos) => opaque_of[pos],
            // Inalcanzable: todo contenido del bloque está en `ids`. Se usa
            // igualmente el default seguro (opaco) en vez de paniquear.
            Err(_) => true,
        };
        if opaque {
            bitmap_set(&mut bitmap, i);
        }
    }
    bitmap
}

/// Construye un predicado de opacidad a partir de un registro de contenidos.
///
/// Un contenido es opaco si está registrado y su
/// [`lmap::ContentDefinition::solid`] es `true`. Los contenidos **no
/// registrados** se consideran opacos (default seguro: un nodo desconocido
/// no debe dejar pasar la luz solar; [`NodeId::IGNORE`] no suele registrarse
/// y cae en este caso).
///
/// # Subset
///
/// upstream deriva la opacidad de la luz de los flags por contenido
/// (`light_propagates`, `sunlight_propagates`; `src/mapnode.h` y
/// `src/nodedef.h`), no de `solid`. En este subset (fase 3, `NOTES.md`)
/// opacidad == `solid`: contenidos como el agua (no `solid` en el registro
/// de prueba de `lmap`) dejan pasar la luz solar aunque upstream la
/// consideren bloqueante. Es una limitación documentada del subset.
///
/// El closure capturado por referencia es `Send + Sync`
/// ([`lmap::ContentDefinitions`] lo es), así que puede usarse desde hilos.
pub fn is_opaque_from_contents<'a>(
    defs: &'a ContentDefinitions,
) -> impl Fn(NodeId) -> bool + Send + Sync + 'a {
    move |id: NodeId| match defs.get(id) {
        Ok(definition) => definition.solid,
        // Contenido no registrado: opaco (default seguro, documentado).
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lcore::V3S;
    use lmap::MapNode;

    // Contenidos del registro de prueba de lmap (content.rs):
    // air = 1 (no sólido), stone = 2 (sólido), water = 4 (no sólido).
    const AIR: NodeId = NodeId(1);
    const STONE: NodeId = NodeId(2);
    const WATER: NodeId = NodeId(4);

    /// Bloque lleno de aire (contenido registrado, no opaco).
    fn air_block() -> MapBlock {
        let mut block = MapBlock::new();
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    block
                        .set_node(V3S::new(x, y, z), MapNode::new(AIR))
                        .unwrap();
                }
            }
        }
        block
    }

    /// Bloque con una capa sólida en `layer_y` (todas las columnas).
    fn layered_block(layer_y: i16, layer: NodeId) -> MapBlock {
        let mut block = air_block();
        for z in 0..16i16 {
            for x in 0..16i16 {
                block
                    .set_node(V3S::new(x, layer_y, z), MapNode::new(layer))
                    .unwrap();
            }
        }
        block
    }

    /// Bloque con alturas pseudoaleatorias deterministas (LCG), para
    /// comparar paralelo vs secuencial en estructuras variadas.
    fn pseudo_random_block(seed: u32) -> MapBlock {
        let mut block = MapBlock::new();
        let mut state = seed.wrapping_mul(2654435761) | 1;
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    // Terreno con altura entre 6 y 9 según la "semilla" local.
                    let content = if (y as u32) <= 6 + state % 4 {
                        STONE
                    } else {
                        AIR
                    };
                    block
                        .set_node(V3S::new(x, y, z), MapNode::new(content))
                        .unwrap();
                }
            }
        }
        block
    }

    /// Implementación secuencial de referencia del barrido (bucles simples,
    /// sin rayon), para comparar máscaras.
    fn sequential_sunlight(block: &MapBlock, is_opaque: &dyn Fn(NodeId) -> bool) -> SunlightMask {
        let mut mask = SunlightMask::new();
        for z in 0..16i16 {
            for x in 0..16i16 {
                for y in (0..=15i16).rev() {
                    let node = block.get_node(V3S::new(x, y, z)).unwrap();
                    if is_opaque(node.content()) {
                        break;
                    }
                    mask.set(x, y, z);
                }
            }
        }
        mask
    }

    fn always_opaque(_: NodeId) -> bool {
        true
    }

    fn always_transparent(_: NodeId) -> bool {
        false
    }

    #[test]
    fn all_air_block_is_fully_lit() {
        let defs = ContentDefinitions::with_test_contents();
        let is_opaque = is_opaque_from_contents(&defs);
        let mask = compute_sunlight(&air_block(), &is_opaque);
        assert_eq!(mask.count(), 4096);
        // Esquinas y centro iluminados.
        for corner in [
            V3S::new(0, 0, 0),
            V3S::new(15, 0, 0),
            V3S::new(0, 15, 0),
            V3S::new(0, 0, 15),
            V3S::new(15, 15, 15),
            V3S::new(7, 8, 9),
        ] {
            assert!(
                mask.is_set(corner.x, corner.y, corner.z),
                "({},{},{}) debería estar iluminado en un bloque todo-aire",
                corner.x,
                corner.y,
                corner.z
            );
        }
    }

    #[test]
    fn default_ignore_block_is_dark() {
        // Un bloque nuevo está lleno de NodeId::IGNORE (no registrado):
        // opaco por default seguro → ni un nodo iluminado.
        let defs = ContentDefinitions::with_test_contents();
        let is_opaque = is_opaque_from_contents(&defs);
        let mask = compute_sunlight(&MapBlock::new(), &is_opaque);
        assert_eq!(mask.count(), 0);
        assert!(!mask.is_set(0, 15, 0));
    }

    #[test]
    fn solid_layer_at_y8_shadows_below() {
        // Capa sólida en y = 8: y >= 9 iluminado, y <= 8 oscuro en TODAS
        // las columnas (la capa opaca no se ilumina).
        let block = layered_block(8, STONE);
        let defs = ContentDefinitions::with_test_contents();
        let is_opaque = is_opaque_from_contents(&defs);
        let mask = compute_sunlight(&block, &is_opaque);
        for z in 0..16i16 {
            for x in 0..16i16 {
                for y in 0..16i16 {
                    assert_eq!(mask.is_set(x, y, z), y >= 9, "columna ({x},{z}), y = {y}");
                }
            }
        }
        assert_eq!(mask.count(), 16 * 16 * 7);
    }

    #[test]
    fn opaque_at_top_blocks_whole_column() {
        // Una sola piedra en y = 15 de una columna: esa columna queda
        // completamente oscura (el opaco corta desde arriba).
        let mut block = air_block();
        block
            .set_node(V3S::new(3, 15, 5), MapNode::new(STONE))
            .unwrap();
        let defs = ContentDefinitions::with_test_contents();
        let is_opaque = is_opaque_from_contents(&defs);
        let mask = compute_sunlight(&block, &is_opaque);
        for y in 0..16i16 {
            assert!(!mask.is_set(3, y, 5), "y = {y} de la columna (3,5)");
        }
        // El resto del bloque sigue iluminado (4096 - 16 nodos de la columna).
        assert_eq!(mask.count(), 4096 - 16);
    }

    #[test]
    fn water_layer_does_not_block_sunlight() {
        // Subset documentado: opacidad == solid; el agua no es sólida en el
        // registro de prueba → la luz atraviesa la capa.
        let block = layered_block(8, WATER);
        let defs = ContentDefinitions::with_test_contents();
        let is_opaque = is_opaque_from_contents(&defs);
        let mask = compute_sunlight(&block, &is_opaque);
        assert_eq!(mask.count(), 4096);
    }

    #[test]
    fn half_wall_shadows_half_the_block() {
        // Muro de piedra en x <= 7 (todas las alturas): las columnas
        // x <= 7 quedan oscuras, las x >= 8 iluminadas de arriba abajo.
        let mut block = air_block();
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..8i16 {
                    block
                        .set_node(V3S::new(x, y, z), MapNode::new(STONE))
                        .unwrap();
                }
            }
        }
        let defs = ContentDefinitions::with_test_contents();
        let is_opaque = is_opaque_from_contents(&defs);
        let mask = compute_sunlight(&block, &is_opaque);
        for z in 0..16i16 {
            for x in 0..16i16 {
                for y in 0..16i16 {
                    assert_eq!(mask.is_set(x, y, z), x >= 8);
                }
            }
        }
        assert_eq!(mask.count(), 8 * 256);
    }

    #[test]
    fn trivial_predicates_bound_the_result() {
        let air = air_block();
        // Todo opaco → nadie ve el sol.
        assert_eq!(compute_sunlight(&air, &always_opaque).count(), 0);
        // Todo transparente → todos los nodos iluminados.
        assert_eq!(
            compute_sunlight(&MapBlock::new(), &always_transparent).count(),
            4096
        );
    }

    #[test]
    fn parallel_matches_sequential_on_various_blocks() {
        let defs = ContentDefinitions::with_test_contents();
        let is_opaque = is_opaque_from_contents(&defs);
        let blocks = [
            MapBlock::new(),               // todo IGNORE (opaco)
            air_block(),                   // todo aire
            layered_block(8, STONE),       // capa en el medio
            layered_block(0, STONE),       // capa en el piso
            layered_block(15, STONE),      // capa en el techo
            pseudo_random_block(1),        // alturas pseudoaleatorias
            pseudo_random_block(42),       // otras alturas
            pseudo_random_block(u32::MAX), // borde del LCG
        ];
        for (i, block) in blocks.iter().enumerate() {
            let parallel = compute_sunlight(block, &is_opaque);
            let sequential = sequential_sunlight(block, &is_opaque);
            assert_eq!(
                parallel, sequential,
                "bloque {i}: el resultado paralelo difiere del secuencial"
            );
            // Determinismo entre llamadas: el scheduling de rayon varía,
            // la máscara no.
            let again = compute_sunlight(block, &is_opaque);
            assert_eq!(parallel, again, "bloque {i}: resultado no determinista");
        }
    }

    #[test]
    fn is_opaque_from_contents_registered_and_unknown() {
        let defs = ContentDefinitions::with_test_contents();
        let is_opaque = is_opaque_from_contents(&defs);
        assert!(!is_opaque(AIR), "aire registrado: no sólido");
        assert!(is_opaque(STONE), "piedra registrada: sólida");
        assert!(!is_opaque(WATER), "agua registrada: no sólida (subset)");
        assert!(
            is_opaque(NodeId(999)),
            "no registrado: opaco (default seguro)"
        );
        assert!(
            is_opaque(NodeId::IGNORE),
            "ignore no suele registrarse: opaco"
        );
        // Registro vacío: todo opaco.
        let empty_defs = ContentDefinitions::new();
        let empty = is_opaque_from_contents(&empty_defs);
        assert!(empty(AIR));
        assert!(empty(NodeId::IGNORE));
    }

    #[test]
    fn predicate_works_across_threads() {
        // Send + Sync del closure: se puede mover a otro hilo. El registro y
        // el closure viven fuera del `scope` porque los locales creados
        // dentro se dropean antes de que el hilo join termine.
        let defs = ContentDefinitions::with_test_contents();
        let is_opaque = is_opaque_from_contents(&defs);
        std::thread::scope(|scope| {
            let handle =
                scope.spawn(move || (is_opaque(STONE), is_opaque(AIR), is_opaque(NodeId(7))));
            let (stone, air, unknown) = handle.join().unwrap();
            assert!(stone && !air && unknown);
        });
    }
}
