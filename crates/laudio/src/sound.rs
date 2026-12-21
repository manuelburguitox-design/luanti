//! Definición de sonido y registro de sonidos.
//!
//! Subset de la definición de sonido de motores de voxeles: nombre,
//! tipo, archivo de origen, volumen, pitch y bucle.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Tipo de sonido: determina cómo se reproduce y cómo se atenuará.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SoundType {
    /// Sonido 2D (sin posición en el mundo): UI, clics, notificaciones.
    /// Se reproduce a volumen completo sin atenuación.
    #[default]
    Effect2D,
    /// Sonido 3D (posicionado en el mundo): pasos, cavar, colocar, explosiones.
    /// Se atenúa por distancia respecto al oyente.
    Effect3D,
    /// Música de fondo: bucle, transición suave entre pistas, un solo
    /// pista a la vez.
    Music,
    /// Sonido de ambiente: viento, agua, cuevas. Bucle, atenuación suave.
    Ambient,
}

/// Definición de un sonido: propiedades compartidas por todos los tipos.
///
/// No deriva `Eq` porque contiene `f32` (volumen, pitch), que no implementa
/// `Eq`. Usa [`PartialEq`] para comparaciones.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SoundDef {
    /// Nombre único del sonido (p. ej. `"default:dig_stone"`,
    /// `"music:day"`).
    pub name: String,
    /// Ruta o identificador del archivo de audio (p. ej. `"sounds/dig.ogg"`).
    /// El backend de audio nativo lo resuelve a un buffer real.
    #[serde(default)]
    pub source: String,
    /// Tipo de sonido: determina reproducción y atenuación.
    #[serde(default)]
    pub sound_type: SoundType,
    /// Volumen (0.0 = silencio, 1.0 = normal, >1.0 = amplificado).
    #[serde(default = "default_volume")]
    pub volume: f32,
    /// Pitch (1.0 = normal, >1.0 = más agudo, <1.0 = más grave).
    #[serde(default = "default_pitch")]
    pub pitch: f32,
    /// ¿Se repite en bucle? (música y ambiente suelen hacer loop).
    #[serde(default = "default_false")]
    pub loop_: bool,
}

impl Default for SoundDef {
    fn default() -> Self {
        Self::new("default:unknown", "Sonido desconocido")
    }
}

impl SoundDef {
    /// Crea un sonido 2D con nombre y descripción de fuente.
    #[must_use]
    pub fn new(name: impl Into<String>, source: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            source: source.into(),
            sound_type: SoundType::Effect2D,
            volume: default_volume(),
            pitch: default_pitch(),
            loop_: false,
        }
    }

    /// Volumen por defecto (1.0 = normal).
    pub fn default_volume() -> f32 {
        1.0
    }

    /// Pitch por defecto (1.0 = normal).
    pub fn default_pitch() -> f32 {
        1.0
    }

    /// Valor por defecto para `loop_` (false).
    pub fn default_false() -> bool {
        false
    }

    /// ¿Es el sonido de tipo 2D?
    #[must_use]
    pub fn is_effect_2d(&self) -> bool {
        self.sound_type == SoundType::Effect2D
    }

    /// ¿Es el sonido de tipo 3D?
    #[must_use]
    pub fn is_effect_3d(&self) -> bool {
        self.sound_type == SoundType::Effect3D
    }

    /// ¿Es el sonido música?
    #[must_use]
    pub fn is_music(&self) -> bool {
        self.sound_type == SoundType::Music
    }

    /// ¿Es el sonido ambiente?
    #[must_use]
    pub fn is_ambient(&self) -> bool {
        self.sound_type == SoundType::Ambient
    }

    /// ¿Es el sonido de bucle (música o ambiente con loop)?
    #[must_use]
    pub fn is_looping(&self) -> bool {
        self.loop_ && (self.is_music() || self.is_ambient())
    }
}

/// Identificador de una instancia de sonido activa.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SoundInstanceId(pub u32);

impl SoundInstanceId {
    /// Nuevo id desde un número.
    #[must_use]
    pub fn new(id: u32) -> Self {
        Self(id)
    }

    /// Valor numérico del id.
    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }
}

