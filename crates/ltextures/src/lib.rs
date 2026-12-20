//! # ltextures — sistema de texturas, atlas y materiales para la Capa Visual 2
//!
//! Provee a la API general (mods Luau/WASM) el control sobre:
//! - Texturas individuales y packs de texturas
//! - Atlas de texturas (empaquetado para GPU)
//! - Materiales (alfa, transparencia, emisivo, animado)
//! - Validación de assets antes de enviarlos a la GPU
//!
//! Todo pasa por la API general: un mod declara `texture_packs` en `mod.toml`
//! y los efectos se aplican como órdenes validadas por Rust. Nunca hay acceso
//! directo a archivos o GPU desde un mod.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Identificador único de una textura dentro de un paquete.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextureId(pub String);

/// Identificador de un paquete de texturas.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TexturePackId(pub String);

/// Dimensiones de una textura (en píxeles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextureSize {
    pub width: u32,
    pub height: u32,
}

/// Formato de píxeles soportado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum PixelFormat {
    Rgba8 = 0,
    Rgba16F = 1,
    Rgba32F = 2,
}

/// Modo de repetición de textura.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum WrapMode {
    Repeat = 0,
    ClampToEdge = 1,
    MirroredRepeat = 2,
}

/// Filtro de muestreo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum FilterMode {
    Nearest = 0,
    Linear = 1,
}

/// Definición de un material para un nodo, ítem o entidad.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialDef {
    /// Textura base (diffuse/albedo).
    pub base_texture: Option<TextureId>,
    /// Textura de normales (opcional).
    pub normal_texture: Option<TextureId>,
    /// Textura de emisión (brillo propio).
    pub emissive_texture: Option<TextureId>,
    /// Color base multiplicador.
    pub base_color: [f32; 4],
    /// Factor de transparencia (0 = invisible, 1 = opaco).
    pub alpha: f32,
    /// Modo de envoltura de coordenadas UV.
    pub wrap_mode: WrapMode,
    /// Filtro de muestreo.
    pub filter_mode: FilterMode,
    /// Si la textura es animada (cicla entre frames).
    pub animated: bool,
    /// FPS de animación (si animated == true).
    pub anim_fps: f32,
}

/// Definición de una entrada de textura en un paquete.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextureEntry {
    pub id: TextureId,
    pub size: TextureSize,
    pub format: PixelFormat,
    /// Datos crudos de la textura (RGBA, sin comprimir).
    /// Límite: 16 MiB por textura.
    pub data: Vec<u8>,
}

/// Paquete de texturas completo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TexturePack {
    pub id: TexturePackId,
    /// Entradas de textura del paquete.
    pub entries: Vec<TextureEntry>,
    /// Materiales definidos por este paquete.
    pub materials: Vec<(String, MaterialDef)>,
}

/// Errores tipados del sistema de texturas.
#[derive(Debug, Error)]
pub enum TextureError {
    #[error("textura no encontrada: {0:?}")]
    NotFound(TextureId),
    #[error("paquete de texturas no encontrado: {0:?}")]
    PackNotFound(TexturePackId),
    #[error("textura demasiado grande: {0} bytes (máx. 16 MiB)")]
    TooLarge(usize),
    #[error("dimensiones inválidas: {0}x{1}")]
    InvalidDimensions(u32, u32),
    #[error("formato de píxeles no soportado")]
    UnsupportedFormat,
    #[error("ID de textura duplicado: {0:?}")]
    DuplicateId(String),
    #[error("fallo de decodificación de imagen")]
    DecodeError,
}

/// Registro de texturas y materiales activos.
#[derive(Debug, Clone, Default)]
pub struct TextureRegistry {
    packs: Vec<TexturePack>,
    textures: Vec<(TextureId, TextureEntry)>,
    materials: Vec<(String, MaterialDef)>,
}

impl TextureRegistry {
    /// Crea un registro vacío.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra un paquete de texturas completo.
    /// Valida dimensiones, límites de tamaño y IDs duplicados.
    pub fn register_pack(&mut self, pack: TexturePack) -> Result<(), TextureError> {
        // Verificar IDs duplicados
        for entry in &pack.entries {
            if self.textures.iter().any(|(id, _)| *id == entry.id) {
                return Err(TextureError::DuplicateId(entry.id.0.clone()));
            }
        }

        // Validar cada entrada
        for entry in &pack.entries {
            if entry.size.width == 0 || entry.size.height == 0 {
                return Err(TextureError::InvalidDimensions(
                    entry.size.width,
                    entry.size.height,
                ));
            }
            if entry.data.len() > 16 * 1024 * 1024 {
                return Err(TextureError::TooLarge(entry.data.len()));
            }
        }

        // Agregar materiales
        for (name, mat) in &pack.materials {
            self.materials.push((name.clone(), mat.clone()));
        }

        // Agregar texturas
        for entry in &pack.entries {
            self.textures.push((entry.id.clone(), entry.clone()));
        }

        self.packs.push(pack);
        Ok(())
    }

