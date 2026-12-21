//! Estado del mundo del frontend: réplica local del [`Map`] del servidor,
//! registro CPU de mallas (re-subida tras Suspended/Resumed) y pipeline de
//! diffs → mallado. LÓGICA PURA donde sea posible (testeable en host; la ruta
//! GPU vive en `lrender`/`app.rs`).
//!
//! # Flujo
//!
//! 1. El hilo de red ([`crate::net`]) aplica los mensajes del servidor a su
//!    [`lclient::Client`] y clona los chunks afectados ([`ChunkUpdate`]) hacia
//!    el event loop vía `AppEvent::WorldChanged`.
//! 2. [`WorldState::apply_chunk`] vuelca cada chunk en la réplica local
//!    (`Map::get_or_create_block` + copia nodo a nodo) y lo marca sucio, junto
//!    con sus vecinos ya cargados (las caras de borde dependen de los
//!    vecinos: al llegar uno nuevo, el chunk contiguo se re-malla).
//! 3. [`WorldState::drain_dirty`] devuelve los chunks sucios (deduplicados) y
//!    limpia el set; el frontend los malla (`mesh_chunk`, con culling de
//!    caras y oclusión ambiental de [`lmesh::mesh_block`] resolviendo la
//!    adyacencia —incluso entre chunks— contra la réplica) y sube el resultado
//!    al renderer (o borra la subida si el chunk ya no existe).
//! 4. El registro [`WorldState::meshes`] guarda la `BlockMesh` de cada chunk:
//!    al suspender la app los buffers GPU mueren con el device, y al reanudar
//!    el frontend re-sube todo desde este registro CPU.
//!
//! # Criterios de solidez (documentados, con su porqué)
//!
//! * [`WorldState::solid_at`] (criterio del raycast y de "opaco" para el
//!   mallador): un voxel es sólido si su bloque existe en la réplica, su nodo
//!   está registrado en [`ContentDefinitions`] y la definición es `solid`.
//! * **Bloque ausente** (aún no streameado): para el mallador cuenta como
//!   **aire** (no opaco → se emiten las caras del borde del terreno
//!   streameado; feedback visual inmediato durante la carga progresiva y
//!   menos huecos fantasma; la niebla de lrender cubre el borde). Para el
//!   raycast NO es apuntlable (no se mina terreno que el cliente no tiene —
//!   [`WorldState::pointable_at`]).
//! * **Contenido no registrado** (p. ej. un nodo de mod que el registro
//!   local no conoce): no se dibuja (lo salta `lmesh::mesh_block`) y no es
//!   sólido ni apuntlable. Subset documentado: el registro local es el de
//!   [`lworldgen`], idéntico al de `lserver` por defecto.

use std::collections::{BTreeMap, BTreeSet};

use lcore::{NodeId, MAP_BLOCK_SIZE, V3F, V3S};
use lmap::{ContentDefinition, ContentDefinitions, Map, MapBlock, MapNode};
use lmesh::{mesh_block, BlockMesh};

/// Un chunk recibido del servidor: posición de chunk + copia del bloque.
///
/// `MapBlock` es `Clone` (4096 nodos = 16 KiB): el hilo de red clona el chunk
/// aplicado y lo manda por el evento `AppEvent::WorldChanged`; el costo de la
/// copia es despreciable frente al bulk de 16 KiB que ya viajó por la red.
pub type ChunkUpdate = (V3S, MapBlock);

/// Estado del mundo del frontend (ver el módulo).
#[derive(Debug)]
pub struct WorldState {
    /// Réplica local del mapa del servidor (posición de chunk → bloque).
    map: Map,
    /// Registro de contenidos: los ids/nombres del generador de mundo
    /// (`lworldgen::register_contents`: air/stone/dirt/grass/water/bedrock,
    /// ids 10..=15 — el mismo registro que usa `lserver`, así los ids que
    /// llegan del servidor resuelven aquí).
    contents: ContentDefinitions,
    /// Registro CPU de mallas subidas (re-subida tras Suspended/Resumed).
    meshes: BTreeMap<V3S, BlockMesh>,
    /// Chunks pendientes de re-mallar (orden determinista).
    dirty: BTreeSet<V3S>,
}

impl Default for WorldState {
    /// [`WorldState::new`].
    fn default() -> Self {
        Self::new()
    }
}

impl WorldState {
    /// Estado nuevo con el registro de contenidos de [`lworldgen`].
    ///
    /// Registrar sobre un [`ContentDefinitions`] recién creado no puede fallar
    /// (ids distintos sobre registro vacío); si algo cambiara en el futuro el
    /// error se loguea y el registro queda parcial (lo no registrado no se
    /// dibuja — nunca hay pánico).
    #[must_use]
    pub fn new() -> Self {
        let mut contents = ContentDefinitions::new();
        if let Err(err) = lworldgen::register_contents(&mut contents) {
            tracing::error!(%err, "landroid: failed to register world contents");
        }
        Self {
            map: Map::new(),
            contents,
            meshes: BTreeMap::new(),
            dirty: BTreeSet::new(),
        }
    }

    /// La réplica del mapa (solo lectura: raycast y mallado).
    #[must_use]
    pub fn map(&self) -> &Map {
        &self.map
    }

    /// El registro de contenidos (solo lectura).
    #[must_use]
    pub fn contents(&self) -> &ContentDefinitions {
        &self.contents
    }

    /// ¿Cuántos chunks tiene la réplica?
    #[must_use]
    pub fn chunk_count(&self) -> usize {
        self.map.block_count()
    }

