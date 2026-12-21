//! Modo solo local: mundo instantáneo SIN servidor — LÓGICA PURA
//! (testeable en host; la ruta GPU vive en [`crate::app`]/`lrender`).
//!
//! # Qué es
//!
//! En el primer `Resumed` de la app ([`crate::app`]) se genera el mundo
//! local: terreno [`lworldgen`] (el mismo generador determinista que usa
//! `lserver`) alrededor del spawn, con el radio documentado [`SOLO_RADIUS`]
//! (chunks horizontales) y la columna de chunks completa ([`SOLO_MAX_CHUNK_Y`],
//! derivada de la altura máxima del terreno). Los chunks se vuelcan en la
//! réplica de [`WorldState`] (nodo a nodo, vía [`WorldState::apply_chunk`])
//! y se mallan con adyacencia cruzada entre chunks
//! ([`WorldState::mesh_chunk`], paralelizado con rayon); el registro CPU de
//! mallas queda listo para la subida GPU y para las re-subidas post-
//! Suspended.
//!
//! Sin red: cavar/colocar son ediciones locales
//! ([`WorldState::apply_local_edit`]) y el día/noche lo alimenta
//! [`LocalClock`] (tiempo transcurrido → [`crate::sky::sun_ratio`]).
//!
//! # Qué NO es (límites documentados)
//!
//! * **Sin guardado**: el mundo es efímero por sesión (al cerrar la app se
//!   pierden los edits; la persistencia `lpersist` es de `lserver`).
//! * **Sin multijugador**: un solo jugador, sin servidor.
//! * **Mundo acotado**: [`SOLO_RADIUS`] chunks alrededor del spawn; las
//!   ediciones fuera del mundo cargado se rechazan
//!   ([`WorldState::apply_local_edit`], regla 2).
//! * Sin input de semilla (constante [`SOLO_SEED`]) y sin texturas (colores
//!   sólidos). El HUD, la física del jugador (`lphys`) y los mods viven en
//!   [`crate::hud`], [`crate::app`] y [`crate::solo_mods`].
//!
//! # Determinismo
//!
//! [`TerrainGenerator::generate_block`] es función pura de (posición,
//! ajustes): la misma [`SOLO_SEED`] produce siempre el mismo mundo (testeado
//! aquí). La generación y el mallado paralelos (rayon) no alteran el
//! resultado: cada chunk es independiente de los demás.

use lcore::{NodeId, MAP_BLOCK_SIZE, V3F, V3S};
use lworldgen::{
    TerrainGenerator, WorldGenSettings, DEFAULT_SEA_LEVEL, TERRAIN_MAX_HEIGHT, TERRAIN_MIN_HEIGHT,
};
use rayon::prelude::*;

use crate::world::{ChunkUpdate, WorldState};

/// Semilla documentada del mundo local (v1 sin input de semilla: constante).
///
/// Mismo valor que el ejemplo de [`lworldgen`] (año 2026). Para cambiar el
/// mundo se cambia esta constante; el input de semilla (pantalla de
/// conexión) queda diferido.
pub const SOLO_SEED: u64 = 2026;

/// Radio horizontal del mundo local, en chunks: con [`SOLO_RADIUS`] = 2 se
/// generan 5×5 = 25 columnas de chunks. Cada columna cubre la altura común
/// del mundo (`0..=[` [`SOLO_MAX_CHUNK_Y`]`]): 100 chunks = 409 600 nodos
/// (~1.6 MB de bloques en crudo).
///
/// Decisión documentada: terreno de sobra para volar y cavar una sesión en
/// el teléfono sin disparar memoria ni GPU; el borde se ve cubierto por la
/// niebla de `lrender` (mismo criterio que el streaming de `lserver`).
pub const SOLO_RADIUS: i32 = 2;

