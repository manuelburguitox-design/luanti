//! Resolución de shaders con fallback seguro (capa 3 opt-in).
//!
//! [`resolve`] recibe un [`ShaderSource`] y una [`crate::policy::ShaderPolicy`]
//! y devuelve un [`ResolvedShader`]. Ante cualquier error (efecto fuera de
//! rango, DSL inválido, WGSL crudo sin consentimiento, fallo de naga…)
//! devuelve un shader *passthrough* seguro junto con el error registrable.
//! **Nunca hace pánico.**

use crate::dsl::{check_shader, codegen, parse_dsl};
use crate::effects::CuratedEffect;
use crate::error::{Result, ShaderError};
use crate::limits::ShaderLimits;
use crate::policy::ShaderPolicy;
use crate::raw::{validate_raw, RawWgsl};
use tracing::warn;

/// Origen de un shader a resolver.
#[derive(Debug, Clone)]
pub enum ShaderSource {
    /// Efecto curado parametrizable (agua, viento, glow, niebla, grading).
    Curated(CuratedEffect),
    /// Código fuente en el DSL sandboxed.
    Dsl(String),
    /// WGSL crudo (solo si `raw_consent == true`).
    Raw(String),
}

/// Tipo de shader resuelto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShaderKind {
    /// Efecto curado.
    Curated(String),
    /// DSL sandboxed.
    Dsl,
    /// WGSL crudo (requirió consentimiento).
    Raw,
    /// Shader *passthrough* de fallback (devuelve el color de entrada sin
    /// modificar). Se usa ante cualquier error.
    Passthrough,
}

/// Información de un uniforme resuelto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedUniform {
    pub name: String,
    pub wgsl_type: String,
    pub default_wgsl: String,
}

/// Plan de shader: WGSL generado + metadatos del host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderPlan {
    pub kind: ShaderKind,
    pub wgsl: String,
    pub uniforms: Vec<ResolvedUniform>,
    /// `true` si este plan es el *passthrough* de fallback (el efecto
    /// solicitado no se pudo aplicar).
    pub fallback: bool,
}

/// Resultado de la resolución: plan + error no fatal (si se usó fallback).
#[derive(Debug, Clone)]
pub struct ResolvedShader {
    pub plan: ShaderPlan,
    /// Error que motivó el fallback (`None` si el shader solicitado se
    /// aplicó sin problemas). Siempre registrable; nunca fatal.
    pub error: Option<ShaderError>,
}

impl ResolvedShader {
    /// Devuelve `true` si se está usando el shader *passthrough* de fallback.
    pub fn is_fallback(&self) -> bool {
        self.plan.fallback
    }
}

/// WGSL del shader *passthrough* seguro: copia la textura de escena sin
/// modificarla (mismo interfaz de post-proceso que los efectos: UV por
/// `@location(0)`, escena en `@group(0) @binding(1)` + sampler en 2).
/// Siempre válido para naga.
const PASSTHROUGH_WGSL: &str = r#"// Shader passthrough seguro (fallback de lshader).
// SIN uniformes: el binding 0 del bind group queda sin referenciar por el
// shader (wgpu permite bindings del pipeline layout que el shader no usa),
// porque naga RECHAZA structs vacíos (`TypeError::EmptyStruct`: "Structure
// types must have at least one member") y un uniform de tamaño cero no es
// válido en el address space uniform.
@group(0) @binding(1) var scene_texture: texture_2d<f32>;
@group(0) @binding(2) var scene_sampler: sampler;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(scene_texture, scene_sampler, uv);
}
"#;

/// Shader plan de *passthrough* seguro (vacío, sin uniformes).
fn passthrough_plan() -> ShaderPlan {
    ShaderPlan {
        kind: ShaderKind::Passthrough,
        wgsl: PASSTHROUGH_WGSL.to_string(),
        uniforms: Vec::new(),
        fallback: true,
    }
}

