//! # lengine_hooks — Engine hooks profundos (Fase 17)
//!
//! Crate de engine hooks para el motor Luanti. Proporciona el mecanismo
//! genérico de hooks de motor ([`EngineHookSystem`]); los hooks específicos
//! (on_step de física, on_frame de render, on_chunk_generated) los registran
//! los mods y el host los dispara en los puntos de integración del motor.
//!
//! # Diseño
//!
//! * Cada hook tiene un [`HookType`] que determina cuándo se dispara.
//! * Los mods registran hooks con [`EngineHookSystem::register_hook`].
//! * El host dispara los hooks con [`EngineHookSystem::dispatch_hook`] en los
//!   puntos de integración del motor.
//! * Todo es pura lógica (sin E/S, sin red), testeable de forma determinista.

pub mod hook;

pub use hook::{EngineHookDef, EngineHookEvent, EngineHookSystem, HookType};
