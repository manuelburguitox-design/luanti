//! # lworldgen — generación de mundo
//!
//! Crate responsable de la generación procedural del mundo en la
//! reescritura en Rust de Luanti: terrenos (MapBlocks) deterministas a
//! partir de una semilla, haciendo el papel del `MapGen` de Luanti
//! (upstream `src/mapgen/`).
//!
//! * [`settings`]: [`WorldGenSettings`] (semilla y nivel del mar) y las
//!   constantes del modelo (rango de alturas, grosor de capas, parámetros
//!   del ruido fBm).
//! * [`terrain`]: [`TerrainGenerator`] (fBm 2D de Perlin con la crate
//!   `noise`), los ids de contenido (`ID_BEDROCK`..[`ID_AIR`], rango
//!   10..=15, sin colisión con los contenidos de prueba de `lmap`) y
//!   [`terrain::register_contents`], que registra sus definiciones en un
//!   [`lmap::ContentDefinitions`].
//!
//! El modelo de capas (bedrock, stone, dirt, grass y agua hasta el nivel
//! del mar) está documentado en la cabecera de [`terrain`]. La generación
//! es determinista: la misma semilla produce siempre el mismo mundo.
//!
//! # Modelo de multihilo (fase 3)
//!
//! El trabajo pesado de generación se hace en paralelo con la crate
//! `rayon`: [`TerrainGenerator::generate_blocks_parallel`] reparte los
//! bloques por el **pool global de hilos de rayon**, dimensionado por
//! defecto a los **núcleos lógicos** del dispositivo (8 en el dispositivo
//! de desarrollo). Los resultados conservan el **orden de entrada**
//! (`result[i]` ↔ `positions[i]`, garantizado por rayon para iteradores
//! indexados) y el **determinismo**: `generate_block` es una función pura
//! de `(pos, settings)` y [`TerrainGenerator`] es `Send + Sync` (todo su
//! estado es inmutable tras la construcción: el fBm de `noise` 0.9 y su
//! tabla de permutación), así que la misma semilla produce el mismo mundo
//! cualquiera que sea el número de hilos ni el planificador. No se clona
//! el generador por hilo ni usa locks: los hilos comparten `&self`.
//!
//! Fase 2 de la migración (ver `NOTES.md` y el contrato en `AGENTS.md`);
//! biomas, decoraciones y cuevas quedan para fases posteriores.
//!
//! Ejemplo de uso básico:
//!
//! ```
//! use lcore::V3S;
//! use lmap::ContentDefinitions;
//! use lworldgen::{
//!     register_contents, TerrainGenerator, WorldGenSettings, ID_BEDROCK, ID_STONE,
//! };
//!
//! // Ajustes del mundo (semilla fija → mundo reproducible).
//! let settings = WorldGenSettings {
//!     seed: 2026,
//!     ..Default::default()
//! };
//! let gen = TerrainGenerator::new(&settings);
//!
//! // Registrar los contenidos antes de usar bloques generados.
//! let mut defs = ContentDefinitions::new();
//! register_contents(&mut defs).unwrap();
//! assert!(defs.contains(ID_BEDROCK));
//! assert!(defs.contains(ID_STONE));
//!
//! // El fondo del mundo es bedrock...
//! let bottom = gen.generate_block(V3S::new(0, 0, 0));
//! assert_eq!(
//!     bottom.get_node(V3S::new(0, 0, 0)).unwrap().content(),
//!     ID_BEDROCK
//! );
//!
//! // ...y la altura de superficie está en el rango del modelo.
//! let h = gen.surface_height(0, 0);
//! assert!((lworldgen::TERRAIN_MIN_HEIGHT..=lworldgen::TERRAIN_MAX_HEIGHT).contains(&h));
//! ```

pub mod decoration;
pub mod settings;
pub mod terrain;

pub use decoration::{
    register_contents as register_decoration_contents, Biome, Decorations, Tree, ID_LEAVES, ID_LOG,
    ID_SAND, ID_SNOW,
};
pub use settings::{
    WorldGenSettings, BEDROCK_MAX_WORLD_Y, DEFAULT_SEA_LEVEL, DIRT_THICKNESS, FBM_FREQUENCY,
    FBM_LACUNARITY, FBM_OCTAVES, FBM_PERSISTENCE, TERRAIN_MAX_HEIGHT, TERRAIN_MIN_HEIGHT,
};
pub use terrain::{
    register_contents, TerrainGenerator, ID_AIR, ID_BEDROCK, ID_DIRT, ID_GRASS, ID_STONE, ID_WATER,
};
