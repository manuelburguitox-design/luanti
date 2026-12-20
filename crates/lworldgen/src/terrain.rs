//! Generador de terreno: [`TerrainGenerator`], ids de contenido y registro.
//!
//! [`TerrainGenerator`] hace el papel de `MapGen` de Luanti (upstream
//! `src/mapgen/`) en un subset mínimo: terreno determinista por semilla con
//! ruido fBm 2D (crate `noise`), en capas de bedrock, stone, dirt, grass y
//! agua hasta el nivel del mar.
//!
//! # Modelo de capas
//!
//! Para cada columna horizontal `(x, z)` se calcula una altura mundial `h`
//! (nodo de superficie) mapeando el fBm 2D —rango `[-1, 1]`— linealmente al
//! rango `[TERRAIN_MIN_HEIGHT, TERRAIN_MAX_HEIGHT]` (ver
//! [`crate::settings`]). Con `wy` = altura mundial del nodo y `sea` = nivel
//! del mar:
//!
//! | Condición            | Contenido                |
//! |----------------------|--------------------------|
//! | `wy <= 3`            | [`ID_BEDROCK`]           |
//! | `wy < h - 4`         | [`ID_STONE`]             |
//! | `h - 4 <= wy < h`    | [`ID_DIRT`]              |
//! | `wy == h`            | [`ID_GRASS`], o [`ID_DIRT`] si `h < sea` (fondo del mar) |
//! | `h < wy <= sea`      | [`ID_WATER`] (solo si `h < sea`; si `h >= sea` la condición es imposible) |
//! | el resto             | [`ID_AIR`]               |
//!
//! # Coordenadas
//!
//! Las alturas se calculan internamente en `i64` (bloque * y coords locales
//! 0..15) para no desbordar con coordenadas `i16` extremas:
//! `wy = pos.y as i64 * 16 + local_y`.
//!
//! # Contenido
//!
//! Los ids de contenido de este generador ([`ID_AIR`]..[`ID_BEDROCK`], rango
//! 10..=15) NO colisionan con los contenidos de prueba de `lmap`
//! (`ContentDefinitions::with_test_contents`, ids 1..=6). Antes de usar
//! bloques generados, regístralos con [`register_contents`].

use lcore::{NodeId, MAP_BLOCK_SIZE, V3S};
use lmap::{ContentDefinition, ContentDefinitions, DrawType, MapBlock, MapNode};
use noise::{Fbm, MultiFractal, NoiseFn, Perlin};
use rayon::prelude::*;

use crate::decoration::{Biome, Decorations, Tree};
use crate::settings::{
    WorldGenSettings, BEDROCK_MAX_WORLD_Y, CAVE_SURFACE_CLEARANCE, DIRT_THICKNESS, FBM_FREQUENCY,
    FBM_LACUNARITY, FBM_OCTAVES, FBM_PERSISTENCE, TERRAIN_MAX_HEIGHT, TERRAIN_MIN_HEIGHT,
    TREE_REACH,
};

/// Id de contenido del aire (vacío sobre el terreno).
pub const ID_AIR: NodeId = NodeId(10);

/// Id de contenido de la piedra (bajo la capa de tierra).
pub const ID_STONE: NodeId = NodeId(11);

/// Id de contenido de la tierra (capa sobre la piedra; también el fondo del
/// mar bajo [`ID_GRASS`]).
pub const ID_DIRT: NodeId = NodeId(12);

/// Id de contenido del césped (nodo de superficie en columnas seca,
/// `h >= sea_level`).
pub const ID_GRASS: NodeId = NodeId(13);

/// Id de contenido del agua (rellena `h < wy <= sea_level` en columnas
/// bajas).
pub const ID_WATER: NodeId = NodeId(14);

/// Id de contenido del bedrock (plano inferior del mundo, `wy <= 3`).
pub const ID_BEDROCK: NodeId = NodeId(15);

/// Colores planos de los contenidos (rgb cuantizado 0..=255): el sustituto
/// v1 de las texturas (fase 7a — el propietario pidió colores visibles;
/// `lmesh` los hornea en el vértice). Paleta sobria y distinguible estilo
/// voxel clásico; las texturas reales llegan con el texture pack (futuro).
pub const STONE_COLOR: [u8; 3] = [130, 130, 130];
/// Color plano de la tierra (marrón).
pub const DIRT_COLOR: [u8; 3] = [134, 96, 67];
/// Color plano del césped (verde).
pub const GRASS_COLOR: [u8; 3] = [96, 170, 64];
/// Color plano del agua (azul).
pub const WATER_COLOR: [u8; 3] = [64, 112, 214];
/// Color plano del bedrock (gris oscuro).
pub const BEDROCK_COLOR: [u8; 3] = [70, 70, 70];

/// Dureza (segundos a mano) de la piedra: la más dura del terreno base
/// (ola A1 de contenido; subset de la hardness de Luanti —un solo número).
pub const STONE_HARDNESS: f32 = 1.5;
/// Dureza de la tierra (más blanda que la piedra).
pub const DIRT_HARDNESS: f32 = 0.5;
/// Dureza del césped (la más blanda del terreno base).
pub const GRASS_HARDNESS: f32 = 0.6;

