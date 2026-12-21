//! Motor de audio: gestiona la reproducción de instancias de sonido.
//!
//! [`AudioEngine`] lleva el estado de las instancias activas y aplica la
//! lógica de atenuación 3D, bucle de música y ambiente. Es pura lógica:
//! no abre ningún dispositivo de audio real. El backend nativo (OpenAL,
//! AAudio, etc.) se integra en `lserver`/`landroid` leyendo el estado de
//! este motor.

use std::collections::BTreeMap;

use crate::sound::{SoundInstance, SoundInstanceId, SoundRegistry, SoundType};

/// Errores del motor de audio.
#[derive(Debug, thiserror::Error)]
pub enum AudioEngineError {
    /// El id de instancia no existe.
    #[error("sound instance {id} not found")]
    InstanceNotFound {
        /// Id de instancia no encontrada.
        id: SoundInstanceId,
    },
    /// El sonido referenciado no está registrado.
    #[error("sound '{name}' is not registered")]
    SoundNotRegistered {
        /// Nombre del sonido no registrado.
        name: String,
    },
    /// No se puede crear más instancias (límite alcanzado).
    #[error("maximum number of sound instances reached ({max})")]
    MaxInstancesReached {
        /// Límite máximo de instancias.
        max: usize,
    },
}

/// Motor de audio: estado de reproducción de sonidos.
///
/// Lleva un mapa de instancias activas (`id → SoundInstance`) y el registro
/// de sonidos disponibles. Proporciona métodos para reproducir, detener y
/// avanzar el estado de las instancias (tick).
///
/// # Reglas de reproducción
///
/// * **Música**: solo una pista a la vez. Reproducir música nueva detiene
///   la anterior.
/// * **Sonidos 2D/3D**: se pueden reproducir varios simultáneamente, hasta
///   el límite de instancias.
/// * **Bucle**: música y ambiente con `loop_ = true` se repiten
///   indefinidamente hasta detenerse explícitamente.
/// * **Atenuación 3D**: los sonidos `Effect3D` tienen una posición; el
///   volumen efectivo se reduce con la distancia al oyente.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioEngine {
    /// Instancias activas: id → instancia.
    instances: BTreeMap<SoundInstanceId, SoundInstance>,
    /// Siguiente id de instancia a asignar.
    next_instance_id: u32,
    /// Límite máximo de instancias simultáneas (protección contra fugas).
    max_instances: usize,
    /// Id de la instancia de música actualmente reproduciéndose, si la hay.
    current_music: Option<SoundInstanceId>,
    /// Posición del oyente (cámara del jugador) para atenuación 3D.
    listener_position: Option<[f32; 3]>,
    /// Distancia de referencia para atenuación 3D (volumen al 100%).
    /// Más allá de esta distancia el volumen se atenúa linealmente hasta 0.
    reference_distance: f32,
    /// Distancia máxima de audibilidad para sonidos 3D.
    max_distance: f32,
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioEngine {
    /// Motor vacío con límites por defecto.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(64, 16.0, 64.0)
    }

    /// Motor con límites personalizados.
    #[must_use]
    pub fn with_limits(max_instances: usize, reference_distance: f32, max_distance: f32) -> Self {
        Self {
            instances: BTreeMap::new(),
            next_instance_id: 1,
            max_instances,
            current_music: None,
            listener_position: None,
            reference_distance,
            max_distance,
        }
    }

    /// Número de instancias activas.
    #[must_use]
    pub fn len(&self) -> usize {
        self.instances.len()
    }

    /// ¿Hay instancias activas?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    /// Límite máximo de instancias simultáneas.
    #[must_use]
    pub fn max_instances(&self) -> usize {
        self.max_instances
    }

    /// Fija la posición del oyente (cámara del jugador) para atenuación 3D.
    ///
    /// `None` desactiva la atenuación (todos los sonidos 3D suenan a
    /// volumen completo).
    pub fn set_listener_position(&mut self, position: Option<[f32; 3]>) {
        self.listener_position = position;
    }

    /// Devuelve la posición actual del oyente.
    #[must_use]
    pub fn listener_position(&self) -> Option<[f32; 3]> {
        self.listener_position
    }

    /// Reproduce un sonido registrado.
    ///
    /// Si el sonido es `Music`, detiene la música actual antes de empezar
    /// la nueva. Devuelve el id de la instancia creada.
    ///
    /// # Errors
    ///
    /// * [`AudioEngineError::SoundNotRegistered`] si el nombre no existe en
    ///   el registro.
    /// * [`AudioEngineError::MaxInstancesReached`] si se alcanzó el límite.
    pub fn play(
        &mut self,
        registry: &SoundRegistry,
        sound_name: &str,
        position: Option<[f32; 3]>,
    ) -> Result<SoundInstanceId, AudioEngineError> {
        let def = registry.get_by_name(sound_name).ok_or_else(|| {
            AudioEngineError::SoundNotRegistered {
                name: sound_name.to_owned(),
            }
        })?;

        // Música: solo una a la vez.
        if def.is_music() {
            if let Some(music_id) = self.current_music.take() {
                if let Some(inst) = self.instances.get_mut(&music_id) {
                    inst.playing = false;
                    inst.finished = true;
                }
            }
        }

        if self.instances.len() >= self.max_instances {
            return Err(AudioEngineError::MaxInstancesReached {
                max: self.max_instances,
            });
        }

        let id = SoundInstanceId::new(self.next_instance_id);
        self.next_instance_id = self.next_instance_id.saturating_add(1);

        let instance = SoundInstance {
            id,
            sound_name: sound_name.to_owned(),
            sound_type: def.sound_type,
            position,
            gain: def.volume,
            playing: true,
            finished: false,
            looping: def.loop_,
        };

        if def.is_music() {
            self.current_music = Some(id);
        }

        self.instances.insert(id, instance);
        Ok(id)
    }

    /// Detiene una instancia de sonido por id.
    ///
    /// Devuelve `true` si la instancia estaba activa y se detuvo; `false`
    /// si el id no existe o la instancia ya estaba detenida/terminada.
    pub fn stop(&mut self, id: SoundInstanceId) -> bool {
        let Some(inst) = self.instances.get_mut(&id) else {
            return false;
        };
        if inst.finished || !inst.playing {
            return false;
        }
        inst.playing = false;
        inst.finished = true;
        if self.current_music == Some(id) {
            self.current_music = None;
        }
        true
    }

    /// Detiene todos los sonidos (instancias y música).
    pub fn stop_all(&mut self) {
        for inst in self.instances.values_mut() {
            inst.playing = false;
            inst.finished = true;
        }
        self.current_music = None;
    }

    /// Devuelve la instancia si existe.
    #[must_use]
    pub fn instance(&self, id: SoundInstanceId) -> Option<&SoundInstance> {
        self.instances.get(&id)
    }

    /// Devuelve todas las instancias activas (reproduciéndose o terminadas).
    #[must_use]
    pub fn instances(&self) -> Vec<&SoundInstance> {
        self.instances.values().collect()
    }

    /// Devuelve la instancia de música actual, si hay alguna.
    #[must_use]
    pub fn current_music(&self) -> Option<&SoundInstance> {
        self.current_music.and_then(|id| self.instances.get(&id))
    }

    /// Avanza el motor un tick (llamar cada frame).
    ///
    /// Para sonidos no-bucle que han terminado, los marca como `finished`.
    /// Para sonidos de bucle, se mantienen activos. Devuelve los ids de
    /// las instancias que terminaron en este tick (para que el host pueda
    /// despachar eventos `SoundFinished` a los mods).
    pub fn tick(&mut self, _dt_secs: f32) -> Vec<SoundInstanceId> {
        let mut finished: Vec<SoundInstanceId> = Vec::new();

        for inst in self.instances.values_mut() {
            if !inst.playing || inst.finished {
                continue;
            }

            // Sonidos no-bucle: marcar como terminados tras un tick (el
            // backend real reportaría la duración real; aquí usamos un
            // modelo simplificado: un tick = sonido corto terminado).
            if !inst.looping {
                inst.finished = true;
                inst.playing = false;
                finished.push(inst.id);
            }
        }

        finished
    }

    /// Devuelve el volumen efectivo para una instancia, aplicando atenuación
    /// 3D si hay posición de oyente y el sonido es 3D.
    ///
    /// Para sonidos 2D, música y ambiente devuelve el `gain` tal cual.
    #[must_use]
    pub fn effective_volume(&self, inst: &SoundInstance) -> f32 {
        if inst.sound_type != SoundType::Effect3D {
            return inst.gain;
        }

        let Some(listener) = self.listener_position else {
            return inst.gain;
        };

        let Some(pos) = inst.position else {
            return inst.gain;
        };

        let dx = pos[0] - listener[0];
        let dy = pos[1] - listener[1];
        let dz = pos[2] - listener[2];
        let distance = (dx * dx + dy * dy + dz * dz).sqrt();

        if distance >= self.max_distance {
            return 0.0;
        }

        if distance <= self.reference_distance {
            return inst.gain;
        }

        // Atenuación lineal inversa entre reference_distance y max_distance.
        let t =
            (distance - self.reference_distance) / (self.max_distance - self.reference_distance);
        let attenuation = 1.0 - t.clamp(0.0, 1.0);

        inst.gain * attenuation
    }

    /// Elimina instancias terminadas del motor.
    ///
    /// Útil para limpiar después de un tick en el que se marcó `finished`.
    pub fn cleanup_finished(&mut self) {
        self.instances.retain(|_, inst| !inst.finished);
        // Si la música actual terminó, limpiar la referencia.
        if let Some(music_id) = self.current_music {
            if !self.instances.contains_key(&music_id) {
                self.current_music = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::SoundDef;

    #[test]
    fn play_and_stop_effect() {
        let mut engine = AudioEngine::new();
        let mut registry = SoundRegistry::new();
        let _id = registry
            .register(SoundDef::new("test:hit", "sounds/hit.ogg"))
            .expect("register");

        let inst_id = engine.play(&registry, "test:hit", None).expect("play");
        assert_eq!(engine.len(), 1);
        assert!(engine.instance(inst_id).expect("instance").playing);

        assert!(engine.stop(inst_id), "stop existing");
        assert!(!engine.instance(inst_id).expect("instance").playing);
        assert!(engine.instance(inst_id).expect("instance").finished);
        assert!(!engine.stop(inst_id), "stop again: false");
    }

    #[test]
    fn music_replaces_previous() {
        let mut engine = AudioEngine::new();
        let mut registry = SoundRegistry::new();
        registry
            .register(SoundDef {
                name: "music:day".to_string(),
                source: "sounds/day.ogg".to_string(),
                sound_type: SoundType::Music,
                ..Default::default()
            })
            .expect("register day");
        registry
            .register(SoundDef {
                name: "music:night".to_string(),
                source: "sounds/night.ogg".to_string(),
                sound_type: SoundType::Music,
                ..Default::default()
            })
            .expect("register night");

        let id1 = engine.play(&registry, "music:day", None).expect("play day");
        assert_eq!(engine.current_music().expect("music").id, id1);

        let id2 = engine
            .play(&registry, "music:night", None)
            .expect("play night");
        assert_ne!(id1, id2);
        assert_eq!(engine.current_music().expect("music").id, id2);
        assert!(!engine.instance(id1).expect("old music").playing);
    }

    #[test]
    fn max_instances_limit() {
        let mut engine = AudioEngine::with_limits(2, 16.0, 64.0);
        let mut registry = SoundRegistry::new();
        registry
            .register(SoundDef::new("a", "sounds/a.ogg"))
            .expect("a");
        registry
            .register(SoundDef::new("b", "sounds/b.ogg"))
            .expect("b");
        registry
            .register(SoundDef::new("c", "sounds/c.ogg"))
            .expect("c");

        engine.play(&registry, "a", None).expect("play a");
        engine.play(&registry, "b", None).expect("play b");
        let err = engine
            .play(&registry, "c", None)
            .expect_err("play c: limit");
        assert!(matches!(err, AudioEngineError::MaxInstancesReached { .. }));
    }

    #[test]
    fn sound_not_registered_error() {
        let mut engine = AudioEngine::new();
        let registry = SoundRegistry::new();
        let err = engine
            .play(&registry, "nonexistent", None)
            .expect_err("play unregistered");
        assert!(matches!(err, AudioEngineError::SoundNotRegistered { .. }));
    }

    #[test]
    fn attenuation_2d_is_full_volume() {
        let mut engine = AudioEngine::new();
        let mut registry = SoundRegistry::new();
        registry
            .register(SoundDef {
                name: "ui:click".to_string(),
                source: "sounds/click.ogg".to_string(),
                sound_type: SoundType::Effect2D,
                volume: 0.5,
                ..Default::default()
            })
            .expect("register");

        engine.set_listener_position(Some([100.0, 100.0, 100.0]));
        let inst_id = engine
            .play(&registry, "ui:click", Some([0.0, 0.0, 0.0]))
            .expect("play");
        let inst = engine.instance(inst_id).expect("instance");
        // Efecto 2D: volumen completo a pesar de la distancia del oyente.
        assert!((engine.effective_volume(inst) - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn attenuation_3d_decreases_with_distance() {
        let mut engine = AudioEngine::new();
        let mut registry = SoundRegistry::new();
        registry
            .register(SoundDef {
                name: "env:step".to_string(),
                source: "sounds/step.ogg".to_string(),
                sound_type: SoundType::Effect3D,
                volume: 1.0,
                ..Default::default()
            })
            .expect("register");

        engine.set_listener_position(Some([0.0, 0.0, 0.0]));

        // Cerca: volumen completo.
        let near = engine
            .play(&registry, "env:step", Some([1.0, 0.0, 0.0]))
            .expect("play near");
        assert!(
            (engine.effective_volume(engine.instance(near).unwrap()) - 1.0).abs() < f32::EPSILON
        );

        // Lejos: volumen atenuado.
        let far = engine
            .play(&registry, "env:step", Some([40.0, 0.0, 0.0]))
            .expect("play far");
        let vol = engine.effective_volume(engine.instance(far).unwrap());
        assert!(vol < 1.0, "far volume should be attenuated: {vol}");
        assert!(vol > 0.0, "far volume should be > 0: {vol}");

        // Muy lejos: silencio.
        let very_far = engine
            .play(&registry, "env:step", Some([200.0, 0.0, 0.0]))
            .expect("play very far");
        assert_eq!(
            engine.effective_volume(engine.instance(very_far).unwrap()),
            0.0
        );
    }

    #[test]
    fn tick_marks_non_looping_as_finished() {
        let mut engine = AudioEngine::new();
        let mut registry = SoundRegistry::new();
        registry
            .register(SoundDef::new("fx:pop", "sounds/pop.ogg"))
            .expect("register");

        let id = engine.play(&registry, "fx:pop", None).expect("play");
        let finished = engine.tick(0.016);
        assert_eq!(finished, vec![id]);
        assert!(engine.instance(id).expect("instance").finished);
    }

    #[test]
    fn looped_sound_stays_playing_after_tick() {
        let mut engine = AudioEngine::new();
        let mut registry = SoundRegistry::new();
        registry
            .register(SoundDef {
                name: "ambient:wind".to_string(),
                source: "sounds/wind.ogg".to_string(),
                sound_type: SoundType::Ambient,
                loop_: true,
                ..Default::default()
            })
            .expect("register");

        let id = engine.play(&registry, "ambient:wind", None).expect("play");
        let finished = engine.tick(0.016);
        assert!(finished.is_empty(), "looped sound should not finish");
        assert!(engine.instance(id).expect("instance").playing);
        assert!(!engine.instance(id).expect("instance").finished);
    }

    #[test]
    fn cleanup_removes_finished() {
        let mut engine = AudioEngine::new();
        let mut registry = SoundRegistry::new();
        registry
            .register(SoundDef::new("fx:pop", "sounds/pop.ogg"))
            .expect("register");

        let _id = engine.play(&registry, "fx:pop", None).expect("play");
        engine.tick(0.016);
        assert_eq!(engine.len(), 1);
        engine.cleanup_finished();
        assert_eq!(engine.len(), 0);
    }
}
