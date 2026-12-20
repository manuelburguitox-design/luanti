//! # lcamera — sistema de cámaras para la Capa Visual 2
//!
//! Provee a la API general el control sobre:
//! - Posición, rotación, FOV, near/far de la cámara
//! - Modos: 1ª persona, 3ª persona, libre, cinemática
//! - Cámaras cinemáticas con keyframes y curvas de transición
//! - Shake de cámara (ej. explosiones, pasos)
//! - Por jugador: cada jugador tiene su propia cámara
//!
//! Todo se aplica como órdenes validadas por Rust desde la API general.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use glam::{Vec3, Quat};

/// Identificador de una cámara.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CameraId(pub String);

/// Modo de cámara.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum CameraMode {
    FirstPerson = 0,
    ThirdPerson = 1,
    Free = 2,
    Cinematic = 3,
}

/// Configuración de proyección de la cámara.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProjectionDef {
    pub fov_deg: f32,
    pub near: f32,
    pub far: f32,
    pub aspect_ratio: f32,
}

/// Keyframe para animación cinemática de cámara.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraKeyframe {
    pub time_sec: f32,
    pub position: Vec3,
    pub rotation: Quat,
    pub fov_deg: f32,
}

/// Secuencia cinemática de cámara.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraSequence {
    pub name: String,
    pub duration_sec: f32,
    pub keyframes: Vec<CameraKeyframe>,
    pub looped: bool,
    /// Si true, interpola suavemente entre keyframes (curva de Bezier).
    pub smooth_interpolation: bool,
}

/// Estado actual de una cámara.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraState {
    pub id: CameraId,
    pub mode: CameraMode,
    pub position: Vec3,
    pub rotation: Quat,
    pub projection: ProjectionDef,
    /// Entidad a la que está vinculada la cámara (None = cámara libre).
    pub target_entity: Option<String>,
    /// Distancia de la cámara al objetivo (para 3ª persona).
    pub target_distance: f32,
    /// Secuencia cinemática activa (None = sin secuencia).
    pub active_sequence: Option<String>,
    /// Tiempo transcurrido en la secuencia actual (segundos).
    pub sequence_time: f32,
}

/// Errores tipados del sistema de cámaras.
#[derive(Debug, Error)]
pub enum CameraError {
    #[error("cámara no encontrada: {0:?}")]
    NotFound(CameraId),
    #[error("ID de cámara duplicado: {0:?}")]
    DuplicateId(String),
    #[error("FOV inválido: {0} (rango válido: 1.0 a 179.0)")]
    InvalidFov(f32),
    #[error("distancia near/far inválida")]
    InvalidNearFar,
    #[error("secuencia cinemática no encontrada: {0}")]
    SequenceNotFound(String),
}

/// Registro de cámaras activas.
#[derive(Debug, Clone, Default)]
pub struct CameraRegistry {
    cameras: Vec<CameraState>,
    sequences: Vec<CameraSequence>,
}

