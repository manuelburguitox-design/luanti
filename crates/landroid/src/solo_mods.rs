//! Mods en el modo solo de Android (ola A2c de la directiva del propietario
//! 2026-12-19): `lmods` corriendo DENTRO de `landroid`, con el mundo solo
//! como autoridad local.
//!
//! # Modelo de ejecución
//!
//! A diferencia de `lserver` (hilo dedicado "lserver-mods" que posee el
//! [`ModRegistry`]), el modo solo ejecuta los mods en el **hilo del event
//! loop** ([`crate::app`]): [`SoloMods`] vive dentro de `App` y se le llama
//! desde `resume` (generación), `update` (tick por frame) y
//! `handle_tap_actions` (ediciones del jugador). Consecuencias documentadas:
//!
//! - Un script con presupuesto agotado (`Error::BudgetExhausted`, 10M de
//!   instrucciones por llamada) o un bucle dentro del presupuesto RETRASA el
//!   frame en curso (no lo tumbe: el error se loguea y el mod sigue vivo).
//!   El aislamiento completo (hilo propio + eventos) llega con el juego por
//!   defecto si hiciera falta.
//! - [`ModInstance`] no es `Send`: no hace falta (un solo hilo).
//!
//! # Flujo de eventos
//!
//! - **Arranque** ([`SoloMods::new`]): carga los mods del directorio (un
//!   directorio ausente/roto se loguea y el mundo sigue SIN mods — la misma
//!   política de `lserver`), registra el contenido declarado por los mods en
//!   el [`WorldState`] (ANTES del init: los handlers pueden colocar su
//!   propio contenido), despacha [`ModEvent::Init`] y drena.
//! - **Generación** ([`SoloMods::on_blocks_generated`]): `on_generate(x, y,
//!   z)` por bloque generado (posición de BLOQUE) + un drenaje al final del
//!   lote. Se llama ANTES de iluminar/mallar ([`crate::solo::apply_chunks`]
//!   → hooks → [`crate::solo::light_and_mesh`]), igual que el streaming de
//!   `lserver` espera el ack de los hooks antes de enviar bloques: las
//!   decoraciones quedan DENTRO de los datos del bloque.
//! - **Edición del jugador** ([`SoloMods::on_node_changed`]):
//!   `on_node_change(x, y, z, old, new, player)` tras un `apply_local_edit`
//!   exitoso + drenaje (los mods reaccionan: drops, trampas, marcadores).
//! - **Tick** ([`SoloMods::tick`]): avanza el reloj de [`NodeTimers`],
//!   despacha `on_timer` por los expirados + drenaje, y procesa el hot
//!   reload reportado por el watcher (best effort: inotify puede no disparar
//!   en `/sdcard` — FUSE; el polling es el fallback).
//!
//! # Comandos y subset documentado (A2c)
//!
//! El drenaje aplica los comandos contra el [`WorldState`] local con una
//! **segunda barrera de capacidades** (espejo de `lserver`: el VM ya filtró
//! al encolar; aquí se revalida contra el manifiesto del mod):
//!
//! - `SetNode`: resuelve el contenido por NOMBRE contra el registro del
//!   mundo y pasa por [`WorldState::apply_local_edit`] (mismas reglas que un
//!   tap del jugador: sin bloques flotantes, cavar solo `diggable`).
//! - `Log` / `Chat`: al logger de diagnóstico (`/sdcard/Download/luanti-log.txt`
//!   en el dispositivo; el chat tampoco tiene canal de HUD aún — subset v1).
//! - `ScheduleTimer`: [`NodeTimers`] del mundo solo.
//! - `InventoryAdd` / `InventoryRemove` / `Craft`: NO disponibles (el puente
//!   de gameplay vive en `lserver`, `pub(crate)`); se loguean y se ignoran.
//! - `host.query` (consultas síncronas dentro del VM): subset A2c —
//!   [`ModQuery::GetTime`] responde el reloj de timers del mundo; el resto
//!   (`GetNode`, `GetInventory`) devuelve `NotFound` + warning (el host no
//!   tiene acceso al `WorldState`, que vive en el event loop). Llega con la
//!   reestructuración del mundo compartido.
//!
//! # Directorio de mods
//!
//! [`MODS_DIR`] (`/sdcard/Download/luanti-mods` en el dispositivo): el
//! propietario copia mods ahí (legible desde Termux con el mismo permiso
//! `MANAGE_EXTERNAL_STORAGE` que ya usa el logger). Un `controls.toml`
//! opcional en ese directorio ajusta los controles
//! ([`crate::controls::ControlsConfig`]).
//!
//! # Persistencia
//!
//! El modo solo es efímero (sin guardado; `lpersist` es de `lserver`): las
//! ediciones de mods/jugador se pierden al cerrar la app. Subset documentado.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use lcore::{NodeId, V3F, V3S};
// Fase 17: cables de runtime (fluidos, partículas vinculadas, worldgen por
// mods y engine hooks profundos). Todos son lógica pura.
use lengine_hooks::{EngineHookDef, EngineHookSystem, HookType};
use lfluids::{FluidDef, FluidState, FluidSystem, FluidType};
use lmap::timers::NodeTimers;
use lmods::api::{
    EmitterId, FormDef, FormId, ModCommand, ModEvent, ModQuery, ModQueryResult, UiElementId,
};
use lmods::luau::LuauRuntime;
use lmods::manifest::ModManifest;
use lmods::registry::ModRegistry;
use lmods::runtime::ModHostAccess;
use lmods::visual::{CameraView, LiveParticle, VisualState};
use lmods::watcher::{ModWatcher, DEFAULT_POLL_INTERVAL};
use lparticles_linked::{ParticleDef, ParticleSystem, ParticleType};
use lphys::{Body, MoveInput, PhysicsConfig, SolidProvider};
use lworldgen_mods::{DecorationDef, TreeDef, WorldGenSystem};

use crate::world::WorldState;

/// Directorio de mods del modo solo (ola A2c): `/sdcard/Download/luanti-mods`
/// en el dispositivo (mismo permiso que el logger; legible desde Termux).
/// Un directorio ausente significa "sin mods" (nunca falla el arranque).
pub const MODS_DIR: &str = "/sdcard/Download/luanti-mods";

/// Nombre del jugador local para [`ModEvent::NodeChange`] en modo solo (no
/// hay identidades autenticadas: el jugador ES la app).
pub const LOCAL_PLAYER: &str = "local";

/// Adaptador de [`SolidProvider`] sobre el [`WorldState`] del modo solo:
/// un vóxel es sólido si su bloque existe, su contenido está registrado y su
/// definición es `solid` ([`WorldState::solid_at`]).
pub(crate) struct WorldSolid<'a> {
    pub(crate) world: &'a WorldState,
}

impl SolidProvider for WorldSolid<'_> {
    fn is_solid(&self, pos: V3S) -> bool {
        WorldState::solid_at(self.world.map(), self.world.contents(), pos)
    }
}

/// Override de física por entidad del modo solo (ola A3): los valores son el
/// estado completo del override (gravedad, salto, velocidad, vuelo).
#[derive(Clone, Debug, PartialEq)]
pub struct PhysicsOverride {
    /// Gravedad (bloques/seg², + hacia abajo; 0 = flotante).
    pub gravity: f32,
    /// Velocidad de salto (bloques/segundo).
    pub jump: f32,
    /// Velocidad de movimiento (bloques/segundo).
    pub speed: f32,
    /// ¿Vuelo (sin gravedad, 3D directo)?
    pub flying: bool,
}

impl Default for PhysicsOverride {
    fn default() -> Self {
        let cfg = PhysicsConfig::default();
        Self {
            gravity: cfg.gravity,
            jump: cfg.jump_velocity,
            speed: cfg.walk_speed,
            flying: false,
        }
    }
}

impl PhysicsOverride {
    /// Proyecta el override sobre un [`PhysicsConfig`] base.
    #[must_use]
    pub fn apply_to(&self, base: PhysicsConfig) -> PhysicsConfig {
        PhysicsConfig {
            gravity: self.gravity,
            jump_velocity: self.jump,
            walk_speed: self.speed,
            ..base
        }
        .sanitized()
    }
}

/// Cuerpo físico de una entidad del modo solo (ola A3): wrapea [`Body`] de
/// `lphys` con tipo y override de física.
struct SoloEntity {
    /// Etiqueta de tipo (p. ej. `"mobs:stone_golem"`).
    #[allow(dead_code)]
    kind: String,
    /// Cuerpo físico (posición, velocidad, vida, vuelo).
    body: Body,
    /// Override de física efectivo.
    physics: PhysicsOverride,
}

/// Host de mods del modo solo (ver la cabecera del módulo para el subset).
///
/// No tiene acceso al [`WorldState`] (lo posee el event loop): los comandos
/// los drena [`SoloMods`] y las consultas responden solo lo que no necesita
/// el mundo (`GetTime`, desde el reloj compartido atómicamente).
#[derive(Clone)]
pub struct SoloModHost {
    /// Reloj de mundo en segundos (bits de `f32`), escrito por
    /// [`SoloMods::tick`] y leído por [`ModQuery::GetTime`].
    time_bits: Arc<AtomicU32>,
}

impl SoloModHost {
    /// Host nuevo con el reloj a `0.0` segundos.
    #[must_use]
    pub fn new() -> Self {
        Self {
            time_bits: Arc::new(AtomicU32::new(0.0f32.to_bits())),
        }
    }

    /// Clon del canal del reloj de mundo (lo comparte [`SoloMods`]).
    #[must_use]
    pub fn time_bits(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.time_bits)
    }
}

impl Default for SoloModHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ModHostAccess for SoloModHost {
    fn execute_command(&self, _mod_name: &str, _cmd: ModCommand) -> lmods::Result<()> {
        // En el modo solo los comandos NO los ejecuta el host: los drena
        // `SoloMods::drain` contra el `WorldState` (con la segunda barrera de
        // capacidades). Este método existe por completitud del contrato y es
        // un no-op documentado.
        Ok(())
    }

    fn query(&self, mod_name: &str, query: &ModQuery) -> ModQueryResult {
        match query {
            // El reloj de timers del mundo (segundos desde el arranque de
            // los mods): lo sincroniza `SoloMods::tick`.
            ModQuery::GetTime => {
                ModQueryResult::Time(f32::from_bits(self.time_bits.load(Ordering::Relaxed)))
            }
            // Ola A3: snapshot de una entidad del modo solo.
            ModQuery::GetEntity { name } => {
                // `SoloModHost` no tiene acceso a `self.entities` (es un
                // valor compartido sin el registro): devuelve NotFound; el
                // registro de entidades vive en `SoloMods` y las consultas
                // de entidad se resuelven contra él en una versión posterior.
                // Por ahora, `GetEntity` en modo solo responde NotFound.
                tracing::warn!(
                    mod = mod_name,
                    %name,
                    "landroid: host.query(GetEntity) no disponible en el modo solo (subset A3)"
                );
                ModQueryResult::NotFound
            }
            // Subset A2c (ver la cabecera): el host no ve el `WorldState`.
            other => {
                tracing::warn!(
                    mod = mod_name,
                    query = ?other,
                    "landroid: host.query no disponible en el modo solo (subset A2c)"
                );
                ModQueryResult::NotFound
            }
        }
    }
}

