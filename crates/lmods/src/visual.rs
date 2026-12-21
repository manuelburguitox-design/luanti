//! Estado visual del host (ola A4, capa visual 2): los cinco registros
//! (texturas/materiales, modelos, partículas, formularios UI y cámaras) más
//! la simulación determinista de partículas y el avance de secuencias de
//! cámara.
//!
//! # Papel en la arquitectura
//!
//! Los scripts de mods **no tocan** los registros ni la GPU: encolan
//! [`ModCommand`]s visuales que el host aplica con [`VisualState::apply`]
//! (validación → registro → evento). [`VisualState::tick`] avanza las
//! partículas y las cámaras (secuencias cinemáticas y vínculo a entidad) y
//! devuelve los eventos generados ([`ModEvent::ParticleEmitted`],
//! [`ModEvent::CameraMoved`]) para que el host los despache a los mods.
//!
//! Lo comparten `lserver` (detrás de `Mutex` en su estado compartido) y
//! `landroid` (en [`SoloMods`](https://docs.rs/landroid)): la lógica vive
//! aquí, en `lmods`, y es pura/testeable en host.
//!
//! # Render en el modo solo
//!
//! `landroid` consume [`VisualState::active_camera_view`] (cámara de mod
//! aplicada a la vista), [`VisualState::live_particles`] (partículas
//! proyectadas al overlay 2D) y [`VisualState::active_forms`] (formularios
//! dibujados con la fuente bitmap). Texturas y modelos se registran y
//! validan aquí; el muestreo de texturas/UVs en GPU es trabajo de la fase
//! 11 (el pipeline de chunks de `lrender` aún no tiene sampler).

use glam::{Quat, Vec3};

use lcore::V3F;

use crate::api::{
    CameraId, CameraMode, CameraState, EmitterDef, EmitterId, EmitterType, FormDef, ModCommand,
    ModEvent, ModelDef, ModelFormat, ParticlePack, TexturePack,
};

use lcamera::CameraRegistry;
use lmodels::ModelRegistry;
use lparticles::ParticleRegistry;
use ltextures::TextureRegistry;
use luiform::UiRegistry;

/// Tope global de partículas vivas en el host (defensa contra emisores
/// abusivos: por encima se dejan de emitir hasta que mueran partículas).
pub const MAX_LIVE_PARTICLES: usize = 4096;

/// Tope de eventos visuales pendientes en la cola del host (los eventos que
/// exceden el tope se descartan; el tick siguiente vuelve a emitir).
pub const MAX_VISUAL_EVENTS: usize = 256;

/// Tope de partículas nuevas por tick que generan evento
/// [`ModEvent::ParticleEmitted`] (evita inundar la cola de comandos de los
/// mods con emisores de tasa alta; las partículas se simulan igual).
pub const MAX_EMIT_EVENTS_PER_TICK: usize = 64;

/// Semilla fija del generador determinista de la simulación de partículas.
const PARTICLE_RNG_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// Partícula viva simulada por el host (instantánea de solo lectura para el
/// render). `color[3]` ya incluye el desvanecido por vida.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveParticle {
    /// Emisor que la creó.
    pub emitter: EmitterId,
    /// Posición en el mundo (bloques).
    pub position: [f32; 3],
    /// Color RGBA (0..1; alfa con fade-out lineal por edad).
    pub color: [f32; 4],
    /// Tamaño en bloques (lado del quad).
    pub size: f32,
    /// Edad en segundos.
    pub age: f32,
    /// Vida total en segundos.
    pub life: f32,
}

/// Instantánea plana de la cámara activa de mod (sin tipos de `glam` para
/// que el frontend no necesite depender de la librería de matemáticas).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraView {
    /// Posición de la cámara en el mundo (bloques).
    pub position: [f32; 3],
    /// Rotación como cuaternión `[x, y, z, w]`.
    pub rotation: [f32; 4],
    /// Campo de visión vertical en grados.
    pub fov_deg: f32,
    /// Plano near.
    pub near: f32,
    /// Plano far.
    pub far: f32,
    /// Modo de cámara.
    pub mode: CameraMode,
    /// ¿Vinculada a una entidad?
    pub bound_to_entity: bool,
    /// ¿Secuencia cinemática activa?
    pub sequence_active: bool,
}

/// Partícula en simulación (incluye velocidad y fuerzas; no se expone).
#[derive(Clone, Copy, Debug)]
struct SimParticle {
    emitter: EmitterId,
    position: Vec3,
    velocity: Vec3,
    color: [f32; 4],
    size: f32,
    gravity: f32,
    friction: f32,
    age: f32,
    life: f32,
}

/// Estado visual completo del host (registros + simulación).
#[derive(Clone, Debug)]
pub struct VisualState {
    textures: TextureRegistry,
    models: ModelRegistry,
    particles: ParticleRegistry,
    ui: UiRegistry,
    cameras: CameraRegistry,
    /// Cámara de mod que manda sobre la vista del jugador: la PRIMERA
    /// cámara creada con `CreateCamera` (las demás existen en el registro
    /// pero no se aplican al render; regla simple y determinista).
    active_camera: Option<CameraId>,
    /// Acumulador fraccionario de emisión por emisor (`emitter_id`, resto).
    emit_accum: Vec<(EmitterId, f32)>,
    /// Partículas vivas simuladas.
    live: Vec<SimParticle>,
    /// Eventos generados pendientes de despachar a los mods.
    events: Vec<ModEvent>,
    /// Reloj de simulación en segundos.
    time: f64,
    /// Estado del generador determinista (xorshift64*).
    rng: u64,
    /// WGSL del efecto de post-proceso activo (capa 3), si hay alguno.
    /// `None` = passthrough (la escena se muestra sin modificar).
    postprocess_wgsl: Option<String>,
}

impl Default for VisualState {
    fn default() -> Self {
        Self::new()
    }
}

impl VisualState {
    /// Estado visual vacío (sin registros ni partículas).
    #[must_use]
    pub fn new() -> Self {
        Self {
            textures: TextureRegistry::new(),
            models: ModelRegistry::new(),
            particles: ParticleRegistry::new(),
            ui: UiRegistry::new(),
            cameras: CameraRegistry::new(),
            active_camera: None,
            emit_accum: Vec::new(),
            live: Vec::new(),
            events: Vec::new(),
            time: 0.0,
            rng: PARTICLE_RNG_SEED,
            postprocess_wgsl: None,
        }
    }

    // -- Accesos de solo lectura -------------------------------------------

