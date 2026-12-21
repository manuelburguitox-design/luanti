//! # lparticles_linked — Partículas vinculadas a entidades y nodos (Fase 17)
//!
//! Crate de partículas ancladas para el motor Luanti. Proporciona el
//! mecanismo genérico de partículas vinculadas ([`ParticleSystem`]);
//! el contenido concreto (humo, fuego, burbujas, chispas) lo registrarán
//! después los mods/capas de contenido.
//!
//! # Diseño
//!
//! * Cada tipo de partícula tiene un [`ParticleDef`] con textura, color,
//!   gravedad, vida y tamaño.
//! * Cada partícula viva tiene un [`ParticleState`] con posición, velocidad,
//!   edad y vinculaciones a nodo o entidad.
//! * [`ParticleSystem`] gestiona la simulación: actualizar posiciones,
//!   aplicar gravedad, expirar partículas viejas, emitir nuevas.
//! * Las partículas pueden estar vinculadas a un nodo (posición fija del
//!   mundo) o a una entidad (sigue a la entidad).
//! * Todo es pura lógica (sin E/S, sin red, sin GPU), testeable de forma
//!   determinista. El render se hace en lrender/lmods.

pub mod particle;

pub use particle::{ParticleDef, ParticleState, ParticleSystem, ParticleType};
