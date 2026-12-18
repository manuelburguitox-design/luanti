//! Raycast voxel (DDA de Amanatides & Woo) cámara → bloque objetivo —
//! LÓGICA PURA (testeable en host contra un [`lmap::Map`] de prueba).
//!
//! Recorre las celdas de voxels que intersecta el rayo `(origin, dir)` y
//! devuelve el primer voxel **sólido** (según [`ContentDefinitions`]:
//! registrado y `solid`) con la normal de la cara por la que el rayo entró —
//! esa normal es la que usa el frontend para colocar un bloque en la celda
//! adyacente (`hit.pos + hit.normal`).
//!
//! * "Sólido" = el contenido del nodo está registrado y `def.solid`. Un
//!   bloque ausente del `Map` (aún no streameado), un nodo `IGNORE` o un
//!   contenido no registrado NO son sólidos (el rayo los atraviesa; default
//!   seguro: nunca hay geometria invisible que bloquee el minado).
//! * La celda de origen también cuenta: si la cámara está dentro de un bloque
//!   sólido, el hit es la propia celda con normal `[0, 0, 0]` (el frontend
//!   puede cavarlo; para colocar exige normal no nula).
//! * Coordenadas absolutas: el `Map` es esparso por chunk; la resolución
//!   chunk/local la hace [`crate::world::WorldState::solid_at`] (división por
//!   piso entre 16, la misma de `lclient::split_node_position`).

use lcore::{V3F, V3S};
use lmap::{ContentDefinitions, Map};

/// Alcance máximo de minado/colocación (unidades de bloque, distancia a lo
/// largo del rayo). Minecraft mobile usa ~5; 6 da margen sin alcanzar chunks
/// lejanos.
pub const MAX_REACH: f32 = 6.0;

/// Resultado de un raycast con acierto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RayHit {
    /// Posición ABSOLUTA del voxel golpeado.
    pub pos: V3S,
    /// Normal de la cara por la que el rayo entró al voxel (ejes del mundo).
    /// La celda de origen devuelve `[0, 0, 0]`.
    pub normal: [i32; 3],
}

/// Raycast DDA con el criterio de detección de [`crate::world::WorldState::solid_at`]:
/// detiene el rayo el primer voxel cuyo contenido está registrado y es
/// `solid`.
///
/// Devuelve el primer voxel sólido encontrado (ver el módulo para la
/// definición de "sólido") o `None` si el rayo no golpea voxels sólidos
/// dentro del alcance.
///
/// # Panics
///
/// Nunca: una dirección no finita (NaN/inf) o de norma cero devuelve `None`
/// (el rayo no existe); un `max_dist` no positivo o no finito devuelve `None`.
#[must_use]
pub fn raycast(
    map: &Map,
    contents: &ContentDefinitions,
    origin: V3F,
    dir: [f32; 3],
    max_dist: f32,
) -> Option<RayHit> {
    raycast_with(
        map,
        contents,
        origin,
        dir,
        max_dist,
        &|map, contents, pos| crate::world::WorldState::solid_at(map, contents, pos),
    )
}

