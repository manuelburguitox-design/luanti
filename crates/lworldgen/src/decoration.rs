//! Biomas, cuevas y decoraciones de la ola A2a (generación de mundo).
//!
//! Todo lo que hay aquí es **puro y determinista**: la misma semilla y las
//! mismas coordenadas producen siempre el mismo resultado, y no hay estado
//! mutable compartido (las noises se construyen una vez y solo se leen).
//! Eso permite que `lserver` siga generando bloques en paralelo con rayon sin
//! locks ni carreras (ver `crate::terrain`).
//!
//! # Modelo (subset propio, inspirado en `src/mapgen/` de Luanti)
//!
//! * **Biomas**: dos canales de ruido 2D de baja frecuencia (temperatura y
//!   humedad) reparten el mundo en `Desert`, `Taiga`, `Forest` y `Plains`.
//!   Cambian el nodo de superficie (arena/nieve/césped) y si crecen árboles.
//! * **Cuevas**: un fBm 3D talla aire en la piedra subterránea, con una
//!   distancia mínima a la superficie para no agujerear el techo del mundo.
//! * **Árboles**: un hash entero de `(x, z, seed)` elige columnas de bosque
//!   y taiga; el tronco y la copa se calculan como formas puras alrededor de
//!   esa columna, así que un bloque puede contener la copa de un árbol cuyo
//!   tronco está en otro bloque (se buscan los anclas de la vecindad).
//!
//! No es el `mgv7` de Luanti: es un modelo deliberadamente pequeño,
//! testeable headless y suficiente para el juego por defecto (ola posterior).

use lcore::NodeId;
use noise::{Fbm, MultiFractal, NoiseFn, Perlin};

use crate::settings::{
    BIOME_FREQUENCY, CAVE_FREQUENCY, CAVE_OCTAVES, CAVE_THRESHOLD, DESERT_TEMPERATURE,
    FOREST_HUMIDITY, TAIGA_TEMPERATURE, TREE_CHANCE_DENOM,
};
use crate::terrain::mix_seed;

/// Id del contenido `sand` (superficie de los desiertos).
pub const ID_SAND: NodeId = NodeId(16);
/// Id del contenido `snow` (superficie de la taiga).
pub const ID_SNOW: NodeId = NodeId(17);
/// Id del contenido `log` (tronco de los árboles).
pub const ID_LOG: NodeId = NodeId(18);
/// Id del contenido `leaves` (copa de los árboles).
pub const ID_LEAVES: NodeId = NodeId(19);

/// Color plano de la arena.
pub const SAND_COLOR: [u8; 3] = [222, 203, 143];
/// Color plano de la nieve.
pub const SNOW_COLOR: [u8; 3] = [238, 244, 250];
/// Color plano de la madera.
pub const LOG_COLOR: [u8; 3] = [110, 76, 45];
/// Color plano de las hojas.
pub const LEAVES_COLOR: [u8; 3] = [44, 132, 58];

/// Dureza de la arena (blanda).
pub const SAND_HARDNESS: f32 = 0.4;
/// Dureza de la nieve (muy blanda).
pub const SNOW_HARDNESS: f32 = 0.2;
/// Dureza de la madera.
pub const LOG_HARDNESS: f32 = 1.0;
/// Dureza de las hojas.
pub const LEAVES_HARDNESS: f32 = 0.2;

/// Bioma climático de una columna.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Biome {
    /// Desierto cálido y seco: arena en superficie, sin árboles.
    Desert,
    /// Taiga fría: nieve en superficie, árboles con nieve abajo.
    Taiga,
    /// Bosque templado y húmedo: césped y árboles.
    Forest,
    /// Llanura templada: césped, sin árboles.
    Plains,
}

impl Biome {
    /// Nombre legible del bioma (para logs y la futura API de mods).
    #[must_use]
    pub const fn as_name(self) -> &'static str {
        match self {
            Self::Desert => "desert",
            Self::Taiga => "taiga",
            Self::Forest => "forest",
            Self::Plains => "plains",
        }
    }

    /// Si en este bioma crecen árboles.
    #[must_use]
    pub const fn has_trees(self) -> bool {
        matches!(self, Self::Forest | Self::Taiga)
    }
}