/// Chunk Y más alto del mundo local. Derivado de
/// [`lworldgen::TERRAIN_MAX_HEIGHT`] (56) / [`MAP_BLOCK_SIZE`] (16) = 3: el
/// chunk 3 cubre wy 48..=63 (la altura máxima del terreno es 56) y el plano
/// de bedrock (wy ≤ 3) vive en el chunk 0. Un guard de compilación y un test
/// fijan la derivación.
pub const SOLO_MAX_CHUNK_Y: i32 = 3;

/// Segundos reales por día completo del ciclo día/noche local. El default de
/// Luanti es 20 min (1200 s). Con [`SOLO_START_TIME`] = 0.25 (madrugada),
/// el atardecer llega ~10 min después de abrir la app y la noche completa
/// ~11 min (la curva [`crate::sky::sun_ratio`] es la upstream).
pub const DAY_DURATION_SECS: f32 = 1200.0;

/// Hora del mundo normalizada al arrancar (`0.0` = medianoche, `0.5` =
/// mediodía): madrugada clara — sol al 93.75% ([`crate::sky::sun_ratio`]),
/// visiblemente de día pero ya en arco hacia el mediodía.
pub const SOLO_START_TIME: f32 = 0.25;

/// Contenido que se coloca con el gesto de dos dedos en modo local: piedra
/// (misma convención que [`crate::net::PLACE_CONTENT`], resuelta a su id de
/// [`lworldgen`] — el registro local es el de lworldgen).
pub const PLACE_CONTENT: NodeId = lworldgen::ID_STONE;

/// Contenido que queda al cavar con un tap en modo local: aire.
pub const DIG_CONTENT: NodeId = lworldgen::ID_AIR;

// Guard de compilación de la derivación de SOLO_MAX_CHUNK_Y (la división
// entera no es `const` —y `From` tampoco—, así que se fija con `as` el lado
// que importa: el wy más alto del chunk superior ((y+1)*16 - 1 = 63) debe
// cubrir la altura máxima del terreno (56)).
const _: () = assert!(
    (SOLO_MAX_CHUNK_Y + 1) * MAP_BLOCK_SIZE as i32 > TERRAIN_MAX_HEIGHT as i32,
    "SOLO_MAX_CHUNK_Y no cubre la altura máxima del terreno"
);

/// Ajustes de generación del mundo local: [`SOLO_SEED`] + nivel del mar por
/// defecto del modelo ([`DEFAULT_SEA_LEVEL`]).
#[must_use]
pub fn settings() -> WorldGenSettings {
    WorldGenSettings {
        seed: SOLO_SEED,
        sea_level: DEFAULT_SEA_LEVEL,
    }
}

/// Generador del mundo solo (misma semilla/ajustes que usa
/// [`generate_into`]). [`TerrainGenerator::new`] es determinista y barato
/// (tabla de permutación del ruido), así que instancias distintas dan el
/// mismo [`TerrainGenerator::surface_height`] — el spawn y el terreno
/// generado nunca se desincronizan.
#[must_use]
pub fn generator() -> TerrainGenerator {
    TerrainGenerator::new(&settings())
}

/// Columna (x, z) del spawn del mundo solo, en bloques: dentro del área
/// generada (radio [`SOLO_RADIUS`] chunks → bloques -32..=31).
pub const SPAWN_XZ: (i32, i32) = (8, 8);

/// Bloques por encima del nodo de superficie del spawn: la cámara queda
/// ~3 nodos sobre el suelo (el nodo de superficie ocupa `[h, h+1)`, así
/// que la cámara flota ~2.5 sobre su cara superior). Con el pitch de
/// arranque de la app (-20°) el raycast de tap ([`crate::ray::MAX_REACH`]
/// = 6) alcanza el suelo desde el spawn: el y fijo 48 viejo dejaba la
/// cámara ~10 sobre el terreno real (surface ≈ 38 con [`SOLO_SEED`]) y
/// todo tap caía en "no target within reach" (log del propietario,
/// 2026-12-18).
pub const SPAWN_ABOVE_SURFACE: i16 = 3;

