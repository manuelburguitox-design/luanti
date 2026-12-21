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
use lmap::timers::NodeTimers;
use lmods::api::{FormDef, FormId, ModCommand, ModEvent, ModQuery, ModQueryResult, UiElementId};
use lmods::luau::LuauRuntime;
use lmods::manifest::ModManifest;
use lmods::registry::ModRegistry;
use lmods::runtime::ModHostAccess;
use lmods::visual::{CameraView, LiveParticle, VisualState};
use lmods::watcher::{ModWatcher, DEFAULT_POLL_INTERVAL};
use lphys::{Body, MoveInput, PhysicsConfig, SolidProvider};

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
    /// Engine hooks registrados por mods con capacidad `engine_hooks`:
    /// subsistema → lista de nombres de hook (p. ej. "physics" → ["on_step"]).
    /// El host los despacha como [`ModEvent::EngineHook`] durante el tick.
    engine_hooks: BTreeMap<String, Vec<String>>,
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

impl SoloMods {
    /// Carga los mods de `mods_dir` sobre `world` (ver la cabecera: carga →
    /// contenido de mods → `Init` → drenaje). Un directorio ausente/ilegible
    /// o un mod roto se loguean y el mundo sigue sin mods (nunca falla).
    pub fn new(mods_dir: &Path, world: &mut WorldState) -> Self {
        let host = SoloModHost::new();
        let time_bits = host.time_bits();
        let mut registry = ModRegistry::new(Arc::new(LuauRuntime::new()), Arc::new(host), mods_dir);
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
            engine_hooks: BTreeMap::new(),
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
        // Ola A3: despacha los hooks de motor registrados (física, movimiento,
        // IA, render, cámara, partículas, audio, input) a los mods con
        // capacidad `engine_hooks`. Cada mod recibe un `ModEvent::EngineHook`
        // por cada hook que haya registrado; el mod puede responder encolando
        // comandos (set_physics, set_entity_velocity, …) que se drenan tras
        // este bucle.
        for (subsystem, hooks) in &self.engine_hooks {
            for hook in hooks {
                if let Err(err) = self.registry.dispatch_event(&ModEvent::EngineHook {
                    subsystem: subsystem.clone(),
                    hook: hook.clone(),
                    target: None,
                }) {
                    tracing::warn!(%subsystem, %hook, %err, "landroid: errores despachando ModEvent::EngineHook");
                }
            }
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

    /// Hooks de motor registrados (subsistema → hooks), para que el host
    /// ([`crate::app::App`] o `lserver`) los invoque en los puntos de
    /// integración del subsistema correspondiente.
    #[must_use]
    pub fn engine_hooks(&self) -> &BTreeMap<String, Vec<String>> {
        &self.engine_hooks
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
                    self.engine_hooks
                        .entry(subsystem.clone())
                        .or_default()
                        .push(hook.clone());
                    tracing::debug!(
                        mod = %mod_name,
                        %subsystem,
                        %hook,
                        "landroid: engine hook registrado (modo solo)"
                    );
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