    /// Chunk de la posición absoluta `abs` (división por piso entre 16; la
    /// misma de `lclient::split_node_position` y del `>> 4` upstream).
    #[must_use]
    pub fn chunk_of(abs: V3S) -> V3S {
        V3S::new(
            abs.x.div_euclid(MAP_BLOCK_SIZE),
            abs.y.div_euclid(MAP_BLOCK_SIZE),
            abs.z.div_euclid(MAP_BLOCK_SIZE),
        )
    }

    /// Coordenadas locales (0..=15) de la posición absoluta `abs` dentro de su
    /// chunk.
    #[must_use]
    pub fn local_of(abs: V3S) -> V3S {
        V3S::new(
            abs.x.rem_euclid(MAP_BLOCK_SIZE),
            abs.y.rem_euclid(MAP_BLOCK_SIZE),
            abs.z.rem_euclid(MAP_BLOCK_SIZE),
        )
    }

    /// Posición absoluta del voxel `local` dentro del chunk `chunk` (en
    /// aritmética i32: sin overflow ni saturación; el llamador decide el
    /// rango).
    #[must_use]
    pub fn absolute_of_i32(chunk: V3S, local: [i32; 3]) -> [i32; 3] {
        [
            i32::from(chunk.x) * i32::from(MAP_BLOCK_SIZE) + local[0],
            i32::from(chunk.y) * i32::from(MAP_BLOCK_SIZE) + local[1],
            i32::from(chunk.z) * i32::from(MAP_BLOCK_SIZE) + local[2],
        ]
    }

    /// Los 6 vecinos faciales (±x, ±y, ±z) del chunk `pos`.
    #[must_use]
    pub fn neighbors_of(pos: V3S) -> [V3S; 6] {
        [
            V3S::new(pos.x - 1, pos.y, pos.z),
            V3S::new(pos.x + 1, pos.y, pos.z),
            V3S::new(pos.x, pos.y - 1, pos.z),
            V3S::new(pos.x, pos.y + 1, pos.z),
            V3S::new(pos.x, pos.y, pos.z - 1),
            V3S::new(pos.x, pos.y, pos.z + 1),
        ]
    }

    /// ¿El voxel absoluto `pos` existe y su contenido es `solid`?
    ///
    /// Criterio del raycast y de "opaco" para el mallador (ver el módulo):
    /// bloque ausente, nodo `IGNORE` o contenido no registrado → `false`.
    #[must_use]
    pub fn solid_at(map: &Map, contents: &ContentDefinitions, pos: V3S) -> bool {
        Self::definition_at(map, contents, pos).is_some_and(|def| def.solid)
    }

    /// ¿El voxel absoluto `pos` detiene el rayo de minado/colocación?
    ///
    /// Como [`Self::solid_at`] pero el contenido registrado con `pointable`
    /// (aunque no sólido, p. ej. agua) también detiene; los bloques ausentes
    /// atraviesan (no se mina terreno sin cargar).
    #[must_use]
    pub fn pointable_at(map: &Map, contents: &ContentDefinitions, pos: V3S) -> bool {
        Self::definition_at(map, contents, pos).is_some_and(|def| def.pointable || def.solid)
    }

