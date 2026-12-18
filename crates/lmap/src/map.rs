//! Almacenamiento esparso del mapa: [`Map`].

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use lcore::V3S;

use crate::block::MapBlock;
use crate::error::{Error, Result};
use crate::metadata::NodeMetadata;

/// Mapa esparso de bloques: posición de bloque → [`MapBlock`], más un
/// registro lateral de metadatos de nodos ([`NodeMetadata`]) por posición.
///
/// Hace el papel de `Map` de Luanti (`src/map.h`) en subset: solo
/// almacenamiento en memoria de [`MapBlock`]s, sin sectores ni
/// iluminación; la persistencia es trabajo de `lpersist`. Los metadatos
/// de nodos ("Node metadata — These are basically coordinate wrappers to
/// MapBlock", upstream `src/map.h`) viven en un registro lateral
/// `BTreeMap<V3S, NodeMetadata>` (upstream: el `std::map<v3s16,
/// NodeMetadata *>` de `NodeMetadataList`, `src/nodemetadata.h`).
///
/// Cada bloque vive detrás de un `Arc<RwLock<MapBlock>>` para que varios
/// hilos puedan compartir el mapa y leer/escribir bloques concurrentemente.
/// Las operaciones que modifican la estructura del mapa
/// ([`Map::get_or_create_block`] y [`Map::remove_block`]) toman `&mut self`;
/// en cuanto se tiene un `Arc<RwLock<MapBlock>>`, acceder al bloque ya no
/// requiere prestar el `Map`.
///
/// # Registro de metadatos
///
/// El registro de metadatos vive detrás de un
/// `Arc<RwLock<BTreeMap<V3S, NodeMetadata>>>` (el `Arc` conserva el
/// `Clone` de `Map` y sigue el patrón del almacenamiento de bloques). Sus
/// métodos ([`Map::set_metadata`] y compañía) toman `&self` y pueden
/// llamarse concurrentemente. Es independiente de la existencia de
/// bloques: se pueden fijar metadatos en posiciones cuyo bloque no
/// exista, y [`Map::remove_block`] NO borra sus metadatos (la política de
/// limpieza es de la ola 2; upstream los guarda dentro del bloque,
/// `src/mapblock.h`).
///
/// # Política de veneno (decisión documentada)
///
/// Si un hilo paniquea con el lock de metadatos tomado, los demás hilos
/// recuperan los datos con
/// [`PoisonError::into_inner`](std::sync::PoisonError::into_inner) en vez
/// de propagar el fallo — la misma política que `lock_shared` de
/// `lserver`. Motivo: el invariante del registro (cada posición tiene al
/// menos un campo) no puede quedar roto por un pánico en operaciones
/// ordinarias de campos (`BTreeMap` mantiene su propio invariante), y
/// propagar el veneno convertiría un pánico recuperable en el fallo
/// permanente de todo el subsistema de metadatos.
///
/// [`Map::clone`] comparte el almacenamiento de bloques y el registro de
/// metadatos (copia superficial de `Arc`s), igual que ya hacía el
/// `HashMap` de `Arc<RwLock<MapBlock>>`.
#[derive(Clone, Debug, Default)]
pub struct Map {
    blocks: HashMap<V3S, Arc<RwLock<MapBlock>>>,
    /// Registro lateral de metadatos de nodos por posición (fase 6).
    node_metadata: Arc<RwLock<BTreeMap<V3S, NodeMetadata>>>,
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

    /// Posiciones de los bloques cargados, en orden determinista.
    ///
    /// Devuelve la posición de cada bloque del mapa ordenada
    /// lexigráficamente por `(x, y, z)` ascendente — el orden canónico de
    /// [`V3S`], que deriva `Ord` sobre sus campos en ese orden. El resultado
    /// no tiene duplicados (una entrada por bloque) y está vacío si el mapa
    /// no tiene bloques.
    ///
    /// El orden no depende del orden de inserción ni del orden de iteración
    /// interno del `HashMap`: la comparación es total sobre claves únicas,
    /// así que dos llamadas sobre el mismo mapa devuelven exactamente la
    /// misma secuencia. Esto permite a `lserver` iterar el mapa de forma
    /// reproducible (p. ej. al transmitir bloques a un cliente).
    ///
    /// upstream Luanti también ordena los bloques por posición: `v3s16` es
    /// `core::vector3d<s16>` y su `operator<` compara lexigráficamente los
    /// componentes ("sort in order X, Y, Z", `irr/include/vector3d.h`), y se
    /// usa como clave de contenedores ordenados (`std::map<v3s16,
    /// MapBlock *>`, ver `setModifiedBlocks` en `src/map.h`).
    pub fn sorted_positions(&self) -> Vec<V3S> {
        let mut positions: Vec<V3S> = self.blocks.keys().copied().collect();
        positions.sort_unstable();
        positions
    }