/// Registra en `defs` los seis contenidos que genera [`TerrainGenerator`],
/// con nombres `"air"`, `"stone"`, `"dirt"`, `"grass"`, `"water"` y
/// `"bedrock"`.
///
/// Propiedades elegidas (subset de `ContentFeatures` de Luanti, ver
/// `lmap::ContentDefinition`):
///
/// * `air`: no sólido, no transitable, no apuntlable, no cavable;
///   [`DrawType::Air`].
/// * `stone`, `dirt`, `grass`: sólidos, transitables, apuntlables y
///   cavables; [`DrawType::Solid`].
/// * `water`: no sólido, no transitable (se nada/hunde), apuntlable, no
///   cavable; [`DrawType::Fluid`].
/// * `bedrock`: sólido, transitable, apuntlable, **no** cavable (como el
///   bedrock de Luanti); [`DrawType::Solid`].
///
/// Ningún contenido emite luz (`light_source = 0`).
///
/// Colores planos (sustituto v1 de texturas): [`GRASS_COLOR`],
/// [`DIRT_COLOR`], [`STONE_COLOR`], [`WATER_COLOR`] y [`BEDROCK_COLOR`]
/// (el aire no se dibuja: conserva el default del registro).
///
/// # Errores
///
/// Devuelve [`lmap::Error::DuplicateContent`] si `defs` ya tiene registrado
/// alguno de estos ids (p. ej. al llamar dos veces con el mismo registro).
pub fn register_contents(defs: &mut ContentDefinitions) -> lmap::Result<()> {
    defs.register(ID_AIR, ContentDefinition::new("air", "Air", DrawType::Air))?;
    defs.register(
        ID_STONE,
        ContentDefinition {
            solid: true,
            walkable: true,
            pointable: true,
            diggable: true,
            color: STONE_COLOR,
            hardness: STONE_HARDNESS,
            ..ContentDefinition::new("stone", "Stone", DrawType::Solid)
        },
    )?;
    defs.register(
        ID_DIRT,
        ContentDefinition {
            solid: true,
            walkable: true,
            pointable: true,
            diggable: true,
            color: DIRT_COLOR,
            hardness: DIRT_HARDNESS,
            ..ContentDefinition::new("dirt", "Dirt", DrawType::Solid)
        },
    )?;
    defs.register(
        ID_GRASS,
        ContentDefinition {
            solid: true,
            walkable: true,
            pointable: true,
            diggable: true,
            color: GRASS_COLOR,
            hardness: GRASS_HARDNESS,
            // El césped suelta tierra al romperse (como upstream); el resto
            // de contenidos sueltan a sí mismos (drops = None, default).
            drops: Some(ID_DIRT),
            ..ContentDefinition::new("grass", "Grass", DrawType::Solid)
        },
    )?;
    defs.register(
        ID_WATER,
        ContentDefinition {
            pointable: true,
            color: WATER_COLOR,
            // Agua: no cavable (diggable = false); dureza 0 (no aplica).
            hardness: 0.0,
            ..ContentDefinition::new("water", "Water", DrawType::Fluid)
        },
    )?;
    defs.register(
        ID_BEDROCK,
        ContentDefinition {
            solid: true,
            walkable: true,
            pointable: true,
            diggable: false,
            color: BEDROCK_COLOR,
            // Bedrock irrompible (diggable = false); dureza 0 (no aplica).
            hardness: 0.0,
            ..ContentDefinition::new("bedrock", "Bedrock", DrawType::Solid)
        },
    )?;
    // Ola A2a: arena, nieve, troncos y hojas (ids 16..=19). Se registran
    // AQUÍ para que todos los llamadores (servidor, cliente, modo solo)
    // tengan el mismo registro y un bloque generado siempre tenga su
    // definición (incluidos los syncs de contenido).
    crate::decoration::register_contents(defs)?;
    Ok(())
}

/// Contenido del nodo en la columna de altura `h` (mundial), al nivel `wy`.
///
/// Función pura con el modelo de capas documentado en la cabecera del
/// módulo; `sea_level` es el nivel del mar en `i64`.
fn layer_content(h: i64, wy: i64, sea_level: i64) -> NodeId {
    if wy <= BEDROCK_MAX_WORLD_Y {
        ID_BEDROCK
    } else if wy < h - DIRT_THICKNESS {
        ID_STONE
    } else if wy < h {
        ID_DIRT
    } else if wy == h {
        // Superficie: césped en seco; tierra en el fondo del mar.
        if h < sea_level {
            ID_DIRT
        } else {
            ID_GRASS
        }
    } else if wy <= sea_level {
        // `wy > h` y `wy <= sea_level` solo es posible si `h < sea_level`.
        ID_WATER
    } else {
        ID_AIR
    }
}

/// Mezcla avalanche-style una semilla de 64 bits en `u32` (el ancho que
/// usa la crate `noise`).
///
/// Finalizador de splitmix64 (técnica pública de Staffan Ullrich): cada bit
/// de entrada afecta a todos los de salida, así semillas de mundo cercanas
/// (p. ej. 1 y 2) producen ruidos independientes. Sin esta mezcla, las
/// semillas consecutivas compartirían la mayoría de las octavas del fBm
/// (`noise` siembra sus fuentes con `seed + octave`), generando mundos
/// apenas distintos.
pub(crate) fn mix_seed(seed: u64) -> u32 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)) as u32
}