/// Raycast DDA genérico: el predicado `stops_at` decide si un voxel absoluto
/// detiene el rayo (así [`crate::world::WorldState`] puede usar el criterio
/// `pointable_at` en vez del de [`solid_at`]: el agua detiene el minado pero
/// no es sólida, y los bloques ausentes atraviesan en ambos criterios).
///
/// Misma garantía de no pánico que [`raycast`].
#[must_use]
pub fn raycast_with(
    map: &Map,
    contents: &ContentDefinitions,
    origin: V3F,
    dir: [f32; 3],
    max_dist: f32,
    stops_at: &dyn Fn(&Map, &ContentDefinitions, V3S) -> bool,
) -> Option<RayHit> {
    if !max_dist.is_finite() || max_dist <= 0.0 {
        return None;
    }
    let norm = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return None;
    }
    let dir = [dir[0] / norm, dir[1] / norm, dir[2] / norm];
    // Dirección con celda vacía: evita dividir por cero en tDelta.
    let t_delta = [
        if dir[0] == 0.0 {
            f32::INFINITY
        } else {
            (1.0 / dir[0]).abs()
        },
        if dir[1] == 0.0 {
            f32::INFINITY
        } else {
            (1.0 / dir[1]).abs()
        },
        if dir[2] == 0.0 {
            f32::INFINITY
        } else {
            (1.0 / dir[2]).abs()
        },
    ];

    // Celda inicial (piso entre 1.0: coordenadas de voxel son [n, n+1)).
    let mut cell = [
        origin.x.floor() as i64,
        origin.y.floor() as i64,
        origin.z.floor() as i64,
    ];
    // tMax: distancia a lo largo del rayo hasta la primera frontera de celda.
    let mut t_max = [0.0f32; 3];
    for axis in 0..3 {
        let o = [origin.x, origin.y, origin.z][axis];
        let cell_start = cell[axis] as f32;
        if dir[axis] > 0.0 {
            t_max[axis] = (cell_start + 1.0 - o) / dir[axis];
        } else if dir[axis] < 0.0 {
            t_max[axis] = (o - cell_start) / -dir[axis];
        } else {
            t_max[axis] = f32::INFINITY;
        }
    }

    // La celda de origen cuenta (cámara dentro de un voxel que detiene).
    if let Some(hit) = hit_at(map, contents, cell, stops_at) {
        return Some(hit);
    }

    // DDA: avanza la celda con menor tMax hasta salir del alcance. El número
    // de pasos está acotado por la longitud del recorrido (3 ejes × distancia
    // + holgura); el tope es una red de seguridad contra errores de redondeo.
    let max_steps = (max_dist.ceil() * 4.0) as usize + 8;
    for _ in 0..max_steps {
        let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
            0
        } else if t_max[1] <= t_max[2] {
            1
        } else {
            2
        };
        let traveled = t_max[axis];
        if traveled > max_dist {
            return None;
        }
        // Normal de la cara cruzada: opuesta al sentido del paso.
        let mut normal = [0i32; 3];
        normal[axis] = if dir[axis] > 0.0 { -1 } else { 1 };
        cell[axis] += if dir[axis] > 0.0 { 1 } else { -1 };
        t_max[axis] += t_delta[axis];
        if let Some(hit) = hit_at(map, contents, cell, stops_at) {
            return Some(RayHit {
                pos: hit.pos,
                normal,
            });
        }
    }
    None
}

/// Construye el hit si la celda i64 (`cell`) contiene un voxel que detiene el
/// rayo según `stops_at`.
///
/// Fuera del rango de [`V3S`] (i16) la celda no puede existir en el `Map`
/// esparso: `None` (sin panic por overflow de conversión).
fn hit_at(
    map: &Map,
    contents: &ContentDefinitions,
    cell: [i64; 3],
    stops_at: &dyn Fn(&Map, &ContentDefinitions, V3S) -> bool,
) -> Option<RayHit> {
    let pos = cell_to_v3s(cell)?;
    if stops_at(map, contents, pos) {
        Some(RayHit {
            pos,
            normal: [0, 0, 0],
        })
    } else {
        None
    }
}

/// Convierte una celda i64 a [`V3S`] con chequeo de rango (fuera de i16 →
/// `None`; conversión privada: `V3S` es un tipo externo y la regla huérfana
/// prohíbe implementar `TryFrom` para él).
fn cell_to_v3s(cell: [i64; 3]) -> Option<V3S> {
    Some(V3S::new(
        i16::try_from(cell[0]).ok()?,
        i16::try_from(cell[1]).ok()?,
        i16::try_from(cell[2]).ok()?,
    ))
}

impl RayHit {
    /// Posición absoluta de la celda adyacente por la cara golpeada
    /// (`hit.pos + hit.normal`): el destino de una colocación. Con normal
    /// `[0, 0, 0]` (celda de origen) devuelve la propia `pos`.
    ///
    /// Las coordenadas se saturan al rango i16 de [`V3S`] (un hit en el borde
    /// del mundo no paniquea; el servidor validará la edición de todos modos).
    #[must_use]
    pub fn adjacent(&self) -> V3S {
        V3S::new(
            self.pos.x.saturating_add(self.normal[0] as i16),
            self.pos.y.saturating_add(self.normal[1] as i16),
            self.pos.z.saturating_add(self.normal[2] as i16),
        )
    }
}

#[cfg(test)]
mod tests {
    use lcore::{NodeId, V3F};
    use lmap::{ContentDefinition, ContentDefinitions, DrawType, Map, MapNode};

    use super::*;