/// Orquestador de mods del modo solo (puro y testeable en host): registro +
/// timers + watcher + drenaje contra el [`WorldState`]. Ver la cabecera del
/// módulo para el modelo completo.
pub struct SoloMods {
    registry: ModRegistry,
    timers: NodeTimers,
    /// Canal del reloj compartido con el host (consultas `GetTime`).
    time_bits: Arc<AtomicU32>,
    /// Hot reload best effort (`None` sin watcher: directorio ausente).
    watcher: Option<ModWatcher>,
    /// Registro de entidades del modo solo (ola A3): el tick de mundo las
    /// simula con `lphys` y los mods las controlan por comandos validados.
    entities: BTreeMap<String, SoloEntity>,
    /// Sistema de fluidos (Fase 17, `lfluids`): agua/lava/magma con flujo
    /// real sincronizado con las ediciones del mundo (`fluids_sync_node`);
    /// el tick a ritmo fijo escribe los updates en el [`WorldState`].
    fluids: FluidSystem,
    /// Acumulador (segundos) del tick de fluidos: avanza con el `dtime` del
    /// frame y dispara [`FLUID_TICK_INTERVAL`] al cumplirse.
    fluid_timer: f32,
    /// Daño de fluido del último tick de fluidos (fluido dañino en la
    /// posición de los pies del jugador local); lo consume
    /// [`SoloMods::take_fluid_damage`] para herir al jugador en `App`.
    fluid_damage: u16,
    /// Partículas vinculadas (Fase 17, `lparticles_linked`): humo/fuego/
    /// burbujas/chispas/polvo/magia ancladas a nodos o entidades; se
    /// simulan por frame y se exponen al HUD con
    /// [`SoloMods::linked_particles_view`].
    linked_particles: ParticleSystem,
    /// Worldgen por mods (Fase 17, `lworldgen_mods`): decoraciones/árboles
    /// registrados desde los manifiestos; se aplican por chunk en
    /// [`SoloMods::on_blocks_generated`] antes de iluminar/mallar.
    worldgen: WorldGenSystem,
    /// Engine hooks profundos (Fase 17, `lengine_hooks`): sustituyen al mapa
    /// plano de hooks por [`EngineHookSystem`] con [`HookType`] tipados; el
    /// host los despacha en puntos reales del runtime
    /// ([`SoloMods::dispatch_engine_hook`]).
    hooks: EngineHookSystem,
    /// Override de física del jugador local (`LOCAL_PLAYER`) solicitado por
    /// un mod vía `SetPhysics`; lo aplica [`crate::app::App`] antes de
    /// simular al jugador cada frame.
    player_physics_override: Option<PhysicsOverride>,
    /// Estado visual de los mods (ola A4, capa visual 2): los cinco registros
    /// (texturas, modelos, partículas, UI y cámaras) + simulación. Lo avanza
    /// [`SoloMods::tick`] y lo leen `App` (cámara activa, partículas,
    /// formularios) y los handlers Luau (eventos visuales).
    visual: VisualState,
    /// Posición de los pies del jugador local en el mundo (la actualiza
    /// [`crate::app::App`] antes del tick) para que las cámaras vinculadas y
    /// los emisores anclados a `LOCAL_PLAYER` lo sigan.
    local_player_feet: [f32; 3],
}

/// Tope de rondas de drenaje por evento (los comandos visuales generan
/// eventos cuyos handlers pueden encolar más comandos; mismo tope que
/// `lserver`).
const MAX_DRAIN_ROUNDS: usize = 8;

/// Intervalo del tick de fluidos (segundos): el mundo solo simula agua/lava/
/// magma a ritmo fijo (4 Hz) para no depender del fps del render.
pub const FLUID_TICK_INTERVAL: f32 = 0.25;

/// Tope de updates de fluido aplicados al mundo por tick (defensa contra
/// inundaciones: el resto se aplica en el tick siguiente).
const MAX_FLUID_UPDATES_PER_TICK: usize = 512;

/// Tope de partículas vinculadas vivas (defensa contra emisión abusiva de
/// mods/eventos; por encima no se emiten nuevas hasta que mueran).
pub const MAX_LINKED_PARTICLES: usize = 512;

/// Tope de partículas vinculadas nuevas por un solo evento (evita inundar
/// la simulación desde un único `on_node_change`/daño).
const MAX_LINKED_SPAWNS_PER_EVENT: usize = 4;

/// Altura máxima de escaneo de superficie para el worldgen de mods (Fase
/// 17): el terreno del mundo solo vive por debajo (alturas 24..=56); 64 da
/// margen sin escaneo caro.
const WORLDGEN_SCAN_TOP: i16 = 64;

impl SoloMods {
    /// Carga los mods de `mods_dir` sobre `world` (ver la cabecera: carga →
    /// contenido de mods → `Init` → drenaje). Un directorio ausente/ilegible
    /// o un mod roto se loguean y el mundo sigue sin mods (nunca falla).
    pub fn new(mods_dir: &Path, world: &mut WorldState) -> Self {
        Self::new_with_consent(mods_dir, world, false)
    }

    /// Variante con consentimiento EXPLÍCITO de capacidades peligrosas
    /// (Fase 17): `engine_hooks`/`raw_shaders`/`texture_packs`/`models`.
    ///
    /// Sin consentimiento, un mod que declare alguna de ellas se rechaza al
    /// cargar (`Error::DangerousCapabilityDenied`). `App` lo deriva de
    /// `[mods].dangerous_capabilities` en `luanti.toml` del directorio de
    /// mods; ausente el archivo, el modo solo local concede el consentimiento
    /// (el propietario es el único origen de mods y el radio de impacto es su
    /// propio juego — decisión documentada en NOTES.md).
    pub fn new_with_consent(
        mods_dir: &Path,
        world: &mut WorldState,
        dangerous_consent: bool,
    ) -> Self {
        let host = SoloModHost::new();
        let time_bits = host.time_bits();
        let mut registry = ModRegistry::new(Arc::new(LuauRuntime::new()), Arc::new(host), mods_dir);
        registry.set_dangerous_consent(dangerous_consent);
        if dangerous_consent {
            tracing::info!(
                "landroid: consentimiento de capacidades peligrosas activo (post-proceso, engine hooks y paquetes de texturas de mods habilitados)"
            );
        }
        match registry.load_all() {
            Ok(count) => tracing::info!(
                count,
                dir = %mods_dir.display(),
                "landroid: mods cargados del directorio"
            ),
            Err(err) => tracing::warn!(
                %err,
                dir = %mods_dir.display(),
                "landroid: no se pudo leer el directorio de mods; el mundo solo sigue sin mods"
            ),
        }
        let mut mods = Self {
            registry,
            timers: NodeTimers::new(),
            time_bits,
            watcher: None,
            entities: BTreeMap::new(),
            fluids: default_fluid_system(),
            fluid_timer: 0.0,
            fluid_damage: 0,
            linked_particles: default_linked_particle_system(),
            worldgen: WorldGenSystem::new(),
            hooks: EngineHookSystem::new(),
            player_physics_override: None,
            visual: VisualState::new(),
            local_player_feet: [0.0; 3],
        };
        // El contenido declarado por los mods entra en el registro del mundo
        // ANTES del Init (los handlers pueden colocar su propio contenido) y
        // antes de generar (las decoraciones de `on_generate` lo usan).
        let added = mods.register_contents(world);
        if added > 0 {
            tracing::info!(
                added,
                "landroid: contenido de mods registrado en el mundo solo"
            );
        }
        // Fase 17: la generación de mundo declarada por los mods (sección
        // [worldgen] de sus manifiestos) entra en el registro ANTES de
        // generar: `on_blocks_generated` la aplica por chunk.
        mods.register_worldgen();
        // Init a todos + drenaje de las órdenes encoladas por on_init.
        if let Err(err) = mods.registry.dispatch_event(&ModEvent::Init) {
            tracing::warn!(%err, "landroid: errores despachando ModEvent::Init");
        }
        mods.drain(world);
        // Hot reload: notify 9 y, si falla, polling (mismo fallback que
        // `lserver`; en `/sdcard` el inotify de FUSE puede no disparar).
        mods.watcher = spawn_watcher(mods_dir);
        mods
    }

    /// Registra el contenido declarado por los mods cargados en el registro
    /// del mundo (por nombre; re-malla los chunks cargados si algo se
    /// añadió). Devuelve cuántas entradas se añadieron.
    fn register_contents(&self, world: &mut WorldState) -> usize {
        let manifests: Vec<ModManifest> = self
            .registry
            .loaded_names()
            .iter()
            .filter_map(|name| {
                self.registry
                    .get(name)
                    .map(|loaded| loaded.manifest().clone())
            })
            .collect();
        let entries = mod_content_entries(&manifests, world.contents());
        world.apply_contents_sync(&entries)
    }

    /// Despacha [`ModEvent::Generate`] por cada posición del lote generado y
    /// drena una vez al final (las decoraciones quedan aplicadas al mapa
    /// ANTES de iluminar/mallar — ver la cabecera).
    pub fn on_blocks_generated(&mut self, world: &mut WorldState, positions: &[V3S]) {
        for pos in positions {
            if let Err(err) = self
                .registry
                .dispatch_event(&ModEvent::Generate { pos: *pos })
            {
                tracing::warn!(%pos, %err, "landroid: errores despachando on_generate");
            }
        }
        self.drain(world);
        // Fase 17: worldgen de mods (decoraciones/árboles de la sección
        // [worldgen] de sus manifiestos) ANTES de iluminar/mallar: las
        // escrituras directas quedan dentro de los datos del bloque (mismo
        // contrato que los hooks `on_generate`).
        for pos in positions {
            self.apply_worldgen_chunk(world, *pos);
        }
        // Fase 17: engine hook ChunkGenerated (no-op sin hooks registrados);
        // lo que encolen los handlers se drena justo después.
        self.dispatch_engine_hook(HookType::ChunkGenerated);
        self.drain(world);
    }

    /// Despacha [`ModEvent::NodeChange`] tras una edición local exitosa y
    /// drena (los mods reaccionan con sus propios comandos).
    pub fn on_node_changed(
        &mut self,
        world: &mut WorldState,
        pos: V3S,
        old: u16,
        new: u16,
        player: &str,
    ) {
        if let Err(err) = self.registry.dispatch_event(&ModEvent::NodeChange {
            pos,
            old,
            new,
            player: player.to_owned(),
        }) {
            tracing::warn!(%pos, %err, "landroid: errores despachando on_node_change");
        }
        self.drain(world);
        // Fase 17: el nodo editado entra/sale de la simulación de fluidos
        // (el agua/lava colocado por mods o por el jugador fluye; el
        // terreno estático generado no se simula — subset documentado).
        self.fluids_sync_node(world, pos);
        // Fase 17: partículas vinculadas desde el evento real (lava/magma →
        // fuego, agua → burbujas).
        self.spawn_linked_for_content(world, pos, new);
        // Fase 17: engine hook NodeChanged (no-op sin hooks registrados);
        // lo que encolen los handlers se drena justo después.
        self.dispatch_engine_hook(HookType::NodeChanged);
        self.drain(world);
    }

