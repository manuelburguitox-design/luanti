//! DSL de shaders sandboxed (capa 3 opt-in).
//!
//! El DSL es un lenguaje *declarativo y acotado* para escribir pequeños
//! shaders de fragmento sin salir del sandbox del host:
//!
//! * Solo declaraciones de `uniform`, constantes/literales, operaciones
//!   binarias/unarias y llamadas a funciones de una *whitelist* (`sin`,
//!   `cos`, `mix`, `clamp`, `dot`, …).
//! * No hay bucles (`for`/`while`/`loop`), ni funciones de usuario, ni
//!   sentencias arbitrarias, ni acceso a texturas ni almacenamiento.
//! * Límites estrictos: bytes de origen, tokens, profundidad del AST, nodos
//!   del AST y número de uniformes (ver [`crate::limits::ShaderLimits`]).
//! * Validación semántica de tipos antes del codegen.
//! * Codegen WGSL determinista (mismo shader → mismos bytes).
//!
//! El flujo es: [`parse_dsl`] → [`check_shader`] → [`codegen`]. Cualquier
//! fallo devuelve [`crate::error::ShaderError`] sin pánico, y el host usa el
//! shader *passthrough* de fallback.

pub mod ast;
pub mod codegen;
pub mod lexer;
pub mod parser;
pub mod semantics;

pub use ast::{validate_uniform_name, DslShader, DslSource, DslType, Expr, Literal, UniformDecl};
pub use codegen::codegen;
pub use parser::parse_dsl;
pub use semantics::{check_expr, check_shader, is_whitelisted_function};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsl_exports_are_public() {
        // Garantiza que la API pública del módulo existe (compilación).
        let source = DslSource::new("uniform t: float = 1.0;\noutput = vec4(t, 0.0, 0.0, 1.0);");
        assert!(!source.is_empty());
        assert_eq!(source.len_bytes(), source.source.len());
    }
}