    /// Obtiene una entrada de textura por ID.
    pub fn get_texture(&self, id: &TextureId) -> Option<&TextureEntry> {
        self.textures
            .iter()
            .find(|(tid, _)| tid == id)
            .map(|(_, e)| e)
    }

    /// Obtiene un material por nombre.
    pub fn get_material(&self, name: &str) -> Option<&MaterialDef> {
        self.materials
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, m)| m)
    }

    /// Lista todos los IDs de textura registrados.
    pub fn list_texture_ids(&self) -> Vec<TextureId> {
        self.textures.iter().map(|(id, _)| id.clone()).collect()
    }

    /// Lista todos los nombres de material registrados.
    pub fn list_material_names(&self) -> Vec<String> {
        self.materials.iter().map(|(n, _)| n.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_and_get_texture() {
        let mut reg = TextureRegistry::new();
        let pack = TexturePack {
            id: TexturePackId("test_pack".into()),
            entries: vec![TextureEntry {
                id: TextureId("stone".into()),
                size: TextureSize {
                    width: 16,
                    height: 16,
                },
                format: PixelFormat::Rgba8,
                data: vec![0u8; 16 * 16 * 4],
            }],
            materials: vec![(
                "stone_mat".into(),
                MaterialDef {
                    base_texture: Some(TextureId("stone".into())),
                    normal_texture: None,
                    emissive_texture: None,
                    base_color: [1.0, 1.0, 1.0, 1.0],
                    alpha: 1.0,
                    wrap_mode: WrapMode::Repeat,
                    filter_mode: FilterMode::Nearest,
                    animated: false,
                    anim_fps: 0.0,
                },
            )],
        };

        assert!(reg.register_pack(pack).is_ok());
        assert!(reg.get_texture(&TextureId("stone".into())).is_some());
        assert_eq!(reg.list_texture_ids().len(), 1);
        assert_eq!(reg.list_material_names().len(), 1);
        assert!(reg.get_material("stone_mat").is_some());
    }

    #[test]
    fn reject_duplicate_texture_id() {
        let mut reg = TextureRegistry::new();
        let entry = TextureEntry {
            id: TextureId("dup".into()),
            size: TextureSize {
                width: 8,
                height: 8,
            },
            format: PixelFormat::Rgba8,
            data: vec![0u8; 8 * 8 * 4],
        };
        let pack1 = TexturePack {
            id: TexturePackId("p1".into()),
            entries: vec![entry.clone()],
            materials: vec![],
        };
        let pack2 = TexturePack {
            id: TexturePackId("p2".into()),
            entries: vec![entry],
            materials: vec![],
        };

        assert!(reg.register_pack(pack1).is_ok());
        assert!(matches!(
            reg.register_pack(pack2),
            Err(TextureError::DuplicateId(_))
        ));
    }

    #[test]
    fn reject_oversized_texture() {
        let mut reg = TextureRegistry::new();
        let pack = TexturePack {
            id: TexturePackId("big".into()),
            entries: vec![TextureEntry {
                id: TextureId("big_tex".into()),
                size: TextureSize {
                    width: 1,
                    height: 1,
                },
                format: PixelFormat::Rgba8,
                data: vec![0u8; 17 * 1024 * 1024], // > 16 MiB
            }],
            materials: vec![],
        };
        assert!(matches!(
            reg.register_pack(pack),
            Err(TextureError::TooLarge(_))
        ));
    }

    #[test]
    fn reject_invalid_dimensions() {
        let mut reg = TextureRegistry::new();
        let pack = TexturePack {
            id: TexturePackId("bad".into()),
            entries: vec![TextureEntry {
                id: TextureId("zero".into()),
                size: TextureSize {
                    width: 0,
                    height: 16,
                },
                format: PixelFormat::Rgba8,
                data: vec![0u8; 16 * 4],
            }],
            materials: vec![],
        };
        assert!(matches!(
            reg.register_pack(pack),
            Err(TextureError::InvalidDimensions(0, 16))
        ));
    }
}