    /// Tick por frame: procesa el hot reload reportado por el watcher,
    /// advancea el reloj de los node timers, despacha `on_timer` por los
    /// expirados y drena. `dtime` en segundos (el frontend lo acota).
    pub fn tick(&mut self, world: &mut WorldState, dtime: f32) {
        // Hot reload: se recogen los nombres reportados por el watcher
        // (presta `self` inmutable) y se recargan después (pide `&mut self`).
        let mut changed: Vec<String> = Vec::new();
        if let Some(watcher) = &self.watcher {
            while let Some(name) = watcher.try_recv() {
                changed.push(name);
            }
        }
        for name in changed {
            self.reload_mod(world, &name);
        }
        if let Err(err) = self.timers.advance(dtime) {
            tracing::warn!(%err, "landroid: error avanzando el reloj de timers");
        }
        let expired = self.timers.step();
        if !expired.is_empty() {
            for pos in expired {
                if let Err(err) = self.registry.dispatch_event(&ModEvent::Timer { pos }) {
                    tracing::warn!(%pos, %err, "landroid: errores despachando on_timer");
                }
            }
            self.drain(world);
        }
        // Ola A3: simula las entidades con `lphys` contra el mapa del mundo
        // solo y despacha eventos de IA / daño a los mods.
        if !self.entities.is_empty() {
            let solid = WorldSolid { world };
            let mut entity_ticks = Vec::new();
            let mut entity_damages = Vec::new();
            for (name, entity) in &mut self.entities {
                let cfg = entity.physics.apply_to(PhysicsConfig::default());
                let result = entity.body.simulate(&MoveInput::NONE, &cfg, &solid, dtime);
                entity_ticks.push((
                    name.clone(),
                    V3S::new(
                        entity.body.position.x.floor() as i16,
                        entity.body.position.y.floor() as i16,
                        entity.body.position.z.floor() as i16,
                    ),
                    entity.body.on_ground,
                    entity.body.health,
                ));
                if result.damage > 0 {
                    entity_damages.push((name.clone(), result.damage, entity.body.health));
                }
            }
            for (name, pos, on_ground, health) in entity_ticks {
                if let Err(err) = self.registry.dispatch_event(&ModEvent::EntityTick {
                    name,
                    pos,
                    on_ground,
                    health,
                }) {
                    tracing::warn!(%err, "landroid: errores despachando on_entity_tick");
                }
            }
            for (name, amount, health) in entity_damages {
                if let Err(err) = self.registry.dispatch_event(&ModEvent::EntityDamage {
                    name,
                    amount,
                    health,
                }) {
                    tracing::warn!(%err, "landroid: errores despachando on_damage");
                }
            }
            self.drain(world);
        }
        // Fase 17: partículas vinculadas — el oyente sigue al jugador local,
        // las ancladas a entidades lo siguen y la simulación avanza un tick.
        self.linked_particles
            .set_listener_position(Some(self.local_player_feet));
        for (name, entity) in &self.entities {
            self.linked_particles.update_entity_position(
                name,
                [
                    entity.body.position.x,
                    entity.body.position.y,
                    entity.body.position.z,
                ],
            );
        }
        self.linked_particles
            .update_entity_position(LOCAL_PLAYER, self.local_player_feet);
        self.linked_particles.tick();
        // Fase 17: fluidos a ritmo fijo (los updates se escriben en el mundo
        // y marcan chunks sucios → el flush del frontend re-malla).
        self.fluid_timer += dtime.max(0.0);
        if self.fluid_timer >= FLUID_TICK_INTERVAL {
            self.fluid_timer -= FLUID_TICK_INTERVAL;
            self.tick_fluids(world);
        }
        // Fase 17: materiales de mods (ltextures): el base_color pinta el
        // contenido homónimo y re-malla (solo si el color cambió de verdad).
        self.sync_material_colors(world);
        // Ola A4: simulación visual (secuencias de cámara, cámaras vinculadas
        // a entidades/jugador local, partículas) y despacho de sus eventos
        // (`ParticleEmitted`, `CameraMoved`) a los handlers Luau. El drenaje
        // final del tick aplica los comandos que encolen.
        let mut visual_entities: Vec<(String, [f32; 3])> = self
            .entities
            .iter()
            .map(|(name, entity)| {
                (
                    name.clone(),
                    [
                        entity.body.position.x,
                        entity.body.position.y,
                        entity.body.position.z,
                    ],
                )
            })
            .collect();
        visual_entities.push((LOCAL_PLAYER.to_string(), self.local_player_feet));
        let visual_events = self.visual.tick(dtime, &visual_entities);
        for event in &visual_events {
            self.dispatch_visual_event(event);
        }
        // Fase 17: engine hooks del tick — WorldTick siempre (gateado:
        // no-op sin hooks registrados) y PhysicsStep cuando hay entidades
        // que simular. Cada mod con hook registrado recibe un
        // `ModEvent::EngineHook`; lo que encolen se drena dentro del
        // despacho.
        self.dispatch_engine_hook(HookType::WorldTick);
        if !self.entities.is_empty() {
            self.dispatch_engine_hook(HookType::PhysicsStep);
        }
        self.drain(world);
        // Reloj compartido para las consultas `GetTime` de los scripts.
        self.time_bits
            .store(self.timers.time().to_bits(), Ordering::Relaxed);
    }

    /// Override de física del jugador local (`LOCAL_PLAYER`) solicitado por
    /// un mod vía `SetPhysics`. Lo lee [`crate::app::App`] para aplicarlo
    /// antes de simular al jugador cada frame.
    #[must_use]
    pub fn player_physics_override(&self) -> Option<&PhysicsOverride> {
        self.player_physics_override.as_ref()
    }

    /// Sistema de engine hooks (Fase 17), para diagnóstico y para que el
    /// host consulte qué hooks hay registrados por [`HookType`].
    #[must_use]
    pub fn hook_system(&self) -> &EngineHookSystem {
        &self.hooks
    }

    /// Sistema de fluidos (Fase 17), solo lectura (diagnóstico y tests).
    #[must_use]
    pub fn fluid_system(&self) -> &FluidSystem {
        &self.fluids
    }

    /// Daño por fluido del último tick de fluidos (Fase 17): lava/magma en
    /// la posición de los pies del jugador local. Lo consume `App` para
    /// herir al cuerpo del jugador y lo limpia (0 en los ticks siguientes
    /// hasta el próximo tick de fluidos con daño).
    pub fn take_fluid_damage(&mut self) -> u16 {
        std::mem::take(&mut self.fluid_damage)
    }

    /// Partículas vinculadas vivas (Fase 17) como [`LiveParticle`] para el
    /// overlay del HUD (junto a las de [`VisualState::live_particles`]).
    #[must_use]
    pub fn linked_particles_view(&self) -> Vec<LiveParticle> {
        self.linked_particles
            .particles()
            .iter()
            .map(|particle| linked_to_live(particle))
            .collect()
    }

    /// Actualiza la posición de los pies del jugador local (ola A4): la usa
    /// la simulación visual para cámaras vinculadas y emisores anclados a
    /// `LOCAL_PLAYER`. `App` la llama cada frame antes de [`SoloMods::tick`].
    pub fn set_local_player_feet(&mut self, feet: [f32; 3]) {
        if feet.iter().all(|value| value.is_finite()) {
            self.local_player_feet = feet;
        }
    }

    /// Cámara de mod activa (la primera creada con `create_camera`), si hay
    /// alguna (ola A4). `App` la aplica a la vista del jugador.
    #[must_use]
    pub fn active_camera_view(&self) -> Option<CameraView> {
        self.visual.active_camera_view()
    }

    /// Partículas vivas de los mods para el overlay 2D (ola A4).
    #[must_use]
    pub fn live_particles(&self) -> Vec<LiveParticle> {
        self.visual.live_particles()
    }

    /// Formularios abiertos del jugador local (ola A4), en orden de apertura.
    #[must_use]
    pub fn active_forms(&self) -> Vec<&FormDef> {
        self.visual.active_forms(LOCAL_PLAYER)
    }

    /// Estado visual completo (registros + simulación) para diagnóstico y
    /// render (solo lectura; ola A4).
    #[must_use]
    pub fn visual(&self) -> &VisualState {
        &self.visual
    }

    /// Encola un [`ModEvent::FormEvent`] (el jugador local pulsó el elemento
    /// interactivo `element` del formulario `form_id`; ola A4) y drena los
    /// comandos que encole el handler `on_form_event`.
    pub fn on_form_event(&mut self, world: &mut WorldState, form_id: &str, element: &str) {
        if let Err(err) = self.registry.dispatch_event(&ModEvent::FormEvent {
            form_id: FormId(form_id.to_string()),
            element: UiElementId(element.to_string()),
        }) {
            tracing::warn!(%form_id, %element, %err, "landroid: errores despachando on_form_event");
        }
        self.drain(world);
    }

    /// Recarga un mod (hot reload) y despacha [`ModEvent::Reload`] a la
    /// instancia nueva; si el reload falla, se conserva la anterior (garantía
    /// de [`ModRegistry::reload`]). El contenido de mods NO se re-registra
    /// (estático por sesión, igual que `lserver`: cambiar contenido requiere
    /// reiniciar).
    fn reload_mod(&mut self, world: &mut WorldState, name: &str) {
        tracing::info!(mod = name, "landroid: recargando mod (hot reload)");
        if let Err(err) = self.registry.reload(name) {
            tracing::warn!(
                mod = name,
                %err,
                "landroid: reload fallido; se conserva la instancia anterior"
            );
            return;
        }
        if let Err(err) = self.registry.dispatch_event(&ModEvent::Reload) {
            tracing::warn!(mod = name, %err, "landroid: errores despachando ModEvent::Reload");
        }
        self.drain(world);
    }

    /// Despacha un evento visual a los handlers de los mods (logueando el
    /// fallo sin tumbar el frame; ola A4).
    fn dispatch_visual_event(&mut self, event: &ModEvent) {
        if let Err(err) = self.registry.dispatch_event(event) {
            if matches!(event, ModEvent::ParticleEmitted { .. }) {
                tracing::debug!(%err, "landroid: errores despachando on_particle_emitted");
            } else {
                tracing::warn!(?event, %err, "landroid: errores despachando evento visual");
            }
        }
    }

    /// Drena la cola de comandos de todos los mods y los aplica al mundo
    /// solo con la segunda barrera de capacidades (espejo de `lserver`; el
    /// VM ya filtró al encolar). Ola A4: tras aplicar los comandos despacha
    /// los eventos visuales pendientes en [`VisualState`] y vuelve a drenar
    /// lo que encolen sus handlers (hasta [`MAX_DRAIN_ROUNDS`] rondas).
    fn drain(&mut self, world: &mut WorldState) {
        for _ in 0..MAX_DRAIN_ROUNDS {
            self.drain_commands(world);
            let events = self.visual.take_events();
            if events.is_empty() {
                break;
            }
            for event in &events {
                self.dispatch_visual_event(event);
            }
        }
    }