/// Instancia de sonido activa: un sonido definido reproduciéndose (o a punto
/// de reproducirse) con sus parámetros de instancia.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundInstance {
    /// Identificador único de la instancia.
    pub id: SoundInstanceId,
    /// Nombre del sonido definido (resuelto contra el registro).
    pub sound_name: String,
    /// Tipo de sonido (copia de la definición para atenuación rápida).
    pub sound_type: SoundType,
    /// Posición en el mundo (solo para sonidos 3D; para 2D es irrelevante).
    pub position: Option<[f32; 3]>,
    /// Ganancia de instancia (modifica el volumen base del sonido).
    #[serde(default = "default_volume")]
    pub gain: f32,
    /// ¿Está reproduciéndose?
    pub playing: bool,
    /// ¿Ha terminado de reproducirse?
    pub finished: bool,
    /// ¿Se repite en bucle? (copia de la definición para tick rápido).
    pub looping: bool,
}

/// Errores del registro de sonidos.
#[derive(Debug, Error)]
pub enum SoundRegistryError {
    /// El nombre del sonido está vacío.
    #[error("sound name must not be empty")]
    EmptyName,
    /// El sonido ya está registrado con este nombre.
    #[error("sound '{name}' already registered (id {id})")]
    DuplicateName {
        /// Nombre duplicado.
        name: String,
        /// Id existente.
        id: SoundId,
    },
    /// El sonido no existe en el registro.
    #[error("sound '{name}' not found")]
    NotFound {
        /// Nombre no encontrado.
        name: String,
    },
    /// El id no existe en el registro.
    #[error("sound id {id} not found")]
    NotFoundById {
        /// Id no encontrado.
        id: SoundId,
    },
}

/// Identificador de sonido registrado en el registro.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SoundId(pub u16);

impl std::fmt::Display for SoundId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl SoundId {
    /// Nuevo id desde un número.
    #[must_use]
    pub fn new(id: u16) -> Self {
        Self(id)
    }

    /// Valor numérico del id.
    #[must_use]
    pub fn get(self) -> u16 {
        self.0
    }
}

/// Registro de sonidos: nombre → [`SoundDef`] e id → [`SoundDef`].
///
/// Los ids se asignan secuencialmente al registrar. La iteración es
/// determinista (orden de registro) gracias a `BTreeMap` por nombre.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SoundRegistry {
    /// Nombre → id.
    by_name: BTreeMap<String, SoundId>,
    /// Id → definición.
    by_id: BTreeMap<SoundId, SoundDef>,
    /// Siguiente id a asignar.
    next_id: u16,
}