/// Resuelve un shader aplicando validación, límites y, opcionalmente,
/// validación real con naga. Nunca hace pánico.
///
/// ## Política de fallback
///
/// - Efecto curado: `validate` + `to_wgsl`; si falla → fallback + error.
/// - DSL: `parse_dsl` → `check_shader` → `codegen`; si falla → fallback +
///   error.
/// - WGSL crudo: `validate_raw` (consentimiento + límites) + naga; si falta
///   consentimiento → `RawConsentRequired` + fallback.
/// - Cualquier error de naga → fallback + `WgslValidation`.
pub fn resolve(source: ShaderSource, policy: &ShaderPolicy) -> ResolvedShader {
    let limits = &policy.limits;

    let result: Result<ShaderPlan> = match source {
        ShaderSource::Curated(effect) => {
            match effect.validate() {
                Ok(()) => {}
                Err(err) => {
                    return resolved_with_error(passthrough_plan(), err);
                }
            }
            let wgsl = effect.to_wgsl();
            validate_wgsl(&wgsl, limits).map(|()| ShaderPlan {
                kind: ShaderKind::Curated(effect.name().into()),
                wgsl,
                uniforms: effect
                    .uniform_infos()
                    .into_iter()
                    .map(|u| ResolvedUniform {
                        name: u.name,
                        wgsl_type: u.wgsl_type,
                        default_wgsl: u.default_wgsl,
                    })
                    .collect(),
                fallback: false,
            })
        }
        ShaderSource::Dsl(source) => {
            let parsed = parse_dsl(&source, limits);
            let shader = match parsed {
                Ok(s) => s,
                Err(err) => return resolved_with_error(passthrough_plan(), err),
            };
            match check_shader(&shader) {
                Ok(()) => {}
                Err(err) => return resolved_with_error(passthrough_plan(), err),
            }
            match codegen(&shader, limits) {
                Ok(dsl_wgsl) => validate_wgsl(&dsl_wgsl.wgsl, limits).map(|()| ShaderPlan {
                    kind: ShaderKind::Dsl,
                    wgsl: dsl_wgsl.wgsl,
                    uniforms: dsl_wgsl
                        .uniforms
                        .into_iter()
                        .map(|u| ResolvedUniform {
                            name: u.name,
                            wgsl_type: u.wgsl_type,
                            default_wgsl: u.default_wgsl,
                        })
                        .collect(),
                    fallback: false,
                }),
                Err(err) => return resolved_with_error(passthrough_plan(), err),
            }
        }
        ShaderSource::Raw(source) => {
            let raw = RawWgsl::new(source);
            match validate_raw(policy, &raw) {
                Ok(_raw) => {}
                Err(err) => return resolved_with_error(passthrough_plan(), err),
            }
            match validate_wgsl(&raw.source, limits) {
                Ok(()) => Ok(ShaderPlan {
                    kind: ShaderKind::Raw,
                    wgsl: raw.source,
                    uniforms: Vec::new(),
                    fallback: false,
                }),
                Err(err) => return resolved_with_error(passthrough_plan(), err),
            }
        }
    };

    match result {
        Ok(plan) => ResolvedShader { plan, error: None },
        Err(err) => resolved_with_error(passthrough_plan(), err),
    }
}

/// Validación COMPLETA de WGSL con naga: parse + `Validator` completo
/// (types/ir/const-interface/global-expr). Rechaza lo que el simple parseo
/// tolera pero el validador no —p. ej. structs vacíos
/// (`TypeError::EmptyStruct`), layouts uniform inválidos o varyings
/// incompatibles—, que es lo que un backend GPU detectaría tarde como
/// `Validation Error` en tiempo de ejecución.
///
/// La usan los hosts (p. ej. `lrender`) ANTES de enviar WGSL a la GPU.
///
/// # Errors
///
/// [`ShaderError::DslLimit`] si excede el límite de salida;
/// [`ShaderError::WgslValidation`] con el error de naga (parse o validate).
pub fn validate_full(wgsl: &str, limits: &ShaderLimits) -> Result<()> {
    if wgsl.len() > limits.max_output_bytes {
        return Err(ShaderError::DslLimit(format!(
            "shader WGSL too large: {} bytes, max {}",
            wgsl.len(),
            limits.max_output_bytes
        )));
    }
    let module = naga::front::wgsl::parse_str(wgsl)
        .map_err(|e| ShaderError::WgslValidation(format!("{e}")))?;
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    );
    validator
        .validate(&module)
        .map_err(|e| ShaderError::WgslValidation(format!("{e}")))?;
    Ok(())
}

/// Valida WGSL con naga (si está disponible) y aplica el límite de salida.
fn validate_wgsl(wgsl: &str, limits: &ShaderLimits) -> Result<()> {
    if wgsl.len() > limits.max_output_bytes {
        return Err(ShaderError::DslLimit(format!(
            "shader WGSL too large: {} bytes, max {}",
            wgsl.len(),
            limits.max_output_bytes
        )));
    }
    let _module = naga::front::wgsl::parse_str(wgsl)
        .map_err(|e| ShaderError::WgslValidation(format!("{e}")))?;
    Ok(())
}