    /// Una pasada de drenaje de comandos (ver [`SoloMods::drain`]).
    fn drain_commands(&mut self, world: &mut WorldState) {
        for (mod_name, cmd, capability) in self.registry.drain_all_commands() {
            // Segunda barrera: la capacidad debe estar declarada en el
            // manifiesto del mod (defensa en profundidad, como en lserver).
            let declared = self
                .registry
                .get(&mod_name)
                .is_some_and(|loaded| loaded.manifest().capabilities.contains(&capability));
            if !declared {
                tracing::warn!(
                    mod = %mod_name,
                    %capability,
                    "landroid: comando de mod denegado (capacidad no declarada)"
                );
                continue;
            }
            // Ola A4: comandos visuales (capa visual 2) → `VisualState`
            // (validación + registro + evento). `None` = no es visual y sigue
            // el match normal.
            if let Some(result) = self.visual.apply(&cmd) {
                match result {
                    Ok(()) => {
                        tracing::debug!(mod = %mod_name, "landroid: comando visual aplicado (ola A4)")
                    }
                    Err(err) => tracing::warn!(
                        mod = %mod_name,
                        %err,
                        "landroid: comando visual rechazado (ola A4; el mod sigue)"
                    ),
                }
                continue;
            }
            match cmd {
                ModCommand::SetNode { pos, content } => {
                    let Some((id, _)) = world.contents().find_by_name(&content) else {
                        tracing::warn!(
                            mod = %mod_name,
                            %pos,
                            content = %content,
                            "landroid: SetNode denegado: contenido no registrado"
                        );
                        continue;
                    };
                    if !world.apply_local_edit(pos, id) {
                        tracing::warn!(
                            mod = %mod_name,
                            %pos,
                            content = %content,
                            "landroid: SetNode rechazado por las reglas del mundo solo"
                        );
                    } else {
                        // Fase 17: el nodo colocado entra/sale de la
                        // simulación de fluidos (lava/magma/agua fluyen).
                        self.fluids_sync_node(world, pos);
                    }
                }
                ModCommand::Log { message } => {
                    // Canal visible para el propietario: el logger a
                    // /sdcard/Download/luanti-log.txt (en host, el fallo de
                    // escritura se retiene sin pánico).
                    crate::diag::log(format!("[mod {mod_name}] {message}"));
                }
                ModCommand::Chat { message } => {
                    // Subset v1: sin canal de chat en el HUD (la fuente
                    // bitmap tiene 6 glifos); el chat de mods se loguea.
                    crate::diag::log(format!("[mod {mod_name}] chat: {message}"));
                    tracing::info!(mod = %mod_name, %message, "landroid: chat de mod");
                }
                ModCommand::ScheduleTimer { pos, delay } => {
                    if let Err(err) = self.timers.add(pos, delay) {
                        tracing::warn!(
                            mod = %mod_name,
                            %pos,
                            delay,
                            %err,
                            "landroid: ScheduleTimer rechazado"
                        );
                    }
                }
                ModCommand::InventoryAdd { .. }
                | ModCommand::InventoryRemove { .. }
                | ModCommand::Craft { .. } => {
                    // El puente de gameplay (inventarios/crafteo) vive en
                    // `lserver` (pub(crate)): en el modo solo A2c no está
                    // disponible todavía (subset documentado).
                    tracing::warn!(
                        mod = %mod_name,
                        "landroid: comandos de gameplay (inventario/crafteo) no disponibles en el modo solo (todavía)"
                    );
                }
                // Ola A3: física y entidades del modo solo. La segunda
                // barrera de capacidades ya se validó arriba. Las entidades
                // viven en el registro local y se simulan con `lphys` en
                // cada tick.
                ModCommand::SetPhysics {
                    target,
                    gravity,
                    jump,
                    speed,
                    flying,
                } => {
                    let physics = PhysicsOverride {
                        gravity,
                        jump,
                        speed,
                        flying,
                    };
                    if let Some(entity) = self.entities.get_mut(&target) {
                        entity.body.flying = physics.flying;
                        entity.physics = physics;
                        tracing::debug!(
                            mod = %mod_name,
                            %target,
                            gravity,
                            jump,
                            speed,
                            flying,
                            "landroid: física de entidad ajustada"
                        );
                    } else if target == LOCAL_PLAYER {
                        // El jugador local no está en el registro de entidades
                        // (su cuerpo lo lleva `App`): se guarda el override y
                        // `App` lo aplica antes de simular al jugador cada
                        // frame (ver `player_physics_override`).
                        self.player_physics_override = Some(physics.clone());
                        tracing::debug!(
                            mod = %mod_name,
                            %target,
                            gravity,
                            jump,
                            speed,
                            flying,
                            "landroid: física del jugador local overriden (aplicada por App)"
                        );
                    } else {
                        tracing::warn!(
                            mod = mod_name,
                            %target,
                            "landroid: set_physics: la entidad no existe"
                        );
                    }
                }
                ModCommand::SpawnEntity { name, kind, pos } => {
                    if self.entities.contains_key(&name) {
                        tracing::warn!(
                            mod = %mod_name,
                            %name,
                            "landroid: spawn_entity: la entidad ya existe"
                        );
                        continue;
                    }
                    let mut body = Body::new(V3F::new(
                        pos.x as f32 + 0.5,
                        pos.y as f32,
                        pos.z as f32 + 0.5,
                    ));
                    body.health = PhysicsConfig::default().max_health;
                    self.entities.insert(
                        name.clone(),
                        SoloEntity {
                            kind: kind.clone(),
                            body,
                            physics: PhysicsOverride::default(),
                        },
                    );
                    tracing::info!(
                        mod = %mod_name,
                        %name,
                        %kind,
                        ?pos,
                        "landroid: entidad spawnneada"
                    );
                }
                ModCommand::RemoveEntity { name } => {
                    if self.entities.remove(&name).is_some() {
                        tracing::info!(mod = %mod_name, %name, "landroid: entidad eliminada");
                    } else {
                        tracing::warn!(
                            mod = mod_name,
                            %name,
                            "landroid: remove_entity: la entidad no existe"
                        );
                    }
                }
                ModCommand::TeleportEntity { name, pos } => {
                    if let Some(entity) = self.entities.get_mut(&name) {
                        entity.body.position =
                            V3F::new(pos.x as f32 + 0.5, pos.y as f32, pos.z as f32 + 0.5);
                        entity.body.velocity = V3F::ZERO;
                        entity.body.on_ground = false;
                        tracing::debug!(
                            mod = %mod_name,
                            %name,
                            ?pos,
                            "landroid: entidad teletransportada"
                        );
                    } else {
                        tracing::warn!(
                            mod = mod_name,
                            %name,
                            "landroid: teleport_entity: la entidad no existe"
                        );
                    }
                }
                ModCommand::SetEntityVelocity { name, vx, vy, vz } => {
                    if let Some(entity) = self.entities.get_mut(&name) {
                        entity.body.velocity = V3F::new(
                            if vx.is_finite() { vx } else { 0.0 },
                            if vy.is_finite() { vy } else { 0.0 },
                            if vz.is_finite() { vz } else { 0.0 },
                        );
                        tracing::debug!(
                            mod = %mod_name,
                            %name,
                            vx,
                            vy,
                            vz,
                            "landroid: velocidad de entidad fijada"
                        );
                    } else {
                        tracing::warn!(
                            mod = mod_name,
                            %name,
                            "landroid: set_entity_velocity: la entidad no existe"
                        );
                    }
                }
                ModCommand::DamageEntity { name, amount } => {
                    if let Some(entity) = self.entities.get_mut(&name) {
                        let before = entity.body.health;
                        entity.body.hurt(amount);
                        let after = entity.body.health;
                        tracing::warn!(
                            mod = %mod_name,
                            %name,
                            amount,
                            before,
                            after,
                            "landroid: entidad dañada"
                        );
                        // Fase 17: chispas vinculadas al daño real y engine
                        // hook EntityDamage (lo que encolen los handlers lo
                        // drena el bucle exterior de drenaje).
                        let at = V3S::new(
                            entity.body.position.x.floor() as i16,
                            entity.body.position.y.floor() as i16,
                            entity.body.position.z.floor() as i16,
                        );
                        self.spawn_linked(ParticleType::Sparks, at);
                        self.dispatch_engine_hook(HookType::EntityDamage);
                    } else {
                        tracing::warn!(
                            mod = mod_name,
                            %name,
                            "landroid: damage_entity: la entidad no existe"
                        );
                    }
                }
                // Ola A3: `register_engine_hook` registra una suscripción a
                // eventos de motor del subsistema indicado. El host lo guarda
                // y lo despacha como [`ModEvent::EngineHook`] durante el tick
                // (ver `SoloMods::tick`), así los mods con capacidad
                // `engine_hooks` pueden controlar/sustituir el comportamiento
                // del motor (física, movimiento, IA, render…).
                ModCommand::RegisterEngineHook { subsystem, hook } => {
                    // Fase 17: el nombre del hook se traduce a [`HookType`]
                    // tipado (`parse_hook_type`); un nombre desconocido se
                    // loguea y se ignora (no se inventa un punto de
                    // integración inexistente).
                    match parse_hook_type(&hook) {
                        Some(hook_type) => {
                            self.hooks
                                .register_hook(EngineHookDef::new(hook_type, subsystem.clone()));
                            tracing::debug!(
                                mod = %mod_name,
                                %subsystem,
                                %hook,
                                ?hook_type,
                                "landroid: engine hook registrado (modo solo, Fase 17)"
                            );
                        }
                        None => tracing::warn!(
                            mod = %mod_name,
                            %subsystem,
                            %hook,
                            "landroid: engine hook desconocido; se ignora (nombres: physics_step, render_frame, chunk_generated, node_changed, world_tick, entity_damage, day_night_cycle)"
                        ),
                    }
                }
                // Fase 13: metadatos de nodo y clima. Los metadatos se
                // guardan en la réplica local (`Map` con mutabilidad
                // interior, igual que en `lserver`); el clima todavía no
                // tiene efecto visual en el modo solo (subset documentado).
                ModCommand::SetNodeMetadata { pos, key, value } => {
                    world.map().set_metadata(pos, &key, value);
                    tracing::debug!(
                        mod = %mod_name,
                        %pos,
                        %key,
                        "landroid: metadato de nodo fijado (modo solo)"
                    );
                }
                ModCommand::RemoveNodeMetadata { pos, key } => {
                    if world.map().remove_metadata(pos, &key) {
                        tracing::debug!(
                            mod = %mod_name,
                            %pos,
                            %key,
                            "landroid: metadato de nodo eliminado (modo solo)"
                        );
                    }
                }
                ModCommand::SetWeather { weather } => {
                    tracing::warn!(
                        mod = %mod_name,
                        %weather,
                        "landroid: SetWeather sin efecto visual en modo solo (subset documentado)"
                    );
                }
                // Fase 14: registro de ítems. El puente de ítems vive en
                // `lserver`; en el modo solo no está disponible (subset).
                ModCommand::RegisterItem { def } => {
                    tracing::warn!(
                        mod = %mod_name,
                        item = %def.name,
                        "landroid: RegisterItem no disponible en modo solo (subset documentado)"
                    );
                }
                ModCommand::_ItemPlaceholder => {}
                // Ola A4: Capa visual 2. Todos los comandos visuales ya se
                // aplicaron arriba con `VisualState::apply`; estas variantes
                // existen aquí solo para que el match sea exhaustivo.
                ModCommand::SetTexturePack { .. }
                | ModCommand::SetModel { .. }
                | ModCommand::SetParticlePack { .. }
                | ModCommand::SetUiForm { .. }
                | ModCommand::CreateCamera { .. }
                | ModCommand::UpdateCamera { .. }
                | ModCommand::BindCameraToEntity { .. }
                | ModCommand::RegisterCameraSequence { .. }
                | ModCommand::StartCameraSequence { .. }
                | ModCommand::SpawnEmitter { .. }
                | ModCommand::RemoveEmitter { .. }
                | ModCommand::OpenForm { .. }
                | ModCommand::CloseForm { .. }
                | ModCommand::SetPostprocessEffect { .. } => {}
            }
        }
    }

    // -- Fase 17: fluidos, partículas vinculadas, worldgen y hooks --------

