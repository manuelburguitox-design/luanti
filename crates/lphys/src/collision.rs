//! Colisión AABB contra el mapa de vóxeles ([`SolidProvider`], [`MapSolid`]).
//!
//! La física nunca toca el [`lmap::Map`] directamente: pregunta por un
//! [`SolidProvider`] si un vóxel es sólido. Esto mantiene el núcleo de
//! física puro y testeable (un provider de pruebas basta) y deja que cada
//! host (lserver, landroid) adapte su propio almacenamiento.
//!
//! [`MapSolid`] es el adaptador de producción: resuelve la solidez de un
//! vóxel como `ContentDefinition.solid` del contenido en esa posición. Un
//! vóxel cuyo bloque no está cargado (o cuyo contenido no está registrado)
//! NO es sólido (aire): consistente con el raycast de `landroid` (los
//! bloques ausentes se atraviesan). El host debe garantizar que el área
//! alrededor del jugador está cargada (en modo solo el mundo es acotado y
//! generado; en el servidor el jugador solo se mueve en área streameada).

use lcore::{NodeId, MAP_BLOCK_SIZE, V3S};
use lmap::{ContentDefinitions, Map};

/// ¿Un vóxel del mundo bloquea el movimiento?
///
/// Implementado por [`MapSolid`] (producción) y por closures/structs de
/// prueba. Debe ser barato y sin efectos secundarios (la colisión lo
/// consulta muchas veces por tick).
pub trait SolidProvider {
    /// ¿El vóxel en la posición de bloque `pos` es sólido?
    fn is_solid(&self, pos: V3S) -> bool;
}

/// [`SolidProvider`] sobre un [`Map`] + [`ContentDefinitions`]: un vóxel es
/// sólido si su bloque está cargado y el contenido en él tiene
/// [`ContentDefinition::solid`](lmap::ContentDefinition::solid).
#[derive(Clone, Copy, Debug)]
pub struct MapSolid<'a> {
    /// Mapa esparso de bloques.
    pub map: &'a Map,
    /// Registro de contenidos (resuelve `NodeId` → solidez).
    pub contents: &'a ContentDefinitions,
}

impl<'a> MapSolid<'a> {
    /// Adaptador sobre `map` + `contents`.
    #[must_use]
    pub const fn new(map: &'a Map, contents: &'a ContentDefinitions) -> Self {
        Self { map, contents }
    }
}

impl SolidProvider for MapSolid<'_> {
    fn is_solid(&self, pos: V3S) -> bool {
        // Posición de bloque + coordenada local dentro del bloque.
        let block_pos = V3S::new(
            pos.x.div_euclid(MAP_BLOCK_SIZE),
            pos.y.div_euclid(MAP_BLOCK_SIZE),
            pos.z.div_euclid(MAP_BLOCK_SIZE),
        );
        let local = V3S::new(
            pos.x - block_pos.x * MAP_BLOCK_SIZE,
            pos.y - block_pos.y * MAP_BLOCK_SIZE,
            pos.z - block_pos.z * MAP_BLOCK_SIZE,
        );
        // Bloque ausente → aire (no sólido): ver la doc del módulo.
        let Ok(block) = self.map.get_block(block_pos) else {
            return false;
        };
        let Ok(guard) = block.read() else {
            return false;
        };
        // Nodo fuera de rango o ausente → no sólido.
        let Ok(node) = guard.get_node(local) else {
            return false;
        };
        let content = node.content();
        if content == NodeId::IGNORE {
            return false;
        }
        // Contenido no registrado → no sólido (defensivo: un nodo con id
        // huérfano no debe atrapar al jugador).
        self.contents.get(content).is_ok_and(|def| def.solid)
    }
}

/// Encoge la AABB un epsilon al comprobar solapamiento: una caja exactamente
/// flush contra una cara de vóxel (apoyado en el suelo, pegado a una pared)
/// NO cuenta como solapada, así el cuerpo puede reposar en contacto sin
/// jitter.
pub(crate) const COLLIDE_EPS: f32 = 1e-3;

/// ¿La AABB con pies en `(x, y, z)`, semiancho `hw` y alto `height`
/// solapa algún vóxel sólido según `solid`?
///
/// Recorre los vóxeles que la caja ocupa (encogida por [`COLLIDE_EPS`] en
/// las seis caras para el contacto flush). Determinista y sin pánico.
#[must_use]
pub fn aabb_solid(x: f32, y: f32, z: f32, hw: f32, height: f32, solid: &dyn SolidProvider) -> bool {
    let eps = COLLIDE_EPS;
    let min_x = (x - hw + eps).floor() as i32;
    let max_x = (x + hw - eps).floor() as i32;
    let min_y = (y + eps).floor() as i32;
    let max_y = (y + height - eps).floor() as i32;
    let min_z = (z - hw + eps).floor() as i32;
    let max_z = (z + hw - eps).floor() as i32;
    for vy in min_y..=max_y {
        for vz in min_z..=max_z {
            for vx in min_x..=max_x {
                if solid.is_solid(V3S::new(vx as i16, vy as i16, vz as i16)) {
                    return true;
                }
            }
        }
    }
    false
}

