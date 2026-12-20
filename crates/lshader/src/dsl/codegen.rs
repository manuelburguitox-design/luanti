//! Generación de WGSL a partir de un shader DSL ya semánticamente válido.
//!
//! El codegen es determinista: mismo [`DslShader`] → mismos bytes de WGSL.
//! Cada uniforme se declara en un bloque `@group(0) @binding(0)` y la
//! expresión de salida se devuelve como color del fragmento.

use crate::dsl::ast::{DslShader, DslType, Expr, Literal};
use crate::error::{Result, ShaderError};
use crate::limits::ShaderLimits;

/// WGSL generado para un shader DSL, junto con la lista de uniformes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslWgsl {
    /// Código WGSL completo (listo para validar con naga o pasar al host).
    pub wgsl: String,
    /// Uniformes en orden de declaración (nombre, tipo WGSL, valor por defecto).
    pub uniforms: Vec<crate::effects::UniformInfo>,
}

impl DslWgsl {
    /// Devuelve `true` si el WGSL está vacío (no debe ocurrir tras codegen).
    pub fn is_empty(&self) -> bool {
        self.wgsl.is_empty()
    }
}

/// Tipo WGSL de un [`DslType`].
fn dsl_type_to_wgsl(ty: &DslType) -> &'static str {
    match ty {
        DslType::Float => "f32",
        DslType::Vec2 => "vec2<f32>",
        DslType::Vec3 => "vec3<f32>",
        DslType::Vec4 => "vec4<f32>",
        DslType::Bool => "bool",
    }
}

/// Genera WGSL a partir de un [`DslShader`].
///
/// Aplica el límite de tamaño de salida (`max_output_bytes`).
pub fn codegen(shader: &DslShader, limits: &ShaderLimits) -> Result<DslWgsl> {
    let mut out = String::new();

    out.push_str("// Shader DSL generado por lshader (sandboxed, sin bucles).\n");
    out.push_str("struct Uniforms {\n");
    for decl in &shader.uniforms {
        out.push_str(&format!(
            "    {}: {},\n",
            decl.name,
            dsl_type_to_wgsl(&decl.ty)
        ));
    }
    out.push_str("};\n");
    out.push_str("@group(0) @binding(0) var<uniform> uni: Uniforms;\n");
    out.push('\n');
    out.push_str("@fragment\n");
    out.push_str("fn fs_main(@location(0) _color: vec4<f32>) -> @location(0) vec4<f32> {\n");
    out.push_str("    return ");
    write_expr(&mut out, &shader.output, 0)?;
    out.push_str(";\n");
    out.push_str("}\n");

    if out.len() > limits.max_output_bytes {
        return Err(ShaderError::DslLimit(format!(
            "generated WGSL too large: {} bytes, max {}",
            out.len(),
            limits.max_output_bytes
        )));
    }

    let uniforms = shader
        .uniforms
        .iter()
        .map(|decl| crate::effects::UniformInfo {
            name: decl.name.clone(),
            wgsl_type: dsl_type_to_wgsl(&decl.ty).to_string(),
            default_wgsl: literal_wgsl(&decl.value),
        })
        .collect();

    Ok(DslWgsl {
        wgsl: out,
        uniforms,
    })
}

/// Escribe una expresión como WGSL.
fn write_expr(out: &mut String, expr: &Expr, _depth: usize) -> Result<()> {
    match expr {
        Expr::Literal(lit) => write_literal(out, lit),
        Expr::Uniform(name) => {
            out.push_str(&format!("uni.{}", name));
            Ok(())
        }
        Expr::Binary { op, left, right } => {
            out.push('(');
            write_expr(out, left, 0)?;
            out.push_str(&format!(" {} ", op.symbol()));
            write_expr(out, right, 0)?;
            out.push(')');
            Ok(())
        }
        Expr::Unary { op, operand } => {
            out.push_str(&format!("{}(", op.symbol()));
            write_expr(out, operand, 0)?;
            out.push(')');
            Ok(())
        }
        Expr::Call { name, args } => {
            out.push_str(name);
            out.push('(');
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_expr(out, arg, 0)?;
            }
            out.push(')');
            Ok(())
        }
    }
}