    /// Despacha un [`HookType`] a los mods registrados (Fase 17): cada hook
    /// registrado recibe un [`ModEvent::EngineHook`] con su subsistema y el
    /// nombre canónico del hook. Sin hooks del tipo registrado es un no-op
    /// barato (el frontend lo llama por frame).
    ///
    /// NO drena: los comandos que encolen los handlers los recoge el drenaje
    /// del llamador (evita reentrar el drenaje desde dentro de él).
    pub fn dispatch_engine_hook(&mut self, hook_type: HookType) {
        if self.hooks.hooks_for(hook_type).is_empty() {
            return;
        }
        let subsystems: Vec<String> = self
            .hooks
            .hooks_for(hook_type)
            .iter()
            .filter(|def| def.enabled)
            .map(|def| def.subsystem.clone())
            .collect();
        for subsystem in &subsystems {
            self.hooks.dispatch_hook(hook_type, subsystem.clone(), None);
        }
        let events: Vec<(String, String)> = self
            .hooks
            .pending_events()
            .iter()
            .map(|event| {
                (
                    event.subsystem.clone(),
                    hook_type_name(event.hook_type).to_string(),
                )
            })
            .collect();
        self.hooks.clear_pending_events();
        for (subsystem, hook) in events {
            // El evento se construye con clones: el `warn` de fallo sigue
            // pudiendo nombrar subsistema y hook después del despacho.
            let event = ModEvent::EngineHook {
                subsystem: subsystem.clone(),
                hook: hook.clone(),
                target: None,
            };
            if let Err(err) = self.registry.dispatch_event(&event) {
                tracing::warn!(%subsystem, %hook, %err, "landroid: errores despachando ModEvent::EngineHook");
            }
        }
    }

    /// Registra la generación de mundo declarada por los mods cargados
    /// (sección `[worldgen]` de sus manifiestos) en [`Self::worldgen`]. El
    /// orden es determinista (los manifiestos y sus specs viajan en
    /// `BTreeMap` = nombre ordenado).
    fn register_worldgen(&mut self) {
        let manifests: Vec<ModManifest> = self
            .registry
            .loaded_names()
            .iter()
            .filter_map(|name| {
                self.registry
                    .get(name)
                    .map(|loaded| loaded.manifest().clone())
            })
            .collect();
        let mut registered = 0usize;
        for manifest in &manifests {
            for (name, spec) in &manifest.worldgen {
                match spec.kind.as_str() {
                    "tree" => self.worldgen.register_tree(TreeDef {
                        name: name.clone(),
                        trunk_node: spec.trunk.clone(),
                        leaves_node: spec.leaves.clone(),
                        trunk_height: spec.trunk_height,
                        canopy_radius: spec.canopy_radius,
                        chance: spec.chance,
                    }),
                    _ => self.worldgen.register_decoration(DecorationDef {
                        name: name.clone(),
                        node: spec.node.clone(),
                        chance: spec.chance,
                        max_per_chunk: spec.max_per_chunk,
                    }),
                }
                registered += 1;
            }
        }
        if registered > 0 {
            tracing::info!(
                registered,
                "landroid: worldgen de mods registrado (decoraciones/árboles)"
            );
        }
    }

    /// Aplica el worldgen de mods al chunk `chunk` (Fase 17): cada árbol/
    /// decoración tira una probabilidad determinista (hash de nombre+chunk)
    /// y, si pasa, se coloca sobre la superficie real del terreno (solo se
    /// pisa aire). Las escrituras son directas del motor
    /// ([`WorldState::set_node_direct`]) y marcan el chunk sucio.
    fn apply_worldgen_chunk(&mut self, world: &mut WorldState, chunk: V3S) {
        let trees = self.worldgen.all_trees();
        let decorations = self.worldgen.all_decorations();
        if trees.is_empty() && decorations.is_empty() {
            return;
        }
        let air = world.contents().find_by_name("air").map(|(id, _)| id);
        for tree in &trees {
            let roll = worldgen_hash(0x7107, &tree.name, chunk);
            if !worldgen_chance_passes(roll, tree.chance) {
                continue;
            }
            let x = chunk.x * 16 + (roll % 16) as i16;
            let z = chunk.z * 16 + ((roll >> 8) % 16) as i16;
            let Some(surface) = worldgen_surface_y(world, x, z) else {
                continue;
            };
            let Some(trunk) = world
                .contents()
                .find_by_name(&tree.trunk_node)
                .map(|(id, _)| id)
            else {
                continue;
            };
            let Some(leaves) = world
                .contents()
                .find_by_name(&tree.leaves_node)
                .map(|(id, _)| id)
            else {
                continue;
            };
            // Tronco: de la superficie+1 hacia arriba (solo celdas de aire).
            let top = surface + i16::from(tree.trunk_height);
            for y in (surface + 1)..=top {
                let pos = V3S::new(x, y, z);
                if worldgen_is_air(world, air, pos) {
                    world.set_node_direct(pos, trunk);
                }
            }
            // Copa: esfera de radio `canopy_radius` alrededor de la punta.
            let r = i32::from(tree.canopy_radius);
            for dx in -r..=r {
                for dy in -r..=r {
                    for dz in -r..=r {
                        if dx * dx + dy * dy + dz * dz > r * r {
                            continue;
                        }
                        let pos = V3S::new(x + dx as i16, top + dy as i16, z + dz as i16);
                        if worldgen_is_air(world, air, pos) {
                            world.set_node_direct(pos, leaves);
                        }
                    }
                }
            }
        }
        for decoration in &decorations {
            let Some(node) = world
                .contents()
                .find_by_name(&decoration.node)
                .map(|(id, _)| id)
            else {
                continue;
            };
            for attempt in 0..i64::from(decoration.max_per_chunk) {
                let roll = worldgen_hash(0x1234 + attempt as u64, &decoration.name, chunk);
                if !worldgen_chance_passes(roll, decoration.chance) {
                    continue;
                }
                let x = chunk.x * 16 + (roll % 16) as i16;
                let z = chunk.z * 16 + ((roll >> 8) % 16) as i16;
                let Some(surface) = worldgen_surface_y(world, x, z) else {
                    continue;
                };
                let pos = V3S::new(x, surface + 1, z);
                if worldgen_is_air(world, air, pos) {
                    world.set_node_direct(pos, node);
                }
            }
        }
    }

    /// Sincroniza el estado de fluido de `pos` con el mundo (Fase 17): un
    /// contenido agua/lava/magma entra en la simulación como source (nivel
    /// 8); cualquier otro contenido sale de ella.
    ///
    /// Subset documentado: el agua ESTATICA generada por el terreno no se
    /// sincroniza (solo las ediciones: jugador y mods), así el océano no se
    /// drena ni fluye; lo que fluye es lo que el motor/mods colocan.
    fn fluids_sync_node(&mut self, world: &WorldState, pos: V3S) {
        let Some(id) = world.node_content_at(pos) else {
            return;
        };
        let name = world
            .contents()
            .get(id)
            .map(|def| def.name.clone())
            .unwrap_or_default();
        let fluid_type = match name.as_str() {
            "water" => Some(FluidType::Water),
            "lava" => Some(FluidType::Lava),
            "magma" => Some(FluidType::Magma),
            _ => None,
        };
        match fluid_type {
            Some(fluid_type) => self.fluids.set_fluid(
                pos,
                FluidState {
                    fluid_type,
                    level: 8,
                    flow_direction: None,
                },
            ),
            None => self.fluids.remove_fluid(&pos),
        }
    }

    /// Un tick de fluidos (Fase 17): corre la simulación, escribe los
    /// updates en el mundo (solo pisando aire o su propio fluido), solidifica
    /// la obsidiana formada (subset: piedra) y calcula el daño al jugador
    /// local.
    fn tick_fluids(&mut self, world: &mut WorldState) {
        if self.fluids.is_empty() {
            self.fluid_damage = 0;
            return;
        }
        let result = self.fluids.tick();
        // Agua + lava → obsidiana: los nodos se solidifican. Subset
        // documentado: no hay contenido "obsidiana" en el registro base, así
        // que solidifican como piedra.
        let stone = world.contents().find_by_name("stone").map(|(id, _)| id);
        if let Some(stone) = stone {
            for pos in &result.obsidian_formed {
                world.set_node_direct(*pos, stone);
            }
        }
        let air = world.contents().find_by_name("air").map(|(id, _)| id);
        let mut applied = 0usize;
        for (pos, state) in &result.updates {
            if applied >= MAX_FLUID_UPDATES_PER_TICK {
                break;
            }
            let Some(content) = self.fluid_content_id(world, state.fluid_type) else {
                continue;
            };
            let current = world.node_content_at(*pos);
            let same_fluid = current.is_some_and(|id| {
                world
                    .contents()
                    .get(id)
                    .is_ok_and(|def| fluid_name_matches(&def.name, state.fluid_type))
            });
            let target = if state.level == 0 {
                // Eliminado: solo si el nodo sigue siendo este fluido (no
                // pisar ediciones ajenas ocurridas durante el tick).
                if same_fluid {
                    match air {
                        Some(id) => id,
                        None => continue,
                    }
                } else {
                    continue;
                }
            } else {
                // Fluye hacia: solo aire o el mismo fluido.
                match current {
                    Some(id) if Some(id) == air || same_fluid => content,
                    _ => continue,
                }
            };
            if world.set_node_direct(*pos, target) {
                applied += 1;
            }
        }
        // Daño por contacto: fluido dañino en la posición de los pies del
        // jugador local (App lo aplica al cuerpo con `take_fluid_damage`).
        let feet = V3S::new(
            self.local_player_feet[0].floor() as i16,
            self.local_player_feet[1].floor() as i16,
            self.local_player_feet[2].floor() as i16,
        );
        self.fluid_damage = self.fluid_damage_at(world, feet);
        // Partículas vinculadas desde fluidos que se mueven (tope por tick).
        let mut spawns = 0usize;
        for (pos, state) in &result.updates {
            if spawns >= MAX_LINKED_SPAWNS_PER_EVENT {
                break;
            }
            let particle_type = match state.fluid_type {
                FluidType::Lava | FluidType::Magma => ParticleType::Fire,
                FluidType::Water => ParticleType::Bubbles,
            };
            if state.level != 0 && self.linked_particles.len() < MAX_LINKED_PARTICLES {
                self.spawn_linked(particle_type, *pos);
                spawns += 1;
            }
        }
    }

    /// Id del contenido registrado para un [`FluidType`] por nombre
    /// ("water"/"lava"/"magma"); `None` si el registro no lo tiene.
    fn fluid_content_id(&self, world: &WorldState, fluid_type: FluidType) -> Option<NodeId> {
        let name = match fluid_type {
            FluidType::Water => "water",
            FluidType::Lava => "lava",
            FluidType::Magma => "magma",
        };
        world.contents().find_by_name(name).map(|(id, _)| id)
    }

    /// Daño por contacto de un fluido en `pos` (Fase 17): solo si el nodo del
    /// mundo sigue siendo ese fluido y su definición daña.
    fn fluid_damage_at(&self, world: &WorldState, pos: V3S) -> u16 {
        let Some(state) = self.fluids.fluid_at(&pos) else {
            return 0;
        };
        let Some(def) = self.fluids.definition(state.fluid_type) else {
            return 0;
        };
        let Some(id) = world.node_content_at(pos) else {
            return 0;
        };
        let Ok(name) = world.contents().get(id) else {
            return 0;
        };
        if fluid_name_matches(&name.name, state.fluid_type) {
            def.contact_damage
        } else {
            0
        }
    }