    /// Definición del contenido del voxel absoluto `pos`, si el bloque y el
    /// contenido existen. El resultado presta de `contents` (el nodo se copia:
    /// `MapNode` es `Copy`, no hay préstamo del guard del bloque).
    fn definition_at<'a>(
        map: &Map,
        contents: &'a ContentDefinitions,
        pos: V3S,
    ) -> Option<&'a ContentDefinition> {
        let block = map.get_block(Self::chunk_of(pos)).ok()?;
        let guard = block.read().ok()?;
        let node = guard.get_node(Self::local_of(pos)).ok()?;
        contents.get(node.content()).ok()
    }

    /// El nodo del voxel absoluto `pos` (None: el bloque o el voxel no
    /// existen). Mismo patrón de lock que [`Self::definition_at`]; el nodo
    /// se copia (`MapNode` es `Copy`).
    fn node_at(map: &Map, pos: V3S) -> Option<MapNode> {
        let block = map.get_block(Self::chunk_of(pos)).ok()?;
        let guard = block.read().ok()?;
        guard.get_node(Self::local_of(pos)).ok()
    }

    /// Id del contenido del voxel absoluto `pos` (None: el bloque no está
    /// cargado o el voxel no existe). Lectura corta bajo lock; lo usa el
    /// frontend para el contenido ANTERIOR de [`Self::apply_local_edit`]
    /// (ola A2c: `on_node_change` de los mods recibe `old`/`new`).
    #[must_use]
    pub fn node_content_at(&self, pos: V3S) -> Option<NodeId> {
        Self::node_at(&self.map, pos).map(|node| node.content())
    }

    /// Vuelca el chunk recibido en la réplica y lo marca sucio junto con sus
    /// vecinos faciales ya cargados.
    ///
    /// La copia es nodo a nodo (`MapBlock` no expone "reemplazar todo"): 4096
    /// escrituras baratas bajo UN write-lock del bloque destino.
    ///
    /// # Chunks idénticos
    ///
    /// Si el chunk recibido es IDÉNTICO al que ya hay en la réplica, NO se
    /// marca sucio: es la optimización que hace barata la reconexión (el
    /// servidor re-streamea TODO al reconectar; sin esto, cada reconexión
    /// re-mallaría el mundo entero). Un chunk idéntico no cambia geometría
    /// alguna, así que omitir el re-mallado es invisible.
    pub fn apply_chunk(&mut self, update: &ChunkUpdate) {
        let (pos, block) = update;
        let dest = self.map.get_or_create_block(*pos);
        let mut changed = false;
        if let Ok(mut guard) = dest.write() {
            for z in 0..MAP_BLOCK_SIZE {
                for y in 0..MAP_BLOCK_SIZE {
                    for x in 0..MAP_BLOCK_SIZE {
                        let local = V3S::new(x, y, z);
                        // get_node solo falla fuera de 0..=15: imposible aquí.
                        if let Ok(node) = block.get_node(local) {
                            if guard.get_node(local).ok() != Some(node) {
                                changed = true;
                                let _ = guard.set_node(local, node);
                            }
                        }
                    }
                }
            }
        }
        if changed {
            self.mark_dirty_with_neighbors(*pos);
        }
    }

    /// Marca `pos` sucia; si algún vecino facial ya está cargado en la
    /// réplica, también se marca (sus caras de borde dependen de `pos`).
    pub fn mark_dirty_with_neighbors(&mut self, pos: V3S) {
        self.dirty.insert(pos);
        for neighbor in Self::neighbors_of(pos) {
            if self.map.get_block(neighbor).is_ok() {
                self.dirty.insert(neighbor);
            }
        }
    }

    /// Aplica un snapshot de contenidos del servidor (`TOCLIENT_CONTENTS_SYNC`,
    /// ola A1 de la API de contenido): registra las entradas cuyo id y nombre
    /// no estén ya en el registro local (las de worldgen ya coinciden y se
    /// saltan; los contenidos de mods entran con su color/dureza/drawtype) y
    /// marca TODOS los chunks cargados para re-mallar si algo se añadió (el
    /// color de los nodos ya presentes puede cambiar). Devuelve cuántos se
    /// añadieron.
    pub fn apply_contents_sync(&mut self, entries: &[lnet::ContentEntry]) -> usize {
        use lmap::DrawType;
        let mut added = 0usize;
        for entry in entries {
            let id = NodeId(entry.id);
            if self.contents.contains(id) || self.contents.find_by_name(&entry.name).is_some() {
                continue;
            }
            let def = ContentDefinition {
                name: entry.name.clone(),
                description: entry.description.clone(),
                solid: entry.solid,
                walkable: entry.walkable,
                pointable: entry.pointable,
                diggable: entry.diggable,
                drawtype: DrawType::from_name(&entry.drawtype).unwrap_or(DrawType::Solid),
                light_source: entry.light_source.min(14),
                color: entry.color,
                hardness: entry.hardness,
                drops: entry.drops.map(NodeId),
            };
            match self.contents.register(id, def) {
                Ok(()) => added += 1,
                Err(err) => {
                    tracing::warn!(id = entry.id, name = %entry.name, %err, "landroid: contenido del sync ignorado");
                }
            }
        }
        if added > 0 {
            for pos in self.map.sorted_positions() {
                self.dirty.insert(pos);
            }
        }
        added
    }

    /// Edición LOCAL (modo solo, [`crate::solo`]): pone `content` en la
    /// posición absoluta `pos` de la réplica y marca el chunk sucio junto
    /// con sus vecinos faciales ya cargados (el frontend re-malla solo
    /// esos: [`Self::drain_dirty`] → [`Self::mesh_chunk`]).
    ///
    /// Reglas (subset documentado):
    ///
    /// 1. `content` debe estar registrado en [`Self::contents`] (contenido
    ///    desconocido → rechazado: no se dibuja ni se define).
    /// 2. El chunk de `pos` debe existir en la réplica: el mundo solo es
    ///    acotado ([`crate::solo::SOLO_RADIUS`]) y no se crean bloques
    ///    flotantes en chunks sin cargar.
    /// 3. `content` sólido (colocación): la celda actual NO debe ser sólida
    ///    (aire, agua o sin registrar). `content` no sólido (cavar, p. ej.
    ///    aire): el nodo actual debe estar registrado y ser `diggable`
    ///    (bedrock y agua no se cavan, como en el upstream de Luanti).
    ///
    /// A diferencia de `lserver::apply_node` (que aplica lo que el cliente
    /// mande —el subset no valida—), el modo local hace cumplir las reglas
    /// 1 y 3: aquí el frontend es la única autoridad y no hay servidor que
    /// valide.
    ///
    /// Devuelve `true` si el nodo se aplicó (en ese caso el chunk queda
    /// sucio junto con sus vecinos cargados).
    pub fn apply_local_edit(&mut self, pos: V3S, content: NodeId) -> bool {
        // Regla 1: el contenido debe existir en el registro.
        if self.contents.get(content).is_err() {
            return false;
        }
        let chunk = Self::chunk_of(pos);
        // Regla 2: el chunk debe estar cargado (nada de bloques flotantes).
        let Ok(block) = self.map.get_block(chunk) else {
            return false;
        };
        let local = Self::local_of(pos);
        // Regla 3: validar contra el nodo actual (lectura corta del guard).
        let current = block
            .read()
            .ok()
            .and_then(|guard| guard.get_node(local).ok());
        let Some(current) = current else {
            // Imposible (local siempre cae en 0..=15); default seguro.
            return false;
        };
        let placing = self.contents.get(content).is_ok_and(|def| def.solid);
        let allowed = if placing {
            // Colocación: la celda actual no debe ser sólida (un contenido
            // no registrado no es sólido: se permite).
            !self
                .contents
                .get(current.content())
                .is_ok_and(|def| def.solid)
        } else {
            // Cavar: el nodo actual debe estar registrado y ser cavable.
            self.contents
                .get(current.content())
                .is_ok_and(|def| def.diggable)
        };
        if !allowed {
            return false;
        }
        let mut applied = false;
        if let Ok(mut guard) = block.write() {
            // set_node solo falla fuera de 0..=15: imposible aquí.
            applied = guard.set_node(local, MapNode::new(content)).is_ok();
        }
        if applied {
            self.mark_dirty_with_neighbors(chunk);
        }
        applied
    }

    /// Escritura directa del MOTOR (Fase 17): pone `content` en la posición
    /// absoluta `pos` si el chunk está cargado y el contenido está
    /// registrado, y marca el chunk sucio junto con sus vecinos faciales
    /// cargados.
    ///
    /// A diferencia de [`Self::apply_local_edit`] NO aplica las reglas del
    /// jugador: la simula de fluidos y la decoración de worldgen de mods
    /// son decisiones del motor, no de un tap (el raycast/`diggable` no
    /// aplica a ellas). El llamador es responsable de la política (p. ej.
    /// sólo pisar aire o su propio fluido).
    ///
    /// Devuelve `true` si el nodo se aplicó.
    pub fn set_node_direct(&mut self, pos: V3S, content: NodeId) -> bool {
        // Regla 1: el contenido debe existir en el registro.
        if self.contents.get(content).is_err() {
            return false;
        }
        let chunk = Self::chunk_of(pos);
        // Regla 2: el chunk debe estar cargado (nada de bloques flotantes).
        let Ok(block) = self.map.get_block(chunk) else {
            return false;
        };
        let local = Self::local_of(pos);
        let mut applied = false;
        if let Ok(mut guard) = block.write() {
            // set_node solo falla fuera de 0..=15: imposible aquí.
            applied = guard.set_node(local, MapNode::new(content)).is_ok();
        }
        if applied {
            self.mark_dirty_with_neighbors(chunk);
        }
        applied
    }

    /// Aplica el color base de un material de mod (Fase 17, `ltextures`)
    /// al contenido homónimo por nombre: si el color CAMBIA, marca todos
    /// los chunks cargados sucios (re-mallado completo, igual que
    /// [`Self::apply_contents_sync`], porque el color vive horneado en la
    /// malla). Devuelve `true` si el color cambió.
    pub fn apply_material_color(&mut self, name: &str, color: [u8; 3]) -> bool {
        let id = self.contents.find_by_name(name).map(|(id, _)| id);
        let Some(id) = id else {
            return false;
        };
        if !self.contents.set_color(id, color) {
            return false;
        }
        for pos in self.map.sorted_positions() {
            self.dirty.insert(pos);
        }
        true
    }

    /// Devuelve (y limpia) los chunks pendientes de re-mallar.
    ///
    /// Solo devuelve chunks que existen en la réplica; los que NO existen se
    /// eliminan del registro de mallas (el frontend borra su subida GPU) y se
    /// descartan.
    pub fn drain_dirty(&mut self) -> Vec<V3S> {
        let dirty = std::mem::take(&mut self.dirty);
        dirty
            .into_iter()
            .filter(|pos| {
                if self.map.get_block(*pos).is_ok() {
                    true
                } else {
                    // El chunk ya no existe en la réplica: fuera del registro
                    // CPU (el frontend borra su subida GPU al drenar).
                    self.meshes.remove(pos);
                    false
                }
            })
            .collect()
    }

    /// ¿Hay chunks pendientes de re-mallar?
    #[must_use]
    pub fn has_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// Malla el chunk `pos` con [`mesh_block`]: culling de caras y oclusión
    /// ambiental resolviendo la adyacencia (incluso entre chunks) contra la
    /// réplica. `None` si el chunk no existe en el mapa.
    ///
    /// El closure de opacidad recibe coordenadas LOCALES (pueden salir de
    /// `0..=15`: los vecinos faciales/AO cruzan fronteras), las convierte a
    /// absolutas en i32 (sin overflow) y aplica [`Self::solid_at`]: un vecino
    /// ausente es aire (ver el módulo).
    pub fn mesh_chunk(&self, pos: V3S) -> Option<BlockMesh> {
        let block = self.map.get_block(pos).ok()?;
        let guard = block.read().ok()?;
        let map = &self.map;
        let contents = &self.contents;
        let opaque = |x: i16, y: i16, z: i16| -> bool {
            let abs = Self::absolute_of_i32(pos, [i32::from(x), i32::from(y), i32::from(z)]);
            let Some(abs_voxel) = absolute_to_v3s(abs) else {
                // Fuera del rango i16: frontera del mundo → opaco (no hay
                // geo más allá; el culling de ese borde es irrelevante).
                return true;
            };
            // Opaco = registrado y sólido (lmesh CULLA la cara hacia un
            // vecino opaco); ausente/no registrado = aire → la cara se emite
            // (ver el módulo).
            Self::solid_at(map, contents, abs_voxel)
        };
        // Luz de las caras (contrato de `mesh_block`): el param1 del nodo
        // al que la cara mira hacia afuera, resuelto EN la réplica (adyacencia
        // cruzada entre chunks incluida). Ausente/fuera del mundo → 0 (oscuro;
        // la luz de Luanti vive en los nodos no sólidos —ver lmesh).
        let light_at = |x: i16, y: i16, z: i16| -> u8 {
            let abs = Self::absolute_of_i32(pos, [i32::from(x), i32::from(y), i32::from(z)]);
            let Some(abs_voxel) = absolute_to_v3s(abs) else {
                return 0;
            };
            Self::node_at(map, abs_voxel).map_or(0, |node| node.param1)
        };
        Some(mesh_block(&guard, contents, &opaque, &light_at))
    }

    /// Registra la malla CPU del chunk `pos` (re-subida tras Suspended).
    pub fn set_mesh(&mut self, pos: V3S, mesh: BlockMesh) {
        self.meshes.insert(pos, mesh);
    }

    /// Elimina la malla CPU del chunk `pos`; devuelve si existía.
    pub fn remove_mesh(&mut self, pos: V3S) -> bool {
        // BTreeMap::remove toma la clave por referencia en el std actual.
        self.meshes.remove(&pos).is_some()
    }

    /// Itera `(pos, malla)` del registro CPU en orden determinista (la re-
    /// subida post-Resumed recorre este iterador).
    pub fn meshes(&self) -> impl Iterator<Item = (V3S, &BlockMesh)> + '_ {
        self.meshes.iter().map(|(&pos, mesh)| (pos, mesh))
    }

    /// Número de mallas en el registro CPU.
    #[must_use]
    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    /// Raycast de minado/colocación desde `origin` a lo largo de `dir` (ver
    /// [`crate::ray`]); el criterio de "detiene el rayo" es
    /// [`Self::pointable_at`].
    #[must_use]
    pub fn raycast(&self, origin: V3F, dir: [f32; 3], max_dist: f32) -> Option<crate::ray::RayHit> {
        let map = &self.map;
        let contents = &self.contents;
        crate::ray::raycast_with(
            map,
            contents,
            origin,
            dir,
            max_dist,
            &|map, contents, pos| Self::pointable_at(map, contents, pos),
        )
    }
}

