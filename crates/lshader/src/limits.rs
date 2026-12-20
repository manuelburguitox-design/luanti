//! Límites del subsistema de shaders (capa 3 opt-in).
//!
//! Todos los límites son configurables pero vienen con valores por defecto
//! seguros y acotados. El objetivo es evitar asignaciones descomunales, bucles
//! infinitos (el DSL no tiene bucles, pero se limita el tamaño del AST) y
//! shaders crudos excesivos que pudieran saturar la GPU.

/// Número máximo de bytes de código fuente del DSL.
pub const DEFAULT_MAX_SOURCE_BYTES: usize = 4096;
/// Número máximo de tokens del DSL.
pub const DEFAULT_MAX_TOKENS: usize = 512;
/// Profundidad máxima del AST del DSL.
pub const DEFAULT_MAX_AST_DEPTH: usize = 32;
/// Número máximo de nodos del AST del DSL.
pub const DEFAULT_MAX_AST_NODES: usize = 256;
/// Número máximo de uniformes declarados en el DSL.
pub const DEFAULT_MAX_UNIFORMS: usize = 32;
/// Tamaño máximo en bytes del WGSL generado (salida del codegen).
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 8192;
/// Tamaño máximo en bytes de un WGSL crudo admitido.
pub const DEFAULT_MAX_RAW_BYTES: usize = 65536;

/// Límites aplicados a efectos curados, DSL y WGSL crudo.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShaderLimits {
    pub max_source_bytes: usize,
    pub max_tokens: usize,
    pub max_ast_depth: usize,
    pub max_ast_nodes: usize,
    pub max_uniforms: usize,
    pub max_output_bytes: usize,
    pub max_raw_bytes: usize,
}

impl ShaderLimits {
    /// Límites por defecto seguros (política opt-in: todo acotado).
    pub fn safe_defaults() -> Self {
        Self {
            max_source_bytes: DEFAULT_MAX_SOURCE_BYTES,
            max_tokens: DEFAULT_MAX_TOKENS,
            max_ast_depth: DEFAULT_MAX_AST_DEPTH,
            max_ast_nodes: DEFAULT_MAX_AST_NODES,
            max_uniforms: DEFAULT_MAX_UNIFORMS,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            max_raw_bytes: DEFAULT_MAX_RAW_BYTES,
        }
    }
}

impl Default for ShaderLimits {
    fn default() -> Self {
        Self::safe_defaults()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_finite_and_nonzero() {
        let l = ShaderLimits::default();
        assert!(l.max_source_bytes > 0);
        assert!(l.max_tokens > 0);
        assert!(l.max_ast_depth > 0);
        assert!(l.max_ast_nodes > 0);
        assert!(l.max_uniforms > 0);
        assert!(l.max_output_bytes > 0);
        assert!(l.max_raw_bytes > 0);
    }

    #[test]
    fn safe_defaults_are_documented_values() {
        let l = ShaderLimits::safe_defaults();
        assert_eq!(l.max_source_bytes, 4096);
        assert_eq!(l.max_tokens, 512);
        assert_eq!(l.max_ast_depth, 32);
        assert_eq!(l.max_ast_nodes, 256);
        assert_eq!(l.max_uniforms, 32);
        assert_eq!(l.max_output_bytes, 8192);
        assert_eq!(l.max_raw_bytes, 65536);
    }
}
