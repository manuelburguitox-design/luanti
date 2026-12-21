//! Definición de partículas vinculadas y sistema de simulación.
//!
//! Partículas que pueden estar ancladas a un nodo del mundo o a una entidad,
//! siguiendo su movimiento. Usadas para humo, fuego, burbujas, chispas, etc.

use lcore::V3S;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Tipo de partícula: determina el comportamiento visual y físico.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ParticleType {
    /// Humo: sube lentamente, se desvanece.
    Smoke,
    /// Fuego: sube rápido, parpadea, naranja/rojo.
    Fire,
    /// Burbujas: suben en agua, azul/blanco.
    Bubbles,
    /// Chispas: caen rápido, doradas/amarillas.
    Sparks,
    /// Polvo: cae lento, gris.
    Dust,
    /// Magia: flotante, colores brillantes.
    Magic,
}

/// Definición de un tipo de partícula: propiedades compartidas.
///
/// No deriva Eq porque contiene f32 (gravity, velocity_variance), que no implementa Eq.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParticleDef {
    /// Tipo de partícula.
    pub particle_type: ParticleType,
    /// Color base (RGB).
    pub color: [u8; 3],
    /// Tamaño en unidades de mundo.
    pub size: f32,
    /// Vida máxima en ticks.
    pub max_life: u32,
    /// Gravedad aplicada (positiva = hacia abajo).
    pub gravity: f32,
    /// Velocidad inicial en cada eje.
    pub initial_velocity: [f32; 3],
    /// Varianza aleatoria en la velocidad (0.0 = sin varianza).
    pub velocity_variance: f32,
    /// ¿La partícula emite luz?
    pub emissive: bool,
}

impl Default for ParticleDef {
    fn default() -> Self {
        Self {
            particle_type: ParticleType::Smoke,
            color: [200, 200, 200],
            size: 0.5,
            max_life: 100,
            gravity: 0.1,
            initial_velocity: [0.0, 0.1, 0.0],
            velocity_variance: 0.1,
            emissive: false,
        }
    }
}

impl ParticleDef {
    /// Crea una definición de partícula con tipo y color.
    #[must_use]
    pub fn new(particle_type: ParticleType, color: [u8; 3]) -> Self {
        Self {
            particle_type,
            color,
            ..Default::default()
        }
    }

    /// ¿Es el tipo de partícula humo?
    #[must_use]
    pub fn is_smoke(&self) -> bool {
        self.particle_type == ParticleType::Smoke
    }

    /// ¿Es el tipo de partícula fuego?
    #[must_use]
    pub fn is_fire(&self) -> bool {
        self.particle_type == ParticleType::Fire
    }

    /// ¿Es el tipo de partícula burbujas?
    #[must_use]
    pub fn is_bubbles(&self) -> bool {
        self.particle_type == ParticleType::Bubbles
    }

    /// ¿Es el tipo de partícula chispas?
    #[must_use]
    pub fn is_sparks(&self) -> bool {
        self.particle_type == ParticleType::Sparks
    }

    /// ¿Es el tipo de partícula polvo?
    #[must_use]
    pub fn is_dust(&self) -> bool {
        self.particle_type == ParticleType::Dust
    }

    /// ¿Es el tipo de partícula magia?
    #[must_use]
    pub fn is_magic(&self) -> bool {
        self.particle_type == ParticleType::Magic
    }
}

/// Estado de una partícula viva.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParticleState {
    /// Identificador único de la partícula.
    pub id: u64,
    /// Tipo de partícula.
    pub particle_type: ParticleType,
    /// Posición actual en el mundo.
    pub position: [f32; 3],
    /// Velocidad actual.
    pub velocity: [f32; 3],
    /// Edad actual en ticks.
    pub age: u32,
    /// Vida máxima en ticks.
    pub max_life: u32,
    /// Vínculo a un nodo del mundo (si está vinculada a un nodo).
    pub attached_to_node: Option<V3S>,
    /// Vínculo a una entidad (si está vinculada a una entidad, por nombre).
    pub attached_to_entity: Option<String>,
    /// Color actual (puede cambiar con la edad para fade).
    pub current_color: [u8; 3],
    /// Tamaño actual.
    pub current_size: f32,
}

/// Errores del sistema de partículas vinculadas.
#[derive(Debug, Error)]
pub enum ParticleSystemError {
    /// El ID de partícula no existe.
    #[error("partícula {0} no existe")]
    ParticleNotFound(u64),
}

