//! Bloques del mapa: [`MapNode`] y [`MapBlock`].
//!
//! La semántica sigue al motor C++ original: [`MapNode`] refleja
//! `src/mapnode.h` y [`MapBlock`] a `src/mapblock.h` (upstream
//! `luanti-org/luanti`, rama master).

use serde::{Deserialize, Serialize};

use lcore::{NodeId, MAP_BLOCK_AREA, MAP_BLOCK_SIZE, V3S};

use crate::error::{Error, Result};

/// Lado (en nodos) de un MapBlock: 16.
///
/// Mismo valor que [`lcore::MAP_BLOCK_SIZE`] (`MAP_BLOCKSIZE` de Luanti).
const SIZE: usize = MAP_BLOCK_SIZE as usize;

/// Paso del eje Y en el índice lineal (`SIZE` = 16).
///
/// Equivale a `ystride` de `MapBlock` upstream.
const Y_STRIDE: usize = SIZE;

/// Paso del eje Z en el índice lineal (`SIZE * SIZE` = 256).
///
/// Equivale a `zstride` de `MapBlock` upstream.
const Z_STRIDE: usize = SIZE * SIZE;

/// Un nodo del mundo: contenido y dos parámetros, como `MapNode` de Luanti
/// (4 bytes; ver `src/mapnode.h` upstream).
///
/// * `param0`: id de contenido ([`NodeId`]). En Luanti es `content_t`
///   (`u16`); lcore reserva el id 0 para "ignore" (upstream usa 127).
/// * `param1`: parámetro misceláneo. En Luanti guarda la luz diurna (bits
///   0..3) y la nocturna (bits 4..7) de los nodos con `light_propagates`.
/// * `param2`: segundo parámetro. En Luanti guarda, p. ej., la dirección de
///   antorchas, el nivel de líquido o el facedir (semánticas `CPT2_*` de
///   `src/nodedef.h`).
///
/// La interpretación de `param1`/`param2` depende de la definición del
/// contenido (`ContentParamType`/`ContentParamType2`); este crate solo
/// almacena los valores crudos. La interpretación (facedir, nivel de
/// líquido, ... ) queda pendiente para fases posteriores.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(C)]
pub struct MapNode {
    /// Id de contenido (campo `param0` de `MapNode` upstream).
    pub param0: u16,
    /// Primer parámetro (campo `param1`; luz día/noche en Luanti).
    pub param1: u8,
    /// Segundo parámetro (campo `param2`; facedir, nivel de líquido, ...).
    pub param2: u8,
}

impl MapNode {
    /// Nodo "ignore": contenido [`NodeId::IGNORE`] y parámetros a 0.
    ///
    /// Los bloques nuevos y las celdas sin escribir usan este nodo.
    pub const IGNORE: Self = Self {
        param0: NodeId::IGNORE.get(),
        param1: 0,
        param2: 0,
    };

    /// Crea un nodo con el contenido `content` y los parámetros a 0.
    pub const fn new(content: NodeId) -> Self {
        Self {
            param0: content.get(),
            param1: 0,
            param2: 0,
        }
    }

    /// Id de contenido del nodo.
    pub const fn content(&self) -> NodeId {
        NodeId(self.param0)
    }

    /// Fija el id de contenido del nodo.
    pub const fn set_content(&mut self, content: NodeId) {
        self.param0 = content.get();
    }
}

/// Bloque cúbico de 16³ nodos, como `MapBlock` de Luanti (ver
/// `src/mapblock.h` upstream).
///
/// Guarda [`MAP_BLOCK_AREA`] (4096) [`MapNode`] en un `Vec` lineal
/// inicializado con [`MapNode::IGNORE`]. El índice lineal de las coordenadas
/// locales `(x, y, z)` (cada una en 0..=15) es:
///
/// ```text
/// index = z * 256 + y * 16 + x = (z * 16 + y) * 16 + x
/// ```
///
/// Verificado en `src/mapblock.h` upstream (master), donde
/// `ystride = MAP_BLOCKSIZE` y `zstride = MAP_BLOCKSIZE * MAP_BLOCKSIZE`:
///
/// ```cpp
/// return data[z * zstride + y * ystride + x];
/// ```
///
/// Nota: el contrato (`AGENTS.md`, sección 5) sugería `(z * 16 + x) * 16 +
/// y`; prevalece la fuente upstream, que hace variar el eje X primero y el
/// Z último.
///
/// La optimización de "monobloques" de upstream (bloque entero con el mismo
/// nodo almacenado una sola vez) no se implementa.
#[derive(Clone, Debug)]
pub struct MapBlock {
    nodes: Vec<MapNode>,
}