/// y del spawn a partir de una altura de superficie: `surface +
/// [`SPAWN_ABOVE_SURFACE`], clamped al rango vertical del mundo generado
/// (los chunks `0..=` [`SOLO_MAX_CHUNK_Y`] cubren wy `0..=63`: la cámara
/// nunca sale de las columnas cargadas). Pura (testeable sin generador).
#[must_use]
pub fn spawn_y_from_surface(surface: i16) -> i16 {
    let y = i32::from(surface) + i32::from(SPAWN_ABOVE_SURFACE);
    let max_world_y = (SOLO_MAX_CHUNK_Y + 1) * MAP_BLOCK_SIZE as i32 - 1;
    y.clamp(TERRAIN_MIN_HEIGHT as i32, max_world_y) as i16
}

/// Posición de spawn de la cámara del mundo solo: sobre la superficie REAL
/// del terreno en [`SPAWN_XZ`] (`TerrainGenerator::surface_height` — el y
/// del nodo de superficie) + [`SPAWN_ABOVE_SURFACE`], clamped al mundo
/// generado ([`spawn_y_from_surface`]).
///
/// Bug que arregla (log del propietario, 2026-12-18): el spawn fijo
/// `y = 48` quedaba ~10 bloques sobre el terreno (surface ≈ 38) y el
/// alcance del raycast es [`crate::ray::MAX_REACH`] = 6 → el tap nunca
/// llegaba al suelo ("no target within reach") y el propietario no podía
/// cavar desde el arranque.
#[must_use]
pub fn spawn_position(gen: &TerrainGenerator) -> V3F {
    let (x, z) = SPAWN_XZ;
    let y = spawn_y_from_surface(gen.surface_height(x, z));
    V3F::new(x as f32, f32::from(y), z as f32)
}

/// Posiciones de chunk del mundo local de radio `radius` (chunks), en orden
/// determinista: X externo, Z medio, Y interno (`0..=[` [`SOLO_MAX_CHUNK_Y`]
/// `]`). Incluye el chunk del origen.
///
/// `radius` negativo produce un `Vec` vacío (el rango `-radius..=radius` se
/// invierte); el llamador de verdad usa [`SOLO_RADIUS`] (pequeño: cada chunk
/// son 16 KiB de bloque + su malla).
#[must_use]
pub fn chunk_positions(radius: i32) -> Vec<V3S> {
    let mut positions = Vec::new();
    for bx in -radius..=radius {
        for bz in -radius..=radius {
            for by in 0..=SOLO_MAX_CHUNK_Y {
                positions.push(V3S::new(bx as i16, by as i16, bz as i16));
            }
        }
    }
    positions
}

/// Genera los chunks de `positions` con `gen` (paralelo, rayon — mismo
/// pool/determinismo que [`TerrainGenerator::generate_blocks_parallel`]) y
/// los empareja en [`ChunkUpdate`]s (posición + bloque) listos para
/// [`WorldState::apply_chunk`]. El orden de salida sigue el de entrada.
#[must_use]
pub fn generate_updates(gen: &TerrainGenerator, positions: &[V3S]) -> Vec<ChunkUpdate> {
    gen.generate_blocks_parallel(positions)
        .into_iter()
        .zip(positions.iter().copied())
        .map(|(block, pos)| (pos, block))
        .collect()
}

/// Fase 1 (ola A2c): genera los chunks de `positions` con el generador del
/// modo solo y los aplica al mundo (idempotente: [`WorldState::apply_chunk`]
/// salta los idénticos).
///
/// Se separa de [`light_and_mesh`] para intercalar los hooks `on_generate`
/// de los mods (ola A2c): las decoraciones que encolen sus scripts quedan
/// DENTRO de los bloques antes de iluminar y mallar (mismo orden que el
/// streaming de `lserver`, que espera el ack de los hooks antes de enviar
/// bloques).
pub fn apply_chunks(world: &mut WorldState, positions: &[V3S]) {
    let gen = generator();
    for update in &generate_updates(&gen, positions) {
        world.apply_chunk(update);
    }
}