/// Sistema de partículas vinculadas: gestiona la simulación de todas las
/// partículas activas en el mundo.
#[derive(Clone, Debug, Default)]
pub struct ParticleSystem {
    /// Partículas activas por ID.
    particles: std::collections::HashMap<u64, ParticleState>,
    /// Definiciones de tipos de partícula registradas.
    definitions: std::collections::HashMap<ParticleType, ParticleDef>,
    /// Siguiente ID de partícula a asignar.
    next_id: u64,
    /// Posición del oyente/cámara para atenuación de partículas 3D.
    listener_position: Option<[f32; 3]>,
}

impl ParticleSystem {
    /// Sistema vacío sin partículas registradas.
    #[must_use]
    pub fn new() -> Self {
        Self {
            particles: std::collections::HashMap::new(),
            definitions: std::collections::HashMap::new(),
            next_id: 1,
            listener_position: None,
        }
    }

    /// Registra la definición de un tipo de partícula.
    pub fn register_definition(&mut self, def: ParticleDef) {
        self.definitions.insert(def.particle_type, def);
    }

    /// Devuelve la definición de un tipo de partícula, si está registrada.
    #[must_use]
    pub fn definition(&self, particle_type: ParticleType) -> Option<&ParticleDef> {
        self.definitions.get(&particle_type)
    }

    /// Crea una nueva partícula vinculada a un nodo del mundo.
    ///
    /// La partícula seguirá la posición del nodo mientras esté activa.
    pub fn spawn_particle_at_node(
        &mut self,
        particle_type: ParticleType,
        node_pos: V3S,
        offset: [f32; 3],
    ) -> Result<u64, ParticleSystemError> {
        let def = self
            .definitions
            .get(&particle_type)
            .ok_or_else(|| ParticleSystemError::ParticleNotFound(0))?;

        let id = self.next_id;
        self.next_id += 1;

        let state = ParticleState {
            id,
            particle_type,
            position: [
                node_pos.x as f32 + offset[0],
                node_pos.y as f32 + offset[1],
                node_pos.z as f32 + offset[2],
            ],
            velocity: def.initial_velocity,
            age: 0,
            max_life: def.max_life,
            attached_to_node: Some(node_pos),
            attached_to_entity: None,
            current_color: def.color,
            current_size: def.size,
        };

        self.particles.insert(id, state);
        Ok(id)
    }

    /// Crea una nueva partícula vinculada a una entidad.
    ///
    /// La partícula seguirá a la entidad mientras esté activa.
    pub fn spawn_particle_at_entity(
        &mut self,
        particle_type: ParticleType,
        entity_name: String,
        offset: [f32; 3],
    ) -> Result<u64, ParticleSystemError> {
        let def = self
            .definitions
            .get(&particle_type)
            .ok_or_else(|| ParticleSystemError::ParticleNotFound(0))?;

        let id = self.next_id;
        self.next_id += 1;

        let state = ParticleState {
            id,
            particle_type,
            position: [0.0, 0.0, 0.0], // Se actualizará con la entidad
            velocity: def.initial_velocity,
            age: 0,
            max_life: def.max_life,
            attached_to_node: None,
            attached_to_entity: Some(entity_name),
            current_color: def.color,
            current_size: def.size,
        };

        self.particles.insert(id, state);
        Ok(id)
    }

    /// Elimina una partícula por ID.
    pub fn remove_particle(&mut self, id: u64) -> Result<(), ParticleSystemError> {
        if self.particles.remove(&id).is_some() {
            Ok(())
        } else {
            Err(ParticleSystemError::ParticleNotFound(id))
        }
    }

    /// Devuelve el estado de una partícula, si existe.
    #[must_use]
    pub fn particle(&self, id: u64) -> Option<&ParticleState> {
        self.particles.get(&id)
    }

    /// Devuelve todas las partículas activas.
    #[must_use]
    pub fn particles(&self) -> Vec<&ParticleState> {
        self.particles.values().collect()
    }

    /// Actualiza la posición de una entidad vinculada. Las partículas
    /// ancladas a esa entidad seguirán su movimiento.
    pub fn update_entity_position(&mut self, entity_name: &str, position: [f32; 3]) {
        for state in self.particles.values_mut() {
            if state.attached_to_entity.as_deref() == Some(entity_name) {
                state.position = [
                    position[0] + 0.5,
                    position[1] + 1.0,
                    position[2] + 0.5,
                ];
            }
        }
    }

