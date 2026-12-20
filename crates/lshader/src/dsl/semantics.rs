//! Validación semántica (tipos) del DSL de shaders.
//!
//! Comprueba que:
//! * cada uniforme usado esté declarado con el tipo correcto,
//! * los operandos de operadores tengan tipos compatibles,
//! * las llamadas solo usen funciones de la *whitelist* con los tipos de
//!   argumento correctos,
//! * la expresión de salida sea `vec4` (color del fragmento).
//!
//! Nunca hace pánico: devuelve [`crate::error::ShaderError::DslType`] o
//! [`crate::error::ShaderError::DslLimit`].

use crate::dsl::ast::{validate_uniform_name, DslShader, DslType, Expr};
use crate::error::{Result, ShaderError};

/// Entorno de tipos: nombre de uniforme -> tipo.
#[derive(Debug, Clone, Default)]
pub struct TypeEnv {
    entries: Vec<(String, DslType)>,
}

impl TypeEnv {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn insert(&mut self, name: String, ty: DslType) {
        self.entries.push((name, ty));
    }

    pub fn get(&self, name: &str) -> Option<DslType> {
        self.entries
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, t)| t.clone())
    }
}

/// Firma aceptada de una función whitelist.
struct FuncSig {
    name: &'static str,
    args: &'static [DslType],
    ret: DslType,
}