/// Generador de terreno determinista por semilla.
///
/// Crea un [`WorldGenSettings`] inmutable (clone) y un fBm 2D de Perlin
/// sembrado con la semilla del mundo (ver [`TerrainGenerator::new`]); cada
/// llamada a [`TerrainGenerator::generate_block`] o
/// [`TerrainGenerator::surface_height`] con la misma semilla produce
/// exactamente el mismo resultado.
#[derive(Clone, Debug)]
pub struct TerrainGenerator {
    settings: WorldGenSettings,
    fbm: Fbm<Perlin>,
    decorations: Decorations,
}

impl TerrainGenerator {
    /// Crea un generador para `settings`.
    ///
    /// La semilla de 64 bits se mezcla con [`mix_seed`] (avalancha
    /// splitmix64) y se recorta a `u32`, el ancho que usa la crate `noise`.
    /// La tabla de permutación del Perlin se construye de forma
    /// determinista a partir de esa semilla
    /// (`noise::permutationtable::PermutationTable::new`), así que el mundo
    /// resultante es reproducible y semillas cercanas dan mundos
    /// independientes.
    pub fn new(settings: &WorldGenSettings) -> Self {
        let noise_seed = mix_seed(settings.seed);
        let fbm = Fbm::<Perlin>::new(noise_seed)
            .set_octaves(FBM_OCTAVES)
            .set_frequency(FBM_FREQUENCY)
            .set_lacunarity(FBM_LACUNARITY)
            .set_persistence(FBM_PERSISTENCE);
        Self {
            settings: *settings,
            fbm,
            decorations: Decorations::new(settings.seed),
        }
    }

    /// Ajustes con los que se construyó el generador.
    pub fn settings(&self) -> &WorldGenSettings {
        &self.settings
    }

    /// Altura mundial del terreno en la columna `(x, z)`: el `y` del nodo de
    /// superficie ([`ID_GRASS`] en seco, [`ID_DIRT`] bajo el agua).
    ///
    /// Devuelve un valor en `[TERRAIN_MIN_HEIGHT, TERRAIN_MAX_HEIGHT]`.
    /// `lserver` la usará para saber qué bloques mandar a un cliente.
    ///
    /// No entra en pánico con coordenadas extremas (el ruido se evalúa en
    /// `f64`).
    pub fn surface_height(&self, x: i32, z: i32) -> i16 {
        self.column_height(x as i64, z as i64) as i16
    }

    /// Genera el MapBlock en la posición de bloque `pos` (coordenadas de
    /// bloque, como `V3S` de Luanti).
    ///
    /// Determinista por semilla: la misma `pos` y los mismos ajustes
    /// producen bloques con nodos idénticos. Las alturas de las 16×16
    /// columnas del bloque se calculan una vez y se reutilizan para sus
    /// 4096 nodos (modelo de capas en la cabecera del módulo).
    ///
    /// No entra en pánico con coordenadas `i16` extremas: las alturas se
    /// calculan en `i64` (`wy = pos.y as i64 * 16 + local_y`).
    pub fn generate_block(&self, pos: V3S) -> MapBlock {
        let size = MAP_BLOCK_SIZE as i64;
        let base_x = pos.x as i64 * size;
        let base_y = pos.y as i64 * size;
        let base_z = pos.z as i64 * size;
        let sea_level = self.settings.sea_level as i64;

        // Altura del terreno y bioma de cada columna de la franja cubierta
        // por el bloque MÁS el margen de `TREE_REACH` (las anclas de árboles
        // se buscan ahí: un tronco en el bloque vecino puede meter hojas en
        // este). Todo cacheado en `heights`/`biomes` para calcular el fBm
        // UNA vez por columna: el bucle de nodos lo lee para las 16×16
        // interiores y el de árboles para toda la franja (sin el cacheo de
        // la franja, las 256 columnas interiores se recalculaban dos veces).
        // Indexación: `[wz - (base_z - TREE_REACH)][wx - (base_x - TREE_REACH)]`.
        let reach = TREE_REACH as usize;
        let strip = (MAP_BLOCK_SIZE as usize) + 2 * reach;
        let mut heights = vec![vec![0i64; strip]; strip];
        let mut biomes = vec![vec![Biome::Plains; strip]; strip];
        for (sz, row) in heights.iter_mut().enumerate() {
            for (sx, cell) in row.iter_mut().enumerate() {
                let wx = base_x - TREE_REACH + sx as i64;
                let wz = base_z - TREE_REACH + sz as i64;
                *cell = self.column_height(wx, wz);
                biomes[sz][sx] = self.decorations.biome_at(wx, wz);
            }
        }

        // Ola A2a: anclas de árboles cuya copa puede tocar este bloque,
        // leídas del cache de la franja (mismo orden z-major que antes: el
        // mundo generado es idéntico bit a bit).
        let mut trees: Vec<Tree> = Vec::new();
        for sz in 0..strip {
            for sx in 0..strip {
                let biome = biomes[sz][sx];
                if !biome.has_trees() {
                    continue;
                }
                let wx = base_x - TREE_REACH + sx as i64;
                let wz = base_z - TREE_REACH + sz as i64;
                let surface = heights[sz][sx];
                if let Some(tree) = self.decorations.tree_at(wx, wz, surface, biome) {
                    trees.push(tree);
                }
            }
        }

        let mut block = MapBlock::new();
        for ly in 0..size {
            let wy = base_y + ly;
            for lz in 0..size {
                for lx in 0..size {
                    // Columna interior del bloque: índice de la franja
                    // desplazado por el margen (`reach`).
                    let h = heights[lz as usize + reach][lx as usize + reach];
                    let biome = biomes[lz as usize + reach][lx as usize + reach];
                    let wx = base_x + lx;
                    let wz = base_z + lz;
                    let mut content = layer_content(h, wy, sea_level);

                    // Superficie y subsuperficie por bioma (solo en seco:
                    // bajo el agua manda el modelo de capas original).
                    if h >= sea_level {
                        if wy == h {
                            content = match biome {
                                Biome::Desert => crate::decoration::ID_SAND,
                                Biome::Taiga => crate::decoration::ID_SNOW,
                                _ => ID_GRASS,
                            };
                        } else if biome == Biome::Desert && wy > h - DIRT_THICKNESS {
                            content = crate::decoration::ID_SAND;
                        }
                    }

                    // Cuevas: solo en piedra/tierra, con techo garantizado y
                    // nunca en bedrock ni en el agua.
                    if matches!(content, ID_STONE | ID_DIRT)
                        && wy > BEDROCK_MAX_WORLD_Y
                        && wy < h - CAVE_SURFACE_CLEARANCE
                        && self.decorations.is_cave(wx, wy, wz)
                    {
                        content = ID_AIR;
                    }

                    // Árboles: el tronco/las hojas ganan sobre la capa base.
                    for tree in &trees {
                        if let Some(tree_content) = tree.content_at(wx, wy, wz) {
                            content = tree_content;
                            break;
                        }
                    }

                    let local = V3S::new(lx as i16, ly as i16, lz as i16);
                    // Las coordenadas locales siempre están en 0..=15, así
                    // que `set_node` no puede fallar; se descarta el error
                    // imposible (sin `unwrap`/`expect` en la lib,
                    // AGENTS.md §3.6).
                    let _ = block.set_node(local, MapNode::new(content));
                }
            }
        }
        block
    }