    // ------------------------------------------------------------------
    // Metadatos de nodos (registro lateral; fase 6, ola 1).
    // ------------------------------------------------------------------

    /// Bloquea el registro de metadatos en modo escritura, recuperándose
    /// del veneno con la política documentada en [`Map`].
    fn lock_metadata_write(&self) -> RwLockWriteGuard<'_, BTreeMap<V3S, NodeMetadata>> {
        match self.node_metadata.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Bloquea el registro de metadatos en modo lectura, recuperándose
    /// del veneno con la misma política documentada en [`Map`].
    fn lock_metadata_read(&self) -> RwLockReadGuard<'_, BTreeMap<V3S, NodeMetadata>> {
        match self.node_metadata.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Fija el campo de metadato `key` en la posición de nodo `pos` con
    /// valor `value`, sobrescribiendo cualquier valor anterior de esa
    /// clave.
    ///
    /// Crea la entrada del registro en `pos` si no existía. El registro
    /// nunca guarda entradas vacías (invariante: una posición aparece en
    /// el registro si y solo si tiene al menos un campo).
    ///
    /// Se permiten claves vacías (Luanti lo permite; ni `std::map` ni
    /// [`BTreeMap`] restringen claves) y valores vacíos, que se
    /// almacenan tal cual — divergencia documentada de upstream, donde
    /// `removeString(name)` borra con `setString(name, "")`
    /// (`src/metadata.h`); aquí el borrado es explícito vía
    /// [`Map::remove_metadata`].
    ///
    /// Toma `&self`: el registro vive enteramente detrás de su `RwLock`
    /// (mutabilidad interior), a diferencia de las operaciones de
    /// bloques que modifican la estructura del mapa.
    pub fn set_metadata(&self, pos: V3S, key: &str, value: String) {
        let mut registry = self.lock_metadata_write();
        registry
            .entry(pos)
            .or_default()
            .fields
            .insert(key.to_string(), value);
    }

    /// Valor del campo de metadato `key` en la posición `pos`, o `None`
    /// si la posición o la clave no existen.
    ///
    /// Devuelve un clon dueño del valor (`String`): ningún lock queda
    /// tomado después de salir del método, así que no hay guard que pueda
    /// escapar ni vida ligada al `Map` (política del contrato de la fase
    /// 6).
    pub fn get_metadata(&self, pos: V3S, key: &str) -> Option<String> {
        let registry = self.lock_metadata_read();
        registry
            .get(&pos)
            .and_then(|meta| meta.fields.get(key).cloned())
    }

    /// Elimina el campo de metadato `key` en la posición `pos`.
    ///
    /// Devuelve `true` si la clave existía y fue eliminada, `false` si
    /// no existía. Si el borrado deja la entrada sin campos, la entrada
    /// también se elimina (invariante: el registro nunca guarda entradas
    /// vacías; ver [`Map::set_metadata`]).
    pub fn remove_metadata(&self, pos: V3S, key: &str) -> bool {
        let mut registry = self.lock_metadata_write();
        let Some(meta) = registry.get_mut(&pos) else {
            return false;
        };
        let removed = meta.fields.remove(key).is_some();
        if meta.fields.is_empty() {
            registry.remove(&pos);
        }
        removed
    }

    /// Metadatos completos de la posición `pos` (clon), o `None` si no
    /// tiene campos.
    ///
    /// Igual política de clonado que [`Map::get_metadata`]: el
    /// [`NodeMetadata`] devuelto es independiente del registro (ningún
    /// guard escapa del método).
    pub fn metadata(&self, pos: V3S) -> Option<NodeMetadata> {
        let registry = self.lock_metadata_read();
        registry.get(&pos).cloned()
    }