    /// Avanza la simulación un tick.
    ///
    /// Aplica gravedad, actualiza edades, expira partículas viejas y
    /// mueve partículas vinculadas a nodos. Devuelve los IDs de las
    /// partículas que expiraron.
    pub fn tick(&mut self) -> Vec<u64> {
        let mut expired: Vec<u64> = Vec::new();

        for (id, state) in self.particles.iter_mut() {
            let def = self
                .definitions
                .get(&state.particle_type)
                .unwrap_or(&ParticleDef::default());

            // Aplicar gravedad según el tipo de partícula.
            match state.particle_type {
                ParticleType::Smoke
                | ParticleType::Bubbles
                | ParticleType::Magic => {
                    state.velocity[1] += def.gravity; // Subir
                }
                ParticleType::Fire => {
                    state.velocity[1] += def.gravity * 2.0; // Subir rápido
                }
                ParticleType::Sparks | ParticleType::Dust => {
                    state.velocity[1] -= def.gravity; // Caer
                }
            }

            // Actualizar posición basada en velocidad.
            state.position[0] += state.velocity[0];
            state.position[1] += state.velocity[1];
            state.position[2] += state.velocity[2];

            // Si está vinculada a un nodo, usar la posición del nodo.
            if let Some(node_pos) = state.attached_to_node {
                state.position = [
                    node_pos.x as f32 + 0.5,
                    node_pos.y as f32 + 0.5,
                    node_pos.z as f32 + 0.5,
                ];
            }

            // Incrementar edad.
            state.age += 1;

            // Marcar como expirada si superó la vida máxima.
            if state.age >= state.max_life {
                expired.push(*id);
            }
        }

        // Eliminar partículas expiradas.
        for id in &expired {
            self.particles.remove(id);
        }

        expired
    }

    /// Devuelve todas las posiciones de partículas activas.
    #[must_use]
    pub fn particle_positions(&self) -> Vec<[f32; 3]> {
        self.particles.values().map(|p| p.position).collect()
    }

    /// Número de partículas activas.
    #[must_use]
    pub fn len(&self) -> usize {
        self.particles.len()
    }

    /// ¿Está vacío el sistema?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.particles.is_empty()
    }

    /// Fija la posición del oyente/cámara para atenuación de partículas.
    pub fn set_listener_position(&mut self, position: Option<[f32; 3]>) {
        self.listener_position = position;
    }

    /// Devuelve la posición del oyente actual.
    #[must_use]
    pub fn listener_position(&self) -> Option<[f32; 3]> {
        self.listener_position
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particle_def_defaults() {
        let def = ParticleDef::default();
        assert_eq!(def.particle_type, ParticleType::Smoke);
        assert_eq!(def.color, [200, 200, 200]);
        assert!((def.size - 0.5).abs() < f32::EPSILON);
        assert_eq!(def.max_life, 100);
    }

    #[test]
    fn particle_system_spawn_and_remove() {
        let mut system = ParticleSystem::new();
        system.register_definition(ParticleDef::new(
            ParticleType::Smoke,
            [200, 200, 200],
        ));

        let id = system
            .spawn_particle_at_node(ParticleType::Smoke, V3S::new(0, 0, 0), [0.0, 0.0, 0.0])
            .expect("spawn");

        assert_eq!(system.len(), 1);
        assert!(system.particle(id).is_some());

        system.remove_particle(id).expect("remove");
        assert_eq!(system.len(), 0);
        assert!(system.particle(id).is_none());
    }

    #[test]
    fn particle_tick_ages_and_expires() {
        let mut system = ParticleSystem::new();
        system.register_definition(ParticleDef::new(
            ParticleType::Dust,
            [150, 150, 150],
        ));

        let id = system
            .spawn_particle_at_node(ParticleType::Dust, V3S::new(0, 0, 0), [0.0, 0.0, 0.0])
            .expect("spawn");

        let max_life = system.particle(id).unwrap().max_life;
        for _ in 0..max_life {
            let expired = system.tick();
            if expired.contains(&id) {
                break;
            }
        }

        assert!(!system.particle(id).is_some() || system.len() == 0);
    }

    #[test]
    fn particle_follows_entity() {
        let mut system = ParticleSystem::new();
        system.register_definition(ParticleDef::new(
            ParticleType::Magic,
            [255, 0, 255],
        ));

        let id = system
            .spawn_particle_at_entity(ParticleType::Magic, "player".into(), [0.0, 1.0, 0.0])
            .expect("spawn");

        system.update_entity_position("player", [10.0, 20.0, 30.0]);
        let ticks = system.tick();

        let p = system.particle(id).expect("particle alive after tick");
        assert!(!ticks.contains(&id));
        assert!((p.position[0] - 10.5).abs() < 1.0);
        assert!((p.position[1] - 21.0).abs() < 1.0);
        assert!((p.position[2] - 30.5).abs() < 1.0);
    }
}
