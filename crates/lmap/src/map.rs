//! Almacenamiento esparso del mapa: [`Map`].

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use lcore::V3S;

use crate::block::MapBlock;
use crate::error::{Error, Result};

/// Mapa esparso de bloques: posición de bloque → [`MapBlock`].
///
/// Hace el papel de `Map` de Luanti (`src/map.h`) en subset: solo
/// almacenamiento en memoria de [`MapBlock`]s, sin sectores, iluminación,
/// metadatos ni persistencia.
///
/// Cada bloque vive detrás de un `Arc<RwLock<MapBlock>>` para que varios
/// hilos puedan compartir el mapa y leer/escribir bloques concurrentemente.
/// Las operaciones que modifican la estructura del mapa
/// ([`Map::get_or_create_block`] y [`Map::remove_block`]) toman `&mut self`;
/// en cuanto se tiene un `Arc<RwLock<MapBlock>>`, acceder al bloque ya no
/// requiere prestar el `Map`.
#[derive(Clone, Debug, Default)]
pub struct Map {
    blocks: HashMap<V3S, Arc<RwLock<MapBlock>>>,
}

impl Map {
    /// Mapa vacío, sin bloques.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bloque en la posición de bloque `pos`.
    ///
    /// Devuelve un clon del `Arc` compartido: con él se puede bloquear el
    /// bloque (lectura/escritura) sin prestar el `Map`.
    ///
    /// # Errores
    ///
    /// Devuelve [`Error::BlockNotFound`] si `pos` no existe.
    pub fn get_block(&self, pos: V3S) -> Result<Arc<RwLock<MapBlock>>> {
        self.blocks.get(&pos).cloned().ok_or(Error::BlockNotFound {
            x: pos.x,
            y: pos.y,
            z: pos.z,
        })
    }

    /// Bloque en `pos`, creándolo si no existe.
    ///
    /// Si no había bloque, se inserta uno nuevo ([`MapBlock::new`], todo
    /// "ignore"). Nunca falla: dos llamadas con la misma `pos` devuelven
    /// `Arc` al mismo bloque.
    pub fn get_or_create_block(&mut self, pos: V3S) -> Arc<RwLock<MapBlock>> {
        self.blocks
            .entry(pos)
            .or_insert_with(|| Arc::new(RwLock::new(MapBlock::new())))
            .clone()
    }

    /// Elimina el bloque en `pos`.
    ///
    /// Devuelve `true` si el bloque existió y fue eliminado, `false` si no
    /// existía. Los `Arc` ya entregados a otros dueños siguen vivos hasta
    /// que estos los suelten.
    pub fn remove_block(&mut self, pos: V3S) -> bool {
        self.blocks.remove(&pos).is_some()
    }

    /// Número de bloques cargados en el mapa.
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MapNode;
    use lcore::NodeId;

    #[test]
    fn create_and_get_block() {
        let mut map = Map::new();
        assert_eq!(map.block_count(), 0);
        let pos = V3S::new(1, -2, 3);
        let block = map.get_or_create_block(pos);
        assert_eq!(map.block_count(), 1);
        // Una segunda llamada con la misma posición devuelve el mismo bloque.
        let again = map.get_or_create_block(pos);
        assert!(Arc::ptr_eq(&block, &again));
        // get_block lo encuentra (mismo Arc).
        let found = map.get_block(pos).unwrap();
        assert!(Arc::ptr_eq(&block, &found));
    }

    #[test]
    fn get_missing_block_fails() {
        let map = Map::new();
        let err = map.get_block(V3S::new(9, 9, 9)).unwrap_err();
        assert!(matches!(err, Error::BlockNotFound { x: 9, y: 9, z: 9 }));
    }

    #[test]
    fn remove_block() {
        let mut map = Map::new();
        let pos = V3S::new(0, 0, 0);
        map.get_or_create_block(pos);
        assert!(map.remove_block(pos));
        // Segunda eliminación: ya no existe.
        assert!(!map.remove_block(pos));
        assert_eq!(map.block_count(), 0);
        assert!(matches!(
            map.get_block(pos),
            Err(Error::BlockNotFound { x: 0, y: 0, z: 0 })
        ));
    }

    #[test]
    fn blocks_are_independent() {
        let mut map = Map::new();
        let a = map.get_or_create_block(V3S::new(0, 0, 0));
        let b = map.get_or_create_block(V3S::new(1, 0, 0));
        {
            let mut block = a.write().unwrap();
            block
                .set_node(V3S::new(2, 2, 2), MapNode::new(NodeId(5)))
                .unwrap();
        }
        {
            // El bloque vecino no se ve afectado.
            let other = b.read().unwrap();
            assert_eq!(other.get_node(V3S::new(2, 2, 2)).unwrap(), MapNode::IGNORE);
        }
        {
            let block = a.read().unwrap();
            assert_eq!(
                block.get_node(V3S::new(2, 2, 2)).unwrap(),
                MapNode::new(NodeId(5))
            );
        }
    }

    #[test]
    fn nodes_written_through_arc_are_visible_in_map() {
        // Un bloque se modifica a través del Arc devuelto por
        // get_or_create_block y los cambios se ven mediante get_block.
        let mut map = Map::new();
        let pos = V3S::new(-1, 0, 1);
        let block = map.get_or_create_block(pos);
        let mut guard = match block.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.set_node(V3S::ZERO, MapNode::new(NodeId(3))).unwrap();
        drop(guard);
        let found = map.get_block(pos).unwrap();
        let guard = match found.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        assert_eq!(guard.get_node(V3S::ZERO).unwrap(), MapNode::new(NodeId(3)));
    }
}