impl Default for MapBlock {
    /// Bloque nuevo, con todos los nodos en [`MapNode::IGNORE`].
    fn default() -> Self {
        Self::new()
    }
}

impl MapBlock {
    /// Crea un bloque nuevo: 4096 nodos "ignore".
    pub fn new() -> Self {
        Self {
            nodes: vec![MapNode::IGNORE; MAP_BLOCK_AREA as usize],
        }
    }

    /// ¿Están `x`, `y` y `z` dentro del bloque (0..=15)?
    ///
    /// Equivale a `MapBlock::isValidPosition` de Luanti (`src/mapblock.h`):
    /// las tres coordenadas deben estar en `0..MAP_BLOCKSIZE`.
    pub fn is_valid_position(p: V3S) -> bool {
        (0..MAP_BLOCK_SIZE).contains(&p.x)
            && (0..MAP_BLOCK_SIZE).contains(&p.y)
            && (0..MAP_BLOCK_SIZE).contains(&p.z)
    }

    /// Índice lineal del nodo en las coordenadas locales `p`:
    /// `(z * 16 + y) * 16 + x` (ver la documentación de [`MapBlock`]).
    ///
    /// # Errores
    ///
    /// Devuelve [`Error::OutOfRange`] si alguna coordenada de `p` está fuera
    /// de 0..=15; nunca entra en pánico.
    pub fn node_index(p: V3S) -> Result<usize> {
        if !Self::is_valid_position(p) {
            return Err(Error::OutOfRange(format!(
                "local coordinates ({},{},{}) outside 0..={}",
                p.x,
                p.y,
                p.z,
                MAP_BLOCK_SIZE - 1
            )));
        }
        let x = p.x as usize;
        let y = p.y as usize;
        let z = p.z as usize;
        Ok(z * Z_STRIDE + y * Y_STRIDE + x)
    }

    /// Nodo en las coordenadas locales `p`.
    ///
    /// # Errores
    ///
    /// Devuelve [`Error::OutOfRange`] si `p` está fuera de 0..=15.
    pub fn get_node(&self, p: V3S) -> Result<MapNode> {
        Ok(self.nodes[Self::node_index(p)?])
    }

    /// Escribe `node` en las coordenadas locales `p`.
    ///
    /// # Errores
    ///
    /// Devuelve [`Error::OutOfRange`] si `p` está fuera de 0..=15; en ese
    /// caso el bloque no se modifica.
    pub fn set_node(&mut self, p: V3S, node: MapNode) -> Result<()> {
        let index = Self::node_index(p)?;
        self.nodes[index] = node;
        Ok(())
    }

    /// Los 4096 nodos del bloque en orden de índice `(z * 16 + y) * 16 + x`.
    pub fn nodes(&self) -> &[MapNode] {
        &self.nodes
    }