    /// Elimina TODOS los metadatos de la posición `pos`.
    ///
    /// Devuelve `true` si la posición tenía entrada (al menos un campo)
    /// y fue eliminada, `false` si no tenía ninguna.
    pub fn clear_metadata(&self, pos: V3S) -> bool {
        let mut registry = self.lock_metadata_write();
        registry.remove(&pos).is_some()
    }

    /// ¿La posición `pos` tiene algún campo de metadato?
    ///
    /// Equivalente a
    /// [`Map::metadata`](Map::metadata)(pos).is_some(): el registro
    /// nunca guarda entradas vacías (invariante de
    /// [`Map::remove_metadata`]).
    pub fn has_metadata(&self, pos: V3S) -> bool {
        let registry = self.lock_metadata_read();
        registry.contains_key(&pos)
    }

    /// Sustituye TODOS los metadatos de la posición `pos` por `meta`.
    ///
    /// Espeja el `Map::setNodeMetadata(p, meta)` upstream (borra los
    /// datos viejos e instala los nuevos; `src/map.h`): si `meta` está
    /// vacío, la entrada se elimina (invariante: no hay entradas
    /// vacías); si no, reemplaza la entrada existente.
    ///
    /// Adición superset del contrato de la fase 6: la persistencia de la
    /// ola 2 necesita restaurar entradas completas parseadas del disco.
    pub fn set_node_metadata(&self, pos: V3S, meta: NodeMetadata) {
        let mut registry = self.lock_metadata_write();
        if meta.fields.is_empty() {
            registry.remove(&pos);
        } else {
            registry.insert(pos, meta);
        }
    }