/// Convierte una posición absoluta i32 a [`V3S`] con chequeo de rango i16
/// (fuera → `None`; sin pánico). Función libre: `V3S` es un tipo externo y la
/// regla huérfana prohíbe implementar `TryFrom` para él.
fn absolute_to_v3s(abs: [i32; 3]) -> Option<V3S> {
    Some(V3S::new(
        i16::try_from(abs[0]).ok()?,
        i16::try_from(abs[1]).ok()?,
        i16::try_from(abs[2]).ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use lcore::{NodeId, V3F};
    use lmap::{ContentDefinition, DrawType, MapBlock, MapNode};

    use super::*;

    const STONE: NodeId = NodeId(1);
    const AIR: NodeId = NodeId(2);
    const WATER: NodeId = NodeId(3);

    fn stone_block() -> MapBlock {
        let mut block = MapBlock::new();
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    block
                        .set_node(V3S::new(x, y, z), MapNode::new(STONE))
                        .unwrap();
                }
            }
        }
        block
    }

    /// Mundo de prueba con los tres contenidos usados en los tests
    /// (stone sólido, air, agua pointable-no-sólida).
    fn test_world() -> WorldState {
        let mut world = WorldState::new();
        world
            .contents
            .register(
                STONE,
                ContentDefinition {
                    solid: true,
                    pointable: true,
                    ..ContentDefinition::new("stone", "Stone", DrawType::Solid)
                },
            )
            .unwrap();
        world
            .contents
            .register(AIR, ContentDefinition::new("air", "Air", DrawType::Air))
            .unwrap();
        world
            .contents
            .register(
                WATER,
                ContentDefinition {
                    pointable: true,
                    ..ContentDefinition::new("water", "Water", DrawType::Fluid)
                },
            )
            .unwrap();
        world
    }

    #[test]
    fn chunk_and_local_roundtrip() {
        // Positivas y negativas (división por piso, no truncamiento).
        for abs in [
            V3S::new(0, 0, 0),
            V3S::new(15, 15, 15),
            V3S::new(16, 16, 16),
            V3S::new(-1, -1, -1),
            V3S::new(-16, -17, 33),
            V3S::new(100, -100, 0),
        ] {
            let chunk = WorldState::chunk_of(abs);
            let local = WorldState::local_of(abs);
            assert_eq!(
                WorldState::absolute_of_i32(
                    chunk,
                    [i32::from(local.x), i32::from(local.y), i32::from(local.z)]
                ),
                [i32::from(abs.x), i32::from(abs.y), i32::from(abs.z)],
                "roundtrip {abs:?}"
            );
            assert!((0..16).contains(&local.x));
            assert!((0..16).contains(&local.y));
            assert!((0..16).contains(&local.z));
        }
    }

    #[test]
    fn neighbors_are_the_six_faces() {
        assert_eq!(
            WorldState::neighbors_of(V3S::new(5, 6, 7)),
            [
                V3S::new(4, 6, 7),
                V3S::new(6, 6, 7),
                V3S::new(5, 5, 7),
                V3S::new(5, 7, 7),
                V3S::new(5, 6, 6),
                V3S::new(5, 6, 8),
            ]
        );
    }

    #[test]
    fn apply_chunk_populates_replica_and_dirties_neighbors() {
        let mut world = test_world();
        // Llega el chunk (0,0,0): sin vecinos cargados, solo él está sucio.
        world.apply_chunk(&(V3S::ZERO, stone_block()));
        assert_eq!(world.chunk_count(), 1);
        assert_eq!(world.drain_dirty(), vec![V3S::ZERO]);
        assert!(!world.has_dirty());

        // Llega el vecino (1,0,0): se marca ÉL y también el chunk previo
        // (sus caras +X dependen del nuevo vecino).
        world.apply_chunk(&(V3S::new(1, 0, 0), stone_block()));
        let mut dirty = world.drain_dirty();
        dirty.sort();
        assert_eq!(dirty, vec![V3S::ZERO, V3S::new(1, 0, 0)]);
    }

    #[test]
    fn apply_chunk_skips_identical_chunks() {
        // La reconexión re-streamea TODO: un chunk idéntico no debe ensuciar
        // (ni re-mallar) — ver apply_chunk.
        let mut world = test_world();
        world.apply_chunk(&(V3S::ZERO, stone_block()));
        assert_eq!(world.drain_dirty(), vec![V3S::ZERO]);
        // Mismo contenido otra vez: sin cambios → nada sucio.
        world.apply_chunk(&(V3S::ZERO, stone_block()));
        assert!(!world.has_dirty());
        assert_eq!(world.drain_dirty(), Vec::new());
        // Contenido distinto: sí ensucia.
        let mut modified = stone_block();
        modified
            .set_node(V3S::new(3, 3, 3), MapNode::new(AIR))
            .unwrap();
        world.apply_chunk(&(V3S::ZERO, modified));
        assert_eq!(world.drain_dirty(), vec![V3S::ZERO]);
    }

    #[test]
    fn drain_dirty_drops_chunks_missing_from_replica() {
        let mut world = test_world();
        world.apply_chunk(&(V3S::ZERO, stone_block()));
        world.set_mesh(V3S::ZERO, BlockMesh::default());
        // Un chunk marcado sucio que ya no existe en la réplica: se descarta
        // y se borra su malla CPU.
        world.mark_dirty_with_neighbors(V3S::new(9, 9, 9));
        let dirty = world.drain_dirty();
        assert_eq!(dirty, vec![V3S::ZERO]);
        assert_eq!(world.mesh_count(), 1);
    }

    #[test]
    fn mesh_chunk_culls_interior_faces() {
        let mut world = test_world();
        world.apply_chunk(&(V3S::ZERO, stone_block()));
        world.drain_dirty();
        let mesh = world.mesh_chunk(V3S::ZERO).expect("mesh");
        // Bloque sólido completo con vecinos ausentes (= aire para el
        // mallador): se emiten las caras de los 6 lados exteriores
        // (6 × 16×16 = 1536 quads); las caras interiores (vecino sólido) se
        // cullean. lmesh emite UN quad por cara de nodo (sin fusión
        // greedy): 4 vértices y 6 índices por quad.
        assert_eq!(mesh.vertex_count(), 1536 * 4);
        assert_eq!(mesh.index_count(), 1536 * 6);
    }

    #[test]
    fn mesh_chunk_crosses_chunk_boundaries() {
        let mut world = test_world();
        // Dos chunks sólidos contiguos: la cara interior entre ellos debe
        // cullearse (el mallador resuelve el vecino en el OTRO chunk).
        world.apply_chunk(&(V3S::ZERO, stone_block()));
        world.apply_chunk(&(V3S::new(1, 0, 0), stone_block()));
        world.drain_dirty();
        let mesh0 = world.mesh_chunk(V3S::ZERO).expect("mesh 0");
        // Sin culling cruzado serían 6 lados (1536 quads); con el vecino
        // +X opaco, 5 lados: 5 × 256 = 1280 quads.
        assert_eq!(mesh0.vertex_count(), 1280 * 4, "5 lados visibles");
    }

    #[test]
    fn mesh_chunk_missing_returns_none() {
        let world = test_world();
        assert!(world.mesh_chunk(V3S::new(3, 3, 3)).is_none());
    }

    #[test]
    fn solid_pointable_and_absent_blocks() {
        let mut world = test_world();
        let mut block = stone_block();
        // Hueco de aire + celda de agua en coords conocidas.
        block
            .set_node(V3S::new(1, 1, 1), MapNode::new(AIR))
            .unwrap();
        block
            .set_node(V3S::new(2, 1, 1), MapNode::new(WATER))
            .unwrap();
        world.apply_chunk(&(V3S::ZERO, block));

        let map = world.map();
        let defs = world.contents();
        // Stone: sólido y pointable.
        assert!(WorldState::solid_at(map, defs, V3S::new(0, 0, 0)));
        assert!(WorldState::pointable_at(map, defs, V3S::new(0, 0, 0)));
        // Aire: no sólido, no pointable.
        assert!(!WorldState::solid_at(map, defs, V3S::new(1, 1, 1)));
        assert!(!WorldState::pointable_at(map, defs, V3S::new(1, 1, 1)));
        // Agua: pointable pero NO sólida.
        assert!(WorldState::pointable_at(map, defs, V3S::new(2, 1, 1)));
        assert!(!WorldState::solid_at(map, defs, V3S::new(2, 1, 1)));
        // Bloque ausente: no sólido NI pointable (ver el módulo).
        assert!(!WorldState::solid_at(map, defs, V3S::new(500, 0, 0)));
        assert!(!WorldState::pointable_at(map, defs, V3S::new(500, 0, 0)));
    }

    #[test]
    fn raycast_stops_at_water_and_solid() {
        let mut world = test_world();
        let mut block = stone_block();
        block
            .set_node(V3S::new(2, 0, 0), MapNode::new(AIR))
            .unwrap();
        block
            .set_node(V3S::new(3, 0, 0), MapNode::new(WATER))
            .unwrap();
        world.apply_chunk(&(V3S::ZERO, block));

        // Desde (2.5, 0.5, 0.5) hacia +X: el siguiente voxel es agua (3,0,0)
        // → hit con normal -X (el agua detiene el rayo: pointable).
        let hit = world
            .raycast(V3F::new(2.5, 0.5, 0.5), [1.0, 0.0, 0.0], 6.0)
            .expect("hit en el agua");
        assert_eq!(hit.pos, V3S::new(3, 0, 0));
        assert_eq!(hit.normal, [-1, 0, 0]);

        // Desde el mismo punto hacia -X: stone en (1,0,0) → hit.
        let hit = world
            .raycast(V3F::new(2.5, 0.5, 0.5), [-1.0, 0.0, 0.0], 6.0)
            .expect("hit en stone");
        assert_eq!(hit.pos, V3S::new(1, 0, 0));
        assert_eq!(hit.normal, [1, 0, 0]);
    }

    #[test]
    fn raycast_traverses_absent_blocks() {
        // Terreno ausente: el rayo no golpea nada (no se mina lo sin cargar).
        let world = test_world();
        assert!(world.raycast(V3F::ZERO, [1.0, 0.0, 0.0], 100.0).is_none());
    }

    /// Mundo de prueba del modo solo: terreno generado de verdad (un
    /// [`lworldgen::TerrainGenerator`] con semilla fija) en la columna de
    /// chunks (0, y, 0) — los cuatro niveles Y, así la superficie cae en un
    /// chunk cargado sea cual sea la altura.
    fn solo_test_world() -> WorldState {
        let mut world = WorldState::new();
        let gen = lworldgen::TerrainGenerator::new(&lworldgen::WorldGenSettings {
            seed: 7,
            ..Default::default()
        });
        for y in 0..=crate::solo::SOLO_MAX_CHUNK_Y {
            let pos = V3S::new(0, y as i16, 0);
            world.apply_chunk(&(pos, gen.generate_block(pos)));
        }
        world.drain_dirty();
        world
    }

    /// Generador con la misma semilla que [`solo_test_world`] (para saber
    /// dónde está la superficie de una columna).
    fn solo_test_gen() -> lworldgen::TerrainGenerator {
        lworldgen::TerrainGenerator::new(&lworldgen::WorldGenSettings {
            seed: 7,
            ..Default::default()
        })
    }

    fn node_at(world: &WorldState, pos: V3S) -> NodeId {
        let block = world.map().get_block(WorldState::chunk_of(pos)).unwrap();
        // El guard vive en una sentencia propia (no en la cola): su
        // temporal se suelta antes de devolver el `NodeId` (Copy).
        let content = block
            .read()
            .unwrap()
            .get_node(WorldState::local_of(pos))
            .unwrap()
            .content();
        content
    }

    /// Chunks que carga [`solo_test_world`]: la columna Y completa del
    /// origen (el fixture no carga vecinos X/Z).
    fn solo_fixture_chunks() -> Vec<V3S> {
        (0..=crate::solo::SOLO_MAX_CHUNK_Y)
            .map(|y| V3S::new(0, y as i16, 0))
            .collect()
    }

    /// Set de sucios esperado al editar `center`: el chunk mismo + sus
    /// vecinos faciales que estén en `loaded` (`drain_dirty` devuelve los
    /// chunks en orden de [`std::collections::BTreeSet`]: ordenado).
    fn expected_dirty(center: V3S, loaded: &[V3S]) -> Vec<V3S> {
        let mut expected = vec![center];
        for neighbor in WorldState::neighbors_of(center) {
            if loaded.contains(&neighbor) {
                expected.push(neighbor);
            }
        }
        expected.sort();
        expected.dedup();
        expected
    }

    #[test]
    fn local_edit_digs_surface_and_dirties_chunk() {
        let mut world = solo_test_world();
        let h = solo_test_gen().surface_height(8, 8);
        let surface = V3S::new(8, h, 8);
        let surface_chunk = WorldState::chunk_of(surface);
        // Cavar la superficie (césped/tierra, cavables) → aire.
        assert!(world.apply_local_edit(surface, lworldgen::ID_AIR));
        assert_eq!(node_at(&world, surface), lworldgen::ID_AIR);
        // Sucios: el chunk afectado + sus vecinos Y ya cargados por el
        // fixture (no hay vecinos X/Z cargados).
        let loaded = solo_fixture_chunks();
        assert_eq!(world.drain_dirty(), expected_dirty(surface_chunk, &loaded));
        assert!(!world.has_dirty());
    }

    #[test]
    fn node_content_at_reads_the_current_node() {
        // Ola A2c (on_node_change): el frontend lee el contenido ANTERIOR
        // con este método antes de editar.
        let world = solo_test_world();
        let h = solo_test_gen().surface_height(8, 8);
        let surface = V3S::new(8, h, 8);
        let expected = node_at(&world, surface);
        assert_eq!(world.node_content_at(surface), Some(expected));
        // Bloque sin cargar → None (sin pánico).
        assert_eq!(world.node_content_at(V3S::new(500, 500, 500)), None);
    }

    #[test]
    fn material_color_repaints_content_and_marks_dirty() {
        // Fase 17 (materiales de mods): el base_color de un material pinta
        // el contenido homónimo y marca los chunks para re-mallar; el mismo
        // color (o un nombre desconocido) no cambia nada.
        let mut world = solo_test_world();
        let stone = world
            .contents()
            .find_by_name("stone")
            .expect("stone de worldgen")
            .0;
        let before = world.contents().get(stone).expect("def").color;
        assert!(world.apply_material_color("stone", [10, 20, 30]));
        assert_eq!(
            world.contents().get(stone).expect("def").color,
            [10, 20, 30]
        );
        // El color cambió → los chunks cargados quedan sucios (re-mallado).
        assert!(world.has_dirty());
        // Mismo color: no-op (no re-malla de más).
        assert!(!world.apply_material_color("stone", [10, 20, 30]));
        // Nombre desconocido: no-op.
        assert!(!world.apply_material_color("no_existe", [1, 2, 3]));
        assert_ne!(before, [10, 20, 30]);
    }

    #[test]
    fn set_node_direct_writes_and_marks_dirty() {
        // Fase 17 (motor): escritura directa sin reglas de jugador, pero
        // exige chunk cargado y contenido registrado.
        let mut world = solo_test_world();
        let h = solo_test_gen().surface_height(8, 8);
        let air_above = V3S::new(8, h + 1, 8);
        let air = world.contents().find_by_name("air").expect("air").0;
        let stone = world.contents().find_by_name("stone").expect("stone").0;
        assert!(world.set_node_direct(air_above, stone));
        assert_eq!(world.node_content_at(air_above), Some(stone));
        assert!(world.has_dirty());
        // Contenido no registrado → rechazado.
        assert!(!world.set_node_direct(air_above, NodeId(60000)));
        // Chunk sin cargar → rechazado (nada de bloques flotantes).
        assert!(!world.set_node_direct(V3S::new(500, 500, 500), stone));
        let _ = air;
    }

    #[test]
    fn local_edit_rejects_bedrock_and_solid_targets() {
        let mut world = solo_test_world();
        // Bedrock (wy 0): no cavable → el cavar se rechaza.
        assert!(!world.apply_local_edit(V3S::new(0, 0, 0), lworldgen::ID_AIR));
        // Colocar piedra dentro de una celda sólida (bajo la superficie:
        // piedra/tierra) → rechazado.
        let h = solo_test_gen().surface_height(8, 8);
        assert!(!world.apply_local_edit(V3S::new(8, h - 5, 8), lworldgen::ID_STONE));
        // Los edits rechazados no ensucian nada.
        assert!(!world.has_dirty());
        assert_eq!(world.drain_dirty(), Vec::new());
    }

    #[test]
    fn local_edit_places_into_air_or_water_above_surface() {
        let mut world = solo_test_world();
        let h = solo_test_gen().surface_height(8, 8);
        let above = V3S::new(8, h + 1, 8); // aire (seco) o agua (bajo el mar)
        let target_chunk = WorldState::chunk_of(above);
        // Ambos contenidos de esa celda son no sólidos → la colocación pasa.
        assert!(world.apply_local_edit(above, lworldgen::ID_STONE));
        assert_eq!(node_at(&world, above), lworldgen::ID_STONE);
        // Sucios: el chunk destino + sus vecinos Y cargados por el fixture.
        let loaded = solo_fixture_chunks();
        assert_eq!(world.drain_dirty(), expected_dirty(target_chunk, &loaded));
    }

    #[test]
    fn local_edit_missing_chunk_or_unregistered_rejected() {
        let mut world = solo_test_world();
        // Chunk fuera del mundo cargado: no se crean bloques flotantes.
        assert!(!world.apply_local_edit(V3S::new(500, 30, 500), lworldgen::ID_STONE));
        // Contenido no registrado: rechazado aunque el chunk exista.
        assert!(!world.apply_local_edit(V3S::ZERO, NodeId(99)));
        assert!(!world.has_dirty());
    }

    #[test]
    fn local_edit_dirties_loaded_neighbors() {
        let mut world = solo_test_world();
        let h = solo_test_gen().surface_height(8, 8);
        // Carga el vecino facial +X del chunk de la superficie.
        let surface_chunk = WorldState::chunk_of(V3S::new(8, h, 8));
        let side = V3S::new(surface_chunk.x + 1, surface_chunk.y, surface_chunk.z);
        let gen = solo_test_gen();
        world.apply_chunk(&(side, gen.generate_block(side)));
        world.drain_dirty();
        // Cavar en el chunk original → sucios: él + todos sus vecinos
        // cargados (la columna Y del fixture + el vecino +X nuevo).
        let mut loaded = solo_fixture_chunks();
        loaded.push(side);
        assert!(world.apply_local_edit(V3S::new(8, h, 8), lworldgen::ID_AIR));
        assert_eq!(world.drain_dirty(), expected_dirty(surface_chunk, &loaded));
    }

    #[test]
    fn local_edit_remeshes_only_the_affected_chunk() {
        // Bloque entero de piedra (lworldgen, cavable): cavar un nodo de la
        // cara inferior abre un hueco → el mallado del chunk afectado cambia
        // (geometría extra por las caras internas del hueco).
        let mut world = WorldState::new();
        let mut block = MapBlock::new();
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    block
                        .set_node(V3S::new(x, y, z), MapNode::new(lworldgen::ID_STONE))
                        .unwrap();
                }
            }
        }
        world.apply_chunk(&(V3S::ZERO, block));
        world.drain_dirty();
        let before = world.mesh_chunk(V3S::ZERO).unwrap().vertex_count();
        assert_eq!(before, 1536 * 4, "cube: 6 lados × 256 quads");
        // Cavar el centro de la cara inferior (abierto al exterior): el
        // hueco descubre las caras de sus vecinos sólidos y pierde la cara
        // inferior del nodo cavado → geometría neta extra.
        assert!(world.apply_local_edit(V3S::new(8, 0, 8), lworldgen::ID_AIR));
        let after = world.mesh_chunk(V3S::ZERO).unwrap().vertex_count();
        assert!(
            after > before,
            "el hueco debe añadir geometría: {before} → {after}"
        );
        // Solo el chunk afectado se re-malla (sin vecinos cargados).
        assert_eq!(world.drain_dirty(), vec![V3S::ZERO]);
    }

    #[test]
    fn mesh_registry_roundtrip() {
        let mut world = test_world();
        let mesh = BlockMesh::default();
        world.set_mesh(V3S::new(1, 2, 3), mesh);
        assert_eq!(world.mesh_count(), 1);
        let collected: Vec<_> = world.meshes().map(|(p, m)| (p, m.vertex_count())).collect();
        assert_eq!(collected, vec![(V3S::new(1, 2, 3), 0)]);
        assert!(world.remove_mesh(V3S::new(1, 2, 3)));
        assert!(!world.remove_mesh(V3S::new(1, 2, 3)));
        assert_eq!(world.mesh_count(), 0);
    }

    #[test]
    fn v3s_conversion_range_checked() {
        assert_eq!(absolute_to_v3s([0, 0, 0]), Some(V3S::ZERO));
        assert!(absolute_to_v3s([i16::MAX as i32, 0, 0]).is_some());
        assert_eq!(absolute_to_v3s([i16::MAX as i32 + 1, 0, 0]), None);
        assert_eq!(absolute_to_v3s([i16::MIN as i32 - 1, 0, 0]), None);
    }
}