    /// Sustituye todos los nodos del bloque.
    ///
    /// Uso interno del crate: [`crate::serialization`] aplica así una
    /// decodificación bulk ya validada por completo (garantía de atomicidad
    /// de `deserialize_bulk`: un fallo no deja el bloque a medias). Quien
    /// llama debe pasar exactamente [`MAP_BLOCK_AREA`] nodos.
    pub(crate) fn replace_nodes(&mut self, nodes: Vec<MapNode>) {
        debug_assert_eq!(nodes.len(), MAP_BLOCK_AREA as usize);
        self.nodes = nodes;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_formula_matches_upstream() {
        // (z * 16 + y) * 16 + x, como z * zstride + y * ystride + x en
        // src/mapblock.h upstream.
        assert_eq!(MapBlock::node_index(V3S::new(0, 0, 0)).unwrap(), 0);
        assert_eq!(MapBlock::node_index(V3S::new(15, 0, 0)).unwrap(), 15);
        assert_eq!(MapBlock::node_index(V3S::new(0, 15, 0)).unwrap(), 15 * 16);
        assert_eq!(MapBlock::node_index(V3S::new(0, 0, 15)).unwrap(), 15 * 256);
        assert_eq!(MapBlock::node_index(V3S::new(15, 15, 15)).unwrap(), 4095);
        // El eje X varía más rápido que Y, y este más rápido que Z: descarta
        // el orden alternativo (z * 16 + x) * 16 + y.
        assert_eq!(MapBlock::node_index(V3S::new(1, 0, 0)).unwrap(), 1);
        assert_eq!(MapBlock::node_index(V3S::new(0, 1, 0)).unwrap(), 16);
        assert_eq!(MapBlock::node_index(V3S::new(0, 0, 1)).unwrap(), 256);
        // Caso intermedio: (x=4, y=3, z=2) -> 2 * 256 + 3 * 16 + 4 = 564.
        assert_eq!(MapBlock::node_index(V3S::new(4, 3, 2)).unwrap(), 564);
    }

    #[test]
    fn out_of_range_returns_error() {
        let invalid = [
            V3S::new(16, 0, 0),
            V3S::new(0, 16, 0),
            V3S::new(0, 0, 16),
            V3S::new(-1, 0, 0),
            V3S::new(0, -1, 0),
            V3S::new(0, 0, -1),
            V3S::new(-1, -1, -1),
            V3S::new(100, 200, 300),
        ];
        for p in invalid {
            assert!(
                matches!(MapBlock::node_index(p), Err(Error::OutOfRange(_))),
                "node_index({p}) debería fallar"
            );
            assert!(!MapBlock::is_valid_position(p));
        }
        let mut block = MapBlock::new();
        assert!(matches!(
            block.get_node(V3S::new(16, 0, 0)),
            Err(Error::OutOfRange(_))
        ));
        assert!(matches!(
            block.set_node(V3S::new(0, 0, 16), MapNode::IGNORE),
            Err(Error::OutOfRange(_))
        ));
        // El bloque sigue intacto tras el fallo.
        assert!(block.nodes().iter().all(|n| *n == MapNode::IGNORE));
    }

    #[test]
    fn valid_positions_cover_edges() {
        assert!(MapBlock::is_valid_position(V3S::new(0, 0, 0)));
        assert!(MapBlock::is_valid_position(V3S::new(15, 15, 15)));
        assert!(MapBlock::is_valid_position(V3S::new(8, 3, 12)));
        assert!(!MapBlock::is_valid_position(V3S::new(16, 0, 0)));
        assert!(!MapBlock::is_valid_position(V3S::new(0, 16, 0)));
        assert!(!MapBlock::is_valid_position(V3S::new(0, 0, 16)));
        assert!(!MapBlock::is_valid_position(V3S::new(-1, 0, 0)));
    }

    #[test]
    fn new_block_is_all_ignore() {
        let block = MapBlock::new();
        assert_eq!(block.nodes().len(), MAP_BLOCK_AREA as usize);
        assert!(block.nodes().iter().all(|n| *n == MapNode::IGNORE));
        assert_eq!(block.nodes()[0].content(), NodeId::IGNORE);
        assert_eq!(block.nodes()[4095].content(), NodeId::IGNORE);
    }

    #[test]
    fn set_get_round_trip() {
        let mut block = MapBlock::new();
        let node = MapNode {
            param0: 42,
            param1: 0x3c,
            param2: 200,
        };
        block.set_node(V3S::new(3, 7, 11), node).unwrap();
        assert_eq!(block.get_node(V3S::new(3, 7, 11)).unwrap(), node);

        // Los vecinos inmediatos no se ven afectados.
        for neighbor in [
            V3S::new(3, 7, 10),
            V3S::new(3, 7, 12),
            V3S::new(4, 7, 11),
            V3S::new(2, 7, 11),
            V3S::new(3, 8, 11),
            V3S::new(3, 6, 11),
        ] {
            assert_eq!(block.get_node(neighbor).unwrap(), MapNode::IGNORE);
        }

        // Bordes 0 y 15 en los tres ejes, incluido el vértice opuesto.
        let corners = [
            V3S::new(0, 0, 0),
            V3S::new(15, 0, 0),
            V3S::new(0, 15, 0),
            V3S::new(0, 0, 15),
            V3S::new(15, 15, 0),
            V3S::new(15, 0, 15),
            V3S::new(0, 15, 15),
            V3S::new(15, 15, 15),
        ];
        for p in corners {
            let edge = MapNode {
                param0: 999,
                param1: 1,
                param2: 2,
            };
            block.set_node(p, edge).unwrap();
            assert_eq!(block.get_node(p).unwrap(), edge);
        }
    }

    #[test]
    fn node_content_helpers() {
        let mut node = MapNode::new(NodeId(7));
        assert_eq!(node.content(), NodeId(7));
        assert_eq!(node.param1, 0);
        assert_eq!(node.param2, 0);
        node.set_content(NodeId(8));
        assert_eq!(node.param0, 8);
        node.param1 = 5;
        node.param2 = 6;
        assert_eq!(node.param1, 5);
        assert_eq!(node.param2, 6);
        assert_eq!(MapNode::IGNORE.content(), NodeId::IGNORE);
        assert_eq!(
            MapNode::default(),
            MapNode {
                param0: 0,
                param1: 0,
                param2: 0
            }
        );
    }
}