    /// Materiales de mods (Fase 17, `ltextures`): el `base_color` de cada
    /// material registrado pinta el contenido homónimo por nombre; si el
    /// color cambia, [`WorldState::apply_material_color`] marca todos los
    /// chunks sucios (re-mallado completo).
    fn sync_material_colors(&self, world: &mut WorldState) {
        let names = self.visual.textures().list_material_names();
        for name in names {
            let Some(material) = self.visual.textures().get_material(&name) else {
                continue;
            };
            let rgb = [
                (material.base_color[0].clamp(0.0, 1.0) * 255.0) as u8,
                (material.base_color[1].clamp(0.0, 1.0) * 255.0) as u8,
                (material.base_color[2].clamp(0.0, 1.0) * 255.0) as u8,
            ];
            if world.apply_material_color(&name, rgb) {
                tracing::info!(
                    material = %name,
                    ?rgb,
                    "landroid: material de mod aplicado al contenido homónimo (re-mallado)"
                );
            }
        }
    }

    /// Emite una partícula vinculada anclada a un nodo (Fase 17), respetando
    /// el tope global de vivas.
    fn spawn_linked(&mut self, particle_type: ParticleType, pos: V3S) {
        if self.linked_particles.len() >= MAX_LINKED_PARTICLES {
            return;
        }
        if self
            .linked_particles
            .spawn_particle_at_node(particle_type, pos, [0.5, 0.5, 0.5])
            .is_err()
        {
            tracing::debug!(
                ?particle_type,
                ?pos,
                "landroid: partícula vinculada no registrada"
            );
        }
    }

    /// Partículas vinculadas desde un cambio de nodo real (Fase 17):
    /// lava/magma → fuego, agua → burbujas.
    fn spawn_linked_for_content(&mut self, world: &WorldState, pos: V3S, new: u16) {
        let Some(name) = world
            .contents()
            .get(NodeId(new))
            .map(|def| def.name.clone())
            .ok()
        else {
            return;
        };
        let particle_type = match name.as_str() {
            "lava" | "magma" => ParticleType::Fire,
            "water" => ParticleType::Bubbles,
            _ => return,
        };
        for _ in 0..MAX_LINKED_SPAWNS_PER_EVENT {
            self.spawn_linked(particle_type, pos);
        }
    }
}

/// Siembra un mod de ejemplo en `mods_dir` SOLO si el directorio NO existe
/// (primer arranque): el propietario ve la integración de mods en su
/// teléfono sin escribir nada (log en `luanti-log.txt` + un bloque
/// marcador magenta flotante sobre el spawn). Si el directorio ya existe
/// (el propietario puso sus mods, o ya hubo un primer arranque), NO se
/// toca nada.
///
/// Devuelve `true` si el mod de ejemplo se escribió en este arranque.
///
/// El marcador va en (8, 46, 8): la semilla del modo solo es fija
/// (`SOLO_SEED = 2026`), la superficie del spawn (8,8) es 38 (log del
/// dispositivo) y 46 es aire garantizado (< altura máx 56) dentro del
/// bloque (0,2,0) del área de spawn — colocación válida y visible al
/// mirar hacia arriba desde el spawn. Si algún día la semilla/terreno
/// cambia y la celda queda sólida, la colocación se deniega con un log
/// (el log del mod sigue probando la integración).
pub fn seed_example_mod(mods_dir: &Path) -> bool {
    if mods_dir.exists() {
        return false;
    }
    let mod_dir = mods_dir.join("example");
    let manifest = r##"# Mod de ejemplo del modo solo (ola A2c de la API de mods).
# Sembrado por landroid en el primer arranque (directorio ausente).
# Bórralo o reemplázalo por tus mods: landroid no lo pisa si el
# directorio ya existe.
name = "example"
capabilities = ["node_edit", "generation", "server_log"]
scripts = ["init.luau"]

[contents.marker]
description = "Marcador del mod de ejemplo"
color = "#ff00ff"
hardness = 0.2
"##;
    let script = r#"-- Mod de ejemplo: prueba la integración de lmods en el modo solo.
--
-- 1. on_init: un log visible en /sdcard/Download/luanti-log.txt
--    (legible desde Termux: ~/storage/downloads/luanti-log.txt).
-- 2. on_generate: coloca un bloque MARCADOR magenta en (8, 46, 8) —
--    aire garantizado sobre el spawn (superficie 38 con la semilla
--    fija del modo solo). Míralo hacia arriba desde el spawn.
--
-- Los argumentos numéricos llegan como números Luau (f64): compara
-- con literales normales (`by == 2`), como en cualquier Luau.
return {
    on_init = function()
        host.command("log", "mod de ejemplo cargado (ola A2c de la API de mods)")
    end,
    on_generate = function(bx, by, bz)
        if bx == 0 and by == 2 and bz == 0 then
            host.command("set_node", 8, 46, 8, "marker")
            host.command("log", "marcador colocado en (8, 46, 8)")
        end
    end,
}
"#;
    if std::fs::create_dir_all(&mod_dir).is_err() {
        tracing::warn!(
            dir = %mod_dir.display(),
            "landroid: no se pudo crear el directorio del mod de ejemplo"
        );
        return false;
    }
    if std::fs::write(mod_dir.join("mod.toml"), manifest).is_err()
        || std::fs::write(mod_dir.join("init.luau"), script).is_err()
    {
        tracing::warn!(
            dir = %mod_dir.display(),
            "landroid: no se pudo escribir el mod de ejemplo"
        );
        return false;
    }
    true
}

/// Sistema de fluidos con las tres definiciones por defecto (Fase 17):
/// agua (viscosidad 1.0, sin daño), lava (2.0, daño 4) y magma (3.0, daño
/// 6). El contenido concreto (ids del registro del mundo) lo resuelve el
/// host por nombre al sincronizar/sincronizar updates.
fn default_fluid_system() -> FluidSystem {
    let mut system = FluidSystem::new();
    system.register_definition(FluidDef::new(FluidType::Water, 1.0));
    system.register_definition(FluidDef::new(FluidType::Lava, 2.0));
    system.register_definition(FluidDef::new(FluidType::Magma, 3.0));
    system
}

/// Sistema de partículas vinculadas con las seis definiciones por defecto
/// (Fase 17): humo, fuego, burbujas, chispas, polvo y magia.
fn default_linked_particle_system() -> ParticleSystem {
    let mut system = ParticleSystem::new();
    system.register_definition(ParticleDef::new(ParticleType::Smoke, [150, 150, 150]));
    system.register_definition(ParticleDef::new(ParticleType::Fire, [255, 140, 40]));
    system.register_definition(ParticleDef::new(ParticleType::Bubbles, [120, 180, 255]));
    system.register_definition(ParticleDef::new(ParticleType::Sparks, [255, 220, 90]));
    system.register_definition(ParticleDef::new(ParticleType::Dust, [170, 170, 170]));
    system.register_definition(ParticleDef::new(ParticleType::Magic, [200, 120, 255]));
    system
}

/// Convierte una partícula vinculada viva a [`LiveParticle`] para el overlay
/// del HUD (Fase 17): el alfa refleja el desvanecido lineal por edad, igual
/// que hacen las partículas de [`VisualState`].
fn linked_to_live(particle: &lparticles_linked::ParticleState) -> LiveParticle {
    let fade = if particle.max_life > 0 {
        (1.0 - particle.age as f32 / particle.max_life as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    LiveParticle {
        emitter: EmitterId(particle.id),
        position: particle.position,
        color: [
            f32::from(particle.current_color[0]) / 255.0,
            f32::from(particle.current_color[1]) / 255.0,
            f32::from(particle.current_color[2]) / 255.0,
            fade,
        ],
        size: particle.current_size.max(0.05),
        age: particle.age as f32,
        life: particle.max_life as f32,
    }
}

/// ¿El nombre de contenido `name` corresponde a `fluid_type`? (Fase 17: el
/// mundo↔fluido viaja por NOMBRE, como el resto de la API de mods).
fn fluid_name_matches(name: &str, fluid_type: FluidType) -> bool {
    match fluid_type {
        FluidType::Water => name == "water",
        FluidType::Lava => name == "lava",
        FluidType::Magma => name == "magma",
    }
}

/// Traduce el nombre de hook de un [`ModCommand::RegisterEngineHook`] a
/// [`HookType`] tipado (Fase 17). `None` = nombre desconocido (el host lo
/// loguea e ignora).
fn parse_hook_type(hook: &str) -> Option<HookType> {
    let normalized = hook.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "physics" | "physics_step" | "on_step" | "step" => Some(HookType::PhysicsStep),
        "render" | "render_frame" | "on_frame" | "frame" => Some(HookType::RenderFrame),
        "chunk" | "chunk_generated" | "on_chunk_generated" => Some(HookType::ChunkGenerated),
        "node" | "node_changed" | "node_change" | "on_node_change" => Some(HookType::NodeChanged),
        "world_tick" | "tick" | "on_tick" | "world" => Some(HookType::WorldTick),
        "entity_damage" | "damage" | "on_damage" => Some(HookType::EntityDamage),
        "day_night" | "daynight" | "day_night_cycle" | "on_daynight" => {
            Some(HookType::DayNightCycle)
        }
        _ => None,
    }
}

/// Nombre canónico de un [`HookType`] para el [`ModEvent::EngineHook`] que
/// recibe el mod (espejo inverso de [`parse_hook_type`]).
fn hook_type_name(hook_type: HookType) -> &'static str {
    match hook_type {
        HookType::PhysicsStep => "physics_step",
        HookType::RenderFrame => "render_frame",
        HookType::ChunkGenerated => "chunk_generated",
        HookType::NodeChanged => "node_changed",
        HookType::WorldTick => "world_tick",
        HookType::EntityDamage => "entity_damage",
        HookType::DayNightCycle => "day_night_cycle",
    }
}