fn write_literal(out: &mut String, lit: &Literal) -> Result<()> {
    match lit {
        Literal::Int(v) => {
            out.push_str(&format!("{}.0", v));
        }
        Literal::Float(v) => {
            out.push_str(&format_f32(*v as f32));
        }
        Literal::Bool(v) => {
            out.push_str(if *v { "true" } else { "false" });
        }
        Literal::Vec2([x, y]) => {
            out.push_str(&format!(
                "vec2<f32>({}, {})",
                format_f32(*x as f32),
                format_f32(*y as f32)
            ));
        }
        Literal::Vec3([x, y, z]) => {
            out.push_str(&format!(
                "vec3<f32>({}, {}, {})",
                format_f32(*x as f32),
                format_f32(*y as f32),
                format_f32(*z as f32)
            ));
        }
        Literal::Vec4([x, y, z, w]) => {
            out.push_str(&format!(
                "vec4<f32>({}, {}, {}, {})",
                format_f32(*x as f32),
                format_f32(*y as f32),
                format_f32(*z as f32),
                format_f32(*w as f32)
            ));
        }
    }
    Ok(())
}

/// Valor por defecto de una expresión de uniforme como literal WGSL.
fn literal_wgsl(expr: &Expr) -> String {
    match expr {
        Expr::Literal(lit) => {
            let mut s = String::new();
            write_literal(&mut s, lit).ok();
            s
        }
        Expr::Uniform(_) => "0.0".into(),
        _ => "0.0".into(),
    }
}

/// Formatea un `f32` de forma determinista (representación más corta con
/// round-trip; punto decimal garantizado para enteros).
fn format_f32(v: f32) -> String {
    let s = format!("{}", v);
    if !s.contains('.') && !s.contains('e') && !s.contains('E') && s != "inf" && s != "-inf" {
        format!("{s}.0")
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsl::ast::DslShader;
    use crate::dsl::{check_shader, parse_dsl};
    use crate::limits::ShaderLimits;

    fn parse_and_check(source: &str) -> DslShader {
        let limits = ShaderLimits::default();
        let s = parse_dsl(source, &limits).expect("parse");
        check_shader(&s).expect("type-check");
        s
    }

    #[test]
    fn codegen_simple() {
        let s = parse_and_check("uniform t: float = 1.0;\noutput = vec4(t, 0.0, 0.0, 1.0);");
        let wgsl = codegen(&s, &ShaderLimits::default()).expect("codegen");
        assert!(!wgsl.wgsl.is_empty());
        assert!(wgsl.wgsl.contains("fs_main"));
        assert!(wgsl.wgsl.contains("uni.t"));
        assert!(wgsl.wgsl.contains("@group(0) @binding(0)"));
        // Determinista.
        let wgsl2 = codegen(&s, &ShaderLimits::default()).expect("codegen");
        assert_eq!(wgsl.wgsl, wgsl2.wgsl);
    }

    #[test]
    fn codegen_calls_and_operators() {
        let s = parse_and_check(
            "uniform t: float = 1.0;\nuniform c: vec3 = vec3(1.0, 0.5, 0.0);\noutput = vec4(mix(c, vec3(0.0, 0.0, 1.0), sin(t)), 1.0);",
        );
        let wgsl = codegen(&s, &ShaderLimits::default()).expect("codegen");
        assert!(wgsl.wgsl.contains("mix("));
        assert!(wgsl.wgsl.contains("sin("));
        assert!(wgsl.wgsl.contains("uni.c"));
        // naga lo acepta.
        let _module = naga::front::wgsl::parse_str(&wgsl.wgsl)
            .expect("generated WGSL must be valid for naga");
    }

    #[test]
    fn codegen_uniform_infos() {
        let s = parse_and_check("uniform t: float = 1.0;\nuniform c: vec3 = vec3(1.0, 0.0, 0.0);\noutput = vec4(c, 1.0);");
        let wgsl = codegen(&s, &ShaderLimits::default()).expect("codegen");
        assert_eq!(wgsl.uniforms.len(), 2);
        assert_eq!(wgsl.uniforms[0].name, "t");
        assert_eq!(wgsl.uniforms[0].wgsl_type, "f32");
        assert_eq!(wgsl.uniforms[1].name, "c");
        assert_eq!(wgsl.uniforms[1].wgsl_type, "vec3<f32>");
    }

    #[test]
    fn codegen_negative_and_unary() {
        let s = parse_and_check("uniform t: float = 1.0;\noutput = vec4(-t, 0.0, 0.0, 1.0);");
        let wgsl = codegen(&s, &ShaderLimits::default()).expect("codegen");
        assert!(wgsl.wgsl.contains("-(uni.t)"));
    }

    #[test]
    fn int_literal_promoted_to_float_wgsl() {
        let s = parse_and_check("uniform t: float = 1;\noutput = vec4(t, 0.0, 0.0, 1.0);");
        let wgsl = codegen(&s, &ShaderLimits::default()).expect("codegen");
        assert!(wgsl.wgsl.contains("1.0"));
    }
}