/// Fases 2+3 (ola A2c): iluminación solar ([`light_all`]) + mallado inicial
/// completo en el registro CPU (las re-subidas GPU las hace [`crate::app`]
/// en `Resumed`). Ver [`apply_chunks`] para el porqué de la separación.
pub fn light_and_mesh(world: &mut WorldState) {
    light_all(world);
    mesh_all(world);
}

/// Genera el mundo solo dentro de `world` (que debe estar vacío o tener
/// chunks idénticos: [`WorldState::apply_chunk`] salta los idénticos):
/// terreno [`lworldgen`] alrededor del spawn + iluminación solar
/// ([`light_all`]) + mallado inicial completo en el registro CPU.
///
/// Bloquea hasta terminar (en el primer `Resumed`, antes del primer render:
/// es el costo de "mundo instantáneo" del arranque; se loguea con su
/// duración). Equivale a [`apply_chunks`] + [`light_and_mesh`] sin hooks de
/// mods; [`crate::app`] usa las fases por separado para despachar
/// `on_generate` entre ambas.
pub fn generate_into(world: &mut WorldState) {
    let positions = chunk_positions(SOLO_RADIUS);
    apply_chunks(world, &positions);
    light_and_mesh(world);
}

/// Escribe la luz diurna (`param1`, nibble bajo) de cada bloque generado con
/// [`llight::propagate_light`] — el mismo paso que `lserver` aplica a sus
/// bloques de spawn (gate `lighting.enabled`).
///
/// Por qué existe (bug del terreno negro, smoke del emulador 2026-12-19): en
/// el modelo de luz de Luanti/`llight` los nodos opacos NUNCA llevan luz
/// (`propagate_light` los deja en `param1 = 0`; la luz solar vive en el
/// aire/agua) y [`lmesh`] ilumina cada cara con el nodo al que la cara mira
/// (el vecino). Sin este paso, todo `param1` queda a 0 → luz de vértice 0 →
/// el shader (`shaded = max(sun, AMBIENT) * ao * light`) pinta el terreno
/// NEGRO aun con el sol a tope.
///
/// Subset documentado (idéntico al de `lserver` con `lighting.enabled`): la
/// propagación NO cruza bloques (los bordes se oscurecen; entre bloques =
/// fase 6). Determinista (mismo pool de rayon que el mallado).
fn light_all(world: &mut WorldState) {
    let positions = world.map().sorted_positions();
    for pos in positions {
        let Ok(block) = world.map().get_block(pos) else {
            continue;
        };
        let Ok(mut guard) = block.write() else {
            continue;
        };
        llight::propagate_light(&mut guard, world.contents());
    }
}

/// Mundo solo nuevo y generado (atajo de conveniencia: [`WorldState::new`] +
/// [`generate_into`]). Útil en tests y diagnósticos en host.
#[must_use]
pub fn generate_solo_world() -> WorldState {
    let mut world = WorldState::new();
    generate_into(&mut world);
    world
}

/// Mallado inicial: drena los chunks sucios (todos los generados, con sus
/// vecinos ya cargados) y malla cada uno en paralelo con rayon.
///
/// [`WorldState::mesh_chunk`] resuelve la adyacencia (incluso cruzada entre
/// chunks) contra la réplica, así que el mallado paralelo es correcto: cada
/// chunk solo LEE el mapa. Los resultados van al registro CPU
/// ([`WorldState::set_mesh`]); la subida GPU la hace el frontend.
///
/// Requiere [`WorldState`]: `Send + Sync` (aseverado en los tests del
/// módulo): el closure comparte `&WorldState` entre los hilos de rayon y
/// [`WorldState::mesh_chunk`] toma `&self`.
fn mesh_all(world: &mut WorldState) {
    let dirty = world.drain_dirty();
    let meshes: Vec<(V3S, lmesh::BlockMesh)> = dirty
        .par_iter()
        .filter_map(|&pos| world.mesh_chunk(pos).map(|mesh| (pos, mesh)))
        .collect();
    for (pos, mesh) in meshes {
        world.set_mesh(pos, mesh);
    }
}

