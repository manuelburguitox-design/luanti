//! # lfluids — Sistema de fluidos con flujo real (Fase 17)
//!
//! Crate de simulación de fluidos para el motor Luanti. Proporciona el
//! mecanismo genérico de fluidos ([`FluidSystem`]); el contenido concreto
//! (agua, lava, magma) lo registrarán después los mods/capas de contenido.
//!
//! # Diseño
//!
//! * Cada fluido tiene un [`FluidDef`] con tipo ([`FluidType`]), viscosidad,
//!   daño por contacto y si es source (no se agota).
//! * Los tipos [`FluidType::Water`], [`FluidType::Lava`], [`FluidType::Magma`]
//!   determinan el comportamiento base.
//! * Cada posición de nodo en el mundo puede tener un [`FluidState`] con
//!   nivel (source o flowing) y dirección de flujo.
//! * [`FluidSystem`] gestiona la simulación: propagación, evaporación,
//!   interacción agua-lava (obsidiana), daño por contacto.
//! * Todo es pura lógica (sin E/S, sin red), testeable de forma determinista.

pub mod fluid;

pub use fluid::{FluidDef, FluidState, FluidSystem, FluidType};