/// Mezcla determinista de `(seed, x, z)` en `u64` (uno de losHash de
/// splitmix64). La usan los árboles para decidir si una columna tiene árbol
/// sin depender de los canales de ruido (así un cambio en los umbrales de
/// bioma no reordena los árboles de los demás biomas).
fn hash_column(seed: u64, x: i64, z: i64) -> u64 {
    let mut h = seed
        .wrapping_add((x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add((z as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    h = (h ^ (h >> 30)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h = (h ^ (h >> 27)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^ (h >> 31)
}

/// Árbol determinista anclado en la columna `(x, z)` con superficie `h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tree {
    /// Coordenada mundial X del tronco.
    pub x: i64,
    /// Coordenada mundial Z del tronco.
    pub z: i64,
    /// Altura mundial del nodo de superficie bajo el tronco.
    pub surface: i64,
}

impl Tree {
    /// Contenido del árbol en `(x, y, z)`, o `None` si el nodo no pertenece
    /// al árbol. El tronco gana sobre la copa (las hojas no tapan la madera).
    #[must_use]
    pub fn content_at(&self, x: i64, y: i64, z: i64) -> Option<NodeId> {
        use crate::settings::{TREE_LEAVES_RADIUS, TREE_TRUNK_HEIGHT};

        let dx = x - self.x;
        let dz = z - self.z;
        if dx == 0 && dz == 0 && (self.surface + 1..=self.surface + TREE_TRUNK_HEIGHT).contains(&y)
        {
            return Some(ID_LOG);
        }
        let dy = y - (self.surface + TREE_TRUNK_HEIGHT);
        if dx * dx + dy * dy + dz * dz <= TREE_LEAVES_RADIUS * TREE_LEAVES_RADIUS {
            return Some(ID_LEAVES);
        }
        None
    }
}

/// Estado inmutable de la generación decorativa (biomas, cuevas, árboles).
///
/// `Send + Sync`: los dos fBm son estado inmutable tras la construcción,
/// así que todos los hilos de rayon comparten `&self` sin locks.
#[derive(Clone, Debug)]
pub struct Decorations {
    seed: u64,
    climate: Fbm<Perlin>,
    caves: Fbm<Perlin>,
}

impl Decorations {
    /// Construye los canales de ruido a partir de la semilla del mundo.
    ///
    /// Los dominios se separan con distintas avalanchas de semilla para que
    /// el clima, las cuevas y el terreno sean independientes (semillas
    /// cercanas no producen mundos casi idénticos).
    #[must_use]
    pub fn new(seed: u64) -> Self {
        let climate = Fbm::<Perlin>::new(mix_seed(seed ^ 0x5A17_0000_0000_0001))
            .set_octaves(3)
            .set_frequency(BIOME_FREQUENCY)
            .set_lacunarity(2.0)
            .set_persistence(0.5);
        let caves = Fbm::<Perlin>::new(mix_seed(seed ^ 0x5A17_0000_0000_0002))
            .set_octaves(CAVE_OCTAVES)
            .set_frequency(CAVE_FREQUENCY)
            .set_lacunarity(2.0)
            .set_persistence(0.5);
        Self {
            seed,
            climate,
            caves,
        }
    }

    /// Bioma de la columna `(x, z)`.
    #[must_use]
    pub fn biome_at(&self, x: i64, z: i64) -> Biome {
        let fx = x as f64;
        let fz = z as f64;
        let temperature = self.climate.get([fx, fz]);
        // Canal de humedad descorrelacionado: mismo ruido evaluado en otro
        // punto del plano (sin crear una segunda tabla de permutación).
        let humidity = self.climate.get([fx + 4096.0, fz - 4096.0]);
        if temperature < TAIGA_TEMPERATURE {
            Biome::Taiga
        } else if temperature > DESERT_TEMPERATURE && humidity < 0.0 {
            Biome::Desert
        } else if humidity > FOREST_HUMIDITY {
            Biome::Forest
        } else {
            Biome::Plains
        }
    }

    /// Si el nodo `(x, y, z)` es cueva (se talla como aire en la piedra).
    #[must_use]
    pub fn is_cave(&self, x: i64, y: i64, z: i64) -> bool {
        self.caves.get([x as f64, y as f64, z as f64]) > CAVE_THRESHOLD
    }

    /// Árbol de la columna `(x, z)` con superficie `h`, si le toca.
    ///
    /// Solo bosques y taigas tienen árboles; la decisión es un hash entero
    /// de la columna (1 de cada `TREE_CHANCE_DENOM`).
    #[must_use]
    pub fn tree_at(&self, x: i64, z: i64, surface: i64, biome: Biome) -> Option<Tree> {
        if !biome.has_trees() {
            return None;
        }
        hash_column(self.seed, x, z)
            .is_multiple_of(u64::from(TREE_CHANCE_DENOM))
            .then_some(Tree { x, z, surface })
    }
}

/// Registra en `defs` los cuatro contenidos nuevos de la ola A2a
/// (`sand`, `snow`, `log`, `leaves`), con ids 16..=19.
///
/// Llamar después de `crate::terrain::register_contents`. Devuelve error si
/// alguno de los ids ya está registrado (mismo contrato que el registro de
/// terreno).
///
/// # Errors
///
/// `lmap::Error::DuplicateContent` si choca con un id ya registrado.
pub fn register_contents(defs: &mut lmap::ContentDefinitions) -> lmap::Result<()> {
    use lmap::{ContentDefinition, DrawType};

    defs.register(
        ID_SAND,
        ContentDefinition {
            solid: true,
            walkable: true,
            pointable: true,
            diggable: true,
            color: SAND_COLOR,
            hardness: SAND_HARDNESS,
            ..ContentDefinition::new("sand", "Sand", DrawType::Solid)
        },
    )?;
    defs.register(
        ID_SNOW,
        ContentDefinition {
            solid: true,
            walkable: true,
            pointable: true,
            diggable: true,
            color: SNOW_COLOR,
            hardness: SNOW_HARDNESS,
            ..ContentDefinition::new("snow", "Snow", DrawType::Solid)
        },
    )?;
    defs.register(
        ID_LOG,
        ContentDefinition {
            solid: true,
            walkable: true,
            pointable: true,
            diggable: true,
            color: LOG_COLOR,
            hardness: LOG_HARDNESS,
            ..ContentDefinition::new("log", "Log", DrawType::Solid)
        },
    )?;
    defs.register(
        ID_LEAVES,
        ContentDefinition {
            solid: true,
            walkable: true,
            pointable: true,
            diggable: true,
            color: LEAVES_COLOR,
            hardness: LEAVES_HARDNESS,
            ..ContentDefinition::new("leaves", "Leaves", DrawType::Solid)
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn biomes_are_deterministic_and_are_regions() {
        let d = Decorations::new(2026);
        assert_eq!(d.biome_at(0, 0), d.biome_at(0, 0));
        // Los biomas son regiones grandes: puntos vecinos suelen coincidir.
        let mut changes = 0;
        for x in 0..64 {
            if d.biome_at(x, 0) != d.biome_at(x - 1, 0) {
                changes += 1;
            }
        }
        assert!(
            changes < 16,
            "demasiados cambios de bioma en 64 nodos: {changes}"
        );
        // Semillas distintas producen climas distintos en algún punto.
        let other = Decorations::new(2027);
        assert!(
            (0..256).any(|x| other.biome_at(x, 0) != d.biome_at(x, 0)),
            "semillas cercanas no deben dar el mismo clima"
        );
    }

    #[test]
    fn trees_are_deterministic_and_shape_is_local() {
        let d = Decorations::new(7);
        let tree = Tree {
            x: 10,
            z: -4,
            surface: 40,
        };
        assert_eq!(tree.content_at(10, 41, -4), Some(ID_LOG));
        assert_eq!(tree.content_at(10, 44, -4), Some(ID_LOG));
        assert_eq!(tree.content_at(11, 44, -4), Some(ID_LEAVES));
        assert_eq!(tree.content_at(10, 40, -4), None, "bajo la superficie");
        assert_eq!(tree.content_at(20, 44, -4), None, "fuera de la copa");

        // Misma columna y semilla → mismo árbol; otra semilla puede no tenerlo.
        let a = d.tree_at(3, 5, 40, Biome::Forest);
        let b = d.tree_at(3, 5, 40, Biome::Forest);
        assert_eq!(a, b);
        assert_eq!(d.tree_at(3, 5, 40, Biome::Desert), None);
        assert_eq!(d.tree_at(3, 5, 40, Biome::Plains), None);
    }

    #[test]
    fn caves_are_deterministic_and_sparse() {
        let d = Decorations::new(99);
        let mut caves = 0;
        for y in 4..40 {
            for x in 0..32 {
                if d.is_cave(x, y, 0) {
                    caves += 1;
                }
                assert_eq!(d.is_cave(x, y, 0), d.is_cave(x, y, 0));
            }
        }
        assert!(caves > 0, "debe haber algo de cueva con la semilla 99");
        assert!(caves < 32 * 36, "las cuevas no pueden ser todo el volumen");
    }

    #[test]
    fn registering_new_contents_once_works_and_twice_fails() {
        let mut defs = lmap::ContentDefinitions::new();
        register_contents(&mut defs).expect("decoraciones");
        for id in [ID_SAND, ID_SNOW, ID_LOG, ID_LEAVES] {
            assert!(defs.contains(id));
        }
        assert!(register_contents(&mut defs).is_err());
    }
}
