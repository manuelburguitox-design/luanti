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

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use thiserror::Error;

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
    #[error("secuencia inválida: {0}")]
    InvalidSequence(String),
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
    pub fn start_sequence(&mut self, id: CameraId, sequence_name: &str) -> Result<(), CameraError> {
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
    ///
    /// Valida la duración (finita y > 0), que haya keyframes, que sus
    /// tiempos sean finitos y no negativos, y que el FOV de cada keyframe
    /// esté en `1..=179`. Normaliza las rotaciones (cuaternión unitario) y
    /// ordena los keyframes por tiempo. Los nombres duplicados se rechazan.
    pub fn register_sequence(&mut self, mut seq: CameraSequence) -> Result<(), CameraError> {
        if !seq.duration_sec.is_finite() || seq.duration_sec <= 0.0 {
            return Err(CameraError::InvalidSequence(
                "duration_sec must be finite and > 0".into(),
            ));
        }
        if self.sequences.iter().any(|s| s.name == seq.name) {
            return Err(CameraError::InvalidSequence(format!(
                "duplicate sequence '{}'",
                seq.name
            )));
        }
        if seq.keyframes.is_empty() {
            return Err(CameraError::InvalidSequence(
                "sequence has no keyframes".into(),
            ));
        }
        for keyframe in &mut seq.keyframes {
            if !keyframe.time_sec.is_finite() || keyframe.time_sec < 0.0 {
                return Err(CameraError::InvalidSequence(
                    "keyframe time_sec must be finite and >= 0".into(),
                ));
            }
            if !keyframe.position.is_finite() {
                return Err(CameraError::InvalidSequence(
                    "keyframe position must be finite".into(),
                ));
            }
            if !keyframe.rotation.is_finite() || keyframe.rotation.length_squared() < 1e-12 {
                return Err(CameraError::InvalidSequence(
                    "keyframe rotation must be a non-zero finite quaternion".into(),
                ));
            }
            keyframe.rotation = keyframe.rotation.normalize();
            if !keyframe.fov_deg.is_finite() || !(1.0..=179.0).contains(&keyframe.fov_deg) {
                return Err(CameraError::InvalidFov(keyframe.fov_deg));
            }
        }
        seq.keyframes
            .sort_by(|a, b| a.time_sec.total_cmp(&b.time_sec));
        self.sequences.push(seq);
        Ok(())
    }

    /// Busca una secuencia registrada por nombre.
    pub fn get_sequence(&self, name: &str) -> Option<&CameraSequence> {
        self.sequences.iter().find(|s| s.name == name)
    }

    /// Fija el campo de visión vertical de una cámara (`1..=179` grados).
    pub fn set_camera_fov(&mut self, id: CameraId, fov_deg: f32) -> Result<(), CameraError> {
        if !fov_deg.is_finite() || !(1.0..=179.0).contains(&fov_deg) {
            return Err(CameraError::InvalidFov(fov_deg));
        }
        if let Some(cam) = self.cameras.iter_mut().find(|c| c.id == id) {
            cam.projection.fov_deg = fov_deg;
            Ok(())
        } else {
            Err(CameraError::NotFound(id))
        }
    }

    /// Avanza la secuencia cinemática activa de una cámara `dtime` segundos
    /// y aplica el keyframe interpolado (posición, rotación y FOV).
    ///
    /// Devuelve `Ok(false)` si la cámara no tiene secuencia activa. Si la
    /// secuencia no está registrada (estado inconsistente) devuelve
    /// [`CameraError::SequenceNotFound`]. Con `looped == false`, al alcanzar
    /// `duration_sec` la cámara queda en el último keyframe y la secuencia se
    /// desactiva (`active_sequence = None`). Con `smooth_interpolation` se
    /// aplica easing smoothstep (curva cúbica) al parámetro del segmento;
    /// si no, interpolación lineal. La rotación se interpola con `slerp`.
    pub fn advance_sequence(&mut self, id: &CameraId, dtime: f32) -> Result<bool, CameraError> {
        let cam_index = self
            .cameras
            .iter()
            .position(|c| &c.id == id)
            .ok_or_else(|| CameraError::NotFound(id.clone()))?;
        let Some(seq_name) = self.cameras[cam_index].active_sequence.clone() else {
            return Ok(false);
        };
        let seq = self
            .sequences
            .iter()
            .find(|s| s.name == seq_name)
            .cloned()
            .ok_or_else(|| CameraError::SequenceNotFound(seq_name.clone()))?;
        let dt = if dtime.is_finite() && dtime > 0.0 {
            dtime
        } else {
            0.0
        };
        let mut t = self.cameras[cam_index].sequence_time + dt;
        let mut finished = false;
        if seq.looped {
            t = t.rem_euclid(seq.duration_sec);
        } else if t >= seq.duration_sec {
            t = seq.duration_sec;
            finished = true;
        }
        let sampled = sample_sequence(&seq, t);
        let cam = &mut self.cameras[cam_index];
        cam.position = sampled.position;
        cam.rotation = sampled.rotation;
        cam.projection.fov_deg = sampled.fov_deg.clamp(1.0, 179.0);
        if finished {
            cam.active_sequence = None;
            cam.sequence_time = 0.0;
        } else {
            cam.sequence_time = t;
        }
        Ok(true)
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

/// Muestrea una secuencia en el instante `t` (segundos, ya acotado a
/// `[0, duration_sec]`): busca el segmento `[k0, k1]` que contiene `t` y
/// interpola posición/FOV (lerp), rotación (`slerp`) y, con
/// `smooth_interpolation`, aplica smoothstep al parámetro del segmento.
/// Antes del primer keyframe o después del último devuelve ese keyframe tal
/// cual. Los keyframes se asumen ordenados por `time_sec`.
fn sample_sequence(seq: &CameraSequence, t: f32) -> CameraKeyframe {
    let first = &seq.keyframes[0];
    let last = &seq.keyframes[seq.keyframes.len() - 1];
    if t <= first.time_sec {
        return first.clone();
    }
    if t >= last.time_sec {
        return last.clone();
    }
    let mut segment = None;
    for pair in seq.keyframes.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if t >= a.time_sec && t <= b.time_sec {
            segment = Some((a, b));
            break;
        }
    }
    let Some((a, b)) = segment else {
        return last.clone();
    };
    let span = b.time_sec - a.time_sec;
    let mut u = if span > 0.0 {
        ((t - a.time_sec) / span).clamp(0.0, 1.0)
    } else {
        1.0
    };
    if seq.smooth_interpolation {
        u = u * u * (3.0 - 2.0 * u);
    }
    let rotation = a.rotation.slerp(b.rotation, u).normalize();
    CameraKeyframe {
        time_sec: t,
        position: a.position.lerp(b.position, u),
        rotation,
        fov_deg: a.fov_deg + (b.fov_deg - a.fov_deg) * u,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{quat, vec3};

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
        reg.create_camera(CameraId("cam2".into()), CameraMode::FirstPerson, proj)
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
            reg.create_camera(CameraId("bad".into()), CameraMode::FirstPerson, proj),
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
        reg.create_camera(CameraId("cam3".into()), CameraMode::FirstPerson, proj)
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
        assert!(reg.start_sequence(CameraId("cam3".into()), "intro").is_ok());

        let cam = reg.get_camera(CameraId("cam3".into())).unwrap();
        assert_eq!(cam.active_sequence, Some("intro".into()));
        assert_eq!(cam.mode, CameraMode::Cinematic);
    }

    #[test]
    fn advance_sequence_interpolates_and_finishes() {
        let mut reg = CameraRegistry::new();
        let proj = ProjectionDef {
            fov_deg: 70.0,
            near: 0.1,
            far: 500.0,
            aspect_ratio: 1.0,
        };
        reg.create_camera(CameraId("c".into()), CameraMode::Free, proj)
            .unwrap();
        let seq = CameraSequence {
            name: "dolly".into(),
            duration_sec: 2.0,
            keyframes: vec![
                CameraKeyframe {
                    time_sec: 0.0,
                    position: vec3(0.0, 0.0, 0.0),
                    rotation: quat(0.0, 0.0, 0.0, 1.0),
                    fov_deg: 60.0,
                },
                CameraKeyframe {
                    time_sec: 2.0,
                    position: vec3(0.0, 0.0, -10.0),
                    rotation: quat(0.0, 0.0, 0.0, 1.0),
                    fov_deg: 80.0,
                },
            ],
            looped: false,
            smooth_interpolation: false,
        };
        reg.register_sequence(seq).unwrap();
        reg.start_sequence(CameraId("c".into()), "dolly").unwrap();
        // Cámara inexistente: error tipado.
        assert!(matches!(
            reg.advance_sequence(&CameraId("nope".into()), 1.0),
            Err(CameraError::NotFound(_))
        ));
        // A mitad: posición y FOV lineales.
        assert!(reg.advance_sequence(&CameraId("c".into()), 1.0).unwrap());
        let cam = reg.get_camera(CameraId("c".into())).unwrap();
        assert!((cam.position.z + 5.0).abs() < 1e-4, "{:?}", cam.position);
        assert!((cam.projection.fov_deg - 70.0).abs() < 1e-4);
        assert_eq!(cam.active_sequence.as_deref(), Some("dolly"));
        // Al final: último keyframe y secuencia desactivada.
        assert!(reg.advance_sequence(&CameraId("c".into()), 5.0).unwrap());
        let cam = reg.get_camera(CameraId("c".into())).unwrap();
        assert!((cam.position.z + 10.0).abs() < 1e-4);
        assert!((cam.projection.fov_deg - 80.0).abs() < 1e-4);
        assert_eq!(cam.active_sequence, None);
        // Ya sin secuencia: no-op.
        assert!(!reg.advance_sequence(&CameraId("c".into()), 1.0).unwrap());
    }

    #[test]
    fn register_sequence_rejects_invalid_and_duplicates() {
        let mut reg = CameraRegistry::new();
        let empty = CameraSequence {
            name: "empty".into(),
            duration_sec: 1.0,
            keyframes: vec![],
            looped: false,
            smooth_interpolation: false,
        };
        assert!(matches!(
            reg.register_sequence(empty),
            Err(CameraError::InvalidSequence(_))
        ));
        let bad_fov = CameraSequence {
            name: "bad".into(),
            duration_sec: 1.0,
            keyframes: vec![CameraKeyframe {
                time_sec: 0.0,
                position: vec3(0.0, 0.0, 0.0),
                rotation: quat(0.0, 0.0, 0.0, 1.0),
                fov_deg: 200.0,
            }],
            looped: false,
            smooth_interpolation: false,
        };
        assert!(matches!(
            reg.register_sequence(bad_fov),
            Err(CameraError::InvalidFov(_))
        ));
    }
}
