//! # lworldgen_mods — Generación de mundo por mod (Fase 17)
//!
//! Crate de generación de mundo para mods. Proporciona el mecanismo genérico
//! para que los mods registren biomas, decoraciones, árboles y reglas de
//! generación de terreno.
//!
//! # Diseño
//!
//! * Cada tipo de contenido generable tiene un [`WorldGenDef`] con nombre,
//!   tipo y parámetros.
//! * Los tipos [`WorldGenType::Biome`], [`WorldGenType::Decoration`],
//!   [`WorldGenType::Tree`], [`WorldGenType::Ore`] determinan el comportamiento.
//! * [`WorldGenSystem`] gestiona el registro y la aplicación de generadores
//!   de mundo por mod.
//! * Todo es pura lógica (sin E/S, sin red), testeable de forma determinista.

pub mod worldgen;

pub use worldgen::{BiomeDef, DecorationDef, TreeDef, WorldGenDef, WorldGenSystem, WorldGenType};