    /// Genera los MapBlocks de `positions` **en paralelo** con rayon,
    /// conservando el orden de entrada: `result[i]` corresponde a
    /// `positions[i]`.
    ///
    /// # Modelo de multihilo
    ///
    /// El trabajo se reparte por el **pool global de hilos de rayon**
    /// (por defecto, un hilo por núcleo lógico del dispositivo), usando
    /// `par_iter().map(..).collect()`: al ser un iterador indexado, rayon
    /// garantiza que el `Vec` devuelto preserve el orden de `positions`
    /// independientemente del orden de ejecución de los hilos.
    ///
    /// # Determinismo
    ///
    /// El resultado es **idéntico** (nodo a nodo) a llamar
    /// [`TerrainGenerator::generate_block`] secuencialmente por posición:
    /// `generate_block` es una función pura de `(pos, settings)` — solo lee
    /// el estado inmutable del generador (el fBm y su tabla de permutación
    /// se construyen en [`TerrainGenerator::new`] y nunca se mutan)— y
    /// [`TerrainGenerator`] es `Send + Sync` (verificado estáticamente en
    /// los tests), así que la misma semilla produce el mismo mundo
    /// cualquiera que sea el número de hilos ni el planificador.
    ///
    /// `positions` vacía produce un `Vec` vacío. No entra en pánico con
    /// coordenadas `i16` extremas (igual que [`TerrainGenerator::generate_block`]).
    pub fn generate_blocks_parallel(&self, positions: &[V3S]) -> Vec<MapBlock> {
        positions
            .par_iter()
            .map(|&pos| self.generate_block(pos))
            .collect()
    }