impl SoundRegistry {
    /// Registro vacío.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Número de sonidos registrados.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// ¿Está vacío el registro?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Registra un sonido y devuelve su id asignado.
    ///
    /// # Errors
    ///
    /// [`SoundRegistryError::EmptyName`] si el nombre está vacío;
    /// [`SoundRegistryError::DuplicateName`] si el nombre ya existe.
    pub fn register(&mut self, def: SoundDef) -> Result<SoundId, SoundRegistryError> {
        if def.name.is_empty() {
            return Err(SoundRegistryError::EmptyName);
        }
        if self.by_name.contains_key(&def.name) {
            let id = self.by_name[&def.name];
            return Err(SoundRegistryError::DuplicateName {
                name: def.name.clone(),
                id,
            });
        }
        let id = SoundId::new(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.by_name.insert(def.name.clone(), id);
        self.by_id.insert(id, def);
        Ok(id)
    }

    /// Devuelve el id de un sonido por nombre, si existe.
    #[must_use]
    pub fn id_of(&self, name: &str) -> Option<SoundId> {
        self.by_name.get(name).copied()
    }

    /// Devuelve la definición por id, si existe.
    #[must_use]
    pub fn get(&self, id: SoundId) -> Option<&SoundDef> {
        self.by_id.get(&id)
    }

    /// Devuelve la definición por nombre, si existe.
    #[must_use]
    pub fn get_by_name(&self, name: &str) -> Option<&SoundDef> {
        self.id_of(name).and_then(|id| self.by_id.get(&id))
    }

    /// Lista todos los ids en orden de registro (ascendente por id).
    #[must_use]
    pub fn ids(&self) -> Vec<SoundId> {
        let mut ids: Vec<SoundId> = self.by_id.keys().copied().collect();
        ids.sort_by_key(|id| id.0);
        ids
    }

    /// Lista todas las definiciones en orden de registro.
    #[must_use]
    pub defs(&self) -> Vec<&SoundDef> {
        self.ids().iter().filter_map(|id| self.by_id.get(*id)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_and_get_by_name() {
        let mut reg = SoundRegistry::new();
        let id = reg
            .register(SoundDef::new("default:dig_stone", "sounds/dig_stone.ogg"))
            .expect("register sound");
        assert_eq!(reg.id_of("default:dig_stone"), Some(id));
        let def = reg.get(id).expect("get def");
        assert_eq!(def.name, "default:dig_stone");
        assert_eq!(def.sound_type, SoundType::Effect2D);
        assert!((def.volume - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn duplicate_name_is_rejected() {
        let mut reg = SoundRegistry::new();
        reg.register(SoundDef::new("default:dig", "sounds/dig.ogg"))
            .expect("first register");
        let err = reg
            .register(SoundDef::new("default:dig", "sounds/dig2.ogg"))
            .expect_err("dup register");
        assert!(matches!(err, SoundRegistryError::DuplicateName { .. }));
    }

    #[test]
    fn empty_name_is_rejected() {
        let mut reg = SoundRegistry::new();
        let err = reg.register(SoundDef::new("", "sounds/x.ogg")).expect_err("empty name");
        assert!(matches!(err, SoundRegistryError::EmptyName));
    }

    #[test]
    fn not_found_returns_none() {
        let reg = SoundRegistry::new();
        assert_eq!(reg.id_of("default:inexistente"), None);
        assert_eq!(reg.get(SoundId::new(0)), None);
        assert_eq!(reg.get_by_name("default:inexistente"), None);
    }

    #[test]
    fn ids_are_sequential_and_sorted() {
        let mut reg = SoundRegistry::new();
        let id_a = reg.register(SoundDef::new("a", "sounds/a.ogg")).expect("a");
        let id_b = reg.register(SoundDef::new("b", "sounds/b.ogg")).expect("b");
        let id_c = reg.register(SoundDef::new("c", "sounds/c.ogg")).expect("c");
        assert_eq!(id_a.get(), 0);
        assert_eq!(id_b.get(), 1);
        assert_eq!(id_c.get(), 2);
        let ids = reg.ids();
        assert_eq!(ids, vec![id_a, id_b, id_c]);
    }

    #[test]
    fn sound_type_flags() {
        let mut reg = SoundRegistry::new();
        let mut music = SoundDef::new("music:day", "sounds/day.ogg");
        music.sound_type = SoundType::Music;
        music.loop_ = true;
        reg.register(music).expect("music");
        let def = reg.get_by_name("music:day").expect("found");
        assert!(def.is_music());
        assert!(!def.is_effect_2d());
        assert!(def.is_looping());

        let mut ambient = SoundDef::new("ambient:wind", "sounds/wind.ogg");
        ambient.sound_type = SoundType::Ambient;
        ambient.loop_ = true;
        reg.register(ambient).expect("ambient");
        assert!(reg.get_by_name("ambient:wind").expect("found").is_ambient());
    }

    #[test]
    fn sound_instance_creation() {
        let instance = SoundInstance {
            id: SoundInstanceId::new(1),
            sound_name: "default:dig".to_string(),
            sound_type: SoundType::Effect2D,
            position: Some([1.0, 2.0, 3.0]),
            gain: 0.8,
            playing: true,
            finished: false,
            looping: false,
        };
        assert_eq!(instance.id.get(), 1);
        assert_eq!(instance.sound_name, "default:dig");
        assert_eq!(instance.sound_type, SoundType::Effect2D);
        assert_eq!(instance.position, Some([1.0, 2.0, 3.0]));
        assert!((instance.gain - 0.8).abs() < f32::EPSILON);
        assert!(instance.playing);
        assert!(!instance.finished);
        assert!(!instance.looping);
    }
}