    /// Posiciones que tienen metadatos, en orden determinista.
    ///
    /// El registro es un [`BTreeMap`] clave [`V3S`], así que el orden es
    /// lexigráfico ascendente por `(x, y, z)` (el `Ord` derivado de
    /// `V3S`), independiente del orden de inserción — la misma garantía
    /// que [`Map::sorted_positions`]. Espeja el
    /// `NodeMetadataList::getAllKeys()` upstream (`src/nodemetadata.h`).
    ///
    /// Adición superset del contrato de la fase 6: sin ella la ola 2 no
    /// podría enumerar las posiciones a persistir.
    pub fn metadata_positions(&self) -> Vec<V3S> {
        let registry = self.lock_metadata_read();
        registry.keys().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MapNode;
    use crate::metadata::NodeMetadata;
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

    #[test]
    fn sorted_positions_lexicographic_deterministic() {
        let mut map = Map::new();
        assert!(map.sorted_positions().is_empty());

        // Insertar en un orden distinto del orden esperado.
        let positions = [
            V3S::new(100, 100, 100),
            V3S::new(0, 0, 0),
            V3S::new(3, -1, 0),
            V3S::new(-2, 5, 5),
            V3S::new(1, 1, 1),
            V3S::new(0, 0, -3),
            V3S::new(0, -7, 0),
        ];
        for p in positions {
            map.get_or_create_block(p);
        }
        // Duplicados: reinsertar una posición existente no añade nada más.
        map.get_or_create_block(V3S::new(3, -1, 0));
        assert_eq!(map.block_count(), positions.len());

        let sorted = map.sorted_positions();
        // Completo: una posición por bloque.
        assert_eq!(sorted.len(), positions.len());
        // Orden lexigráfico ascendente por (x, y, z), igual que el
        // operator< de v3s16 upstream (irr/include/vector3d.h).
        assert_eq!(
            sorted,
            vec![
                V3S::new(-2, 5, 5),
                V3S::new(0, -7, 0),
                V3S::new(0, 0, -3),
                V3S::new(0, 0, 0),
                V3S::new(1, 1, 1),
                V3S::new(3, -1, 0),
                V3S::new(100, 100, 100),
            ]
        );
        // Sin duplicados.
        let mut deduped = sorted.clone();
        deduped.dedup();
        assert_eq!(deduped.len(), sorted.len());
        // Determinista: llamadas repetidas dan el mismo orden.
        assert_eq!(map.sorted_positions(), sorted);
        // Todas las posiciones insertadas están presentes.
        for p in positions {
            assert!(sorted.contains(&p));
        }
    }

    #[test]
    fn sorted_positions_reflects_removals() {
        let mut map = Map::new();
        let a = V3S::new(0, 0, 0);
        let b = V3S::new(1, 0, 0);
        let c = V3S::new(-1, 0, 0);
        map.get_or_create_block(a);
        map.get_or_create_block(b);
        map.get_or_create_block(c);
        assert_eq!(map.sorted_positions(), vec![c, a, b]);
        assert!(map.remove_block(a));
        assert_eq!(map.sorted_positions(), vec![c, b]);
        assert!(!map.remove_block(a));
        assert_eq!(map.sorted_positions(), vec![c, b]);
    }

    // ------------------------------------------------------------------
    // Metadatos de nodos (fase 6, ola 1).
    // ------------------------------------------------------------------

    #[test]
    fn metadata_set_get_remove_round_trip() {
        let map = Map::new();
        let pos = V3S::new(1, -2, 3);
        // Al principio no hay nada.
        assert!(!map.has_metadata(pos));
        assert!(map.metadata(pos).is_none());
        assert_eq!(map.get_metadata(pos, "owner"), None);

        map.set_metadata(pos, "owner", "ana".to_string());
        assert!(map.has_metadata(pos));
        assert_eq!(map.get_metadata(pos, "owner").as_deref(), Some("ana"));

        // Sobrescribir la misma clave reemplaza el valor.
        map.set_metadata(pos, "owner", "bruno".to_string());
        assert_eq!(map.get_metadata(pos, "owner").as_deref(), Some("bruno"));

        // Varios campos en la misma posición.
        map.set_metadata(pos, "infotext", "hola".to_string());
        assert_eq!(map.get_metadata(pos, "infotext").as_deref(), Some("hola"));
        let meta = map.metadata(pos).unwrap();
        assert_eq!(meta.len(), 2);
        assert_eq!(meta.fields.get("owner").map(String::as_str), Some("bruno"));

        // Quitar una clave deja las demás.
        assert!(map.remove_metadata(pos, "owner"));
        assert_eq!(map.get_metadata(pos, "owner"), None);
        assert!(map.has_metadata(pos));
        // Quitar la última clave elimina también la entrada (invariante).
        assert!(map.remove_metadata(pos, "infotext"));
        assert!(!map.has_metadata(pos));
        assert!(map.metadata(pos).is_none());
        // Quitar de nuevo, o una clave inexistente: false.
        assert!(!map.remove_metadata(pos, "infotext"));
        assert!(!map.remove_metadata(V3S::new(9, 9, 9), "owner"));
    }

    #[test]
    fn metadata_isolated_between_positions() {
        let map = Map::new();
        let a = V3S::new(0, 0, 0);
        let b = V3S::new(0, 0, 1);
        // c está en otro bloque del mundo y nunca tuvo metadatos.
        let c = V3S::new(16, 0, 0);
        map.set_metadata(a, "owner", "ana".to_string());
        map.set_metadata(b, "owner", "bruno".to_string());

        assert_eq!(map.get_metadata(a, "owner").as_deref(), Some("ana"));
        assert_eq!(map.get_metadata(b, "owner").as_deref(), Some("bruno"));
        assert!(!map.has_metadata(c));
        assert!(!map.has_metadata(V3S::new(0, 0, 2)));

        // Quitar en una posición no afecta a las demás.
        assert!(map.remove_metadata(a, "owner"));
        assert!(!map.has_metadata(a));
        assert!(map.has_metadata(b));
        assert_eq!(map.get_metadata(b, "owner").as_deref(), Some("bruno"));
    }

    #[test]
    fn metadata_clear_and_has() {
        let map = Map::new();
        let pos = V3S::new(2, 3, 4);
        // clear sobre una posición que nunca tuvo metadatos: false.
        assert!(!map.clear_metadata(pos));

        map.set_metadata(pos, "a", "1".to_string());
        map.set_metadata(pos, "b", "2".to_string());
        assert!(map.has_metadata(pos));
        // clear borra la entrada completa.
        assert!(map.clear_metadata(pos));
        assert!(!map.has_metadata(pos));
        assert!(map.metadata(pos).is_none());
        // Un segundo clear: false.
        assert!(!map.clear_metadata(pos));

        // Otras posiciones no se ven afectadas.
        let other = V3S::new(5, 5, 5);
        map.set_metadata(other, "x", "y".to_string());
        map.set_metadata(pos, "z", "w".to_string());
        assert!(map.clear_metadata(pos));
        assert!(!map.has_metadata(pos));
        assert!(map.has_metadata(other));
        assert_eq!(map.get_metadata(other, "x").as_deref(), Some("y"));
    }

    #[test]
    fn metadata_returned_clones_are_snapshots() {
        let map = Map::new();
        let pos = V3S::new(0, 1, 0);
        map.set_metadata(pos, "k", "v1".to_string());
        // get_metadata devuelve un clon dueño: los cambios posteriores
        // del mapa no afectan al String devuelto (ningún guard escapa).
        let value = map.get_metadata(pos, "k").unwrap();
        map.set_metadata(pos, "k", "v2".to_string());
        assert_eq!(value, "v1");
        assert_eq!(map.get_metadata(pos, "k").as_deref(), Some("v2"));

        // Igual con el NodeMetadata completo: el clon es una foto del
        // momento, independiente de los cambios posteriores.
        map.set_metadata(pos, "extra", "x".to_string());
        let snap = map.metadata(pos).unwrap();
        assert_eq!(snap.len(), 2);
        assert!(map.remove_metadata(pos, "k"));
        map.set_metadata(pos, "another", "y".to_string());
        // El snapshot sigue como se tomó: {k: v2, extra: x}.
        assert_eq!(snap.len(), 2);
        assert_eq!(snap.fields.get("k").map(String::as_str), Some("v2"));
        // El registro actual evolucionó: {extra: x, another: y}.
        assert_eq!(map.metadata(pos).unwrap().len(), 2);
        assert_eq!(map.get_metadata(pos, "another").as_deref(), Some("y"));
    }

    #[test]
    fn metadata_positions_deterministic() {
        let map = Map::new();
        assert!(map.metadata_positions().is_empty());
        for p in [
            V3S::new(3, 0, 0),
            V3S::new(-1, 0, 0),
            V3S::new(0, 0, 0),
            V3S::new(0, 2, 0),
        ] {
            map.set_metadata(p, "k", "v".to_string());
        }
        let positions = map.metadata_positions();
        // Orden del BTreeMap: lexigráfico por (x, y, z) (Ord de V3S).
        assert_eq!(
            positions,
            vec![
                V3S::new(-1, 0, 0),
                V3S::new(0, 0, 0),
                V3S::new(0, 2, 0),
                V3S::new(3, 0, 0),
            ]
        );
        // Determinista: llamadas repetidas dan el mismo orden.
        assert_eq!(map.metadata_positions(), positions);

        // Una posición sin metadatos no aparece; al quitar su último
        // campo, desaparece de la lista.
        map.set_metadata(V3S::new(9, 9, 9), "k", "v".to_string());
        assert!(map.metadata_positions().contains(&V3S::new(9, 9, 9)));
        assert!(map.remove_metadata(V3S::new(9, 9, 9), "k"));
        assert_eq!(map.metadata_positions(), positions);
    }

    #[test]
    fn set_node_metadata_replaces_entry() {
        let map = Map::new();
        let pos = V3S::new(1, 1, 1);
        let mut meta = NodeMetadata::new();
        meta.fields.insert("owner".to_string(), "ana".to_string());
        meta.fields
            .insert("infotext".to_string(), "cartel".to_string());
        map.set_node_metadata(pos, meta);
        assert!(map.has_metadata(pos));
        assert_eq!(map.get_metadata(pos, "owner").as_deref(), Some("ana"));

        // Un segundo set reemplaza la entrada completa (espeja el
        // setNodeMetadata upstream: borra los datos viejos e instala
        // los nuevos).
        let mut meta2 = NodeMetadata::new();
        meta2.fields.insert("only".to_string(), "one".to_string());
        map.set_node_metadata(pos, meta2);
        let loaded = map.metadata(pos).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.fields.get("only").map(String::as_str), Some("one"));
        assert_eq!(map.get_metadata(pos, "owner"), None);

        // Metadatos vacíos: elimina la entrada (invariante: no hay
        // entradas vacías).
        map.set_node_metadata(pos, NodeMetadata::new());
        assert!(!map.has_metadata(pos));
        assert!(!map.clear_metadata(pos));
    }

