//! # lmodels — modelos 3D y animaciones para la Capa Visual 2
//!
//! Provee a la API general el control sobre:
//! - Carga y definición de modelos 3D (glTF, OBJ, o formato DSL propio)
//! - Animaciones esqueléticas y por keyframes
//! - Adjuntos/huesos (ítem en mano, armadura, etc.)
//! - LOD (niveles de detalle)
//! - Bounding boxes y hitboxes
//!
//! Todo se declara en `mod.toml` y se aplica como órdenes validadas por Rust.

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Identificador de un modelo 3D.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelId(pub String);

/// Identificador de una animación.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AnimId(pub String);

/// Formato de archivo de modelo soportado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum ModelFormat {
    Gltf = 0,
    Obj = 1,
    Dsl = 2, // Formato DSL interno, seguro para sandbox
}

/// Nodo de una jerarquía esquelética.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoneDef {
    pub name: String,
    pub parent: Option<String>,
    pub bind_position: Vec3,
    pub bind_rotation: Quat,
    pub bind_scale: Vec3,
}

/// Frame de animación para un hueso.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoneFrame {
    pub time_sec: f32,
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

/// Secuencia de animación.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimSequence {
    pub id: AnimId,
    pub name: String,
    pub duration_sec: f32,
    pub frames_per_bone: Vec<(String, Vec<BoneFrame>)>,
    pub looped: bool,
}

/// Definición de un modelo 3D completo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelDef {
    pub id: ModelId,
    pub format: ModelFormat,
    /// Datos crudos del modelo (bytes del archivo glTF/OBJ/DSL).
    /// Límite: 50 MiB por modelo.
    pub data: Vec<u8>,
    /// Huesos del esqueleto (vacío si no es animado esqueléticamente).
    pub bones: Vec<BoneDef>,
    /// Animaciones incluidas.
    pub animations: Vec<AnimSequence>,
    /// Caja de colisión del modelo (AABB).
    pub collision_box: Option<[Vec3; 2]>,
    /// LODs disponibles (distancia -> índice de malla).
    pub lods: Vec<(f32, u32)>,
}

/// Errores tipados del sistema de modelos.
#[derive(Debug, Error)]
pub enum ModelError {
    #[error("modelo no encontrado: {0:?}")]
    NotFound(ModelId),
    #[error("animación no encontrada: {0:?}")]
    AnimNotFound(AnimId),
    #[error("modelo demasiado grande: {0} bytes (máx. 50 MiB)")]
    TooLarge(usize),
    #[error("formato de modelo no soportado")]
    UnsupportedFormat,
    #[error("ID de modelo duplicado: {0:?}")]
    DuplicateId(String),
    #[error("fallo de parseo del modelo")]
    ParseError,
}

/// Registro de modelos y animaciones activos.
#[derive(Debug, Clone, Default)]
pub struct ModelRegistry {
    models: Vec<(ModelId, ModelDef)>,
    animations: Vec<(ModelId, Vec<AnimSequence>)>,
}

impl ModelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra un modelo 3D con sus animaciones.
    pub fn register_model(&mut self, model: ModelDef) -> Result<(), ModelError> {
        if self.models.iter().any(|(id, _)| *id == model.id) {
            return Err(ModelError::DuplicateId(model.id.0.clone()));
        }

        if model.data.len() > 50 * 1024 * 1024 {
            return Err(ModelError::TooLarge(model.data.len()));
        }

        // Validar que no haya IDs de animación duplicados dentro del modelo
        let mut anim_ids = std::collections::HashSet::new();
        for anim in &model.animations {
            if !anim_ids.insert(anim.id.0.clone()) {
                return Err(ModelError::DuplicateId(format!("anim {}", anim.id.0)));
            }
        }

        let model_id = model.id.clone();
        let animations = model.animations.clone();
        self.models.push((model_id.clone(), model));

        if !animations.is_empty() {
            self.animations.push((model_id, animations));
        }

        Ok(())
    }

    /// Obtiene un modelo por ID.
    pub fn get_model(&self, id: &ModelId) -> Option<&ModelDef> {
        self.models
            .iter()
            .find(|(mid, _)| mid == id)
            .map(|(_, m)| m)
    }

    /// Obtiene las animaciones de un modelo.
    pub fn get_animations(&self, id: &ModelId) -> Option<&[AnimSequence]> {
        self.animations
            .iter()
            .find(|(mid, _)| mid == id)
            .map(|(_, as_)| as_.as_slice())
    }

    /// Lista todos los IDs de modelo.
    pub fn list_model_ids(&self) -> Vec<ModelId> {
        self.models.iter().map(|(id, _)| id.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{quat, vec3};

    #[test]
    fn register_and_get_model() {
        let mut reg = ModelRegistry::new();
        let model = ModelDef {
            id: ModelId("player".into()),
            format: ModelFormat::Gltf,
            data: vec![1u8; 1000],
            bones: vec![BoneDef {
                name: "head".into(),
                parent: None,
                bind_position: vec3(0.0, 1.7, 0.0),
                bind_rotation: Quat::IDENTITY,
                bind_scale: Vec3::ONE,
            }],
            animations: vec![AnimSequence {
                id: AnimId("walk".into()),
                name: "Walk".into(),
                duration_sec: 1.0,
                frames_per_bone: vec![(
                    "head".into(),
                    vec![BoneFrame {
                        time_sec: 0.0,
                        position: vec3(0.0, 0.0, 0.0),
                        rotation: quat(0.0, 0.0, 0.0, 1.0),
                        scale: Vec3::ONE,
                    }],
                )],
                looped: true,
            }],
            collision_box: Some([vec3(-0.3, 0.0, -0.3), vec3(0.3, 1.8, 0.3)]),
            lods: vec![(10.0, 0), (50.0, 1)],
        };

        assert!(reg.register_model(model).is_ok());
        assert!(reg.get_model(&ModelId("player".into())).is_some());
        assert_eq!(reg.list_model_ids().len(), 1);

        let anims = reg.get_animations(&ModelId("player".into())).unwrap();
        assert_eq!(anims.len(), 1);
        assert_eq!(anims[0].id, AnimId("walk".into()));
    }

    #[test]
    fn reject_duplicate_model_id() {
        let mut reg = ModelRegistry::new();
        let model = ModelDef {
            id: ModelId("dup".into()),
            format: ModelFormat::Dsl,
            data: vec![0u8; 100],
            bones: vec![],
            animations: vec![],
            collision_box: None,
            lods: vec![],
        };
        assert!(reg.register_model(model.clone()).is_ok());
        assert!(matches!(
            reg.register_model(model),
            Err(ModelError::DuplicateId(_))
        ));
    }

    #[test]
    fn reject_oversized_model() {
        let mut reg = ModelRegistry::new();
        let model = ModelDef {
            id: ModelId("big".into()),
            format: ModelFormat::Gltf,
            data: vec![0u8; 51 * 1024 * 1024], // > 50 MiB
            bones: vec![],
            animations: vec![],
            collision_box: None,
            lods: vec![],
        };
        assert!(matches!(
            reg.register_model(model),
            Err(ModelError::TooLarge(_))
        ));
    }
}
