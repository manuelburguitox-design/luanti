//! Árbol de sintaxis abstracta (AST) del DSL de shaders.
//!
//! El DSL es un subconjunto *declarativo y acotado*: solo declaraciones de
//! uniformes, constantes/literales, operaciones binarias/unarias y llamadas
//! a funciones de una *whitelist*. No hay bucles, ni funciones de usuario,
//! ni sentencias arbitrarias, ni acceso a texturas. Eso lo hace seguro de
//! analizar y de traducir a WGSL sin riesgo de bucle infinito ni shaders
//! descomunales.

use crate::error::{Result, ShaderError};

/// Tipo de datos del DSL (subconjunto de los tipos WGSL usados en shaders).
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum DslType {
    /// Escalar de 32 bits (`f32` en WGSL).
    Float,
    /// Vector de 2 componentes (`vec2<f32>`).
    Vec2,
    /// Vector de 3 componentes (`vec3<f32>`).
    Vec3,
    /// Vector de 4 componentes (`vec4<f32>`).
    Vec4,
    /// Booleano (`bool`).
    Bool,
}

impl DslType {
    /// Nombre del tipo en WGSL (para codegen y mensajes de error).
    pub fn wgsl_name(&self) -> &'static str {
        match self {
            DslType::Float => "f32",
            DslType::Vec2 => "vec2<f32>",
            DslType::Vec3 => "vec3<f32>",
            DslType::Vec4 => "vec4<f32>",
            DslType::Bool => "bool",
        }
    }

    /// Devuelve `true` si es un tipo numérico escalar o vector (participa en
    /// operaciones aritméticas).
    pub fn is_numeric(&self) -> bool {
        matches!(
            self,
            DslType::Float | DslType::Vec2 | DslType::Vec3 | DslType::Vec4
        )
    }

    /// Dimensión de un vector (0 si no es vector).
    pub fn vector_size(self) -> Option<usize> {
        match self {
            DslType::Vec2 => Some(2),
            DslType::Vec3 => Some(3),
            DslType::Vec4 => Some(4),
            _ => None,
        }
    }
}

/// Identificador (nombre de uniforme o variable reservada).
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Ident(pub String);

impl Ident {
    /// Devuelve `true` si `s` es un identificador válido del DSL.
    pub fn is_valid(s: &str) -> bool {
        let mut chars = s.chars();
        match chars.next() {
            Some(c) if c.is_alphabetic() || c == '_' => {}
            _ => return false,
        }
        chars.all(|c| c.is_alphanumeric() || c == '_')
    }
}

/// Literal del DSL.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Literal {
    /// Entero (se promueve a `f32` cuando el contexto lo requiere).
    Int(i64),
    /// Flotante (se almacena como `f64` para evitar pérdida al parsear).
    Float(f64),
    /// Booleano.
    Bool(bool),
    /// Vector de 2.
    Vec2([f64; 2]),
    /// Vector de 3.
    Vec3([f64; 3]),
    /// Vector de 4.
    Vec4([f64; 4]),
}

impl Literal {
    /// Tipo del literal (los enteros se tipan como `Float` en contextos
    /// numéricos; aquí se reportan como `Float` para simplicidad semántica).
    pub fn ty(&self) -> DslType {
        match self {
            Literal::Int(_) | Literal::Float(_) => DslType::Float,
            Literal::Bool(_) => DslType::Bool,
            Literal::Vec2(_) => DslType::Vec2,
            Literal::Vec3(_) => DslType::Vec3,
            Literal::Vec4(_) => DslType::Vec4,
        }
    }
}

/// Operador binario del DSL (todos tienen equivalente directo en WGSL).
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum BinaryOp {
    Add, // +
    Sub, // -
    Mul, // *
    Div, // /
    Eq,  // ==
    Neq, // !=
    Lt,  // <
    Le,  // <=
    Gt,  // >
    Ge,  // >=
    And, // &&
    Or,  // ||
}

impl BinaryOp {
    /// Símbolo WGSL del operador.
    pub fn symbol(&self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Eq => "==",
            BinaryOp::Neq => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::And => "&&",
            BinaryOp::Or => "||",
        }
    }

    /// Tipo del resultado dado los tipos de los operandos (`None` = inválido).
    pub fn result_type(&self, left: &DslType, right: &DslType) -> Option<DslType> {
        use DslType::*;
        match self {
            // Aritmética: operandos del mismo tipo numérico, mismo tipo de
            // resultado (no se mezclan escalares con vectores en este subset).
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                if left == right && left.is_numeric() {
                    Some(left.clone())
                } else {
                    None
                }
            }
            // Comparación: mismos tipos (numéricos o bool) -> bool.
            BinaryOp::Eq | BinaryOp::Neq => {
                if left == right {
                    Some(Bool)
                } else {
                    None
                }
            }
            // Orden: ambos numéricos del mismo tipo -> bool.
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                if left == right && left.is_numeric() {
                    Some(Bool)
                } else {
                    None
                }
            }
            // Lógicos: ambos bool -> bool.
            BinaryOp::And | BinaryOp::Or => {
                if *left == Bool && *right == Bool {
                    Some(Bool)
                } else {
                    None
                }
            }
        }
    }
}

/// Operador unario del DSL.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum UnaryOp {
    Neg, // -
    Not, // !
}