    #[test]
    fn map_clone_shares_metadata_registry() {
        let map = Map::new();
        // clone comparte el registro (copia superficial de Arc, igual
        // que el almacenamiento de bloques).
        let clone = map.clone();
        let pos = V3S::new(0, 0, 1);
        map.set_metadata(pos, "k", "v".to_string());
        assert_eq!(clone.get_metadata(pos, "k").as_deref(), Some("v"));
        clone.set_metadata(pos, "k2", "v2".to_string());
        assert_eq!(map.get_metadata(pos, "k2").as_deref(), Some("v2"));
        assert!(map.remove_metadata(pos, "k"));
        // k2 sigue en ambos: el registro es compartido.
        assert!(map.has_metadata(pos));
        assert!(clone.has_metadata(pos));
        assert_eq!(clone.get_metadata(pos, "k"), None);
    }

    #[test]
    fn metadata_allows_empty_keys_and_values() {
        let map = Map::new();
        let pos = V3S::ZERO;
        // Clave vacía: permitida (Luanti lo permite).
        map.set_metadata(pos, "", "valor".to_string());
        assert_eq!(map.get_metadata(pos, "").as_deref(), Some("valor"));
        // Valor vacío: se almacena tal cual (divergencia documentada de
        // upstream, donde valor vacío = borrar; aquí el borrado es
        // explícito vía remove_metadata).
        map.set_metadata(pos, "k", String::new());
        assert_eq!(map.get_metadata(pos, "k"), Some(String::new()));
        assert!(map.has_metadata(pos));
        assert!(map.remove_metadata(pos, ""));
        assert!(map.remove_metadata(pos, "k"));
        assert!(!map.has_metadata(pos));
    }