/// Reloj del día/noche local: hora del mundo normalizada (`0.0` medianoche,
/// `0.5` mediodía) que avanza con el tiempo real transcurrido.
///
/// El tiempo lo aporta el llamador (`now_ms` monotónico, como en
/// [`crate::controls`]): el reloj es puro y testeable. Decisión documentada:
/// el reloj NO se pausa al suspender la app (el mundo "sigue el tiempo"
/// mientras la app está en segundo plano; al reanudar, el sol refleja el
/// tiempo real transcurrido).
#[derive(Clone, Copy, Debug)]
pub struct LocalClock {
    /// Reloj de pared (ms, monotónico) en la construcción.
    started_ms: u128,
    /// Hora del mundo normalizada en la construcción (sanitizada a `[0, 1)`).
    start_time: f32,
    /// Segundos reales por día completo (sanitizado: finito y > 0).
    day_duration_secs: f32,
}

impl LocalClock {
    /// Reloj con los parámetros del modo solo: arranca en [`SOLO_START_TIME`]
    /// y un día completo dura [`DAY_DURATION_SECS`].
    #[must_use]
    pub fn new(now_ms: u128) -> Self {
        Self::with_params(now_ms, SOLO_START_TIME, DAY_DURATION_SECS)
    }

    /// Reloj con parámetros explícitos (tests y ajuste futuro del ciclo).
    /// Sanitización total: `start_time` no finito → [`SOLO_START_TIME`];
    /// `day_duration_secs` no finito o ≤ 0 → [`DAY_DURATION_SECS`] (nunca
    /// hay NaN ni división por cero en [`LocalClock::time_at`]).
    #[must_use]
    pub fn with_params(now_ms: u128, start_time: f32, day_duration_secs: f32) -> Self {
        Self {
            started_ms: now_ms,
            start_time: if start_time.is_finite() {
                start_time.rem_euclid(1.0)
            } else {
                SOLO_START_TIME
            },
            day_duration_secs: if day_duration_secs.is_finite() && day_duration_secs > 0.0 {
                day_duration_secs
            } else {
                DAY_DURATION_SECS
            },
        }
    }

