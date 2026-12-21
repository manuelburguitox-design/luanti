//! # lshader — capa 3 de shaders opt-in (APK final)
//!
//! Implementa el subsistema de shaders de la capa 3 (Adenda 1 /
//! `PLAN_PODER_TOTAL.md` §4), **sin integrar aún en `lrender`/`landroid`**.
//! Tres vías de entrada, del más seguro al más potente:
//!
//! 1. **Efectos curados parametrizables** ([`CuratedEffect`]): agua, viento,
//!    glow/bloom, niebla y color grading. Structs tipados, validación de
//!    rangos y generación de WGSL segura mediante plantillas.
//! 2. **DSL sandboxed** ([`crate::dsl`]): gramática acotada y documentada
//!    (declarativa, sin bucles arbitrarios; solo expresiones, constantes,
//!    uniformes y funciones whitelist), parser estricto sin pánicos, límites
//!    (bytes, tokens, profundidad AST, nodos, uniforms, salida) y
//!    validación semántica de tipos; codegen WGSL determinista.
//! 3. **WGSL crudo** ([`crate::raw`]): solo si
//!    [`ShaderPolicy::raw_consent`] == `true` (capacidad `raw_shaders` +
//!    consentimiento explícito del usuario) y dentro de límites. Rechazo
//!    claro si falta consentimiento; rechaza vacío/NUL/bytes de
//!    control/tamaño excesivo.
//!
//! ## Resolución con fallback seguro
//!
//! [`resolve`] devuelve un [`ResolvedShader`] con un [`ShaderPlan`]. Ante
//! cualquier error devuelve un shader *passthrough* seguro (color de entrada
//! sin modificar) junto con el error registrable. **Nunca hace pánico.**
//!
//! ## Seguridad
//!
//! Todo WGSL generado o crudo se valida con `naga` (v31.0.1, ya presente en
//! `Cargo.lock` vía `wgpu` sin inflar dependencias). Los límites de
//! [`ShaderLimits`] evitan shaders descomunales. El WGSL crudo exige
//! consentimiento explícito (`raw_consent`).
//!
//! Los identificadores de código están en inglés; la documentación está en
//! español, como exige `AGENTS.md`.

pub mod dsl;
pub mod effects;
pub mod error;
pub mod limits;
pub mod policy;
pub mod raw;
pub mod resolve;

pub use effects::{CuratedEffect, UniformInfo};
pub use error::{Result, ShaderError};
pub use limits::ShaderLimits;
pub use policy::ShaderPolicy;
pub use raw::RawWgsl;
pub use resolve::{
    resolve, validate_full, ResolvedShader, ResolvedUniform, ShaderKind, ShaderPlan, ShaderSource,
};