impl UnaryOp {
    pub fn symbol(&self) -> &'static str {
        match self {
            UnaryOp::Neg => "-",
            UnaryOp::Not => "!",
        }
    }

    pub fn result_type(&self, operand: &DslType) -> Option<DslType> {
        match self {
            UnaryOp::Neg => {
                if operand.is_numeric() {
                    Some(operand.clone())
                } else {
                    None
                }
            }
            UnaryOp::Not => {
                if operand == &DslType::Bool {
                    Some(DslType::Bool)
                } else {
                    None
                }
            }
        }
    }
}

/// Expresión del DSL.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Expr {
    /// Literal.
    Literal(Literal),
    /// Referencia a un uniforme declarado.
    Uniform(String),
    /// Operación binaria.
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// Operación unaria.
    Unary { op: UnaryOp, operand: Box<Expr> },
    /// Llamada a función whitelist.
    Call { name: String, args: Vec<Expr> },
}

impl Expr {
    /// Profundidad del nodo (raíz = 1).
    pub fn depth(&self) -> usize {
        match self {
            Expr::Literal(_) | Expr::Uniform(_) => 1,
            Expr::Unary { operand, .. } => 1 + operand.depth(),
            Expr::Binary { left, right, .. } => 1 + left.depth().max(right.depth()),
            Expr::Call { args, .. } => 1 + args.iter().map(Expr::depth).max().unwrap_or(1),
        }
    }

    /// Número total de nodos del subárbol.
    pub fn node_count(&self) -> usize {
        match self {
            Expr::Literal(_) | Expr::Uniform(_) => 1,
            Expr::Unary { operand, .. } => 1 + operand.node_count(),
            Expr::Binary { left, right, .. } => 1 + left.node_count() + right.node_count(),
            Expr::Call { args, .. } => 1 + args.iter().map(Expr::node_count).sum::<usize>(),
        }
    }
}

/// Declaración de uniforme del DSL.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UniformDecl {
    pub name: String,
    pub ty: DslType,
    /// Expresión de valor por defecto (siempre un literal o constante).
    pub value: Expr,
}

/// Shader completo del DSL: declaraciones de uniformes + una expresión de
/// salida (debe ser `vec4`, el color del fragmento).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DslShader {
    pub uniforms: Vec<UniformDecl>,
    pub output: Expr,
}

/// Fuente de shader en lenguaje DSL (texto crudo, antes del parseo).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DslSource {
    pub source: String,
}

impl DslSource {
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
        }
    }

    /// Longitud en bytes (UTF-8).
    pub fn len_bytes(&self) -> usize {
        self.source.len()
    }

    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }
}

/// Valida que el nombre de uniforme no sea una palabra reservada ni invalido.
pub fn validate_uniform_name(name: &str) -> Result<()> {
    if !Ident::is_valid(name) {
        return Err(ShaderError::DslLimit(format!(
            "invalid uniform identifier '{name}'"
        )));
    }
    const RESERVED: &[&str] = &[
        "uniform",
        "output",
        "float",
        "vec2",
        "vec3",
        "vec4",
        "bool",
        "true",
        "false",
        "sin",
        "cos",
        "tan",
        "pow",
        "exp",
        "log",
        "sqrt",
        "abs",
        "floor",
        "ceil",
        "fract",
        "mod",
        "sign",
        "min",
        "max",
        "clamp",
        "step",
        "smoothstep",
        "length",
        "normalize",
        "dot",
        "cross",
    ];
    if RESERVED.contains(&name) {
        return Err(ShaderError::DslLimit(format!(
            "reserved identifier '{name}' cannot name a uniform"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ident_validation() {
        assert!(Ident::is_valid("foo"));
        assert!(Ident::is_valid("_bar"));
        assert!(Ident::is_valid("a1_b2"));
        assert!(!Ident::is_valid("1foo"));
        assert!(!Ident::is_valid(""));
        assert!(!Ident::is_valid("foo-bar"));
    }

    #[test]
    fn literal_type() {
        assert_eq!(Literal::Int(5).ty(), DslType::Float);
        assert_eq!(Literal::Float(1.5).ty(), DslType::Float);
        assert_eq!(Literal::Bool(true).ty(), DslType::Bool);
        assert_eq!(Literal::Vec3([1.0, 2.0, 3.0]).ty(), DslType::Vec3);
    }

    #[test]
    fn expr_depth_and_count() {
        let e = Expr::Binary {
            op: BinaryOp::Add,
            left: Box::new(Expr::Literal(Literal::Float(1.0))),
            right: Box::new(Expr::Literal(Literal::Float(2.0))),
        };
        assert_eq!(e.depth(), 2);
        assert_eq!(e.node_count(), 3);
    }

    #[test]
    fn reserved_names_rejected() {
        assert!(validate_uniform_name("uniform").is_err());
        assert!(validate_uniform_name("sin").is_err());
        assert!(validate_uniform_name("my_uniform").is_ok());
    }

    #[test]
    fn binary_result_type_rules() {
        assert_eq!(
            BinaryOp::Add.result_type(&DslType::Float, &DslType::Float),
            Some(DslType::Float)
        );
        assert_eq!(
            BinaryOp::Add.result_type(&DslType::Float, &DslType::Vec3),
            None
        );
        assert_eq!(
            BinaryOp::And.result_type(&DslType::Bool, &DslType::Bool),
            Some(DslType::Bool)
        );
        assert_eq!(
            BinaryOp::Eq.result_type(&DslType::Vec3, &DslType::Vec3),
            Some(DslType::Bool)
        );
        assert_eq!(UnaryOp::Neg.result_type(&DslType::Bool), None);
    }
}