/// Hash determinista de 64 bits (FNV-1a) de `(sal, nombre, chunk)` para las
/// decisiones probabilísticas del worldgen de mods (Fase 17): mismo mundo y
/// mismos manifiestos ⇒ misma decoración, sin RNG ni reloj.
fn worldgen_hash(salt: u64, name: &str, chunk: V3S) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ salt;
    for byte in name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for value in [chunk.x, chunk.y, chunk.z] {
        hash ^= u64::from(value as u32);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// `true` si el roll determinista pasa la probabilidad `chance` (0..=1).
fn worldgen_chance_passes(roll: u64, chance: f32) -> bool {
    if chance >= 1.0 {
        return true;
    }
    if chance <= 0.0 {
        return false;
    }
    roll % 1000 < (chance * 1000.0) as u64
}

/// Y de la superficie sólida del voxel `(x, z)` (escaneo de arriba hacia
/// abajo); `None` si la columna no tiene sólido (Fase 17).
fn worldgen_surface_y(world: &WorldState, x: i16, z: i16) -> Option<i16> {
    (0..WORLDGEN_SCAN_TOP)
        .rev()
        .find(|&y| WorldState::solid_at(world.map(), world.contents(), V3S::new(x, y, z)))
}

/// ¿La celda `pos` es aire (o contenido no registrado, que no se dibuja)?
fn worldgen_is_air(world: &WorldState, air: Option<NodeId>, pos: V3S) -> bool {
    match world.node_content_at(pos) {
        None => true,
        Some(id) => Some(id) == air,
    }
}

/// Crea el watcher de hot reload: notify 9 y, si falla, polling (mismo
/// fallback documentado que `lserver`).
fn spawn_watcher(dir: &Path) -> Option<ModWatcher> {
    match ModWatcher::spawn(dir.to_path_buf()) {
        Ok(watcher) => Some(watcher),
        Err(err) => {
            tracing::warn!(%err, "landroid: el watcher event-driven falló; se intenta el de polling");
            match ModWatcher::spawn_polling(dir.to_path_buf(), DEFAULT_POLL_INTERVAL) {
                Ok(watcher) => {
                    tracing::info!("landroid: hot reload de mods activo con polling");
                    Some(watcher)
                }
                Err(err) => {
                    tracing::warn!(%err, "landroid: sin watcher de archivos; hot reload desactivado");
                    None
                }
            }
        }
    }
}

/// Construye las entradas de sync del contenido declarado por los mods
/// (espejo de la pre-asignación de `lserver::register_mod_contents`: orden
/// determinista —manifiestos por nombre de carga, contenidos por BTreeMap =
/// nombre—, ids que continúan tras los existentes y `drops` resueltos por
/// nombre contra el registro actual + el pre-mapa de mods (referencias hacia
/// delante)).
///
/// Duplica aquí la lógica de `lserver` a propósito: `lmods` no puede
/// depender de `lmap`/`lnet` (capas — el runtime de mods es agnóstico del
/// registro), así que cada host adapta sus specs a su registro.
fn mod_content_entries(
    manifests: &[ModManifest],
    existing: &lmap::ContentDefinitions,
) -> Vec<lnet::ContentEntry> {
    use lmods::manifest::ContentSpec;

    let mut next_id: u32 = existing
        .ids()
        .map(|id| u32::from(id.0))
        .max()
        .map(|max| max + 1)
        .unwrap_or(1);
    // Pre-mapa nombre → id del contenido de mods (resuelve drops hacia
    // delante); los nombres duplicados (worldgen o mod anterior) ceden.
    let mut planned: HashMap<String, NodeId> = HashMap::new();
    let mut assigned: Vec<(NodeId, String, ContentSpec)> = Vec::new();
    'content_sweep: for manifest in manifests {
        for (name, spec) in &manifest.contents {
            if existing.find_by_name(name).is_some() || planned.contains_key(name) {
                tracing::warn!(
                    mod = %manifest.name,
                    content = %name,
                    "landroid: contenido duplicado; se ignora (primera gana)"
                );
                continue;
            }
            let Ok(id_u16) = u16::try_from(next_id) else {
                tracing::warn!(
                    "landroid: ids de contenido agotados (u16); el resto del contenido de mods se ignora"
                );
                break 'content_sweep;
            };
            let id = NodeId(id_u16);
            next_id += 1;
            planned.insert(name.clone(), id);
            assigned.push((id, name.clone(), spec.clone()));
        }
    }

    assigned
        .into_iter()
        .map(|(id, name, spec)| {
            let drops = spec.drops.as_deref().and_then(|drops_name| {
                existing
                    .find_by_name(drops_name)
                    .map(|(drops_id, _)| drops_id)
                    .or_else(|| planned.get(drops_name).copied())
                    .or_else(|| {
                        tracing::warn!(
                            content = %name,
                            drops = %drops_name,
                            "landroid: drop con nombre irreconciliable; el contenido soltará el mismo"
                        );
                        None
                    })
            });
            lnet::ContentEntry {
                id: id.0,
                name: name.clone(),
                description: spec.description.clone(),
                color: spec.parsed_color().unwrap_or(lmap::DEFAULT_COLOR),
                solid: spec.solid,
                walkable: spec.walkable,
                pointable: spec.pointable,
                diggable: spec.diggable,
                hardness: spec.hardness,
                drops: drops.map(|drops_id| drops_id.0),
                drawtype: spec
                    .drawtype
                    .clone()
                    .unwrap_or_else(|| "solid".to_string()),
                light_source: spec.light_source.min(llight::LIGHT_MAX),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use lmap::ContentDefinitions;

    /// Escribe un mod de prueba en `dir/<name>/` y devuelve su ruta.
    fn write_test_mod(dir: &Path, name: &str, manifest: &str, script: &str) {
        let mod_dir = dir.join(name);
        std::fs::create_dir_all(&mod_dir).expect("crear directorio del mod");
        std::fs::write(mod_dir.join("mod.toml"), manifest).expect("escribir mod.toml");
        std::fs::write(mod_dir.join("init.luau"), script).expect("escribir init.luau");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("landroid-solo-mods-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("crear tmpdir");
        dir
    }

    /// Mundo solo de prueba pequeño: no genera los 100 chunks de producción
    /// (rápido en tests); los tests de generación usan el mundo real de
    /// [`crate::solo`] cuando necesitan terreno.
    fn empty_world() -> WorldState {
        WorldState::new()
    }

    #[test]
    fn missing_mods_dir_is_safe() {
        // Un directorio ausente NO falla: el mundo sigue sin mods
        // (política de lserver, portada al modo solo).
        let dir = std::env::temp_dir().join("landroid-solo-mods-missing-dir");
        let _ = std::fs::remove_dir_all(&dir);
        let mut world = empty_world();
        let mut mods = SoloMods::new(&dir, &mut world);
        assert!(mods.registry.loaded_names().is_empty());
        mods.tick(&mut world, 0.1);
    }

    #[test]
    fn mod_content_is_registered_before_init_and_hooks() {
        let dir = temp_dir("content");
        write_test_mod(
            &dir,
            "gems",
            r##"name = "gems"
capabilities = ["node_edit", "generation", "server_log"]
scripts = ["init.luau"]

[contents.marker]
description = "Marcador de prueba"
color = "#ff00ff"
hardness = 0.5
"##,
            r#"
return {
    on_init = function()
        host.command("log", "mods solo listos")
    end,
}
"#,
        );
        let mut world = empty_world();
        let mut mods = SoloMods::new(&dir, &mut world);

        // El contenido del mod está en el registro del mundo (por nombre).
        let (marker_id, marker) = world
            .contents()
            .find_by_name("marker")
            .expect("contenido del mod registrado");
        assert_eq!(marker.description, "Marcador de prueba");
        assert_eq!(marker.color, [0xff, 0x00, 0xff]);
        assert!((marker.hardness - 0.5).abs() < 1e-6);
        // El id continúa tras los de worldgen (10..=19).
        assert!(
            marker_id.0 >= 20,
            "id posterior a worldgen: {}",
            marker_id.0
        );
        // El Init drenó sin comandos de mundo (solo el log, que va al logger).
        mods.tick(&mut world, 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn generate_hook_decorates_before_meshing() {
        // on_generate cava (8,8,8) del bloque (0,0,0): y=8 es piedra (o cueva)
        // en el modelo de capas (alturas 24..=56), así que el nodo final es
        // AIRE en cualquier caso (piedra cavada o cueva ya vacía).
        let dir = temp_dir("generate");
        write_test_mod(
            &dir,
            "digger",
            r##"name = "digger"
capabilities = ["node_edit", "generation", "server_log"]
scripts = ["init.luau"]
"##,
            r#"
return {
    on_generate = function(bx, by, bz)
        if bx == 0 and by == 0 and bz == 0 then
            host.command("set_node", 8, 8, 8, "air")
        end
    end,
}
"#,
        );
        let mut world = empty_world();
        let mut mods = SoloMods::new(&dir, &mut world);

        // Mundo solo real (los 100 chunks de producción; rayon, ~100 ms).
        let positions = crate::solo::chunk_positions(crate::solo::SOLO_RADIUS);
        crate::solo::apply_chunks(&mut world, &positions);
        mods.on_blocks_generated(&mut world, &positions);
        crate::solo::light_and_mesh(&mut world);

        let block = world
            .map()
            .get_block(V3S::ZERO)
            .expect("bloque (0,0,0) generado");
        let node = block
            .read()
            .expect("lock")
            .get_node(V3S::new(8, 8, 8))
            .expect("nodo del hook");
        assert_eq!(
            node.content(),
            lworldgen::ID_AIR,
            "on_generate debe haber cavado (8,8,8)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn node_change_hook_reacts_with_its_own_set_node() {
        let dir = temp_dir("node-change");
        write_test_mod(
            &dir,
            "reactor",
            r##"name = "reactor"
capabilities = ["node_edit", "node_events", "server_log"]
scripts = ["init.luau"]

[contents.marker]
color = "#00ff00"
"##,
            r#"
return {
    on_node_change = function(x, y, z, old, new, player)
        if x == 4 and z == 4 then
            host.command("set_node", 5, 60, 5, "marker")
            host.command("log", "cambio de " .. player)
        end
    end,
}
"#,
        );
        let mut world = empty_world();
        // El mundo necesita el chunk de destino (sin bloques flotantes):
        // generamos el bloque (0,3,0) suelto con lworldgen.
        let gen = crate::solo::generator();
        let block = gen.generate_block(V3S::new(0, 3, 0));
        world.apply_chunk(&(V3S::new(0, 3, 0), block));
        let mut mods = SoloMods::new(&dir, &mut world);

        // Edición local exitosa: piedra en (4,60,4) (aire en el modelo de
        // terreno: alturas 24..=56).
        let stone = world
            .contents()
            .find_by_name("stone")
            .expect("stone de worldgen")
            .0;
        assert!(world.apply_local_edit(V3S::new(4, 60, 4), stone));

        let old = lworldgen::ID_AIR.0;
        mods.on_node_changed(&mut world, V3S::new(4, 60, 4), old, stone.0, LOCAL_PLAYER);

        // El mod reaccionó: marker en (5,60,5).
        let marker_id = world
            .contents()
            .find_by_name("marker")
            .expect("marker registrado")
            .0;
        let block = world
            .map()
            .get_block(V3S::new(0, 3, 0))
            .expect("bloque (0,3,0)");
        let node = block
            .read()
            .expect("lock")
            .get_node(V3S::new(5, 12, 5)) // local del bloque (0,3,0): y-48
            .expect("nodo del marcador");
        assert_eq!(node.content(), marker_id, "el mod debió colocar el marker");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scheduled_timers_fire_on_tick() {
        let dir = temp_dir("timers");
        write_test_mod(
            &dir,
            "ticking",
            r##"name = "ticking"
capabilities = ["node_edit", "timers", "server_log"]
scripts = ["init.luau"]

[contents.marker]
color = "#ffff00"
"##,
            r#"
return {
    on_init = function()
        host.command("schedule_timer", 4, 60, 4, 0.05)
    end,
    on_timer = function(x, y, z)
        host.command("set_node", x, y + 1, z, "marker")
    end,
}
"#,
        );
        let mut world = empty_world();
        let gen = crate::solo::generator();
        let block = gen.generate_block(V3S::new(0, 3, 0));
        world.apply_chunk(&(V3S::new(0, 3, 0), block));
        let mut mods = SoloMods::new(&dir, &mut world);

        // El Init programó el timer; un tick corto NO lo dispara todavía
        // (0.02 < 0.05): (4,61,4) sigue siendo aire.
        mods.tick(&mut world, 0.02);
        let block = world.map().get_block(V3S::new(0, 3, 0)).expect("bloque");
        let node = block
            .read()
            .expect("lock")
            .get_node(V3S::new(4, 13, 4)) // local del bloque (0,3,0): y-48
            .expect("nodo");
        assert_eq!(
            node.content(),
            lworldgen::ID_AIR,
            "el timer (0.05 s) no debe disparar con 0.02 s transcurridos"
        );

        // Un tick que supera el delay dispara on_timer → marker en (4,61,4).
        mods.tick(&mut world, 0.1);
        let marker_id = world
            .contents()
            .find_by_name("marker")
            .expect("marker registrado")
            .0;
        let block = world.map().get_block(V3S::new(0, 3, 0)).expect("bloque");
        let node = block
            .read()
            .expect("lock")
            .get_node(V3S::new(4, 13, 4)) // local del bloque (0,3,0): y-48
            .expect("nodo");
        assert_eq!(
            node.content(),
            marker_id,
            "on_timer debió colocar el marker"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commands_without_capability_are_denied_by_the_vm() {
        // Primera barrera (VM): un mod SIN node_edit no puede encolar
        // SetNode. El objetivo es (4,60,4) —aire garantizado (y=60 > altura
        // máx 56) dentro del bloque (0,3,0) generado—: si el VM dejara
        // pasar la orden, apply_local_edit la colocaría (celda de aire +
        // piedra registrada) y el test lo cazaría.
        let dir = temp_dir("no-cap");
        write_test_mod(
            &dir,
            "observer",
            r##"name = "observer"
capabilities = ["generation", "server_log"]
scripts = ["init.luau"]
"##,
            r#"
return {
    on_generate = function(bx, by, bz)
        if bx == 0 and by == 3 and bz == 0 then
            host.command("set_node", 4, 60, 4, "stone")
            host.command("log", "observando")
        end
    end,
}
"#,
        );
        let mut world = empty_world();
        let gen = crate::solo::generator();
        let block = gen.generate_block(V3S::new(0, 3, 0));
        world.apply_chunk(&(V3S::new(0, 3, 0), block));
        let mut mods = SoloMods::new(&dir, &mut world);
        mods.on_blocks_generated(&mut world, &[V3S::new(0, 3, 0)]);

        let block = world
            .map()
            .get_block(V3S::new(0, 3, 0))
            .expect("bloque (0,3,0)");
        let node = block
            .read()
            .expect("lock")
            .get_node(V3S::new(4, 12, 4)) // local del bloque (0,3,0): y-48
            .expect("nodo");
        assert_eq!(
            node.content(),
            lworldgen::ID_AIR,
            "el VM debe denegar el SetNode del mod sin node_edit"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_query_subset_get_time_works() {
        // Subset A2c de las consultas: GetTime responde el reloj compartido;
        // el resto, NotFound (documentado).
        let host = SoloModHost::new();
        host.time_bits().store(12.5f32.to_bits(), Ordering::Relaxed);
        assert_eq!(
            host.query("m", &ModQuery::GetTime),
            ModQueryResult::Time(12.5)
        );
        assert_eq!(
            host.query("m", &ModQuery::GetNode { pos: V3S::ZERO }),
            ModQueryResult::NotFound
        );
        // execute_command es un no-op documentado (lo drena SoloMods).
        assert!(host
            .execute_command(
                "m",
                ModCommand::Log {
                    message: "x".into()
                }
            )
            .is_ok());
    }

    #[test]
    fn example_mod_is_seeded_only_on_a_missing_dir() {
        let dir = std::env::temp_dir().join("landroid-seed-example-test");
        let _ = std::fs::remove_dir_all(&dir);

        // Directorio ausente → se siembra el mod de ejemplo.
        assert!(seed_example_mod(&dir), "primer arranque: se siembra");
        let mod_dir = dir.join("example");
        assert!(mod_dir.join("mod.toml").exists());
        assert!(mod_dir.join("init.luau").exists());
        let manifest = std::fs::read_to_string(mod_dir.join("mod.toml")).expect("leer");
        assert!(manifest.contains("name = \"example\""));
        assert!(manifest.contains("[contents.marker]"));

        // Segunda pasada (el directorio YA existe) → no se pisa nada.
        assert!(!seed_example_mod(&dir), "segundo arranque: no se pisa");
        // Y el mod sembrado carga de verdad en el registro.
        let mut world = empty_world();
        let mut mods = SoloMods::new(&dir, &mut world);
        assert_eq!(mods.registry.loaded_names(), vec!["example".to_string()]);
        // El contenido del mod de ejemplo está en el registro del mundo.
        assert!(world.contents().find_by_name("marker").is_some());
        mods.tick(&mut world, 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_mods_dir_is_never_touched_by_the_seed() {
        let dir = temp_dir("seed-untouched");
        // El propietario ya puso sus mods: el seed no crea nada encima.
        write_test_mod(
            &dir,
            "mios",
            "name = \"mios\"\nscripts = []\n",
            "return {}\n",
        );
        assert!(!seed_example_mod(&dir), "directorio existente: sin seed");
        assert!(!dir.join("example").exists());
        assert!(dir.join("mios").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hook_type_parsing_covers_documented_names() {
        // Fase 17: nombres documentados → HookType tipado; desconocidos →
        // None (el host los loguea e ignora).
        assert_eq!(parse_hook_type("physics_step"), Some(HookType::PhysicsStep));
        assert_eq!(parse_hook_type("on_step"), Some(HookType::PhysicsStep));
        assert_eq!(parse_hook_type("render_frame"), Some(HookType::RenderFrame));
        assert_eq!(
            parse_hook_type("chunk_generated"),
            Some(HookType::ChunkGenerated)
        );
        assert_eq!(parse_hook_type("node_changed"), Some(HookType::NodeChanged));
        assert_eq!(parse_hook_type("world_tick"), Some(HookType::WorldTick));
        assert_eq!(
            parse_hook_type("entity_damage"),
            Some(HookType::EntityDamage)
        );
        assert_eq!(
            parse_hook_type("day_night_cycle"),
            Some(HookType::DayNightCycle)
        );
        assert_eq!(parse_hook_type("WORLD_TICK"), Some(HookType::WorldTick));
        assert_eq!(parse_hook_type("nope"), None);
        // Round-trip: todo HookType tiene un nombre reconocible.
        for hook_type in [
            HookType::PhysicsStep,
            HookType::RenderFrame,
            HookType::ChunkGenerated,
            HookType::NodeChanged,
            HookType::WorldTick,
            HookType::EntityDamage,
            HookType::DayNightCycle,
        ] {
            assert!(
                parse_hook_type(hook_type_name(hook_type)).is_some(),
                "{hook_type:?} sin nombre reconocible"
            );
        }
    }

    #[test]
    fn engine_hooks_need_consent_and_unknown_hooks_are_ignored() {
        // Fase 17: con consentimiento el mod declara su hook; sin él el mod
        // entero se rechaza al cargar (capacidad peligrosa).
        let dir = temp_dir("hooks-consent");
        write_test_mod(
            &dir,
            "hooker",
            r##"name = "hooker"
capabilities = ["engine_hooks", "server_log"]
scripts = ["init.luau"]
"##,
            r#"
return {
    on_init = function()
        host.command("register_engine_hook", "world", "world_tick")
        host.command("register_engine_hook", "world", "nope")
    end,
}
"#,
        );
        let mut world = empty_world();
        let mods = SoloMods::new_with_consent(&dir, &mut world, true);
        assert_eq!(mods.hook_system().len(), 1, "hook válido registrado");
        assert_eq!(mods.hook_system().hooks_for(HookType::WorldTick).len(), 1);
        let mut world = empty_world();
        let mods = SoloMods::new_with_consent(&dir, &mut world, false);
        assert!(
            mods.hook_system().is_empty(),
            "sin consentimiento el mod peligroso no carga"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn placed_water_flows_and_spawns_bubbles() {
        // Fase 17: el agua colocada por edición entra en la simulación de
        // fluidos, cae en el tick a ritmo fijo y emite burbujas vinculadas.
        let mut world = empty_world();
        let gen = crate::solo::generator();
        let block = gen.generate_block(V3S::new(0, 3, 0));
        world.apply_chunk(&(V3S::new(0, 3, 0), block));
        let mut mods = SoloMods::new(&PathBuf::from("/no/existe"), &mut world);
        let water = world.contents().find_by_name("water").expect("water").0;
        let air = world.contents().find_by_name("air").expect("air").0;
        assert!(world.set_node_direct(V3S::new(4, 60, 4), water));
        mods.on_node_changed(&mut world, V3S::new(4, 60, 4), air.0, water.0, LOCAL_PLAYER);
        // Burbujas vinculadas al agua colocada (evento real).
        assert!(
            !mods.linked_particles_view().is_empty(),
            "el agua debe emitir burbujas vinculadas"
        );
        // Tick más largo que FLUID_TICK_INTERVAL: la simulación corre.
        mods.tick(&mut world, FLUID_TICK_INTERVAL + 0.05);
        assert_eq!(
            world.node_content_at(V3S::new(4, 59, 4)),
            Some(water),
            "el agua debe caer a la celda de aire de abajo"
        );
        assert_eq!(
            world.node_content_at(V3S::new(4, 60, 4)),
            Some(air),
            "el origen queda eliminado"
        );
        // El agua no daña por contacto.
        assert_eq!(mods.take_fluid_damage(), 0);
    }

    #[test]
    fn worldgen_decoration_from_manifest_is_generated() {
        // Fase 17: la decoración declarada en [worldgen] del manifiesto se
        // aplica al chunk generado (chance 1.0 → siempre sobre la
        // superficie, pisando solo aire).
        let dir = temp_dir("worldgen-deco");
        write_test_mod(
            &dir,
            "deco",
            r##"name = "deco"
capabilities = ["node_edit", "generation", "server_log"]
scripts = ["init.luau"]

[contents.marker]
color = "#00ff00"

[worldgen.pebble]
kind = "decoration"
node = "marker"
chance = 1.0
max_per_chunk = 1
"##,
            "return {}\n",
        );
        let mut world = empty_world();
        let gen = crate::solo::generator();
        let block = gen.generate_block(V3S::new(0, 2, 0));
        world.apply_chunk(&(V3S::new(0, 2, 0), block));
        let mut mods = SoloMods::new(&dir, &mut world);
        mods.on_blocks_generated(&mut world, &[V3S::new(0, 2, 0)]);
        let marker = world.contents().find_by_name("marker").expect("marker").0;
        let block = world.map().get_block(V3S::new(0, 2, 0)).expect("bloque");
        let guard = block.read().expect("lock");
        let placed = guard
            .nodes()
            .iter()
            .filter(|n| n.content() == marker)
            .count();
        assert!(placed >= 1, "la decoración de worldgen debió aparecer");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mod_content_entries_assign_ids_and_resolve_drops() {
        // La pre-asignación espeja a lserver: ids tras worldgen, drops por
        // nombre (hacia delante) y duplicados cedidos.
        let mut existing = ContentDefinitions::new();
        lworldgen::register_contents(&mut existing).expect("worldgen");
        let manifests = vec![ModManifest::from_toml(
            r##"
name = "test"
scripts = []

[contents.a]
color = "#112233"

[contents.b]
color = "#445566"
drops = "a"
solid = false
"##,
        )
        .expect("manifiesto")];
        let entries = mod_content_entries(&manifests, &existing);
        assert_eq!(entries.len(), 2);
        let (a, b) = (&entries[0], &entries[1]);
        assert_eq!((a.name.as_str(), b.name.as_str()), ("a", "b"));
        assert!(a.id > 19, "ids tras worldgen (10..=19): a={}", a.id);
        assert_eq!(b.drops, Some(a.id), "drop hacia delante resuelto");
        assert_eq!(b.color, [0x44, 0x55, 0x66]);
        assert!(!b.solid);
        assert_eq!(b.drawtype, "solid");
    }
}