    #[test]
    fn metadata_persistence_round_trip_between_maps() {
        // Simula la persistencia de la ola 2: serializar la entrada a
        // bytes, deserializarla e instalarla en otro Map.
        let source = Map::new();
        let pos = V3S::new(2, -1, 4);
        source.set_metadata(pos, "owner", "ana".to_string());
        source.set_metadata(pos, "inventory", "main:a 1".to_string());
        let bytes = source.metadata(pos).unwrap().to_bytes();

        let target = Map::new();
        target.set_node_metadata(pos, NodeMetadata::from_bytes(&bytes).unwrap());
        assert_eq!(source.metadata(pos), target.metadata(pos));
        assert_eq!(target.get_metadata(pos, "owner").as_deref(), Some("ana"));
        assert_eq!(
            target.get_metadata(pos, "inventory").as_deref(),
            Some("main:a 1")
        );
        // Las posiciones coinciden en ambos mapas.
        assert_eq!(target.metadata_positions(), vec![pos]);
    }

    #[test]
    fn metadata_survives_poisoned_lock() {
        let map = Map::new();
        map.set_metadata(V3S::ZERO, "a", "1".to_string());

        // Pánico con el lock de escritura tomado (lo envenena); el hook
        // por defecto se silencia para no ensuciar los logs de CI.
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = map.node_metadata.write().unwrap();
            panic!("pánico simulado con el lock de metadatos tomado");
        }));
        std::panic::set_hook(previous);
        assert!(result.is_err());

        // Política documentada: recuperación con into_inner; el registro
        // conserva los datos y sigue funcionando.
        assert_eq!(map.get_metadata(V3S::ZERO, "a").as_deref(), Some("1"));
        map.set_metadata(V3S::ZERO, "b", "2".to_string());
        assert_eq!(map.metadata(V3S::ZERO).unwrap().len(), 2);
        assert!(map.clear_metadata(V3S::ZERO));
    }
}