/// Funciones whitelist y sus firmas aceptadas.
///
/// WGSL es polimórfico, pero este subset acota a firmas concretas para que
/// la validación sea estática y el codegen sea directo (llamada 1:1 al nombre
/// de WGSL).
const FUNCTION_SIGS: &[FuncSig] = &[
    // Trascendentales y elementales (misma familia de tipos).
    FuncSig {
        name: "sin",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "sin",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "sin",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "sin",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "cos",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "cos",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "cos",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "cos",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "tan",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "tan",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "tan",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "tan",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "exp",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "exp",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "exp",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "exp",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "log",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "log",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "log",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "log",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "sqrt",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "sqrt",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "sqrt",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "sqrt",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "abs",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "abs",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "abs",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "abs",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "floor",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "floor",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "floor",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "floor",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "ceil",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "ceil",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "ceil",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "ceil",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "fract",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "fract",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "fract",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "fract",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "sign",
        args: &[DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "sign",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "sign",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "sign",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    // Binarios de misma familia.
    FuncSig {
        name: "pow",
        args: &[DslType::Float, DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "pow",
        args: &[DslType::Vec2, DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "pow",
        args: &[DslType::Vec3, DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "pow",
        args: &[DslType::Vec4, DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "min",
        args: &[DslType::Float, DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "min",
        args: &[DslType::Vec2, DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "min",
        args: &[DslType::Vec3, DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "min",
        args: &[DslType::Vec4, DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "max",
        args: &[DslType::Float, DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "max",
        args: &[DslType::Vec2, DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "max",
        args: &[DslType::Vec3, DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "max",
        args: &[DslType::Vec4, DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "mod",
        args: &[DslType::Float, DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "mod",
        args: &[DslType::Vec2, DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "mod",
        args: &[DslType::Vec3, DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "mod",
        args: &[DslType::Vec4, DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "clamp",
        args: &[DslType::Float, DslType::Float, DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "clamp",
        args: &[DslType::Vec2, DslType::Vec2, DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "clamp",
        args: &[DslType::Vec3, DslType::Vec3, DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "clamp",
        args: &[DslType::Vec4, DslType::Vec4, DslType::Vec4],
        ret: DslType::Vec4,
    },
    // mix: (T, T, Float) -> T  y  (T, T, T) -> T
    FuncSig {
        name: "mix",
        args: &[DslType::Float, DslType::Float, DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "mix",
        args: &[DslType::Vec2, DslType::Vec2, DslType::Float],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "mix",
        args: &[DslType::Vec3, DslType::Vec3, DslType::Float],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "mix",
        args: &[DslType::Vec4, DslType::Vec4, DslType::Float],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "mix",
        args: &[DslType::Float, DslType::Float, DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "mix",
        args: &[DslType::Vec2, DslType::Vec2, DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "mix",
        args: &[DslType::Vec3, DslType::Vec3, DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "mix",
        args: &[DslType::Vec4, DslType::Vec4, DslType::Vec4],
        ret: DslType::Vec4,
    },
    // step / smoothstep con escalar o vector.
    FuncSig {
        name: "step",
        args: &[DslType::Float, DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "step",
        args: &[DslType::Float, DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "step",
        args: &[DslType::Float, DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "step",
        args: &[DslType::Float, DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "step",
        args: &[DslType::Vec2, DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "step",
        args: &[DslType::Vec3, DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "step",
        args: &[DslType::Vec4, DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "smoothstep",
        args: &[DslType::Float, DslType::Float, DslType::Float],
        ret: DslType::Float,
    },
    FuncSig {
        name: "smoothstep",
        args: &[DslType::Float, DslType::Float, DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "smoothstep",
        args: &[DslType::Float, DslType::Float, DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "smoothstep",
        args: &[DslType::Float, DslType::Float, DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "smoothstep",
        args: &[DslType::Vec2, DslType::Vec2, DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "smoothstep",
        args: &[DslType::Vec3, DslType::Vec3, DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "smoothstep",
        args: &[DslType::Vec4, DslType::Vec4, DslType::Vec4],
        ret: DslType::Vec4,
    },
    // Geométricos.
    FuncSig {
        name: "length",
        args: &[DslType::Vec2],
        ret: DslType::Float,
    },
    FuncSig {
        name: "length",
        args: &[DslType::Vec3],
        ret: DslType::Float,
    },
    FuncSig {
        name: "length",
        args: &[DslType::Vec4],
        ret: DslType::Float,
    },
    FuncSig {
        name: "normalize",
        args: &[DslType::Vec2],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "normalize",
        args: &[DslType::Vec3],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "normalize",
        args: &[DslType::Vec4],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "dot",
        args: &[DslType::Vec2, DslType::Vec2],
        ret: DslType::Float,
    },
    FuncSig {
        name: "dot",
        args: &[DslType::Vec3, DslType::Vec3],
        ret: DslType::Float,
    },
    FuncSig {
        name: "dot",
        args: &[DslType::Vec4, DslType::Vec4],
        ret: DslType::Float,
    },
    FuncSig {
        name: "cross",
        args: &[DslType::Vec3, DslType::Vec3],
        ret: DslType::Vec3,
    },
    // Constructores de vector.
    FuncSig {
        name: "vec2",
        args: &[DslType::Float, DslType::Float],
        ret: DslType::Vec2,
    },
    FuncSig {
        name: "vec3",
        args: &[DslType::Float, DslType::Float, DslType::Float],
        ret: DslType::Vec3,
    },
    FuncSig {
        name: "vec4",
        args: &[
            DslType::Float,
            DslType::Float,
            DslType::Float,
            DslType::Float,
        ],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "vec4",
        args: &[DslType::Vec3, DslType::Float],
        ret: DslType::Vec4,
    },
    FuncSig {
        name: "vec4",
        args: &[DslType::Float, DslType::Vec3],
        ret: DslType::Vec4,
    },
];

/// Devuelve `true` si `name` es una función whitelist.
pub fn is_whitelisted_function(name: &str) -> bool {
    FUNCTION_SIGS.iter().any(|s| s.name == name)
}

/// Devuelve todas las firmas aceptadas para una función (o vacía si no está
/// en la whitelist).
fn function_signatures(name: &str) -> Vec<&FuncSig> {
    FUNCTION_SIGS.iter().filter(|s| s.name == name).collect()
}

/// Valida un shader completo: entorno + expresiones + tipo de salida.
pub fn check_shader(shader: &DslShader) -> Result<()> {
    let mut env = TypeEnv::new();
    for decl in &shader.uniforms {
        validate_uniform_name(&decl.name)?;
        if env.get(&decl.name).is_some() {
            return Err(ShaderError::DslType(format!(
                "uniform '{}' declared twice",
                decl.name
            )));
        }
        let value_ty = check_expr(&decl.value, &env)?;
        if value_ty != decl.ty {
            return Err(ShaderError::DslType(format!(
                "uniform '{}' declared as {} but value has type {}",
                decl.name,
                decl.ty.wgsl_name(),
                value_ty.wgsl_name()
            )));
        }
        env.insert(decl.name.clone(), decl.ty.clone());
    }

    let output_ty = check_expr(&shader.output, &env)?;
    if output_ty != DslType::Vec4 {
        return Err(ShaderError::DslType(format!(
            "shader output must be vec4, got {}",
            output_ty.wgsl_name()
        )));
    }
    Ok(())
}

/// Tipos de una expresión dada el entorno.
pub fn check_expr(expr: &Expr, env: &TypeEnv) -> Result<DslType> {
    match expr {
        Expr::Literal(lit) => Ok(lit.ty()),
        Expr::Uniform(name) => env
            .get(name)
            .ok_or_else(|| ShaderError::DslType(format!("unknown uniform '{name}'"))),
        Expr::Binary { op, left, right } => {
            let lt = check_expr(left, env)?;
            let rt = check_expr(right, env)?;
            op.result_type(&lt, &rt).ok_or_else(|| {
                ShaderError::DslType(format!(
                    "binary operator '{}' not supported between {} and {}",
                    op.symbol(),
                    lt.wgsl_name(),
                    rt.wgsl_name()
                ))
            })
        }
        Expr::Unary { op, operand } => {
            let ot = check_expr(operand, env)?;
            op.result_type(&ot).ok_or_else(|| {
                ShaderError::DslType(format!(
                    "unary operator '{}' not supported on {}",
                    op.symbol(),
                    ot.wgsl_name()
                ))
            })
        }
        Expr::Call { name, args } => {
            let sigs = function_signatures(name);
            if sigs.is_empty() {
                return Err(ShaderError::DslType(format!(
                    "unknown or non-whitelisted function '{name}'"
                )));
            }
            let arg_types: Result<Vec<DslType>> = args.iter().map(|a| check_expr(a, env)).collect();
            let arg_types = arg_types?;
            let matching = sigs.iter().find(|sig| {
                sig.args.len() == arg_types.len()
                    && sig.args.iter().zip(arg_types.iter()).all(|(a, b)| a == b)
            });
            let sig = matching.ok_or_else(|| {
                let expected: Vec<String> = sigs
                    .iter()
                    .map(|s| format!("({}) -> {}", args_wgsl(s.args), s.ret.wgsl_name()))
                    .collect();
                ShaderError::DslType(format!(
                    "function '{name}'({}) does not match any whitelisted signature: {}",
                    args_wgsl(&arg_types),
                    expected.join("; ")
                ))
            })?;
            Ok(sig.ret.clone())
        }
    }
}

/// Lista de tipos de argumento en formato WGSL (para mensajes de error).
fn args_wgsl(args: &[DslType]) -> String {
    args.iter()
        .map(|t| t.wgsl_name().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsl::ast::*;
    use crate::dsl::parse_dsl;

    fn shader(source: &str) -> DslShader {
        let limits = crate::limits::ShaderLimits::default();
        parse_dsl(source, &limits).expect("parse")
    }

    fn check(source: &str) -> Result<()> {
        let s = shader(source);
        check_shader(&s)
    }

    #[test]
    fn valid_simple_shader() {
        assert!(check("uniform t: float = 1.0;\noutput = vec4(t, 0.0, 0.0, 1.0);").is_ok());
    }

    #[test]
    fn valid_with_uniforms_and_calls() {
        assert!(
            check("uniform t: float = 1.0;\nuniform c: vec3 = vec3(1.0, 0.5, 0.0);\noutput = vec4(mix(c, vec3(0.0, 0.0, 1.0), sin(t)), 1.0);").is_ok()
        );
    }

    #[test]
    fn unknown_uniform_errors() {
        assert!(matches!(
            check("output = vec4(foo, 0.0, 0.0, 1.0);"),
            Err(ShaderError::DslType(_))
        ));
    }

    #[test]
    fn type_mismatch_uniform_value() {
        // `uniform c: vec3 = 1.0;` -> Float != Vec3
        assert!(matches!(
            check("uniform c: vec3 = 1.0;\noutput = vec4(c, 1.0);"),
            Err(ShaderError::DslType(_))
        ));
    }

    #[test]
    fn output_not_vec4_errors() {
        assert!(matches!(
            check("output = 1.0;"),
            Err(ShaderError::DslType(_))
        ));
        assert!(matches!(
            check("uniform b: bool = true;\noutput = b;"),
            Err(ShaderError::DslType(_))
        ));
    }

    #[test]
    fn unknown_function_rejected() {
        assert!(matches!(
            check("output = vec4(unknown_fn(1.0), 0.0, 0.0, 1.0);"),
            Err(ShaderError::DslType(_))
        ));
    }

    #[test]
    fn wrong_arg_types_rejected() {
        // sin(bool) no es válido
        assert!(matches!(
            check("uniform b: bool = true;\noutput = vec4(sin(b), 0.0, 0.0, 1.0);"),
            Err(ShaderError::DslType(_))
        ));
        // dot(vec3, float) no es válido
        assert!(matches!(
            check("output = vec4(dot(vec3(1.0,0.0,0.0), 1.0), 0.0, 0.0, 1.0);"),
            Err(ShaderError::DslType(_))
        ));
    }

    #[test]
    fn arithmetic_and_logic_valid() {
        assert!(
            check("uniform a: float = 1.0;\nuniform b: float = 2.0;\noutput = vec4((a + b) * 2.0, 0.0, 0.0, 1.0);").is_ok()
        );
        assert!(
            check("uniform x: bool = true;\nuniform y: bool = false;\noutput = vec4(select(1.0, 0.0, x && y), 0.0, 0.0, 1.0);").is_err()
        ); // 'select' no existe
    }

    #[test]
    fn duplicate_uniform_errors() {
        assert!(matches!(
            check("uniform t: float = 1.0;\nuniform t: float = 2.0;\noutput = vec4(t, 0.0, 0.0, 1.0);"),
            Err(ShaderError::DslType(_))
        ));
    }
}
