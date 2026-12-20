//! # lparticles — sistema de partículas para la Capa Visual 2
//!
//! Provee a la API general el control sobre:
//! - Emisores de partículas (posición, dirección, velocidad)
//! - Propiedades: color, tamaño, gravedad, vida, fade
//! - Partículas atadas a nodo o entidad
//! - Packs de partículas definidos en mod.toml
//!
//! Todo se aplica como órdenes validadas por Rust desde la API general.

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Identificador de un pack de partículas.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ParticlePackId(pub String);

/// Identificador de un emisor activo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EmitterId(pub u64);

/// Tipo de emisor de partículas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum EmitterType {
    Point = 0,  // Emite desde un punto
    Sphere = 1, // Emite desde la superficie de una esfera
    Box = 2,    // Emite desde dentro de una caja
    Trail = 3,  // Emite una estela detrás de un objeto en movimiento
}

/// Propiedades de una partícula individual.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ParticleProps {
    pub position: Vec3,
    pub velocity: Vec3,
    pub color: [f32; 4],
    pub size: f32,
    pub life_sec: f32,
    pub max_life_sec: f32,
    pub gravity: f32,
    pub friction: f32,
}

/// Definición de un emisor de partículas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmitterDef {
    pub id: EmitterId,
    pub emitter_type: EmitterType,
    pub position: Vec3,
    pub rotation: Quat,
    /// Partículas emitidas por segundo.
    pub rate: f32,
    /// Propiedades iniciales (plantilla).
    pub initial_props: ParticleProps,
    /// Variación aleatoria aplicada a cada partícula.
    pub variance: ParticleVariance,
    /// Número máximo de partículas activas simultáneamente.
    pub max_particles: u32,
    /// Si el emisor está atado a una entidad (None = global/nodo).
    pub attach_entity: Option<String>,
    /// Si el emisor está atado a un nodo (None = global/entidad).
    pub attach_node: Option<(i32, i32, i32)>,
}

/// Variación aleatoria aplicada a partículas.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ParticleVariance {
    pub position: Vec3,
    pub velocity: Vec3,
    pub color: [f32; 4],
    pub size: f32,
    pub life_sec: f32,
}

impl Default for ParticleVariance {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            velocity: Vec3::ZERO,
            color: [1.0, 1.0, 1.0, 1.0],
            size: 1.0,
            life_sec: 5.0,
        }
    }
}

/// Pack de partículas completo (definiciones de emisores).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParticlePack {
    pub id: ParticlePackId,
    pub emitters: Vec<EmitterDef>,
}

/// Errores tipados del sistema de partículas.
#[derive(Debug, Error)]
pub enum ParticleError {
    #[error("emisor no encontrado: {0:?}")]
    NotFound(EmitterId),
    #[error("pack de partículas no encontrado: {0:?}")]
    PackNotFound(ParticlePackId),
    #[error("demasiadas partículas activas: {0} (máx. {1})")]
    TooManyParticles(u32, u32),
    #[error("ID de emisor duplicado: {0:?}")]
    DuplicateId(String),
    #[error("tasa de emisión inválida")]
    InvalidRate,
}

/// Registro de packs y emisores de partículas.
#[derive(Debug, Clone, Default)]
pub struct ParticleRegistry {
    packs: Vec<ParticlePack>,
    active_emitters: Vec<(EmitterId, EmitterDef)>,
    next_id: u64,
}