    /// Registro de texturas y materiales.
    #[must_use]
    pub fn textures(&self) -> &TextureRegistry {
        &self.textures
    }

    /// Registro de modelos 3D y animaciones.
    #[must_use]
    pub fn models(&self) -> &ModelRegistry {
        &self.models
    }

    /// Registro de partículas (packs y emisores activos).
    #[must_use]
    pub fn particles(&self) -> &ParticleRegistry {
        &self.particles
    }

    /// Registro de formularios UI.
    #[must_use]
    pub fn ui(&self) -> &UiRegistry {
        &self.ui
    }

    /// Registro de cámaras y secuencias.
    #[must_use]
    pub fn cameras(&self) -> &CameraRegistry {
        &self.cameras
    }

    /// Reloj de simulación acumulado (segundos).
    #[must_use]
    pub fn time(&self) -> f64 {
        self.time
    }

    /// Cámara de mod activa (la primera creada), si hay alguna.
    #[must_use]
    pub fn active_camera(&self) -> Option<&CameraState> {
        let id = self.active_camera.as_ref()?;
        self.cameras.get_camera(id.clone())
    }

    /// Instantánea plana de la cámara activa para el render.
    #[must_use]
    pub fn active_camera_view(&self) -> Option<CameraView> {
        let camera = self.active_camera()?;
        Some(CameraView {
            position: [camera.position.x, camera.position.y, camera.position.z],
            rotation: [
                camera.rotation.x,
                camera.rotation.y,
                camera.rotation.z,
                camera.rotation.w,
            ],
            fov_deg: camera.projection.fov_deg,
            near: camera.projection.near,
            far: camera.projection.far,
            mode: camera.mode,
            bound_to_entity: camera.target_entity.is_some(),
            sequence_active: camera.active_sequence.is_some(),
        })
    }

    /// WGSL del efecto de post-proceso activo (capa 3), si hay alguno.
    /// `None` = passthrough (la escena se muestra sin modificar).
    #[must_use]
    pub fn postprocess_wgsl(&self) -> Option<&str> {
        self.postprocess_wgsl.as_deref()
    }

    /// Formularios abiertos para `player` (en orden de apertura, sin
    /// duplicados), resueltos a su definición.
    #[must_use]
    pub fn active_forms(&self, player: &str) -> Vec<&FormDef> {
        let ids = self.ui.list_active_for_player(player);
        let mut seen: Vec<crate::api::FormId> = Vec::new();
        let mut forms = Vec::new();
        for id in ids {
            if seen.contains(&id) {
                continue;
            }
            if let Some(form) = self.ui.get_form(id.clone()) {
                seen.push(id);
                forms.push(form);
            }
        }
        forms
    }