/// ¿Hay suelo justo bajo los pies en `(x, y, z)`?
///
/// Sondea una AABB desplazada `probe` hacia −Y: si solapa un vóxel sólido,
/// hay suelo. `probe` típicamente `0.1` (el cuerpo cuenta como "en el suelo"
/// si está a ≤ 0.1 bloques de una superficie sólida, tolerancia de snapping).
#[must_use]
pub fn ground_below(
    x: f32,
    y: f32,
    z: f32,
    hw: f32,
    height: f32,
    probe: f32,
    solid: &dyn SolidProvider,
) -> bool {
    aabb_solid(x, y - probe, z, hw, height, solid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmap::{Map, MapNode};

    /// Provider de prueba: un set finito de vóxeles sólidos.
    struct SolidSet(Vec<V3S>);
    impl SolidProvider for SolidSet {
        fn is_solid(&self, pos: V3S) -> bool {
            self.0.contains(&pos)
        }
    }

    #[test]
    fn empty_provider_is_all_air() {
        let solid = SolidSet(vec![]);
        assert!(!aabb_solid(0.5, 0.5, 0.5, 0.3, 1.8, &solid));
        assert!(!ground_below(0.5, 0.0, 0.5, 0.3, 1.8, 0.1, &solid));
    }

    #[test]
    fn aabb_detects_solid_voxel() {
        let solid = SolidSet(vec![V3S::new(0, 0, 0)]);
        // La caja (pies en 0.5,0.5,0.5) solapa el vóxel (0,0,0).
        assert!(aabb_solid(0.5, 0.5, 0.5, 0.3, 1.8, &solid));
        // Lejos → no.
        assert!(!aabb_solid(10.5, 10.5, 10.5, 0.3, 1.8, &solid));
    }

    #[test]
    fn flush_contact_does_not_collide() {
        // Suelo en el vóxel (0,-1,0) (su cara superior está en y=0).
        let solid = SolidSet(vec![V3S::new(0, -1, 0)]);
        // Pies exactamente en y=0 (flush sobre el suelo): la caja encogida
        // no solapa el vóxel del suelo.
        assert!(!aabb_solid(0.5, 0.0, 0.5, 0.3, 1.8, &solid));
        // Pero el sondeo de suelo justo debajo sí lo detecta.
        assert!(ground_below(0.5, 0.0, 0.5, 0.3, 1.8, 0.1, &solid));
        // Ligeramente hundido (y=-0.05) → colisión.
        assert!(aabb_solid(0.5, -0.05, 0.5, 0.3, 1.8, &solid));
    }

    #[test]
    fn wall_contact_flush() {
        // Pared en el vóxel (1,0,0) (su cara izquierda está en x=1).
        let solid = SolidSet(vec![V3S::new(1, 0, 0)]);
        // Cuerpo centrado en x=0.5 con hw=0.3 → cara derecha en 0.8 < 1: libre.
        assert!(!aabb_solid(0.5, 0.0, 0.5, 0.3, 1.8, &solid));
        // Cara derecha exactamente en x=1 (flush): la caja encogida no solapa.
        assert!(!aabb_solid(0.7, 0.0, 0.5, 0.3, 1.8, &solid));
        // Penetrando (cara derecha en 1.05): colisión.
        assert!(aabb_solid(0.75, 0.0, 0.5, 0.3, 1.8, &solid));
    }

    #[test]
    fn map_solid_resolves_solidness_from_contents() {
        let mut map = Map::new();
        // Bloque (0,0,0): vóxel local (3,4,5) = piedra (NodeId 2, sólida).
        let block = map.get_or_create_block(V3S::ZERO);
        {
            let mut guard = block.write().expect("lock");
            guard
                .set_node(V3S::new(3, 4, 5), MapNode::new(NodeId(2)))
                .expect("set");
        }
        // Bloque (-1,0,0): vóxel local (15,0,15) = piedra → mundial (-1,0,15)
        // (-1*16 + 15 = -1): prueba coordenadas negativas que cruzan bloque.
        let block2 = map.get_or_create_block(V3S::new(-1, 0, 0));
        {
            let mut guard = block2.write().expect("lock");
            guard
                .set_node(V3S::new(15, 0, 15), MapNode::new(NodeId(2)))
                .expect("set");
        }
        // El adaptador se crea DESPUÉS de mutar el mapa (presta &map).
        let contents = ContentDefinitions::with_test_contents();
        let solid = MapSolid::new(&map, &contents);
        // El vóxel con piedra es sólido.
        assert!(solid.is_solid(V3S::new(3, 4, 5)));
        // Un vóxel vacío del mismo bloque (ignore) no.
        assert!(!solid.is_solid(V3S::new(0, 0, 0)));
        // Un bloque sin cargar → no sólido.
        assert!(!solid.is_solid(V3S::new(100, 100, 100)));
        // Coordenadas negativas que cruzan bloque.
        assert!(solid.is_solid(V3S::new(-1, 0, 15)));
    }

    #[test]
    fn map_solid_unregistered_content_is_not_solid() {
        let mut map = Map::new();
        let block = map.get_or_create_block(V3S::ZERO);
        {
            let mut guard = block.write().expect("lock");
            // NodeId 999 no está registrado en with_test_contents.
            guard
                .set_node(V3S::ZERO, MapNode::new(NodeId(999)))
                .expect("set");
        }
        let contents = ContentDefinitions::with_test_contents();
        let solid = MapSolid::new(&map, &contents);
        assert!(!solid.is_solid(V3S::ZERO), "contenido huérfano no atrapa");
    }

    #[test]
    fn map_solid_air_content_is_not_solid() {
        let mut map = Map::new();
        let block = map.get_or_create_block(V3S::ZERO);
        {
            let mut guard = block.write().expect("lock");
            // NodeId 1 = "air" (no sólido en test contents).
            guard
                .set_node(V3S::new(1, 1, 1), MapNode::new(NodeId(1)))
                .expect("set");
        }
        let contents = ContentDefinitions::with_test_contents();
        let solid = MapSolid::new(&map, &contents);
        assert!(!solid.is_solid(V3S::new(1, 1, 1)));
    }
}