impl ParticleRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra un pack de partículas.
    pub fn register_pack(&mut self, pack: ParticlePack) -> Result<(), ParticleError> {
        for emitter in &pack.emitters {
            if self.active_emitters.iter().any(|(_, e)| e.id == emitter.id)
                || self
                    .packs
                    .iter()
                    .flat_map(|p| &p.emitters)
                    .any(|e| e.id == emitter.id)
            {
                return Err(ParticleError::DuplicateId(format!("{:?}", emitter.id)));
            }
            if emitter.rate < 0.0 {
                return Err(ParticleError::InvalidRate);
            }
            if emitter.max_particles == 0 {
                return Err(ParticleError::TooManyParticles(0, 1));
            }
        }
        self.packs.push(pack);
        Ok(())
    }

    /// Crea un emisor activo a partir de una definición.
    pub fn spawn_emitter(&mut self, def: EmitterDef) -> Result<EmitterId, ParticleError> {
        if self.active_emitters.len() >= 1024 {
            return Err(ParticleError::TooManyParticles(
                self.active_emitters.len() as u32,
                1024,
            ));
        }
        if def.rate < 0.0 {
            return Err(ParticleError::InvalidRate);
        }
        let id = EmitterId(self.next_id);
        self.next_id += 1;
        self.active_emitters.push((id, def));
        Ok(id)
    }

    /// Elimina un emisor activo.
    pub fn remove_emitter(&mut self, id: EmitterId) -> Result<(), ParticleError> {
        if let Some(pos) = self.active_emitters.iter().position(|(eid, _)| *eid == id) {
            self.active_emitters.remove(pos);
            Ok(())
        } else {
            Err(ParticleError::NotFound(id))
        }
    }

    /// Obtiene un emisor activo por ID.
    pub fn get_emitter(&self, id: EmitterId) -> Option<&EmitterDef> {
        self.active_emitters
            .iter()
            .find(|(eid, _)| *eid == id)
            .map(|(_, d)| d)
    }

    /// Lista todos los emisores activos.
    pub fn list_active_emitters(&self) -> Vec<EmitterId> {
        self.active_emitters.iter().map(|(id, _)| *id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec3;

    #[test]
    fn register_and_spawn_emitter() {
        let mut reg = ParticleRegistry::new();
        let pack = ParticlePack {
            id: ParticlePackId("smoke".into()),
            emitters: vec![],
        };
        assert!(reg.register_pack(pack).is_ok());

        let def = EmitterDef {
            id: EmitterId(1),
            emitter_type: EmitterType::Point,
            position: vec3(0.0, 0.0, 0.0),
            rotation: Quat::IDENTITY,
            rate: 10.0,
            initial_props: ParticleProps {
                position: vec3(0.0, 0.0, 0.0),
                velocity: vec3(0.0, 1.0, 0.0),
                color: [1.0, 1.0, 1.0, 1.0],
                size: 0.5,
                life_sec: 2.0,
                max_life_sec: 2.0,
                gravity: -9.81,
                friction: 0.1,
            },
            variance: ParticleVariance {
                position: vec3(0.1, 0.1, 0.1),
                velocity: vec3(0.2, 0.2, 0.2),
                color: [0.1, 0.1, 0.1, 0.1],
                size: 0.1,
                life_sec: 0.5,
            },
            max_particles: 100,
            attach_entity: None,
            attach_node: None,
        };

        // `spawn_emitter` asigna el id secuencial desde 0 (ignora `def.id`):
        // el primer emisor vivo es `EmitterId(0)`.
        let id = reg.spawn_emitter(def).unwrap();
        assert_eq!(id, EmitterId(0));
        assert_eq!(reg.list_active_emitters().len(), 1);
        assert!(reg.get_emitter(id).is_some());

        assert!(reg.remove_emitter(id).is_ok());
        assert_eq!(reg.list_active_emitters().len(), 0);
        assert!(reg.remove_emitter(id).is_err());
    }

    #[test]
    fn reject_invalid_rate() {
        let mut reg = ParticleRegistry::new();
        let def = EmitterDef {
            id: EmitterId(1),
            emitter_type: EmitterType::Point,
            position: vec3(0.0, 0.0, 0.0),
            rotation: Quat::IDENTITY,
            rate: -1.0,
            initial_props: ParticleProps {
                position: vec3(0.0, 0.0, 0.0),
                velocity: vec3(0.0, 0.0, 0.0),
                color: [1.0, 1.0, 1.0, 1.0],
                size: 0.5,
                life_sec: 1.0,
                max_life_sec: 1.0,
                gravity: 0.0,
                friction: 0.0,
            },
            variance: ParticleVariance {
                position: vec3(0.0, 0.0, 0.0),
                velocity: vec3(0.0, 0.0, 0.0),
                color: [0.0, 0.0, 0.0, 0.0],
                size: 0.0,
                life_sec: 0.0,
            },
            max_particles: 10,
            attach_entity: None,
            attach_node: None,
        };
        assert!(matches!(
            reg.spawn_emitter(def),
            Err(ParticleError::InvalidRate)
        ));
    }
}
