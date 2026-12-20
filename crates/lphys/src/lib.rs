//! # lphys — física de vóxeles determinista (ola A3 de la API de mods)
//!
//! Crate de física del motor Luanti en Rust: gravedad, colisión AABB contra
//! el mapa, fricción, salto y daño por caída. Es el cimiento de la ola A3
//! (hooks de motor con sandbox/capacidades): el jugador y las entidades se
//! mueven con este mismo núcleo, y los mods lo controlan vía [`lmods`]
//! (comandos/consultas/eventos con capacidades), nunca tocando el estado
//! directamente.
//!
//! ## Modelo
//!
//! Un [`Body`] es una AABB (pies = centro inferior) con posición, velocidad,
//! vida y bandera de vuelo. [`Body::simulate`] integra un paso de `dt`:
//! control (gravedad, salto, fricción, horizontal) → integración con
//! colisión eje a eje con **substeps** anti-tunneling → contacto con el suelo
//! y daño por caída. Determinista (sin azar/reloj/orden de HashMap) y sin
//! pánicos (toda entrada inválida se reconduce a un resultado seguro).
//!
//! La colisión pregunta por un [`SolidProvider`] (¿el vóxel `pos` es
//! sólido?): [`MapSolid`] lo adapta a un [`lmap::Map`] + [`lmap::
//! ContentDefinitions`] en producción; los tests usan providers propios.
//!
//! ## Subset documentado (ola A3)
//!
//! - Sin física de fluidos (agua/nada/flotar): llega con la capa de líquidos.
//! - Sin `step_height` (subir escalones automáticos): el jugador salta.
//! - Sin plataformas/movimiento de载体 (empuje, portadores): diferido.
//! - La solidez es [`ContentDefinition::solid`](lmap::ContentDefinition::
//!   solid); un vóxel sin bloque cargado o con contenido no registrado no es
//!   sólido (aire), consistente con el raycast de `landroid`.
//!
//! ## Quién lo consume
//!
//! - `lserver`: el jugador y las entidades del servidor se simulan aquí
//!   (server-authoritative) en el tick de mundo, con [`MapSolid`] sobre el
//!   `Map` del servidor.
//! - `landroid`: el modo solo reemplaza el vuelo libre por física con
//!   gravedad/colisión/salto (jugador caminable), mismo [`MapSolid`].
//!
//! Ejemplo:
//!
//! ```
//! use lphys::{Body, MoveInput, PhysicsConfig, SolidProvider, V3F, V3S};
//!
//! let cfg = PhysicsConfig::default();
//! // Provider trivial de prueba: sin suelo (el cuerpo cae libre).
//! struct NoGround;
//! impl SolidProvider for NoGround {
//!     fn is_solid(&self, _pos: V3S) -> bool {
//!         false
//!     }
//! }
//! let mut body = Body::new(V3F::new(0.5, 10.0, 0.5));
//! // Un paso: cae por gravedad (sin suelo aún).
//! let r = body.simulate(&MoveInput::NONE, &cfg, &NoGround, 0.05);
//! assert!(body.position.y < 10.0, "cae");
//! assert!(!r.on_ground);
//! ```

pub mod body;
pub mod collision;
pub mod config;

pub use body::{Body, MoveInput, StepResult, DEFAULT_MAX_HEALTH};
pub use collision::{aabb_solid, ground_below, MapSolid, SolidProvider};
pub use config::PhysicsConfig;
// Re-export de los tipos de fundamento que consume la física (ergonomía:
// quien usa lphys no necesita dependecer de lcore directamente).
pub use lcore::{NodeId, V3F, V3S};