impl CameraRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Crea una cámara para un jugador.
    pub fn create_camera(
        &mut self,
        id: CameraId,
        mode: CameraMode,
        projection: ProjectionDef,
    ) -> Result<(), CameraError> {
        if self.cameras.iter().any(|c| c.id == id) {
            return Err(CameraError::DuplicateId(id.0.clone()));
        }
        if projection.fov_deg < 1.0 || projection.fov_deg > 179.0 {
            return Err(CameraError::InvalidFov(projection.fov_deg));
        }
        if projection.near <= 0.0 || projection.far <= projection.near {
            return Err(CameraError::InvalidNearFar);
        }

        self.cameras.push(CameraState {
            id,
            mode,
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            projection,
            target_entity: None,
            target_distance: 5.0,
            active_sequence: None,
            sequence_time: 0.0,
        });
        Ok(())
    }

    /// Actualiza el estado de una cámara.
    pub fn update_camera_state(
        &mut self,
        id: CameraId,
        position: Vec3,
        rotation: Quat,
    ) -> Result<(), CameraError> {
        if let Some(cam) = self.cameras.iter_mut().find(|c| c.id == id) {
            cam.position = position;
            cam.rotation = rotation;
            Ok(())
        } else {
            Err(CameraError::NotFound(id))
        }
    }

    /// Vincula una cámara a una entidad (3ª persona, seguir jugador).
    pub fn bind_to_entity(
        &mut self,
        id: CameraId,
        entity: String,
        distance: f32,
    ) -> Result<(), CameraError> {
        if let Some(cam) = self.cameras.iter_mut().find(|c| c.id == id) {
            cam.target_entity = Some(entity);
            cam.target_distance = distance;
            cam.mode = CameraMode::ThirdPerson;
            Ok(())
        } else {
            Err(CameraError::NotFound(id))
        }
    }

    /// Inicia una secuencia cinemática en una cámara.
    pub fn start_sequence(
        &mut self,
        id: CameraId,
        sequence_name: &str,
    ) -> Result<(), CameraError> {
        if !self.sequences.iter().any(|s| s.name == sequence_name) {
            return Err(CameraError::SequenceNotFound(sequence_name.to_string()));
        }
        if let Some(cam) = self.cameras.iter_mut().find(|c| c.id == id) {
            cam.active_sequence = Some(sequence_name.to_string());
            cam.sequence_time = 0.0;
            cam.mode = CameraMode::Cinematic;
            Ok(())
        } else {
            Err(CameraError::NotFound(id))
        }
    }

    /// Registra una secuencia cinemática.
    pub fn register_sequence(&mut self, seq: CameraSequence) -> Result<(), CameraError> {
        if seq.duration_sec <= 0.0 {
            return Err(CameraError::InvalidFov(0.0)); // reusamos error de rango
        }
        if seq.keyframes.is_empty() {
            return Err(CameraError::SequenceNotFound("sin keyframes".to_string()));
        }
        self.sequences.push(seq);
        Ok(())
    }

    /// Obtiene el estado de una cámara.
    pub fn get_camera(&self, id: CameraId) -> Option<&CameraState> {
        self.cameras.iter().find(|c| c.id == id)
    }

    /// Lista todas las cámaras.
    pub fn list_cameras(&self) -> Vec<CameraId> {
        self.cameras.iter().map(|c| c.id.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{vec3, quat};

    #[test]
    fn create_and_update_camera() {
        let mut reg = CameraRegistry::new();
        let proj = ProjectionDef {
            fov_deg: 75.0,
            near: 0.1,
            far: 1000.0,
            aspect_ratio: 16.0 / 9.0,
        };

        assert!(reg
            .create_camera(CameraId("cam1".into()), CameraMode::FirstPerson, proj)
            .is_ok());
        assert_eq!(reg.list_cameras().len(), 1);

        assert!(reg
            .update_camera_state(
                CameraId("cam1".into()),
                vec3(1.0, 2.0, 3.0),
                quat(0.0, 0.0, 0.0, 1.0)
            )
            .is_ok());

        let cam = reg.get_camera(CameraId("cam1".into())).unwrap();
        assert_eq!(cam.position, vec3(1.0, 2.0, 3.0));
    }

    #[test]
    fn bind_camera_to_entity() {
        let mut reg = CameraRegistry::new();
        let proj = ProjectionDef {
            fov_deg: 75.0,
            near: 0.1,
            far: 1000.0,
            aspect_ratio: 16.0 / 9.0,
        };
        reg.create_camera(
            CameraId("cam2".into()),
            CameraMode::FirstPerson,
            proj,
        )
        .unwrap();

        assert!(reg
            .bind_to_entity(CameraId("cam2".into()), "jugador1".into(), 4.0)
            .is_ok());

        let cam = reg.get_camera(CameraId("cam2".into())).unwrap();
        assert_eq!(cam.target_entity, Some("jugador1".into()));
        assert_eq!(cam.target_distance, 4.0);
        assert_eq!(cam.mode, CameraMode::ThirdPerson);
    }

    #[test]
    fn reject_invalid_fov() {
        let mut reg = CameraRegistry::new();
        let proj = ProjectionDef {
            fov_deg: 200.0, // fuera de rango
            near: 0.1,
            far: 1000.0,
            aspect_ratio: 16.0 / 9.0,
        };
        assert!(matches!(
            reg.create_camera(
                CameraId("bad".into()),
                CameraMode::FirstPerson,
                proj
            ),
            Err(CameraError::InvalidFov(_))
        ));
    }

    #[test]
    fn register_and_start_sequence() {
        let mut reg = CameraRegistry::new();
        let proj = ProjectionDef {
            fov_deg: 75.0,
            near: 0.1,
            far: 1000.0,
            aspect_ratio: 16.0 / 9.0,
        };
        reg.create_camera(
            CameraId("cam3".into()),
            CameraMode::FirstPerson,
            proj,
        )
        .unwrap();

        let seq = CameraSequence {
            name: "intro".into(),
            duration_sec: 5.0,
            keyframes: vec![CameraKeyframe {
                time_sec: 0.0,
                position: vec3(0.0, 5.0, -10.0),
                rotation: quat(0.0, 0.0, 0.0, 1.0),
                fov_deg: 75.0,
            }],
            looped: false,
            smooth_interpolation: true,
        };
        assert!(reg.register_sequence(seq).is_ok());
        assert!(reg
            .start_sequence(CameraId("cam3".into()), "intro")
            .is_ok());

        let cam = reg.get_camera(CameraId("cam3".into())).unwrap();
        assert_eq!(cam.active_sequence, Some("intro".into()));
        assert_eq!(cam.mode, CameraMode::Cinematic);
    }
}
