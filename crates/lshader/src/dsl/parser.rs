//! Analizador sintáctico (parser) del DSL de shaders.
//!
//! Descenso recursivo sobre la gramática acotada (documentada en
//! [`crate::dsl`]). No hace pánico: errores de sintaxis devuelven
//! [`crate::error::ShaderError::DslParse`] con línea/columna. Aplica los
//! límites de profundidad del AST, nodos y uniformes.

use crate::dsl::ast::{
    validate_uniform_name, BinaryOp, DslShader, DslType, Expr, Literal, UnaryOp, UniformDecl,
};
use crate::dsl::lexer::{Span, SpannedToken, Token};
use crate::error::{Result, ShaderError};
use crate::limits::ShaderLimits;

// Gramática (EBNF simplificado):
// shader      := declaration* "output" "=" expression ";"
// declaration := "uniform" ident ":" type "=" expression ";"
// type        := "float" | "vec2" | "vec3" | "vec4" | "bool"
// expression  := equality
// equality    := comparison (("==" | "!=") comparison)*
// comparison  := addition (("<" | "<=" | ">" | ">=") addition)*
// addition    := multiplication (("+" | "-") multiplication)*
// multiplication := unary (("*" | "/") unary)*
// unary       := ("-" | "!") unary | postfix
// postfix     := primary ("(" args ")")?
// primary     := literal | ident | "(" expression ")"
// args        := expression ("," expression)*
//
// Los constructores de vector `vec2(...)`/`vec3(...)`/`vec4(...)` se
// reconocen como literales de vector (no como llamadas a función whitelist).

/// Parser de descenso recursivo.
pub struct Parser<'a> {
    tokens: &'a [SpannedToken],
    pos: usize,
    /// Límite de profundidad del AST.
    max_ast_depth: usize,
    /// Límite de nodos del AST.
    max_ast_nodes: usize,
    /// Límite de uniformes declarados.
    max_uniforms: usize,
}

impl<'a> Parser<'a> {
    pub fn new(tokens: &'a [SpannedToken], limits: &ShaderLimits) -> Self {
        Self {
            tokens,
            pos: 0,
            max_ast_depth: limits.max_ast_depth,
            max_ast_nodes: limits.max_ast_nodes,
            max_uniforms: limits.max_uniforms,
        }
    }

    /// Parsea toda la entrada en un [`DslShader`].
    pub fn parse(mut self) -> Result<DslShader> {
        let mut uniforms = Vec::new();

        // Declaraciones de uniformes.
        while !self.is_eof() && self.peek_is_keyword("uniform") {
            uniforms.push(self.parse_declaration()?);
            if uniforms.len() > self.max_uniforms {
                return Err(ShaderError::DslLimit(format!(
                    "too many uniforms: {}, max {}",
                    uniforms.len(),
                    self.max_uniforms
                )));
            }
        }

        // Se espera "output = expr ;"
        self.expect_keyword("output")?;
        self.expect(Token::Eq)?;
        let output = self.parse_expression()?;
        self.expect(Token::Semi)?;
        self.expect_eof()?;

        // Límites del AST sobre la expresión de salida.
        if output.depth() > self.max_ast_depth {
            return Err(ShaderError::DslLimit(format!(
                "AST depth {} exceeds max {}",
                output.depth(),
                self.max_ast_depth
            )));
        }
        let total_nodes: usize =
            uniforms.iter().map(|u| u.value.node_count()).sum::<usize>() + output.node_count();
        if total_nodes > self.max_ast_nodes {
            return Err(ShaderError::DslLimit(format!(
                "AST nodes {} exceed max {}",
                total_nodes, self.max_ast_nodes
            )));
        }

        Ok(DslShader { uniforms, output })
    }

    // ---------- declaraciones ----------

    fn parse_declaration(&mut self) -> Result<UniformDecl> {
        let _uniform_kw = self.consume_keyword("uniform")?;
        let name = self.expect_ident()?;
        validate_uniform_name(&name)?;
        self.expect(Token::Colon)?;
        let ty = self.parse_type()?;
        self.expect(Token::Eq)?;
        let value = self.parse_expression()?;
        self.expect(Token::Semi)?;
        Ok(UniformDecl { name, ty, value })
    }