    const STONE: NodeId = NodeId(1);
    const AIR: NodeId = NodeId(2);

    /// Registro de prueba: stone sólido, air no.
    fn contents() -> ContentDefinitions {
        let mut defs = ContentDefinitions::new();
        defs.register(
            STONE,
            ContentDefinition {
                solid: true,
                ..ContentDefinition::new("stone", "Stone", DrawType::Solid)
            },
        )
        .unwrap();
        defs.register(AIR, ContentDefinition::new("air", "Air", DrawType::Air))
            .unwrap();
        defs
    }

    /// Mapa con un único bloque de stone en `chunk` (coordenadas de chunk).
    fn map_with_stone_block(chunk: V3S) -> Map {
        let mut map = Map::new();
        let block = map.get_or_create_block(chunk);
        {
            let mut guard = block.write().unwrap();
            for z in 0..16i16 {
                for y in 0..16i16 {
                    for x in 0..16i16 {
                        guard
                            .set_node(V3S::new(x, y, z), MapNode::new(STONE))
                            .unwrap();
                    }
                }
            }
        }
        map
    }

    /// Mapa con un único voxel de stone en la posición absoluta `pos`.
    fn map_with_single_stone(pos: V3S) -> Map {
        let mut map = Map::new();
        let chunk = V3S::new(
            pos.x.div_euclid(16),
            pos.y.div_euclid(16),
            pos.z.div_euclid(16),
        );
        let local = V3S::new(
            pos.x - chunk.x * 16,
            pos.y - chunk.y * 16,
            pos.z - chunk.z * 16,
        );
        let block = map.get_or_create_block(chunk);
        block
            .write()
            .unwrap()
            .set_node(local, MapNode::new(STONE))
            .unwrap();
        map
    }

    #[test]
    fn hits_block_in_front() {
        // Stone en (3, 0, 0) (chunk 0, a 2.5 bloques: dentro de MAX_REACH).
        // Rayo desde (0.5, 0.5, 0.5) hacia +X: golpea la cara -X del voxel.
        let map = map_with_single_stone(V3S::new(3, 0, 0));
        let hit = raycast(
            &map,
            &contents(),
            V3F::new(0.5, 0.5, 0.5),
            [1.0, 0.0, 0.0],
            MAX_REACH,
        )
        .expect("hit");
        assert_eq!(hit.pos, V3S::new(3, 0, 0));
        assert_eq!(hit.normal, [-1, 0, 0]);
        assert_eq!(hit.adjacent(), V3S::new(2, 0, 0));
    }

    #[test]
    fn misses_when_out_of_reach() {
        let map = map_with_single_stone(V3S::new(10, 0, 0));
        // El voxel está a ~9.5 unidades: más allá del alcance.
        assert!(raycast(&map, &contents(), V3F::ZERO, [1.0, 0.0, 0.0], MAX_REACH).is_none());
        // Dentro de un alcance generoso, acierta.
        assert!(raycast(&map, &contents(), V3F::ZERO, [1.0, 0.0, 0.0], 20.0).is_some());
    }

    #[test]
    fn origin_cell_counts() {
        // Cámara dentro del voxel de stone: hit en la propia celda, normal nula.
        let map = map_with_single_stone(V3S::new(5, 5, 5));
        let hit = raycast(
            &map,
            &contents(),
            V3F::new(5.5, 5.5, 5.5),
            [1.0, 0.0, 0.0],
            MAX_REACH,
        )
        .expect("hit en origen");
        assert_eq!(hit.pos, V3S::new(5, 5, 5));
        assert_eq!(hit.normal, [0, 0, 0]);
    }

    #[test]
    fn negative_coordinates() {
        // Voxel en (-1, -1, -1) (chunk -1, coords locales 15). Rayo diagonal
        // desde (-2.5,-2.5,-2.5) HACIA (-1,-1,-1) (dirección +1,+1,+1: la
        // celda objetivo está en el sentido positivo desde el origen):
        // recorre las celdas (-3,-3,-3) → (-2,-2,-2) → golpea (-1,-1,-1).
        let map = map_with_single_stone(V3S::new(-1, -1, -1));
        let dir = [1.0f32, 1.0, 1.0];
        let hit = raycast(
            &map,
            &contents(),
            V3F::new(-2.5, -2.5, -2.5),
            dir,
            MAX_REACH,
        )
        .expect("hit");
        assert_eq!(hit.pos, V3S::new(-1, -1, -1));
        // La normal es no nula en al menos un eje (la cara por la que entró).
        assert!(hit.normal.iter().any(|&n| n != 0));
    }