    /// Hora del mundo normalizada (`0.0..=1.0`, con wrap) en el instante
    /// `now_ms`. Un `now_ms` anterior al de construcción satura (devuelve la
    /// hora de arranque).
    #[must_use]
    pub fn time_at(&self, now_ms: u128) -> f32 {
        let elapsed_ms = now_ms.saturating_sub(self.started_ms);
        let elapsed_secs = elapsed_ms as f32 / 1000.0;
        (self.start_time + elapsed_secs / self.day_duration_secs).rem_euclid(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sky;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    /// Aserción estática: `T` debe ser `Send + Sync` (`mesh_all` comparte
    /// `&WorldState` entre los hilos de rayon). Solo se comprueba al compilar.
    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn world_state_is_send_sync() {
        assert_send_sync::<WorldState>();
    }

    #[test]
    fn settings_use_the_documented_seed() {
        let s = settings();
        assert_eq!(s.seed, SOLO_SEED);
        assert_eq!(s.sea_level, DEFAULT_SEA_LEVEL);
    }

    #[test]
    fn max_chunk_y_covers_the_terrain() {
        // La derivación documentada: 56 / 16 = 3.
        assert_eq!(
            SOLO_MAX_CHUNK_Y,
            i32::from(TERRAIN_MAX_HEIGHT) / i32::from(MAP_BLOCK_SIZE)
        );
    }

    #[test]
    fn chunk_positions_shape_and_bounds() {
        let positions = chunk_positions(SOLO_RADIUS);
        let columns = (2 * SOLO_RADIUS + 1) * (2 * SOLO_RADIUS + 1);
        let expected =
            usize::try_from(columns * (SOLO_MAX_CHUNK_Y + 1)).expect("radio de demo cabe");
        assert_eq!(positions.len(), expected, "5×5 columnas × 4 niveles Y");
        // Incluye el chunk del origen y respeta el radio.
        assert!(positions.contains(&V3S::ZERO));
        for pos in &positions {
            assert!(
                i32::from(pos.x).unsigned_abs() <= SOLO_RADIUS.unsigned_abs()
                    && i32::from(pos.z).unsigned_abs() <= SOLO_RADIUS.unsigned_abs()
            );
            assert!((0..=SOLO_MAX_CHUNK_Y).contains(&i32::from(pos.y)));
        }
        // Determinismo: la misma llamada produce el mismo orden.
        assert_eq!(positions, chunk_positions(SOLO_RADIUS));
    }

    #[test]
    fn chunk_positions_edge_radii() {
        // Radio 0: solo la columna Y del origen.
        let zero = chunk_positions(0);
        assert_eq!(zero.len(), usize::try_from(SOLO_MAX_CHUNK_Y + 1).unwrap());
        assert!(zero.iter().all(|p| *p == V3S::new(0, p.y, 0)));
        // Radio negativo: vacío (el rango se invierte).
        assert!(chunk_positions(-1).is_empty());
    }

    #[test]
    fn generation_is_deterministic() {
        // Misma semilla → mismos bloques (el contrato de lworldgen, aquí
        // a través de TODO el pipeline de modo solo).
        let a = generate_solo_world();
        let b = generate_solo_world();
        assert_eq!(a.chunk_count(), b.chunk_count());
        for chunk in [
            V3S::ZERO,
            V3S::new(1, 2, -1),
            V3S::new(-SOLO_RADIUS as i16, 0, SOLO_RADIUS as i16),
        ] {
            let ba = a.map().get_block(chunk).expect("chunk generado");
            let bb = b.map().get_block(chunk).expect("chunk generado");
            assert_eq!(
                ba.read().expect("lock").nodes(),
                bb.read().expect("lock").nodes(),
                "bloques difirieron en {chunk:?} con la misma semilla"
            );
        }
    }

    #[test]
    fn generate_into_populates_meshes_and_clears_dirty() {
        let mut world = WorldState::new();
        generate_into(&mut world);
        let columns = (2 * SOLO_RADIUS + 1) * (2 * SOLO_RADIUS + 1);
        let expected =
            usize::try_from(columns * (SOLO_MAX_CHUNK_Y + 1)).expect("radio de demo cabe");
        assert_eq!(world.chunk_count(), expected);
        // Mallado inicial completo: una malla CPU por chunk, sin sucios.
        assert_eq!(world.mesh_count(), expected);
        assert!(!world.has_dirty());
        assert_eq!(world.drain_dirty(), Vec::new());
    }

    #[test]
    fn generate_into_is_idempotent_on_an_identical_world() {
        // apply_chunk salta los chunks idénticos: regenerar sobre un mundo
        // igual no ensucia nada (no hay re-mallado fantasma).
        let mut world = generate_solo_world();
        generate_into(&mut world);
        assert!(!world.has_dirty());
        assert_eq!(world.chunk_count(), world.mesh_count());
    }

    #[test]
    fn clock_starts_at_the_documented_time() {
        let clock = LocalClock::new(5_000);
        assert!(approx(clock.time_at(5_000), SOLO_START_TIME));
    }

    #[test]
    fn clock_advances_and_wraps() {
        let clock = LocalClock::with_params(0, 0.9, 1200.0);
        // +300 s = +0.25 días → 0.9 + 0.25 = 1.15 → wrap a 0.15.
        assert!(approx(clock.time_at(300_000), 0.15));
        // +1200 s = un día completo → de vuelta al arranque.
        assert!(approx(clock.time_at(1_200_000), 0.9));
    }

    #[test]
    fn clock_before_start_is_saturating() {
        let clock = LocalClock::with_params(1_000, 0.25, 1200.0);
        // Un now_ms anterior satura: devuelve la hora de arranque.
        assert!(approx(clock.time_at(0), 0.25));
    }

    #[test]
    fn clock_sanitizes_bad_params() {
        let clock = LocalClock::with_params(0, f32::NAN, 0.0);
        // Parámetros inválidos → defaults documentados (sin NaN ni división
        // por cero): arranca en SOLO_START_TIME y un día = DAY_DURATION_SECS.
        assert!(approx(clock.time_at(0), SOLO_START_TIME));
        let full_day = (DAY_DURATION_SECS * 1000.0) as u128;
        assert!(approx(clock.time_at(full_day), SOLO_START_TIME));
        // start_time infinito también cae al default.
        let clock2 = LocalClock::with_params(0, f32::INFINITY, 600.0);
        assert!(approx(clock2.time_at(0), SOLO_START_TIME));
    }

    #[test]
    fn sun_extremes_follow_the_clock() {
        // Arranque a medianoche → medio día después es mediodía (sol máximo).
        let clock = LocalClock::with_params(0, 0.0, DAY_DURATION_SECS);
        assert!(approx(sky::sun_ratio(clock.time_at(0)), sky::MIN_SUN_RATIO));
        let half_day_ms = (DAY_DURATION_SECS * 0.5 * 1000.0) as u128;
        assert!(approx(sky::sun_ratio(clock.time_at(half_day_ms)), 1.0));
    }

    #[test]
    fn sun_is_monotone_during_the_morning_segment() {
        // De medianoche (0.0) a mediodía (0.5) la razón solar nunca decrece
        // (curva suave upstream; el ciclo local solo avance el tiempo).
        let clock = LocalClock::with_params(0, 0.0, DAY_DURATION_SECS);
        let half_day_ms = (DAY_DURATION_SECS * 0.5 * 1000.0) as u128;
        let step_ms = (DAY_DURATION_SECS * 1000.0 / 240.0) as u128;
        let mut prev = sky::sun_ratio(clock.time_at(0));
        let mut now = 0u128;
        while now <= half_day_ms {
            let cur = sky::sun_ratio(clock.time_at(now));
            assert!(cur >= prev - 1e-6, "now={now}: {cur} < {prev}");
            prev = cur;
            now += step_ms;
        }
        assert!(approx(prev, 1.0));
    }

    #[test]
    fn dig_and_place_ids_are_registered_worldgen_contents() {
        // La convención local (cavar = aire, colocar = piedra) debe resolver
        // en el registro de contenidos de lworldgen (el de WorldState).
        let mut defs = lmap::ContentDefinitions::new();
        lworldgen::register_contents(&mut defs).unwrap();
        assert!(!defs.get(DIG_CONTENT).unwrap().solid);
        assert!(defs.get(PLACE_CONTENT).unwrap().solid);
        assert!(defs.get(PLACE_CONTENT).unwrap().diggable);
    }

    // --- Spawn sobre la superficie real (fix del "no target within
    // --- reach" del propietario, 2026-12-18) ---

    #[test]
    fn spawn_y_is_surface_plus_offset_and_clamped_to_the_world() {
        // Caso real del log del propietario: surface 38 → spawn 41.
        assert_eq!(spawn_y_from_surface(38), 41);
        // Terreno máximo (56): 59 sigue dentro del mundo generado (wy ≤ 63).
        assert_eq!(spawn_y_from_surface(TERRAIN_MAX_HEIGHT), 59);
        // Terreno mínimo (24): 27.
        assert_eq!(spawn_y_from_surface(TERRAIN_MIN_HEIGHT), 27);
        // Clamp superior: una altura absurda satura al techo del mundo.
        assert_eq!(spawn_y_from_surface(i16::MAX), 63);
        // Clamp inferior: una altura absurda satura al piso del modelo.
        assert_eq!(spawn_y_from_surface(i16::MIN), TERRAIN_MIN_HEIGHT);
    }

    #[test]
    fn spawn_position_sits_above_the_real_surface() {
        let gen = generator();
        let spawn = spawn_position(&gen);
        let surface = i32::from(gen.surface_height(SPAWN_XZ.0, SPAWN_XZ.1));
        // y = surface + offset (el generador real devuelve alturas en
        // [24, 56], así que el clamp no interviene aquí). La comparación
        // es como i32: `f32: From<i32>` no existe (solo enteros ≤ i16), y
        // el spawn ya está clampado a un rango que cabe exacto en f32.
        assert_eq!(spawn.y as i32, surface + i32::from(SPAWN_ABOVE_SURFACE));
        // x/z son los de la columna documentada.
        assert_eq!(spawn.x, SPAWN_XZ.0 as f32);
        assert_eq!(spawn.z, SPAWN_XZ.1 as f32);
        // Rango realista del modelo (ni el piso ni el techo del mundo).
        assert!((27.0..=59.0).contains(&spawn.y), "spawn={spawn:?}");
        // Determinismo: el spawn es función pura de la semilla documentada.
        assert_eq!(spawn_position(&generator()), spawn_position(&generator()));
    }

    #[test]
    fn tap_from_the_spawn_reaches_the_ground() {
        // El bug del propietario: "tap: no target within reach" — el spawn
        // viejo (y = 48 fijo) quedaba ~10 sobre el terreno (surface ≈ 38)
        // y el alcance es 6. Con el spawn nuevo (surface+3) y la mirada de
        // arranque de la app (yaw 0, pitch -20°), el raycast DEBE alcanzar
        // el suelo dentro de MAX_REACH.
        //
        // Dirección = `lrender::Camera::forward` con yaw 0 / pitch -20°
        // (lrender/src/camera.rs:259-265:
        // [-sin(yaw)cos(pitch), sin(pitch), -cos(yaw)cos(pitch)]).
        // `lrender` es dep solo-android de landroid, así que la fórmula se
        // reproduce aquí (misma convención que usa la app en runtime).
        let pitch = (-20.0f32).to_radians();
        let dir = [0.0, pitch.sin(), -pitch.cos()];
        let world = generate_solo_world();
        let spawn = spawn_position(&generator());
        let hit = world.raycast(spawn, dir, crate::ray::MAX_REACH);
        assert!(
            hit.is_some(),
            "el tap desde el spawn {spawn:?} debe alcanzar el suelo (reach {})",
            crate::ray::MAX_REACH
        );
    }

    #[test]
    fn solo_world_is_lit_before_meshing() {
        // Fix del terreno negro (smoke del emulador, 2026-12-19): tras
        // generate_solo_world, (1) el aire sobre la superficie del spawn
        // lleva luz diurna en param1 y (2) alguna malla hornea vértices con
        // luz > 0 (sin esto el shader pinta el terreno negro aun con sol).
        let world = generate_solo_world();
        let gen = generator();
        let (x, z) = SPAWN_XZ;
        let surface = i32::from(gen.surface_height(x, z));

        // (1) El nodo de aire SOBRE la superficie de la columna (x, z).
        let above = surface + 1;
        let chunk = V3S::new(
            x.div_euclid(i32::from(MAP_BLOCK_SIZE)) as i16,
            above.div_euclid(i32::from(MAP_BLOCK_SIZE)) as i16,
            z.div_euclid(i32::from(MAP_BLOCK_SIZE)) as i16,
        );
        let block = world.map().get_block(chunk).expect("columna generada");
        let guard = block.read().expect("lock de lectura");
        let node = guard
            .get_node(V3S::new(
                x.rem_euclid(i32::from(MAP_BLOCK_SIZE)) as i16,
                above.rem_euclid(i32::from(MAP_BLOCK_SIZE)) as i16,
                z.rem_euclid(i32::from(MAP_BLOCK_SIZE)) as i16,
            ))
            .expect("coordenada local válida");
        assert_ne!(
            node.param1 & 0x0f,
            0,
            "el aire sobre la superficie debe llevar luz diurna (h={surface})"
        );
        drop(guard);

        // (2) Algún vértice del registro CPU tiene luz > 0.
        assert!(
            world
                .meshes()
                .any(|(_, mesh)| mesh.vertices.iter().any(|vertex| vertex.light > 0)),
            "ninguna malla tiene vértices con luz (bug del terreno negro)"
        );
    }
}