    fn parse_type(&mut self) -> Result<DslType> {
        let tok = self.current()?.clone();
        let ty = match &tok.node {
            Token::Ident(text) => match text.as_str() {
                "float" => DslType::Float,
                "vec2" => DslType::Vec2,
                "vec3" => DslType::Vec3,
                "vec4" => DslType::Vec4,
                "bool" => DslType::Bool,
                _ => {
                    return self.err(tok.span, format!("expected a type, found '{text}'"));
                }
            },
            _ => {
                return self.err(tok.span, "expected a type".into());
            }
        };
        self.pos += 1;
        Ok(ty)
    }

    // ---------- expresiones ----------

    fn parse_expression(&mut self) -> Result<Expr> {
        self.parse_or()
    }

    /// `||` tiene menor precedencia que `&&`.
    fn parse_or(&mut self) -> Result<Expr> {
        let mut left = self.parse_and()?;
        while matches!(self.current()?.node, Token::BinOp(BinaryOp::Or)) {
            let op = BinaryOp::Or;
            self.pos += 1;
            let right = self.parse_and()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// `&&` tiene menor precedencia que la igualdad y mayor que `||`.
    fn parse_and(&mut self) -> Result<Expr> {
        let mut left = self.parse_equality()?;
        while matches!(self.current()?.node, Token::BinOp(BinaryOp::And)) {
            let op = BinaryOp::And;
            self.pos += 1;
            let right = self.parse_equality()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr> {
        let mut left = self.parse_comparison()?;
        while matches!(
            self.current()?.node,
            Token::BinOp(BinaryOp::Eq) | Token::BinOp(BinaryOp::Neq)
        ) {
            let op = match self.current()?.node {
                Token::BinOp(BinaryOp::Eq) => BinaryOp::Eq,
                Token::BinOp(BinaryOp::Neq) => BinaryOp::Neq,
                _ => unreachable!(),
            };
            self.pos += 1;
            let right = self.parse_comparison()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<Expr> {
        let mut left = self.parse_addition()?;
        while matches!(
            self.current()?.node,
            Token::BinOp(BinaryOp::Lt)
                | Token::BinOp(BinaryOp::Le)
                | Token::BinOp(BinaryOp::Gt)
                | Token::BinOp(BinaryOp::Ge)
        ) {
            let op = match self.current()?.node {
                Token::BinOp(BinaryOp::Lt) => BinaryOp::Lt,
                Token::BinOp(BinaryOp::Le) => BinaryOp::Le,
                Token::BinOp(BinaryOp::Gt) => BinaryOp::Gt,
                Token::BinOp(BinaryOp::Ge) => BinaryOp::Ge,
                _ => unreachable!(),
            };
            self.pos += 1;
            let right = self.parse_addition()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_addition(&mut self) -> Result<Expr> {
        let mut left = self.parse_multiplication()?;
        while matches!(
            self.current()?.node,
            Token::BinOp(BinaryOp::Add) | Token::BinOp(BinaryOp::Sub)
        ) {
            // `Sub` token (`-`) puede ser unario o binario: si el token
            // actual es `-` y ya tenemos un lado izquierdo, es binario.
            let op = match self.current()?.node {
                Token::BinOp(BinaryOp::Add) => BinaryOp::Add,
                Token::BinOp(BinaryOp::Sub) => BinaryOp::Sub,
                _ => unreachable!(),
            };
            self.pos += 1;
            let right = self.parse_multiplication()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplication(&mut self) -> Result<Expr> {
        let mut left = self.parse_unary()?;
        while matches!(
            self.current()?.node,
            Token::BinOp(BinaryOp::Mul) | Token::BinOp(BinaryOp::Div)
        ) {
            let op = match self.current()?.node {
                Token::BinOp(BinaryOp::Mul) => BinaryOp::Mul,
                Token::BinOp(BinaryOp::Div) => BinaryOp::Div,
                _ => unreachable!(),
            };
            self.pos += 1;
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        let tok = self.current()?.clone();
        match tok.node {
            Token::Minus => {
                self.pos += 1;
                let operand = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    operand: Box::new(operand),
                })
            }
            Token::Not => {
                self.pos += 1;
                let operand = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    operand: Box::new(operand),
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr> {
        let primary = self.parse_primary()?;
        // Llamada a función o constructor de vector: `ident ( args )`.
        if matches!(self.current()?.node, Token::LParen) {
            let name = match &primary {
                Expr::Uniform(name) => name.clone(),
                _ => {
                    return self.err(
                        self.current()?.span,
                        "only identifiers can be called".into(),
                    );
                }
            };
            self.pos += 1; // consume '('
            let args = self.parse_args()?;
            self.expect(Token::RParen)?;
            // `vec2/vec3/vec4(...)` son llamadas a funciones constructoras;
            // la semántica valida que los argumentos coincidan.
            Ok(Expr::Call { name, args })
        } else {
            Ok(primary)
        }
    }

    fn parse_args(&mut self) -> Result<Vec<Expr>> {
        let mut args = Vec::new();
        if matches!(self.current()?.node, Token::RParen) {
            return Ok(args);
        }
        loop {
            args.push(self.parse_expression()?);
            if matches!(self.current()?.node, Token::Comma) {
                self.pos += 1;
                continue;
            }
            break;
        }
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        let tok = self.current()?.clone();
        match &tok.node {
            Token::Float(v) => {
                self.pos += 1;
                Ok(Expr::Literal(Literal::Float(*v)))
            }
            Token::Int(v) => {
                self.pos += 1;
                Ok(Expr::Literal(Literal::Int(*v)))
            }
            Token::Bool(v) => {
                self.pos += 1;
                Ok(Expr::Literal(Literal::Bool(*v)))
            }
            Token::Ident(text) => {
                self.pos += 1;
                Ok(Expr::Uniform(text.clone()))
            }
            Token::LParen => {
                self.pos += 1;
                let inner = self.parse_expression()?;
                self.expect(Token::RParen)?;
                Ok(inner)
            }
            _ => self.err(tok.span, "expected an expression".into()),
        }
    }

    // ---------- helpers ----------

    fn current(&self) -> Result<&SpannedToken> {
        self.tokens
            .get(self.pos)
            .ok_or_else(|| ShaderError::DslParse {
                line: self.tokens.last().map(|t| t.span.line).unwrap_or(1),
                col: 1,
                message: "unexpected end of input".into(),
            })
    }

    fn is_eof(&self) -> bool {
        matches!(self.current().map(|t| &t.node), Ok(Token::Eof))
    }

    fn expect_eof(&mut self) -> Result<()> {
        if !self.is_eof() {
            let tok = self.current()?;
            return self.err(
                tok.span,
                format!("unexpected token after end of shader: {:?}", tok.node),
            );
        }
        Ok(())
    }

    fn expect(&mut self, expected: Token) -> Result<Span> {
        let tok = self.current()?;
        if std::mem::discriminant(&tok.node) != std::mem::discriminant(&expected) {
            return self.err(tok.span, format!("expected {expected:?}"));
        }
        let span = tok.span;
        self.pos += 1;
        Ok(span)
    }

    /// Espera una palabra clave concreta (`uniform`, `output`, tipos).
    fn expect_keyword(&mut self, keyword: &str) -> Result<Span> {
        let tok = self.current()?;
        if let Token::Ident(text) = &tok.node {
            if text == keyword {
                let span = tok.span;
                self.pos += 1;
                return Ok(span);
            }
        }
        self.err(tok.span, format!("expected keyword '{keyword}'"))
    }

    fn peek_is_keyword(&self, keyword: &str) -> bool {
        matches!(
            self.current(),
            Ok(tok) if matches!(&tok.node, Token::Ident(ref t) if t == keyword)
        )
    }

    fn consume_keyword(&mut self, keyword: &str) -> Result<Span> {
        self.expect_keyword(keyword)
    }

    fn expect_ident(&mut self) -> Result<String> {
        let tok = self.current()?.clone();
        if let Token::Ident(text) = tok.node {
            self.pos += 1;
            return Ok(text);
        }
        let span = tok.span;
        Err(ShaderError::DslParse {
            line: span.line,
            col: span.col,
            message: "expected an identifier".into(),
        })
    }

    fn err<T>(&self, span: Span, message: String) -> Result<T> {
        Err(ShaderError::DslParse {
            line: span.line,
            col: span.col,
            message,
        })
    }
}

/// Parsea una fuente DSL completa aplicando los límites dados.
pub fn parse_dsl(source: &str, limits: &ShaderLimits) -> Result<DslShader> {
    let lexer = crate::dsl::lexer::Lexer::new(limits.max_source_bytes, limits.max_tokens);
    let lexed = lexer.tokenize(source)?;
    Parser::new(&lexed.tokens, limits).parse()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsl::ast::DslType;

    fn parse_ok(source: &str) -> DslShader {
        let limits = ShaderLimits::default();
        parse_dsl(source, &limits).expect("should parse")
    }

    #[test]
    fn simple_shader() {
        let s = parse_ok(
            "uniform time: float = 1.0;\nuniform speed: float = 0.5;\noutput = time * speed + 1.0;",
        );
        assert_eq!(s.uniforms.len(), 2);
        assert_eq!(s.uniforms[0].name, "time");
        assert_eq!(s.uniforms[0].ty, DslType::Float);
        assert!(matches!(s.output, Expr::Binary { .. }));
    }

    #[test]
    fn vector_constructor_literal() {
        let s = parse_ok("uniform t: float = 1.0;\noutput = vec4(1.0, 0.5, 0.0, t);");
        assert!(matches!(
            s.output,
            Expr::Call { name, .. } if name == "vec4"
        ));
    }

    #[test]
    fn unary_and_calls() {
        let s = parse_ok("uniform x: float = 1.0;\noutput = -sin(x) + abs(-2.0);");
        assert!(matches!(
            s.output,
            Expr::Binary {
                op: BinaryOp::Add,
                ..
            }
        ));
    }

    #[test]
    fn bool_logic() {
        let s = parse_ok("uniform a: bool = true;\nuniform b: bool = (a == a);\noutput = vec4(1.0, 0.0, 0.0, 1.0);");
        assert!(matches!(s.uniforms[1].ty, DslType::Bool));
    }

    #[test]
    fn rejects_unknown_keyword_start() {
        let err = parse_dsl("fn main() { }", &ShaderLimits::default()).unwrap_err();
        assert!(matches!(err, ShaderError::DslParse { .. }));
    }

    #[test]
    fn rejects_missing_semicolon() {
        let err = parse_dsl(
            "uniform t: float = 1.0 output = t;",
            &ShaderLimits::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ShaderError::DslParse { .. }));
    }

    #[test]
    fn rejects_undeclared_reserved_uniform_name() {
        let err = parse_dsl(
            "uniform sin: float = 1.0;\noutput = sin;",
            &ShaderLimits::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ShaderError::DslLimit(_)));
    }

    #[test]
    fn reports_line_col() {
        let err = parse_dsl(
            "uniform t: float = 1.0;\noutput = @t;",
            &ShaderLimits::default(),
        )
        .unwrap_err();
        assert!(matches!(
            err,
            ShaderError::DslParse {
                line: 2,
                col: 10,
                ..
            }
        ));
    }

    #[test]
    fn enforces_ast_depth() {
        let mut deep = String::from("uniform t: float = 1.0;\noutput = ");
        for _ in 0..40 {
            deep.push_str("-(");
        }
        deep.push_str("1.0");
        for _ in 0..40 {
            deep.push(')');
        }
        deep.push(';');
        let err = parse_dsl(&deep, &ShaderLimits::default()).unwrap_err();
        assert!(matches!(err, ShaderError::DslLimit(_)));
    }

    #[test]
    fn enforces_uniform_limit() {
        let mut src = String::new();
        for i in 0..40 {
            src.push_str(&format!("uniform u{i}: float = 1.0;\n"));
        }
        src.push_str("output = u0;");
        let err = parse_dsl(&src, &ShaderLimits::default()).unwrap_err();
        assert!(matches!(err, ShaderError::DslLimit(_)));
    }
}