    #[test]
    fn crosses_chunks_at_boundaries() {
        // Voxel en (16,0,0) (frontera exacta entre chunks 0 y +1): el DDA
        // debe atravesar la celda (15,0,0) vacía y golpear (16,0,0).
        let map = map_with_single_stone(V3S::new(16, 0, 0));
        let hit = raycast(
            &map,
            &contents(),
            V3F::new(14.5, 0.5, 0.5),
            [1.0, 0.0, 0.0],
            MAX_REACH,
        )
        .expect("hit");
        assert_eq!(hit.pos, V3S::new(16, 0, 0));
        assert_eq!(hit.normal, [-1, 0, 0]);
    }

    #[test]
    fn axis_aligned_and_diagonal_directions() {
        // Diagonal 45° en el plano XZ desde (0.5,0.5,0.5): la trayectoria
        // visita (1,0,0) → (1,0,1) → (2,0,1) → (2,0,2) → …; con piedra en
        // (2,0,2) el rayo la golpea (celda atravesada en t ∈ [2.12, 3.54)).
        let map = map_with_single_stone(V3S::new(2, 0, 2));
        let hit = raycast(
            &map,
            &contents(),
            V3F::new(0.5, 0.5, 0.5),
            [1.0, 0.0, 1.0],
            MAX_REACH,
        )
        .expect("diagonal hits");
        assert_eq!(hit.pos, V3S::new(2, 0, 2));
        // Vertical hacia arriba desde debajo del voxel: cara -Y.
        let map2 = map_with_single_stone(V3S::new(0, 3, 0));
        let hit2 = raycast(
            &map2,
            &contents(),
            V3F::new(0.5, 0.5, 0.5),
            [0.0, 1.0, 0.0],
            MAX_REACH,
        )
        .expect("hit vertical");
        assert_eq!(hit2.pos, V3S::new(0, 3, 0));
        assert_eq!(hit2.normal, [0, -1, 0]);
    }

    #[test]
    fn degenerate_inputs_return_none() {
        let map = map_with_stone_block(V3S::ZERO);
        let defs = contents();
        // Dirección cero, no finita, alcance no positivo/no finito.
        assert!(raycast(&map, &defs, V3F::ZERO, [0.0, 0.0, 0.0], 5.0).is_none());
        assert!(raycast(&map, &defs, V3F::ZERO, [f32::NAN, 0.0, 1.0], 5.0).is_none());
        assert!(raycast(&map, &defs, V3F::ZERO, [1.0, 0.0, 0.0], 0.0).is_none());
        assert!(raycast(&map, &defs, V3F::ZERO, [1.0, 0.0, 0.0], f32::INFINITY).is_none());
    }

    #[test]
    fn empty_map_never_hits() {
        let map = Map::new();
        assert!(raycast(&map, &contents(), V3F::ZERO, [1.0, 0.0, 0.0], 100.0).is_none());
    }

    #[test]
    fn unregistered_content_is_not_solid() {
        // Único nodo del mapa: id NO registrado (p. ej. 99) en (1,0,0). El
        // rayo atraviesa la celda ausente (0,0,0) y también la no registrada.
        let mut map = Map::new();
        let block = map.get_or_create_block(V3S::ZERO);
        block
            .write()
            .unwrap()
            .set_node(V3S::new(1, 0, 0), MapNode::new(NodeId(99)))
            .unwrap();
        assert!(raycast(
            &map,
            &contents(),
            V3F::new(-0.5, 0.5, 0.5),
            [1.0, 0.0, 0.0],
            MAX_REACH
        )
        .is_none());
    }

    #[test]
    fn cell_conversion_checks_range() {
        assert_eq!(cell_to_v3s([0, 0, 0]), Some(V3S::ZERO));
        assert!(cell_to_v3s([i16::MAX as i64, 0, 0]).is_some());
        assert_eq!(cell_to_v3s([i16::MAX as i64 + 1, 0, 0]), None);
        assert_eq!(cell_to_v3s([i16::MIN as i64 - 1, 0, 0]), None);
    }
}
