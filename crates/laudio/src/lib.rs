//! # laudio — Sistema de audio del motor Luanti
//!
//! Crate de audio para la Fase 15 (Audio, ola A9). Proporciona el mecanismo
//! genérico de reproducción de sonidos ([`AudioEngine`]); el contenido
//! concreto (sonidos del juego, música de fondo, ambiente por bioma) lo
//! registrarán después los mods/capas de contenido.
//!
//! # Diseño
//!
//! * Cada sonido tiene un [`SoundDef`] con nombre, tipo ([`SoundType`]),
//!   volumen, pitch y si se repite en bucle.
//! * Los tipos [`SoundType::Effect2D`], [`SoundType::Effect3D`],
//!   [`SoundType::Music`] y [`SoundType::Ambient`] determinan cómo se
//!   reproduce el sonido.
//! * Los sonidos 3D llevan una posición en el mundo ([`SoundInstance`]);
//!   el motor aplica atenuación por distancia respecto al oyente (cámara del
//!   jugador).
//! * El registro de sonidos vive en [`SoundRegistry`]; las instancias
//!   activas viven en [`AudioEngine`].
//! * Todo es pura lógica (sin E/S, sin red, sin backend de audio real),
//!   testeable de forma determinista en host. El backend de audio nativo
//!   (OpenAL, AAudio, etc.) se integra en las capas superiores
//!   (`lserver`/`landroid`).
//!
//! # Comandos para mods (cableados en lserver)
//!
//! * [`crate::lmods::api::ModCommand::PlaySound`] — reproduce un sonido
//!   registrado.
//! * [`crate::lmods::api::ModCommand::StopSound`] — detiene una instancia.
//! * [`crate::lmods::api::ModCommand::PlayMusic`] — inicia música de fondo.
//! * [`crate::lmods::api::ModCommand::StopMusic`] — detiene la música.
//!
//! # Eventos para mods
//!
//! * [`crate::lmods::api::ModEvent::SoundFinished`] — se dispara cuando un
//!   sonido termina de reproducirse.

pub mod engine;
pub mod sound;

pub use engine::AudioEngine;
pub use sound::{
    SoundDef, SoundId, SoundInstance, SoundInstanceId, SoundRegistry, SoundRegistryError, SoundType,
};