    /// Instantánea de las partículas vivas (para el render). El alfa de
    /// `color[3]` ya refleja el desvanecido lineal por edad.
    #[must_use]
    pub fn live_particles(&self) -> Vec<LiveParticle> {
        self.live
            .iter()
            .map(|p| {
                let fade = if p.life > 0.0 {
                    (1.0 - p.age / p.life).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                LiveParticle {
                    emitter: p.emitter,
                    position: [p.position.x, p.position.y, p.position.z],
                    color: [p.color[0], p.color[1], p.color[2], p.color[3] * fade],
                    size: p.size,
                    age: p.age,
                    life: p.life,
                }
            })
            .collect()
    }

    /// Retira y devuelve los eventos visuales pendientes de despacho.
    pub fn take_events(&mut self) -> Vec<ModEvent> {
        std::mem::take(&mut self.events)
    }

    // -- Aplicación de comandos --------------------------------------------

    /// Aplica un comando visual (validación + registro + evento).
    ///
    /// Devuelve `None` si el comando NO es de la capa visual (el llamador
    /// sigue con su match normal); `Some(Ok(()))` si se aplicó;
    /// `Some(Err(mensaje))` si la definición es inválida (no se muta el
    /// registro en ese caso).
    pub fn apply(&mut self, cmd: &ModCommand) -> Option<Result<(), String>> {
        let result = match cmd {
            ModCommand::SetTexturePack { pack } => self.apply_texture_pack(pack),
            ModCommand::SetModel { model } => self.apply_model(model),
            ModCommand::SetParticlePack { pack } => self.apply_particle_pack(pack),
            ModCommand::SetUiForm { form } => self.apply_form(form),
            ModCommand::CreateCamera {
                id,
                mode,
                projection,
            } => self.apply_create_camera(id, *mode, *projection),
            ModCommand::UpdateCamera {
                id,
                position,
                rotation,
            } => self.apply_update_camera(id, *position, *rotation),
            ModCommand::BindCameraToEntity {
                id,
                entity,
                distance,
            } => self.apply_bind_camera(id, entity, *distance),
            ModCommand::RegisterCameraSequence { sequence } => self
                .cameras
                .register_sequence(sequence.clone())
                .map_err(|error| error.to_string()),
            ModCommand::StartCameraSequence { id, sequence_name } => {
                match self.cameras.start_sequence(id.clone(), sequence_name) {
                    Ok(()) => {
                        self.push_event(ModEvent::CameraMoved { id: id.clone() });
                        Ok(())
                    }
                    Err(error) => Err(error.to_string()),
                }
            }
            ModCommand::SpawnEmitter { def } => self.apply_spawn_emitter(def),
            ModCommand::RemoveEmitter { id } => match self.particles.remove_emitter(*id) {
                Ok(()) => {
                    self.emit_accum.retain(|(emitter, _)| emitter != id);
                    Ok(())
                }
                Err(error) => Err(error.to_string()),
            },
            ModCommand::OpenForm { form_id, player } => {
                if player.trim().is_empty() {
                    Err("open_form: player name must not be empty".into())
                } else if self.ui.list_active_for_player(player).contains(form_id) {
                    // Ya abierto para este jugador: idempotente (no duplica el
                    // dibujo ni apila entradas).
                    Ok(())
                } else {
                    self.ui
                        .open_form(form_id.clone(), player.clone())
                        .map_err(|error| error.to_string())
                }
            }
            ModCommand::CloseForm { form_id, player } => self
                .ui
                .close_form(form_id.clone(), player)
                .map_err(|error| error.to_string()),
            ModCommand::SetPostprocessEffect { wgsl } => {
                // Fase 11/17: vacío/espacios LIMPIA el efecto (el host
                // restaura el passthrough); cualquier otro WGSL se retiene
                // tal cual (la validación real con naga la hace el host al
                // aplicarlo en `lrender`).
                let trimmed = wgsl.trim();
                self.postprocess_wgsl = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
                Ok(())
            }
            _ => return None,
        };
        Some(result)
    }

    fn push_event(&mut self, event: ModEvent) {
        if self.events.len() < MAX_VISUAL_EVENTS {
            self.events.push(event);
        }
    }

    fn apply_texture_pack(&mut self, pack: &TexturePack) -> Result<(), String> {
        if pack.id.0.trim().is_empty() {
            return Err("texture pack id must not be empty".into());
        }
        let mut known: Vec<crate::api::TextureId> = self.textures.list_texture_ids();
        for entry in &pack.entries {
            if entry.id.0.trim().is_empty() {
                return Err("texture id must not be empty".into());
            }
            if known.contains(&entry.id) {
                return Err(format!("duplicate texture id '{}'", entry.id.0));
            }
            let bytes_per_pixel: u64 = match entry.format {
                crate::api::PixelFormat::Rgba8 => 4,
                crate::api::PixelFormat::Rgba16F => 8,
                crate::api::PixelFormat::Rgba32F => 16,
            };
            let expected =
                u64::from(entry.size.width) * u64::from(entry.size.height) * bytes_per_pixel;
            if entry.size.width == 0 || entry.size.height == 0 {
                return Err(format!(
                    "texture '{}' has invalid dimensions {}x{}",
                    entry.id.0, entry.size.width, entry.size.height
                ));
            }
            if entry.data.len() as u64 != expected {
                return Err(format!(
                    "texture '{}' has {} bytes, expected {} ({}x{} {:?})",
                    entry.id.0,
                    entry.data.len(),
                    expected,
                    entry.size.width,
                    entry.size.height,
                    entry.format
                ));
            }
            known.push(entry.id.clone());
        }
        for (name, material) in &pack.materials {
            if name.trim().is_empty() {
                return Err("material name must not be empty".into());
            }
            for (label, texture) in [
                ("base_texture", &material.base_texture),
                ("normal_texture", &material.normal_texture),
                ("emissive_texture", &material.emissive_texture),
            ] {
                if let Some(texture) = texture {
                    if !known.contains(texture) {
                        return Err(format!(
                            "material '{name}' references unknown {label} '{}'",
                            texture.0
                        ));
                    }
                }
            }
            if !material.base_color.iter().all(|c| c.is_finite())
                || !material.alpha.is_finite()
                || !material.anim_fps.is_finite()
            {
                return Err(format!("material '{name}' has non-finite parameters"));
            }
        }
        self.textures
            .register_pack(pack.clone())
            .map_err(|error| error.to_string())?;
        self.push_event(ModEvent::TextureLoaded {
            pack: pack.id.clone(),
        });
        Ok(())
    }

    fn apply_model(&mut self, model: &ModelDef) -> Result<(), String> {
        validate_model(model)?;
        self.models
            .register_model(model.clone())
            .map_err(|error| error.to_string())?;
        self.push_event(ModEvent::ModelLoaded {
            id: model.id.clone(),
        });
        Ok(())
    }

    fn apply_particle_pack(&mut self, pack: &ParticlePack) -> Result<(), String> {
        if pack.id.0.trim().is_empty() {
            return Err("particle pack id must not be empty".into());
        }
        for emitter in &pack.emitters {
            validate_emitter(emitter)?;
        }
        self.particles
            .register_pack(pack.clone())
            .map_err(|error| error.to_string())
    }

    fn apply_form(&mut self, form: &FormDef) -> Result<(), String> {
        validate_form(form)?;
        self.ui
            .register_form(form.clone())
            .map_err(|error| error.to_string())
    }

    fn apply_create_camera(
        &mut self,
        id: &CameraId,
        mode: CameraMode,
        projection: crate::api::ProjectionDef,
    ) -> Result<(), String> {
        if id.0.trim().is_empty() {
            return Err("camera id must not be empty".into());
        }
        if !projection.fov_deg.is_finite()
            || !projection.near.is_finite()
            || !projection.far.is_finite()
            || !projection.aspect_ratio.is_finite()
            || projection.aspect_ratio <= 0.0
        {
            return Err("invalid camera projection (non-finite or aspect <= 0)".into());
        }
        self.cameras
            .create_camera(id.clone(), mode, projection)
            .map_err(|error| error.to_string())?;
        if self.active_camera.is_none() {
            self.active_camera = Some(id.clone());
        }
        Ok(())
    }

    fn apply_update_camera(
        &mut self,
        id: &CameraId,
        position: V3F,
        rotation: [f32; 4],
    ) -> Result<(), String> {
        let position = Vec3::new(position.x, position.y, position.z);
        if !position.is_finite() {
            return Err("update_camera: position must be finite".into());
        }
        let rotation = normalize_quat(rotation, "update_camera")?;
        self.cameras
            .update_camera_state(id.clone(), position, rotation)
            .map_err(|error| error.to_string())?;
        self.push_event(ModEvent::CameraMoved { id: id.clone() });
        Ok(())
    }

    fn apply_bind_camera(
        &mut self,
        id: &CameraId,
        entity: &str,
        distance: f32,
    ) -> Result<(), String> {
        if entity.trim().is_empty() {
            return Err("bind_camera_to_entity: entity must not be empty".into());
        }
        if !distance.is_finite() || distance < 0.0 {
            return Err("bind_camera_to_entity: distance must be finite and >= 0".into());
        }
        self.cameras
            .bind_to_entity(id.clone(), entity.to_string(), distance)
            .map_err(|error| error.to_string())?;
        self.push_event(ModEvent::CameraMoved { id: id.clone() });
        Ok(())
    }

    fn apply_spawn_emitter(&mut self, def: &EmitterDef) -> Result<(), String> {
        validate_emitter(def)?;
        let id = self
            .particles
            .spawn_emitter(def.clone())
            .map_err(|error| error.to_string())?;
        self.emit_accum.push((id, 0.0));
        Ok(())
    }

    // -- Simulación ---------------------------------------------------------

    fn next_unit(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        let value = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        ((value >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn next_signed(&mut self) -> f32 {
        self.next_unit() * 2.0 - 1.0
    }

    /// Avanza la simulación `dtime` segundos: secuencias de cámara, cámaras
    /// vinculadas a entidades y partículas (emisión + integración). Devuelve
    /// los eventos generados en este tick (además de los ya pendientes de
    /// `apply`, que también se drenan aquí).
    ///
    /// `entities` es la lista `(nombre, posición en pies)` de las entidades
    /// actuales (el jugador local incluido si el host lo desea): las cámaras
    /// con `bind_to_entity` y los emisores con `attach_entity` la consultan.
    pub fn tick(&mut self, dtime: f32, entities: &[(String, [f32; 3])]) -> Vec<ModEvent> {
        let dt = if dtime.is_finite() && dtime > 0.0 {
            dtime
        } else {
            0.0
        };
        self.time += f64::from(dt);
        if dt > 0.0 {
            self.tick_cameras(dt, entities);
            self.tick_particles(dt, entities);
        }
        self.take_events()
    }

    fn tick_cameras(&mut self, dt: f32, entities: &[(String, [f32; 3])]) {
        let ids = self.cameras.list_cameras();
        for id in ids {
            let Ok(active) = self.cameras.advance_sequence(&id, dt) else {
                continue;
            };
            if active {
                self.push_event(ModEvent::CameraMoved { id: id.clone() });
            }
            let Some(camera) = self.cameras.get_camera(id.clone()) else {
                continue;
            };
            let sequence_active = camera.active_sequence.is_some();
            let target_entity = camera.target_entity.clone();
            let rotation = camera.rotation;
            let position = camera.position;
            let distance = if camera.target_distance.is_finite() {
                camera.target_distance.max(0.0)
            } else {
                5.0
            };
            if sequence_active {
                continue;
            }
            let Some(entity) = target_entity else {
                continue;
            };
            let Some((_, entity_pos)) = entities.iter().find(|(name, _)| *name == entity) else {
                continue;
            };
            let forward = rotation * Vec3::new(0.0, 0.0, -1.0);
            let target = Vec3::new(entity_pos[0], entity_pos[1] + 1.6, entity_pos[2]);
            let desired = target - forward * distance;
            if (position - desired).length_squared() > 1e-8
                && self
                    .cameras
                    .update_camera_state(id.clone(), desired, rotation)
                    .is_ok()
            {
                self.push_event(ModEvent::CameraMoved { id });
            }
        }
    }

    fn tick_particles(&mut self, dt: f32, entities: &[(String, [f32; 3])]) {
        // Integración de partículas existentes.
        for particle in &mut self.live {
            particle.velocity.y += particle.gravity * dt;
            let drag = (1.0 - particle.friction.clamp(0.0, 10.0) * dt).clamp(0.0, 1.0);
            particle.velocity *= drag;
            particle.position += particle.velocity * dt;
            particle.age += dt;
        }
        self.live.retain(|particle| particle.age < particle.life);

        // Emisión de los emisores activos.
        let active: Vec<(EmitterId, EmitterDef)> = self
            .particles
            .list_active_emitters()
            .into_iter()
            .filter_map(|id| self.particles.get_emitter(id).map(|def| (id, def.clone())))
            .collect();
        let mut emit_events = 0usize;
        for (emitter_id, def) in active {
            if !def.rate.is_finite() || def.rate <= 0.0 {
                continue;
            }
            let base = emitter_base(&def, entities);
            let rotation = def.rotation.normalize();
            let accumulator_index =
                match self.emit_accum.iter().position(|(id, _)| *id == emitter_id) {
                    Some(index) => index,
                    None => {
                        self.emit_accum.push((emitter_id, 0.0));
                        self.emit_accum.len() - 1
                    }
                };
            self.emit_accum[accumulator_index].1 += def.rate * dt;
            let mut alive_for_emitter = self
                .live
                .iter()
                .filter(|particle| particle.emitter == emitter_id)
                .count();
            let max_for_emitter = def.max_particles as usize;
            while self.emit_accum[accumulator_index].1 >= 1.0 {
                if alive_for_emitter >= max_for_emitter || self.live.len() >= MAX_LIVE_PARTICLES {
                    self.emit_accum[accumulator_index].1 =
                        self.emit_accum[accumulator_index].1.min(0.999);
                    break;
                }
                self.emit_accum[accumulator_index].1 -= 1.0;
                if let Some(particle) = self.spawn_particle(emitter_id, &def, base, rotation) {
                    self.live.push(particle);
                    alive_for_emitter += 1;
                    if emit_events < MAX_EMIT_EVENTS_PER_TICK {
                        emit_events += 1;
                        self.push_event(ModEvent::ParticleEmitted { id: emitter_id });
                    }
                }
            }
        }
    }

    fn spawn_particle(
        &mut self,
        emitter_id: EmitterId,
        def: &EmitterDef,
        base: Vec3,
        rotation: Quat,
    ) -> Option<SimParticle> {
        let props = &def.initial_props;
        let variance = &def.variance;
        let offset = match def.emitter_type {
            EmitterType::Sphere => {
                let dir = Vec3::new(self.next_signed(), self.next_signed(), self.next_signed());
                let dir = if dir.length_squared() > 1e-12 {
                    dir.normalize()
                } else {
                    Vec3::Y
                };
                let radius = variance.position.length().max(0.0) * self.next_unit();
                props.position + dir * radius
            }
            EmitterType::Point | EmitterType::Box | EmitterType::Trail => {
                props.position
                    + Vec3::new(
                        variance.position.x * self.next_signed(),
                        variance.position.y * self.next_signed(),
                        variance.position.z * self.next_signed(),
                    )
            }
        };
        let jitter = Vec3::new(
            variance.velocity.x * self.next_signed(),
            variance.velocity.y * self.next_signed(),
            variance.velocity.z * self.next_signed(),
        );
        let velocity = rotation * props.velocity + jitter;
        let color = [
            (props.color[0] + variance.color[0] * self.next_signed()).clamp(0.0, 1.0),
            (props.color[1] + variance.color[1] * self.next_signed()).clamp(0.0, 1.0),
            (props.color[2] + variance.color[2] * self.next_signed()).clamp(0.0, 1.0),
            props.color[3].clamp(0.0, 1.0),
        ];
        let size = (props.size + variance.size * self.next_signed()).max(0.0);
        let mut life = props.life_sec + variance.life_sec * self.next_signed();
        if props.max_life_sec.is_finite() && props.max_life_sec > 0.0 {
            life = life.min(props.max_life_sec);
        }
        if !life.is_finite() || life <= 1e-3 {
            return None;
        }
        Some(SimParticle {
            emitter: emitter_id,
            position: base + offset,
            velocity,
            color,
            size,
            gravity: props.gravity,
            friction: props.friction,
            age: 0.0,
            life,
        })
    }
}

/// Posición base de un emisor: entidad atada > nodo atado > posición fija.
fn emitter_base(def: &EmitterDef, entities: &[(String, [f32; 3])]) -> Vec3 {
    if let Some(name) = &def.attach_entity {
        if let Some((_, pos)) = entities.iter().find(|(entity, _)| entity == name) {
            return Vec3::new(pos[0], pos[1], pos[2]);
        }
    }
    if let Some((x, y, z)) = def.attach_node {
        return Vec3::new(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5);
    }
    def.position
}

fn normalize_quat(rotation: [f32; 4], what: &str) -> Result<Quat, String> {
    let quat = Quat::from_xyzw(rotation[0], rotation[1], rotation[2], rotation[3]);
    if !quat.is_finite() || quat.length_squared() < 1e-12 {
        return Err(format!(
            "{what}: rotation must be a non-zero finite quaternion [x, y, z, w]"
        ));
    }
    Ok(quat.normalize())
}

fn validate_emitter(def: &EmitterDef) -> Result<(), String> {
    if !def.rate.is_finite() || def.rate < 0.0 {
        return Err("emitter rate must be finite and >= 0".into());
    }
    if def.max_particles == 0 {
        return Err("emitter max_particles must be >= 1".into());
    }
    if !def.position.is_finite()
        || !def.rotation.is_finite()
        || def.rotation.length_squared() < 1e-12
    {
        return Err("emitter position/rotation must be finite (non-zero quaternion)".into());
    }
    let props = &def.initial_props;
    if !props.position.is_finite()
        || !props.velocity.is_finite()
        || !props.color.iter().all(|c| c.is_finite())
        || !props.size.is_finite()
        || !props.life_sec.is_finite()
        || !props.max_life_sec.is_finite()
        || !props.gravity.is_finite()
        || !props.friction.is_finite()
    {
        return Err("emitter initial_props must be finite".into());
    }
    if props.size < 0.0 {
        return Err("emitter initial_props.size must be >= 0".into());
    }
    if props.life_sec <= 0.0 {
        return Err("emitter initial_props.life_sec must be > 0".into());
    }
    let variance = &def.variance;
    if !variance.position.is_finite()
        || !variance.velocity.is_finite()
        || !variance.color.iter().all(|c| c.is_finite())
        || !variance.size.is_finite()
        || !variance.life_sec.is_finite()
    {
        return Err("emitter variance must be finite".into());
    }
    if variance.position.x < 0.0 || variance.position.y < 0.0 || variance.position.z < 0.0 {
        return Err("emitter variance.position components must be >= 0".into());
    }
    Ok(())
}

fn validate_model(model: &ModelDef) -> Result<(), String> {
    if model.id.0.trim().is_empty() {
        return Err("model id must not be empty".into());
    }
    if model.format == ModelFormat::Gltf || model.format == ModelFormat::Obj {
        // Formatos externos: el contenido se valida estructuralmente aquí;
        // el parseo real de glTF/OBJ llega con el render de modelos (fase 11).
    }
    if model.data.is_empty() {
        return Err("model data must not be empty".into());
    }
    for bone in &model.bones {
        if bone.name.trim().is_empty() {
            return Err("bone name must not be empty".into());
        }
        if !bone.bind_position.is_finite() || !bone.bind_scale.is_finite() {
            return Err(format!("bone '{}' has non-finite transform", bone.name));
        }
        if !bone.bind_rotation.is_finite() || bone.bind_rotation.length_squared() < 1e-12 {
            return Err(format!(
                "bone '{}' rotation must be a non-zero finite quaternion",
                bone.name
            ));
        }
    }
    for animation in &model.animations {
        if animation.id.0.trim().is_empty() || animation.name.trim().is_empty() {
            return Err("animation id/name must not be empty".into());
        }
        if !animation.duration_sec.is_finite() || animation.duration_sec < 0.0 {
            return Err(format!(
                "animation '{}' duration_sec must be finite and >= 0",
                animation.name
            ));
        }
        for (bone, frames) in &animation.frames_per_bone {
            if bone.trim().is_empty() {
                return Err("animation bone name must not be empty".into());
            }
            for frame in frames {
                if !frame.time_sec.is_finite()
                    || frame.time_sec < 0.0
                    || !frame.position.is_finite()
                    || !frame.scale.is_finite()
                    || !frame.rotation.is_finite()
                    || frame.rotation.length_squared() < 1e-12
                {
                    return Err(format!(
                        "animation '{}' has an invalid frame (non-finite or zero rotation)",
                        animation.name
                    ));
                }
            }
        }
    }
    if let Some([min, max]) = model.collision_box {
        if !min.is_finite() || !max.is_finite() {
            return Err("model collision_box must be finite".into());
        }
    }
    if model
        .lods
        .iter()
        .any(|(distance, _)| !distance.is_finite() || *distance < 0.0)
    {
        return Err("model lods must have finite non-negative distances".into());
    }
    Ok(())
}

fn validate_form(form: &FormDef) -> Result<(), String> {
    if form.id.0.trim().is_empty() {
        return Err("form id must not be empty".into());
    }
    if form.title.chars().count() > 256 {
        return Err("form title is too long (max 256 chars)".into());
    }
    validate_rect(&form.rect, "form rect")?;
    for element in &form.elements {
        if element.id.0.trim().is_empty() {
            return Err("UI element id must not be empty".into());
        }
        validate_rect(&element.rect, "element rect")?;
        for (label, color) in [
            ("bg_color", element.bg_color),
            ("text_color", element.text_color),
        ] {
            if ![color.r, color.g, color.b, color.a]
                .iter()
                .all(|c| c.is_finite())
            {
                return Err(format!("element '{}' {label} must be finite", element.id.0));
            }
        }
        if !element.initial_value.is_finite()
            || !element.min_value.is_finite()
            || !element.max_value.is_finite()
        {
            return Err(format!("element '{}' values must be finite", element.id.0));
        }
        if element.text.chars().count() > 256 {
            return Err(format!(
                "element '{}' text is too long (max 256 chars)",
                element.id.0
            ));
        }
        if element
            .tooltip
            .as_ref()
            .is_some_and(|tip| tip.chars().count() > 256)
        {
            return Err(format!(
                "element '{}' tooltip is too long (max 256 chars)",
                element.id.0
            ));
        }
    }
    Ok(())
}

fn validate_rect(rect: &crate::api::UiRect, what: &str) -> Result<(), String> {
    if ![rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|value| value.is_finite())
        || rect.width < 0.0
        || rect.height < 0.0
    {
        return Err(format!("{what} must be finite with non-negative size"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{
        AnimId, AnimSequence, BoneDef, BoneFrame, CameraKeyframe, CameraSequence, FormId,
        MaterialDef, PixelFormat, ProjectionDef, TextureEntry, TextureId, TexturePackId,
        TextureSize, UiColor, UiElementDef, UiElementId, UiElementType, UiRect,
    };
    use glam::quat;

    fn pack() -> TexturePack {
        TexturePack {
            id: TexturePackId("p".into()),
            entries: vec![TextureEntry {
                id: TextureId("stone".into()),
                size: TextureSize {
                    width: 2,
                    height: 2,
                },
                format: PixelFormat::Rgba8,
                data: vec![255; 2 * 2 * 4],
            }],
            materials: vec![(
                "stone_mat".into(),
                MaterialDef {
                    base_texture: Some(TextureId("stone".into())),
                    normal_texture: None,
                    emissive_texture: None,
                    base_color: [1.0, 1.0, 1.0, 1.0],
                    alpha: 1.0,
                    wrap_mode: crate::api::WrapMode::Repeat,
                    filter_mode: crate::api::FilterMode::Nearest,
                    animated: false,
                    anim_fps: 0.0,
                },
            )],
        }
    }

    fn model() -> ModelDef {
        ModelDef {
            id: crate::api::ModelId("crate".into()),
            format: ModelFormat::Dsl,
            data: b"box 1 1 1".to_vec(),
            bones: vec![BoneDef {
                name: "root".into(),
                parent: None,
                bind_position: Vec3::ZERO,
                bind_rotation: Quat::IDENTITY,
                bind_scale: Vec3::ONE,
            }],
            animations: vec![AnimSequence {
                id: AnimId("idle".into()),
                name: "Idle".into(),
                duration_sec: 1.0,
                frames_per_bone: vec![(
                    "root".into(),
                    vec![BoneFrame {
                        time_sec: 0.0,
                        position: Vec3::ZERO,
                        rotation: Quat::IDENTITY,
                        scale: Vec3::ONE,
                    }],
                )],
                looped: true,
            }],
            collision_box: None,
            lods: vec![],
        }
    }

    fn emitter(rate: f32) -> EmitterDef {
        EmitterDef {
            id: EmitterId(0),
            emitter_type: EmitterType::Point,
            position: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::IDENTITY,
            rate,
            initial_props: crate::api::ParticleProps {
                position: Vec3::ZERO,
                velocity: Vec3::new(0.0, 1.0, 0.0),
                color: [1.0, 0.5, 0.25, 1.0],
                size: 0.2,
                life_sec: 1.0,
                max_life_sec: 2.0,
                gravity: -10.0,
                friction: 0.0,
            },
            variance: crate::api::ParticleVariance {
                position: Vec3::ZERO,
                velocity: Vec3::ZERO,
                color: [0.0; 4],
                size: 0.0,
                life_sec: 0.0,
            },
            max_particles: 10,
            attach_entity: None,
            attach_node: None,
        }
    }

    fn form() -> FormDef {
        FormDef {
            id: FormId("panel".into()),
            title: "Panel".into(),
            rect: UiRect {
                x: 0.1,
                y: 0.1,
                width: 0.5,
                height: 0.4,
                relative: true,
            },
            elements: vec![UiElementDef {
                id: UiElementId("ok".into()),
                element_type: UiElementType::Button,
                rect: UiRect {
                    x: 0.2,
                    y: 0.3,
                    width: 0.2,
                    height: 0.1,
                    relative: true,
                },
                text: "OK".into(),
                texture: None,
                bg_color: UiColor {
                    r: 0.2,
                    g: 0.2,
                    b: 0.2,
                    a: 1.0,
                },
                text_color: UiColor {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
                interactive: true,
                initial_value: 0.0,
                min_value: 0.0,
                max_value: 1.0,
                tooltip: None,
            }],
            modal: true,
            closable: true,
        }
    }

    fn projection() -> ProjectionDef {
        ProjectionDef {
            fov_deg: 70.0,
            near: 0.1,
            far: 500.0,
            aspect_ratio: 1.0,
        }
    }

    #[test]
    fn non_visual_commands_return_none() {
        let mut state = VisualState::new();
        assert!(state
            .apply(&ModCommand::Log {
                message: "hi".into()
            })
            .is_none());
        assert!(state
            .apply(&ModCommand::Chat {
                message: "hi".into()
            })
            .is_none());
    }

    #[test]
    fn postprocess_effect_is_stored_and_exposed() {
        let mut state = VisualState::new();
        // Sin efecto activo: passthrough (el host dibuja la escena sin Post).
        assert_eq!(state.postprocess_wgsl(), None);
        // Fase 11 (capa 3): el comando es visual y retiene el WGSL resuelto.
        let wgsl = "@fragment fn fs_main() -> @location(0) vec4<f32> { \
                    return vec4<f32>(1.0, 0.5, 0.25, 1.0); }";
        assert_eq!(
            state.apply(&ModCommand::SetPostprocessEffect { wgsl: wgsl.into() }),
            Some(Ok(()))
        );
        assert_eq!(state.postprocess_wgsl(), Some(wgsl));
        // Fase 11/17: un WGSL vacío/espacios limpia el efecto (passthrough).
        assert_eq!(
            state.apply(&ModCommand::SetPostprocessEffect {
                wgsl: String::new()
            }),
            Some(Ok(()))
        );
        assert_eq!(state.postprocess_wgsl(), None);
        assert_eq!(
            state.apply(&ModCommand::SetPostprocessEffect { wgsl: "   ".into() }),
            Some(Ok(()))
        );
        assert_eq!(state.postprocess_wgsl(), None);
    }

    #[test]
    fn texture_pack_registers_validates_and_emits_event() {
        let mut state = VisualState::new();
        assert_eq!(
            state.apply(&ModCommand::SetTexturePack { pack: pack() }),
            Some(Ok(()))
        );
        assert!(state
            .textures()
            .get_texture(&TextureId("stone".into()))
            .is_some());
        assert!(state.textures().get_material("stone_mat").is_some());
        assert_eq!(
            state.take_events(),
            vec![ModEvent::TextureLoaded {
                pack: TexturePackId("p".into())
            }]
        );
        // Duplicado → error claro, sin evento nuevo.
        let duplicate = state.apply(&ModCommand::SetTexturePack { pack: pack() });
        assert!(duplicate.expect("visual").is_err());
        assert!(state.take_events().is_empty());
        // Tamaño de datos incoherente con las dimensiones.
        let mut bad = pack();
        bad.id = TexturePackId("bad".into());
        bad.entries[0].id = TextureId("bad_tex".into());
        bad.entries[0].data.truncate(3);
        bad.materials.clear();
        assert!(state
            .apply(&ModCommand::SetTexturePack { pack: bad })
            .expect("visual")
            .is_err());
        // Material que referencia una textura inexistente.
        let mut bad_mat = pack();
        bad_mat.id = TexturePackId("bad_mat".into());
        bad_mat.materials[0].1.base_texture = Some(TextureId("nope".into()));
        assert!(state
            .apply(&ModCommand::SetTexturePack { pack: bad_mat })
            .expect("visual")
            .is_err());
    }

    #[test]
    fn model_registers_and_validates() {
        let mut state = VisualState::new();
        assert_eq!(
            state.apply(&ModCommand::SetModel { model: model() }),
            Some(Ok(()))
        );
        assert_eq!(
            state.take_events(),
            vec![ModEvent::ModelLoaded {
                id: crate::api::ModelId("crate".into())
            }]
        );
        assert!(state
            .apply(&ModCommand::SetModel { model: model() })
            .expect("visual")
            .is_err());
        let mut bad = model();
        bad.id = crate::api::ModelId("bad".into());
        bad.data.clear();
        assert!(state
            .apply(&ModCommand::SetModel { model: bad })
            .expect("visual")
            .is_err());
    }

    #[test]
    fn particles_emit_simulate_and_expire() {
        let mut state = VisualState::new();
        let def = emitter(10.0);
        assert_eq!(
            state.apply(&ModCommand::SpawnEmitter { def: def.clone() }),
            Some(Ok(()))
        );
        assert_eq!(state.particles().list_active_emitters(), vec![EmitterId(0)]);
        // 0.5 s a 10/s → 5 partículas, 5 eventos ParticleEmitted.
        let events = state.tick(0.5, &[]);
        assert_eq!(events.len(), 5);
        assert!(events
            .iter()
            .all(|event| *event == ModEvent::ParticleEmitted { id: EmitterId(0) }));
        // Las recién emitidas nacen en la base del emisor (se integran en el
        // tick siguiente): todas en la base (y = 2.0), edad 0.
        let live = state.live_particles();
        assert_eq!(live.len(), 5);
        assert!(
            (live[0].position[1] - 2.0).abs() < 1e-3,
            "{:?}",
            live[0].position
        );
        // Dejar de emitir y dejar que caigan: la gravedad (-10) frena la
        // velocidad vertical inicial (+1) —tras 0.5 s vale 1 - 5 = -4— y las
        // hunde respecto a la base (2.0).
        assert_eq!(
            state.apply(&ModCommand::RemoveEmitter { id: EmitterId(0) }),
            Some(Ok(()))
        );
        assert!(state.particles().list_active_emitters().is_empty());
        let _ = state.tick(0.5, &[]);
        let live = state.live_particles();
        assert!(live[0].position[1] < 2.0, "{:?}", live[0].position);
        assert!(live[0].color[3] <= 1.0 && live[0].color[3] > 0.0);
        // Quitar un emisor ya retirado → error.
        assert!(state
            .apply(&ModCommand::RemoveEmitter { id: EmitterId(0) })
            .expect("visual")
            .is_err());
        // Tras 2 s más todas han muerto (vida 1.0).
        let _ = state.tick(2.0, &[]);
        assert!(state.live_particles().is_empty());
    }

    #[test]
    fn emitter_respects_max_particles_and_attaches_to_entity() {
        let mut state = VisualState::new();
        let mut def = emitter(100.0);
        def.max_particles = 3;
        def.attach_entity = Some("golem".into());
        assert_eq!(state.apply(&ModCommand::SpawnEmitter { def }), Some(Ok(())));
        let events = state.tick(1.0, &[("golem".into(), [10.0, 20.0, 30.0])]);
        assert_eq!(events.len(), 3, "tope por emisor");
        let live = state.live_particles();
        assert_eq!(live.len(), 3);
        for particle in &live {
            assert!((particle.position[0] - 10.0).abs() < 1e-3);
            assert!((particle.position[1] - 20.0).abs() < 1e-3);
            assert!((particle.position[2] - 30.0).abs() < 1e-3);
        }
    }

    #[test]
    fn invalid_emitters_are_rejected() {
        let mut state = VisualState::new();
        let mut bad = emitter(-1.0);
        assert!(state
            .apply(&ModCommand::SpawnEmitter { def: bad.clone() })
            .expect("visual")
            .is_err());
        bad = emitter(1.0);
        bad.max_particles = 0;
        assert!(state
            .apply(&ModCommand::SpawnEmitter { def: bad.clone() })
            .expect("visual")
            .is_err());
        bad = emitter(1.0);
        bad.initial_props.life_sec = 0.0;
        assert!(state
            .apply(&ModCommand::SpawnEmitter { def: bad.clone() })
            .expect("visual")
            .is_err());
        bad = emitter(1.0);
        bad.position = Vec3::new(f32::NAN, 0.0, 0.0);
        assert!(state
            .apply(&ModCommand::SpawnEmitter { def: bad })
            .expect("visual")
            .is_err());
    }

    #[test]
    fn forms_register_open_close() {
        let mut state = VisualState::new();
        assert_eq!(
            state.apply(&ModCommand::SetUiForm { form: form() }),
            Some(Ok(()))
        );
        assert!(state
            .apply(&ModCommand::SetUiForm { form: form() })
            .expect("visual")
            .is_err());
        assert!(state.active_forms("local").is_empty());
        assert_eq!(
            state.apply(&ModCommand::OpenForm {
                form_id: FormId("panel".into()),
                player: "local".into(),
            }),
            Some(Ok(()))
        );
        // Abrir dos veces no duplica el dibujo.
        assert!(state
            .apply(&ModCommand::OpenForm {
                form_id: FormId("panel".into()),
                player: "local".into(),
            })
            .expect("visual")
            .is_ok());
        assert_eq!(state.active_forms("local").len(), 1);
        assert!(state.active_forms("other").is_empty());
        assert_eq!(
            state.apply(&ModCommand::CloseForm {
                form_id: FormId("panel".into()),
                player: "local".into(),
            }),
            Some(Ok(()))
        );
        assert!(state.active_forms("local").is_empty());
        // Cerrar uno inexistente → error.
        assert!(state
            .apply(&ModCommand::CloseForm {
                form_id: FormId("panel".into()),
                player: "local".into(),
            })
            .expect("visual")
            .is_err());
    }

    #[test]
    fn invalid_form_is_rejected() {
        let mut state = VisualState::new();
        let mut bad = form();
        bad.id = FormId("".into());
        assert!(state
            .apply(&ModCommand::SetUiForm { form: bad })
            .expect("visual")
            .is_err());
        let mut bad = form();
        bad.elements[0].rect.width = f32::NAN;
        assert!(state
            .apply(&ModCommand::SetUiForm { form: bad })
            .expect("visual")
            .is_err());
        let mut bad = form();
        bad.elements[0].text = "x".repeat(300);
        assert!(state
            .apply(&ModCommand::SetUiForm { form: bad })
            .expect("visual")
            .is_err());
    }

    #[test]
    fn camera_create_update_bind_and_events() {
        let mut state = VisualState::new();
        assert_eq!(
            state.apply(&ModCommand::CreateCamera {
                id: CameraId("main".into()),
                mode: CameraMode::Free,
                projection: projection(),
            }),
            Some(Ok(()))
        );
        let view = state.active_camera_view().expect("active camera");
        assert_eq!(view.position, [0.0, 0.0, 0.0]);
        assert_eq!(view.fov_deg, 70.0);
        assert!(state.take_events().is_empty());
        // Segunda cámara: se registra pero la activa sigue siendo la primera.
        assert!(state
            .apply(&ModCommand::CreateCamera {
                id: CameraId("other".into()),
                mode: CameraMode::Free,
                projection: projection(),
            })
            .expect("visual")
            .is_ok());
        assert_eq!(
            state.active_camera().map(|c| c.id.0.clone()),
            Some("main".into())
        );
        assert_eq!(
            state.apply(&ModCommand::UpdateCamera {
                id: CameraId("main".into()),
                position: V3F::new(1.0, 2.0, 3.0),
                rotation: [0.0, 0.0, 0.0, 1.0],
            }),
            Some(Ok(()))
        );
        assert_eq!(
            state.take_events(),
            vec![ModEvent::CameraMoved {
                id: CameraId("main".into())
            }]
        );
        let view = state.active_camera_view().unwrap();
        assert_eq!(view.position, [1.0, 2.0, 3.0]);
        // Rotación cero → rechazada.
        assert!(state
            .apply(&ModCommand::UpdateCamera {
                id: CameraId("main".into()),
                position: V3F::ZERO,
                rotation: [0.0, 0.0, 0.0, 0.0],
            })
            .expect("visual")
            .is_err());
        // Cámara inexistente → rechazada.
        assert!(state
            .apply(&ModCommand::UpdateCamera {
                id: CameraId("ghost".into()),
                position: V3F::ZERO,
                rotation: [0.0, 0.0, 0.0, 1.0],
            })
            .expect("visual")
            .is_err());
        // Bind a entidad: la cámara sigue a la entidad en el tick.
        assert_eq!(
            state.apply(&ModCommand::BindCameraToEntity {
                id: CameraId("main".into()),
                entity: "golem".into(),
                distance: 4.0,
            }),
            Some(Ok(()))
        );
        let _ = state.take_events();
        let events = state.tick(0.1, &[("golem".into(), [10.0, 20.0, 10.0])]);
        assert_eq!(
            events,
            vec![ModEvent::CameraMoved {
                id: CameraId("main".into())
            }]
        );
        let view = state.active_camera_view().unwrap();
        // Mirando a -Z con distancia 4: la cámara queda 4 bloques "detrás"
        // (+Z) del objetivo, a la altura de los ojos (pies + 1.6).
        assert!((view.position[0] - 10.0).abs() < 1e-3);
        assert!((view.position[1] - 21.6).abs() < 1e-3);
        assert!((view.position[2] - 14.0).abs() < 1e-3);
        // Estática: no emite más eventos.
        assert!(state
            .tick(0.1, &[("golem".into(), [10.0, 20.0, 10.0])])
            .is_empty());
    }

    #[test]
    fn camera_sequence_advances_and_moves_camera() {
        let mut state = VisualState::new();
        assert!(state
            .apply(&ModCommand::CreateCamera {
                id: CameraId("cam".into()),
                mode: CameraMode::Free,
                projection: projection(),
            })
            .expect("visual")
            .is_ok());
        let sequence = CameraSequence {
            name: "intro".into(),
            duration_sec: 2.0,
            keyframes: vec![
                CameraKeyframe {
                    time_sec: 0.0,
                    position: Vec3::new(0.0, 0.0, 0.0),
                    rotation: quat(0.0, 0.0, 0.0, 1.0),
                    fov_deg: 60.0,
                },
                CameraKeyframe {
                    time_sec: 2.0,
                    position: Vec3::new(0.0, 4.0, 0.0),
                    rotation: quat(0.0, 0.0, 0.0, 1.0),
                    fov_deg: 90.0,
                },
            ],
            looped: false,
            smooth_interpolation: false,
        };
        assert_eq!(
            state.apply(&ModCommand::RegisterCameraSequence {
                sequence: sequence.clone()
            }),
            Some(Ok(()))
        );
        // Iniciar una secuencia no registrada → error.
        assert!(state
            .apply(&ModCommand::StartCameraSequence {
                id: CameraId("cam".into()),
                sequence_name: "missing".into(),
            })
            .expect("visual")
            .is_err());
        assert_eq!(
            state.apply(&ModCommand::StartCameraSequence {
                id: CameraId("cam".into()),
                sequence_name: "intro".into(),
            }),
            Some(Ok(()))
        );
        let _ = state.take_events();
        let view = state.active_camera_view().unwrap();
        assert!(view.sequence_active);
        assert_eq!(view.mode, CameraMode::Cinematic);
        // A mitad de la secuencia: y = 2, fov = 75.
        let events = state.tick(1.0, &[]);
        assert_eq!(
            events,
            vec![ModEvent::CameraMoved {
                id: CameraId("cam".into())
            }]
        );
        let view = state.active_camera_view().unwrap();
        assert!((view.position[1] - 2.0).abs() < 1e-4);
        assert!((view.fov_deg - 75.0).abs() < 1e-4);
        // Al final: último keyframe y secuencia desactivada.
        let _ = state.tick(5.0, &[]);
        let view = state.active_camera_view().unwrap();
        assert!((view.position[1] - 4.0).abs() < 1e-4);
        assert!((view.fov_deg - 90.0).abs() < 1e-4);
        assert!(!view.sequence_active);
    }
}