    /// Altura mundial del terreno (fBm mapeado a
    /// `[TERRAIN_MIN_HEIGHT, TERRAIN_MAX_HEIGHT]`) en la columna `(x, z)`,
    /// en `i64` para soportar coordenadas extremas.
    fn column_height(&self, x: i64, z: i64) -> i64 {
        let n = self.fbm.get([x as f64, z as f64]);
        // fBm en [-1, 1] → t en [0, 1] → altura en el rango del modelo.
        let t = ((n + 1.0) / 2.0).clamp(0.0, 1.0);
        let h = TERRAIN_MIN_HEIGHT as f64 + t * (TERRAIN_MAX_HEIGHT - TERRAIN_MIN_HEIGHT) as f64;
        h.round()
            .clamp(TERRAIN_MIN_HEIGHT as f64, TERRAIN_MAX_HEIGHT as f64) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::DEFAULT_SEA_LEVEL;
    use lcore::V3S;
    use lmap::{ContentDefinitions, Error as MapError};

    fn gen(seed: u64) -> TerrainGenerator {
        TerrainGenerator::new(&WorldGenSettings {
            seed,
            ..Default::default()
        })
    }

    /// Nodo mundial de la columna `(x, z)` al nivel `wy`, leyendo los
    /// bloques que lo contienen (coords positivas o negativas indistinto).
    fn node_at(gen: &TerrainGenerator, x: i64, wy: i64, z: i64) -> NodeId {
        let block = gen.generate_block(V3S::new(
            x.div_euclid(16) as i16,
            wy.div_euclid(16) as i16,
            z.div_euclid(16) as i16,
        ));
        block
            .get_node(V3S::new(
                x.rem_euclid(16) as i16,
                wy.rem_euclid(16) as i16,
                z.rem_euclid(16) as i16,
            ))
            .unwrap()
            .content()
    }

    #[test]
    fn caves_are_carved_in_generated_blocks() {
        let g = gen(99);
        let mut found = false;
        'search: for by in 1..3 {
            for bx in 0..4 {
                for bz in 0..4 {
                    let block = g.generate_block(V3S::new(bx, by, bz));
                    for ly in 0..MAP_BLOCK_SIZE {
                        for lz in 0..MAP_BLOCK_SIZE {
                            for lx in 0..MAP_BLOCK_SIZE {
                                let wy = by as i64 * MAP_BLOCK_SIZE as i64 + ly as i64;
                                let wx = bx as i64 * MAP_BLOCK_SIZE as i64 + lx as i64;
                                let wz = bz as i64 * MAP_BLOCK_SIZE as i64 + lz as i64;
                                let h = g.column_height(wx, wz);
                                let stone_depth = wy + 5 < h && wy > BEDROCK_MAX_WORLD_Y;
                                if stone_depth && g.decorations.is_cave(wx, wy, wz) {
                                    let local = V3S::new(lx, ly, lz);
                                    assert_eq!(
                                        block.get_node(local).expect("nodo").content(),
                                        ID_AIR,
                                        "la cueva debe tallar aire en (wx={wx},wy={wy},wz={wz})"
                                    );
                                    found = true;
                                    break 'search;
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(found, "la semilla 99 debe producir al menos una cueva");
    }

    #[test]
    fn trees_from_neighboring_columns_appear_in_generated_blocks() {
        let g = gen(2026);
        let mut tree = None;
        'search: for z in 0..256 {
            for x in 0..256 {
                let biome = g.decorations.biome_at(x, z);
                let surface = g.column_height(x, z);
                if let Some(found) = g.decorations.tree_at(x, z, surface, biome) {
                    tree = Some(found);
                    break 'search;
                }
            }
        }
        let tree = tree.expect("debe aparecer un árbol en 256×256 columnas");
        // El tronco y una hoja pueden vivir en bloques distintos del ancla.
        let trunk = V3S::new(tree.x as i16, (tree.surface + 2) as i16, tree.z as i16);
        let block_pos = V3S::new(
            trunk.x.div_euclid(MAP_BLOCK_SIZE),
            trunk.y.div_euclid(MAP_BLOCK_SIZE),
            trunk.z.div_euclid(MAP_BLOCK_SIZE),
        );
        let block = g.generate_block(block_pos);
        let local = V3S::new(
            trunk.x.rem_euclid(MAP_BLOCK_SIZE),
            trunk.y.rem_euclid(MAP_BLOCK_SIZE),
            trunk.z.rem_euclid(MAP_BLOCK_SIZE),
        );
        assert_eq!(
            block.get_node(local).expect("tronco").content(),
            crate::decoration::ID_LOG
        );
        // Misma semilla → mismo bloque, incluso generado en paralelo.
        let parallel = g.generate_blocks_parallel(&[block_pos]);
        assert_eq!(
            parallel[0]
                .get_node(local)
                .expect("tronco paralelo")
                .content(),
            crate::decoration::ID_LOG
        );
    }

    #[test]
    fn biomes_vary_across_the_world() {
        let g = gen(55);
        let mut seen = std::collections::BTreeSet::new();
        for x in -1024..1024 {
            seen.insert(g.decorations.biome_at(x, 0));
        }
        assert!(
            seen.len() >= 2,
            "un mundo de 2048 columnas debe tener más de un bioma: {seen:?}"
        );
    }

    #[test]
    fn same_seed_is_deterministic() {
        let a = gen(12345);
        let b = gen(12345);
        for pos in [
            V3S::new(0, 0, 0),
            V3S::new(3, -2, 7),
            V3S::new(-5, 1, -9),
            V3S::new(100, 3, -200),
        ] {
            assert_eq!(
                a.generate_block(pos).nodes(),
                b.generate_block(pos).nodes(),
                "bloques difirieron en {pos} con la misma semilla"
            );
        }
        for (x, z) in [(0, 0), (100, -200), (-32768, 32767)] {
            assert_eq!(a.surface_height(x, z), b.surface_height(x, z));
        }
    }

    #[test]
    fn different_seeds_generate_different_worlds() {
        let a = gen(1);
        let b = gen(2);
        // Con estas semillas fijas de test, el terreno debe diferir en
        // alguna columna del mundo (la mezcla de semillas hace que los
        // ruidos sean independientes).
        let mut diff_col = None;
        'scan: for x in -512..512i32 {
            for z in -512..512i32 {
                if a.surface_height(x, z) != b.surface_height(x, z) {
                    diff_col = Some((x, z));
                    break 'scan;
                }
            }
        }
        let (x, z) = diff_col.expect("semillas 1 y 2 generaron terreno idéntico");
        // El bloque que contiene la superficie de esa columna (semilla `a`)
        // debe diferir: el nodo de superficie de `a` en (x, h_a, z) no puede
        // coincidir con el de `b`, cuya altura es distinta.
        let h_a = a.surface_height(x, z);
        let pos = V3S::new(
            x.div_euclid(MAP_BLOCK_SIZE as i32) as i16,
            h_a.div_euclid(MAP_BLOCK_SIZE),
            z.div_euclid(MAP_BLOCK_SIZE as i32) as i16,
        );
        assert_ne!(
            a.generate_block(pos).nodes(),
            b.generate_block(pos).nodes(),
            "el bloque de la columna divergente ({x},{z}) no difiere"
        );
    }

    #[test]
    fn bedrock_plane_and_stone_above() {
        let g = gen(7);
        let block = g.generate_block(V3S::new(0, 0, 0));
        // wy 0..=3 → bedrock.
        for ly in 0..=3i64 {
            assert_eq!(
                block.get_node(V3S::new(5, ly as i16, 9)).unwrap().content(),
                ID_BEDROCK,
                "wy {ly} debería ser bedrock"
            );
        }
        // wy 4..15 → stone (h >= 24, así que wy < h - 4 siempre aquí).
        for ly in 4..16i64 {
            assert_eq!(
                block.get_node(V3S::new(5, ly as i16, 9)).unwrap().content(),
                ID_STONE,
                "wy {ly} debería ser stone"
            );
        }
        // Un bloque completamente bajo el bedrock también es bedrock.
        let below = g.generate_block(V3S::new(0, -1, 0));
        assert!(below.nodes().iter().all(|n| n.content() == ID_BEDROCK));
    }

    #[test]
    fn surface_of_spawn_block_is_grass_or_dirt() {
        let g = gen(7);
        let h = g.surface_height(8, 8);
        assert!((TERRAIN_MIN_HEIGHT..=TERRAIN_MAX_HEIGHT).contains(&h));
        // El bloque que contiene la superficie de la columna (8, 8).
        let by = h.div_euclid(MAP_BLOCK_SIZE);
        let block = g.generate_block(V3S::new(0, by, 0));
        let ly = h.rem_euclid(MAP_BLOCK_SIZE);
        let biome = g.decorations.biome_at(8, 8);
        let expected = if h < g.settings().sea_level {
            ID_DIRT
        } else {
            match biome {
                Biome::Desert => crate::decoration::ID_SAND,
                Biome::Taiga => crate::decoration::ID_SNOW,
                _ => ID_GRASS,
            }
        };
        assert_eq!(
            block.get_node(V3S::new(8, ly, 8)).unwrap().content(),
            expected,
            "superficie de la columna (8,8) con h={h}, bioma {biome:?}"
        );
        // Debajo de la superficie hay tierra (arena en desiertos). Las
        // cuevas empiezan a 3 nodos de profundidad, así que no afectan.
        if ly > 0 {
            let below_content = block.get_node(V3S::new(8, ly - 1, 8)).unwrap().content();
            let expected_below = if biome == Biome::Desert {
                crate::decoration::ID_SAND
            } else {
                ID_DIRT
            };
            assert_eq!(below_content, expected_below);
        }
        // Encima de la superficie: aire/agua, o parte de un árbol.
        if ly < MAP_BLOCK_SIZE - 1 {
            let above = block.get_node(V3S::new(8, ly + 1, 8)).unwrap().content();
            assert!(
                above == ID_AIR
                    || above == ID_WATER
                    || above == crate::decoration::ID_LOG
                    || above == crate::decoration::ID_LEAVES
            );
        }
    }

    #[test]
    fn low_columns_have_water_up_to_sea_level() {
        let g = gen(2026);
        let sea = g.settings().sea_level as i64;
        // El modelo debe generar columnas bajo el mar: se escanea una
        // región amplia alrededor del origen con semilla fija.
        let mut low = None;
        'scan: for x in -256..256i64 {
            for z in -256..256i64 {
                if (g.surface_height(x as i32, z as i32) as i64) < sea {
                    low = Some((x, z));
                    break 'scan;
                }
            }
        }
        let (x, z) = low.expect("el modelo debe generar columnas bajo el mar");
        let h = g.surface_height(x as i32, z as i32) as i64;
        // Fondo del mar: tierra (no césped) en la superficie.
        assert_eq!(node_at(&g, x, h, z), ID_DIRT);
        // Desde h + 1 hasta el nivel del mar: agua.
        for wy in (h + 1)..=sea {
            assert_eq!(
                node_at(&g, x, wy, z),
                ID_WATER,
                "wy {wy} de la columna baja ({x},{z}) debería ser agua"
            );
        }
        // Sobre el mar: aire.
        assert_eq!(node_at(&g, x, sea + 1, z), ID_AIR);
    }

    #[test]
    fn extreme_coords_do_not_panic() {
        let g = gen(99);
        // Coordenadas i16 extremas: el cálculo en i64 no desborda.
        let min = g.generate_block(V3S::new(i16::MIN, i16::MIN, i16::MIN));
        let max = g.generate_block(V3S::new(i16::MAX, i16::MAX, i16::MAX));
        // wy mínimo ≈ -524288 → todo bedrock; wy máximo ≈ 524287 → todo aire.
        assert!(min.nodes().iter().all(|n| n.content() == ID_BEDROCK));
        assert!(max.nodes().iter().all(|n| n.content() == ID_AIR));
        // surface_height con i32 extremos tampoco entra en pánico.
        let _ = g.surface_height(i32::MIN, i32::MAX);
        let _ = g.surface_height(i32::MAX, i32::MIN);
        // Coordenadas mixtas extremas (x, z en los bordes, y = 0): el
        // bloque sigue el modelo de capas — wy 0..=3 bedrock y wy 4..15
        // stone, pues h >= 24 deja h - 4 > 15.
        let mixed = g.generate_block(V3S::new(i16::MIN, 0, i16::MAX));
        for ly in 0..=3i64 {
            assert_eq!(
                mixed.get_node(V3S::new(3, ly as i16, 7)).unwrap().content(),
                ID_BEDROCK
            );
        }
        for ly in 4..16i64 {
            assert_eq!(
                mixed.get_node(V3S::new(3, ly as i16, 7)).unwrap().content(),
                ID_STONE
            );
        }
    }

    #[test]
    fn every_generated_content_is_registered() {
        let mut defs = ContentDefinitions::new();
        register_contents(&mut defs).unwrap();
        let g = gen(5);
        // Bloques de spawn, superficie y bajo el mundo: todo nodo generado
        // debe tener definición registrada.
        for pos in [
            V3S::new(0, 0, 0),
            V3S::new(0, 1, 0),
            V3S::new(0, 3, 0),
            V3S::new(-1, 0, 1),
            V3S::new(2, -1, 2),
        ] {
            for node in g.generate_block(pos).nodes() {
                assert!(
                    defs.contains(node.content()),
                    "contenido {} sin registrar en {pos}",
                    node.content()
                );
            }
        }
    }

    #[test]
    fn register_contents_registers_the_six_nodes() {
        let mut defs = ContentDefinitions::new();
        register_contents(&mut defs).unwrap();
        // Seis de terreno + cuatro de decoraciones (ola A2a).
        assert_eq!(defs.len(), 10);
        assert_eq!(defs.get(ID_AIR).unwrap().name, "air");
        assert_eq!(defs.get(ID_STONE).unwrap().name, "stone");
        assert_eq!(defs.get(ID_DIRT).unwrap().name, "dirt");
        assert_eq!(defs.get(ID_GRASS).unwrap().name, "grass");
        assert_eq!(defs.get(ID_WATER).unwrap().name, "water");
        assert_eq!(defs.get(ID_BEDROCK).unwrap().name, "bedrock");
        // Propiedades clave.
        assert_eq!(defs.get(ID_WATER).unwrap().drawtype, DrawType::Fluid);
        assert!(!defs.get(ID_WATER).unwrap().solid);
        assert!(!defs.get(ID_AIR).unwrap().solid);
        assert!(defs.get(ID_GRASS).unwrap().solid);
        assert!(defs.get(ID_GRASS).unwrap().walkable);
        // El bedrock no se puede cavar.
        assert!(!defs.get(ID_BEDROCK).unwrap().diggable);
        // Ningún contenido emite luz.
        for id in [ID_AIR, ID_STONE, ID_DIRT, ID_GRASS, ID_WATER, ID_BEDROCK] {
            assert_eq!(defs.get(id).unwrap().light_source, 0);
        }
    }

    #[test]
    fn register_twice_fails_with_duplicate() {
        let mut defs = ContentDefinitions::new();
        register_contents(&mut defs).unwrap();
        assert!(matches!(
            register_contents(&mut defs),
            Err(MapError::DuplicateContent(_))
        ));
    }

    #[test]
    fn content_ids_do_not_collide_with_lmap_test_contents() {
        // Los contenidos de prueba de lmap usan 1..=6; este generador usa
        // 10..=15 (ver constantes del módulo).
        let test = ContentDefinitions::with_test_contents();
        for id in [ID_AIR, ID_STONE, ID_DIRT, ID_GRASS, ID_WATER, ID_BEDROCK] {
            assert!(!test.contains(id), "colisión con contenido de prueba: {id}");
            assert!((10..=15).contains(&id.get()));
        }
    }

    #[test]
    fn layer_content_boundaries() {
        // Columna seca: h = 40, mar en 30.
        assert_eq!(layer_content(40, 0, 30), ID_BEDROCK);
        assert_eq!(layer_content(40, 3, 30), ID_BEDROCK);
        assert_eq!(layer_content(40, 4, 30), ID_STONE); // wy = h - 36
        assert_eq!(layer_content(40, 35, 30), ID_STONE); // wy = h - 5
        assert_eq!(layer_content(40, 36, 30), ID_DIRT); // wy = h - 4
        assert_eq!(layer_content(40, 39, 30), ID_DIRT);
        assert_eq!(layer_content(40, 40, 30), ID_GRASS); // superficie seca
        assert_eq!(layer_content(40, 41, 30), ID_AIR);
        // Columna bajo el mar: h = 26, mar en 30 → fondo de tierra, agua
        // hasta 30, aire después.
        assert_eq!(layer_content(26, 26, 30), ID_DIRT);
        assert_eq!(layer_content(26, 27, 30), ID_WATER);
        assert_eq!(layer_content(26, 30, 30), ID_WATER);
        assert_eq!(layer_content(26, 31, 30), ID_AIR);
        // En columnas altas el nivel del mar cae dentro de la piedra/tierra.
        assert_eq!(layer_content(50, 30, 30), ID_STONE); // 30 < 50 - 4
                                                         // h mínimo del modelo: la capa de tierra no toca el bedrock.
        assert_eq!(layer_content(24, 20, 30), ID_DIRT); // h - 4 = 20
        assert_eq!(layer_content(24, 19, 30), ID_STONE);
    }

    #[test]
    fn surface_height_stays_in_model_range() {
        let g = gen(31337);
        for x in -512..512i32 {
            for z in (-512..512).step_by(7) {
                let h = g.surface_height(x, z);
                assert!((TERRAIN_MIN_HEIGHT..=TERRAIN_MAX_HEIGHT).contains(&h));
            }
        }
    }

    #[test]
    fn mix_seed_avalanches_and_is_deterministic() {
        // Determinismo.
        assert_eq!(mix_seed(42), mix_seed(42));
        // Semillas de mundo cercanas → semillas de ruido distintas.
        assert_ne!(mix_seed(0), mix_seed(1));
        assert_ne!(mix_seed(1), mix_seed(2));
        assert_ne!(mix_seed(u64::MAX), mix_seed(u64::MAX - 1));
        // Avalancha: cambiar 1 bit de entrada voltea bastantes bits de
        // salida (finalizador splitmix64).
        let flipped = (mix_seed(0) ^ mix_seed(1)).count_ones();
        assert!(flipped >= 8, "avalancha insuficiente: {flipped} bits");
    }

    #[test]
    fn settings_accessor_returns_construction_settings() {
        let settings = WorldGenSettings {
            seed: 777,
            sea_level: DEFAULT_SEA_LEVEL,
        };
        let g = TerrainGenerator::new(&settings);
        assert_eq!(g.settings(), &settings);
    }

    /// Aserción estática: `T` debe ser `Send + Sync` para poder compartirse
    /// entre los hilos del pool de rayon. Solo se comprueba en compilación.
    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn terrain_generator_is_send_and_sync() {
        // Verificación estática (compila o no): `TerrainGenerator` solo
        // contiene datos propios — `WorldGenSettings` (Copy) y
        // `Fbm<Perlin>` de noise 0.9, cuyas fuentes (`Perlin` con su
        // `PermutationTable` de `[u8; 256]`) no tienen mutabilidad
        // interior ni punteros; Send/Sync son auto-traits que se derivan
        // estructuralmente, así que el generador es compartible entre
        // hilos sin locks ni clonación por hilo.
        assert_send_sync::<TerrainGenerator>();
        assert_send_sync::<&TerrainGenerator>();
    }

    /// Conjunto fijo de posiciones para comparar paralelo vs secuencial:
    /// área 3×3 (x, z en -1..=1) en tres niveles de bloque (y = 0, 1, 3,
    /// que cubren bedrock, piedra y la franja de tierra/superficie), más
    /// las esquinas extremas de las coordenadas `i16`.
    fn fixed_positions() -> Vec<V3S> {
        let mut positions = Vec::new();
        for by in [0i16, 1, 3] {
            for bx in -1..=1i16 {
                for bz in -1..=1i16 {
                    positions.push(V3S::new(bx, by, bz));
                }
            }
        }
        positions.push(V3S::new(i16::MIN, i16::MIN, i16::MIN));
        positions.push(V3S::new(i16::MAX, i16::MAX, i16::MAX));
        positions.push(V3S::new(i16::MIN, 0, i16::MAX));
        positions.push(V3S::new(i16::MAX, -1, i16::MIN));
        positions
    }

    #[test]
    fn parallel_matches_sequential_block_by_block() {
        let g = gen(424242);
        let positions = fixed_positions();
        let sequential: Vec<MapBlock> =
            positions.iter().map(|&pos| g.generate_block(pos)).collect();
        let parallel = g.generate_blocks_parallel(&positions);
        assert_eq!(
            parallel.len(),
            positions.len(),
            "el lote paralelo debe devolver un bloque por posición"
        );
        // Comparación nodo a nodo, bloque a bloque, en el MISMO orden de
        // entrada (MapBlock no es PartialEq; se comparan sus `nodes()`).
        for (i, (seq, par)) in sequential.iter().zip(parallel.iter()).enumerate() {
            assert_eq!(
                seq.nodes(),
                par.nodes(),
                "el bloque {i} ({:?}) difiere entre secuencial y paralelo",
                positions[i]
            );
        }
        // Lote vacío → resultado vacío (caso borde).
        assert!(g.generate_blocks_parallel(&[]).is_empty());
    }

    /// Mide el tiempo real secuencial vs paralelo con `std::time::Instant`
    /// e imprime ambos tiempos y el ratio de speedup. El test además
    /// asiére la corrección (paralelo == secuencial) en el mismo lote.
    ///
    /// Se corre con: `cargo test -p lworldgen -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_parallel_vs_sequential() {
        use std::time::Instant;

        let g = gen(20261217);
        // 256 bloques: área 16×16 en el nivel y = 0 (alrededor del spawn).
        let positions: Vec<V3S> = (0..16i16)
            .flat_map(|bx| (0..16i16).map(move |bz| V3S::new(bx, 0, bz)))
            .collect();
        assert_eq!(positions.len(), 256);

        let start = Instant::now();
        let sequential: Vec<MapBlock> =
            positions.iter().map(|&pos| g.generate_block(pos)).collect();
        let seq_elapsed = start.elapsed();

        let start = Instant::now();
        let parallel = g.generate_blocks_parallel(&positions);
        let par_elapsed = start.elapsed();

        // Corrección: mismo resultado, bloque a bloque.
        assert_eq!(parallel.len(), sequential.len());
        for (i, (seq, par)) in sequential.iter().zip(parallel.iter()).enumerate() {
            assert_eq!(seq.nodes(), par.nodes(), "el bloque {i} difiere");
        }

        let seq_ms = seq_elapsed.as_secs_f64() * 1000.0;
        let par_ms = par_elapsed.as_secs_f64() * 1000.0;
        println!("256 bloques, semilla 20261217:");
        println!("  secuencial: {seq_ms:.2} ms");
        println!("  paralelo:   {par_ms:.2} ms");
        println!("  speedup:    {:.2}x", seq_ms / par_ms);
    }
}