/// Construye un [`ResolvedShader`] con el plan de fallback y el error dado,
/// registrando el error mediante `tracing`.
fn resolved_with_error(plan: ShaderPlan, err: ShaderError) -> ResolvedShader {
    warn!(error = %err, shader = ?plan.kind, "shader resolution failed; using safe passthrough fallback");
    ResolvedShader {
        plan,
        error: Some(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::*;

    #[test]
    fn curated_effect_resolves_without_error() {
        let policy = ShaderPolicy::deny_raw();
        let resolved = resolve(
            ShaderSource::Curated(CuratedEffect::Water(WaterEffect::default_water())),
            &policy,
        );
        assert!(resolved.error.is_none());
        assert!(!resolved.is_fallback());
        assert!(!resolved.plan.wgsl.is_empty());
        assert!(resolved.plan.wgsl.contains("fs_main"));
    }

    #[test]
    fn curated_out_of_range_uses_fallback() {
        let policy = ShaderPolicy::deny_raw();
        let mut effect = WaterEffect::default_water();
        effect.turbidity = 2.0; // fuera de rango
        let resolved = resolve(ShaderSource::Curated(CuratedEffect::Water(effect)), &policy);
        assert!(resolved.is_fallback());
        assert!(resolved.error.is_some());
        assert_eq!(resolved.plan.kind, ShaderKind::Passthrough);
        // El passthrough de post-proceso copia la textura de escena.
        assert!(resolved.plan.wgsl.contains("textureSample"));
    }

    #[test]
    fn dsl_valid_resolves() {
        let policy = ShaderPolicy::deny_raw();
        let resolved = resolve(
            ShaderSource::Dsl("uniform t: float = 1.0;\noutput = vec4(t, 0.0, 0.0, 1.0);".into()),
            &policy,
        );
        assert!(resolved.error.is_none());
        assert!(!resolved.is_fallback());
        let _module = naga::front::wgsl::parse_str(&resolved.plan.wgsl)
            .expect("resolved DSL WGSL must be valid for naga");
    }

    #[test]
    fn dsl_invalid_uses_fallback() {
        let policy = ShaderPolicy::deny_raw();
        let resolved = resolve(
            ShaderSource::Dsl("output = unknown_fn(1.0);".into()),
            &policy,
        );
        assert!(resolved.is_fallback());
        assert!(resolved.error.is_some());
        assert_eq!(resolved.plan.kind, ShaderKind::Passthrough);
    }

    #[test]
    fn raw_without_consent_uses_fallback() {
        let policy = ShaderPolicy::deny_raw();
        let resolved = resolve(
            ShaderSource::Raw(
                "@fragment fn fs_main(@location(0) color: vec4<f32>) -> @location(0) vec4<f32> { return color; }".into(),
            ),
            &policy,
        );
        assert!(resolved.is_fallback());
        assert!(matches!(
            resolved.error,
            Some(ShaderError::RawConsentRequired)
        ));
    }

    #[test]
    fn raw_with_consent_resolves() {
        let policy = ShaderPolicy::allow_raw(ShaderLimits::default());
        let resolved = resolve(
            ShaderSource::Raw(
                "@fragment\nfn fs_main(@location(0) color: vec4<f32>) -> @location(0) vec4<f32> {\n    return color;\n}\n".into(),
            ),
            &policy,
        );
        assert!(resolved.error.is_none());
        assert!(!resolved.is_fallback());
    }

    #[test]
    fn raw_invalid_wgsl_uses_fallback() {
        let policy = ShaderPolicy::allow_raw(ShaderLimits::default());
        let resolved = resolve(
            ShaderSource::Raw("esto no es wgsl valido ;;;".into()),
            &policy,
        );
        assert!(resolved.is_fallback());
        assert!(matches!(
            resolved.error,
            Some(ShaderError::WgslValidation(_))
        ));
    }

    #[test]
    fn fallback_wgsl_is_valid_for_naga() {
        // Parse + validador completo: el passthrough no puede usar structs
        // vacíos ni uniforms de tamaño cero (naga los rechaza).
        validate_full(PASSTHROUGH_WGSL, &ShaderLimits::default())
            .expect("passthrough WGSL must be valid for naga");
    }

    #[test]
    fn validate_full_rejects_empty_struct_uniforms() {
        // El bug que tumbó al Gate 2: `struct Uniforms {};` + uniform de
        // tamaño cero pasa el parseo pero el validador lo rechaza.
        let bad = "struct Uniforms {};\n\
                   @group(0) @binding(0) var<uniform> uni: Uniforms;\n\
                   @fragment\n\
                   fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }\n";
        assert!(validate_full(bad, &ShaderLimits::default()).is_err());
    }

    #[test]
    fn never_panics_on_garbage() {
        let policy = ShaderPolicy::deny_raw();
        let garbage: Vec<ShaderSource> = vec![
            ShaderSource::Dsl("".into()),
            ShaderSource::Dsl("\u{0}\u{1}for while loop {}".into()),
            ShaderSource::Dsl("uniform \u{0}: float = 1.0;\noutput = x;".into()),
            ShaderSource::Raw("".into()),
            ShaderSource::Raw("\u{0}NUL".into()),
            ShaderSource::Curated(CuratedEffect::ColorGrading(ColorGradingEffect {
                contrast: f32::NAN,
                ..ColorGradingEffect::default_color_grading()
            })),
        ];
        for src in garbage {
            let r = resolve(src, &policy);
            // Siempre devuelve un plan válido (fallback) y nunca panica.
            assert!(!r.plan.wgsl.is_empty());
            let _ = naga::front::wgsl::parse_str(&r.plan.wgsl)
                .expect("fallback WGSL must always be naga-valid");
        }
    }

    #[test]
    fn error_is_loggable_and_typed() {
        let policy = ShaderPolicy::deny_raw();
        let resolved = resolve(
            ShaderSource::Dsl(
                "uniform sin: float = 1.0;\noutput = vec4(sin, 0.0, 0.0, 1.0);".into(),
            ),
            &policy,
        );
        assert!(resolved.error.is_some());
        let err_text = resolved.error.unwrap().to_string();
        assert!(!err_text.is_empty());
        // El error se puede loguear (Display impl).
        let _ = err_text;
    }
}
