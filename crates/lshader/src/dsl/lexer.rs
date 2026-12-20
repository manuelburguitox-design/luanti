//! Léxico del DSL de shaders.
//!
//! Tokeniza el código fuente en una secuencia finita de tokens, aplicando
//! los límites de bytes y tokens para evitar shaders descomunales. No hace
//! pánico: cualquier entrada inválida devuelve [`crate::error::ShaderError`].
//! Cada token lleva su posición (`line`/`col`) para errores precisos.

use crate::dsl::ast::BinaryOp;
use crate::error::{Result, ShaderError};

/// Posición de un token en el código fuente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Línea (1-based).
    pub line: usize,
    /// Columna (1-based).
    pub col: usize,
    /// Índice de byte inicial (0-based).
    pub start: usize,
}

/// Token con su posición en el origen.
#[derive(Debug, Clone, PartialEq)]
pub struct SpannedToken {
    pub node: Token,
    pub span: Span,
}

impl SpannedToken {
    /// Devuelve `true` si este token puede iniciar una expresión.
    pub fn can_start_expr(&self) -> bool {
        self.node.can_start_expr()
    }
}

/// Un token del DSL (sin posición).
#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    /// Identificador o palabra clave.
    Ident(String),
    /// Literal flotante.
    Float(f64),
    /// Literal entero.
    Int(i64),
    /// Literal booleano (`true` / `false`).
    Bool(bool),
    /// Punto y coma.
    Semi,
    /// Coma.
    Comma,
    /// Punto.
    Dot,
    /// Paréntesis de apertura.
    LParen,
    /// Paréntesis de cierre.
    RParen,
    /// Signo igual (asignación / declaración).
    Eq,
    /// Dos puntos (anotación de tipo).
    Colon,
    /// Operador binario.
    BinOp(BinaryOp),
    /// Operador unario menos (se resuelve en el parser por contexto).
    Minus,
    /// Operador unario not.
    Not,
    /// Fin de entrada.
    Eof,
}

impl Token {
    /// Devuelve `true` si este token puede iniciar una expresión.
    pub fn can_start_expr(&self) -> bool {
        matches!(
            self,
            Token::Ident(_)
                | Token::Float(_)
                | Token::Int(_)
                | Token::Bool(_)
                | Token::LParen
                | Token::Minus
                | Token::Not
        )
    }
}

/// Resultado del lexer: tokens con posición + bytes de origen consumidos.
#[derive(Debug)]
pub struct LexerResult {
    pub tokens: Vec<SpannedToken>,
    /// Bytes de origen consumidos (se usa para el límite de bytes del DSL).
    pub source_bytes: usize,
}

/// Devuelve el token de palabra clave para `text`, o `None` si es un
/// identificador de usuario. No es `const` porque `Token::Ident` posee un
/// `String` (no se puede construir en const sin `const String`).
fn keyword_token(text: &str) -> Option<Token> {
    match text {
        "uniform" => Some(Token::Ident("uniform".into())),
        "output" => Some(Token::Ident("output".into())),
        "float" => Some(Token::Ident("float".into())),
        "vec2" => Some(Token::Ident("vec2".into())),
        "vec3" => Some(Token::Ident("vec3".into())),
        "vec4" => Some(Token::Ident("vec4".into())),
        "bool" => Some(Token::Ident("bool".into())),
        "true" => Some(Token::Bool(true)),
        "false" => Some(Token::Bool(false)),
        _ => None,
    }
}

/// Léxico del DSL.
pub struct Lexer {
    /// Bytes máximos permitidos del código fuente.
    max_source_bytes: usize,
    /// Tokens máximos permitidos.
    max_tokens: usize,
}

impl Lexer {
    pub fn new(max_source_bytes: usize, max_tokens: usize) -> Self {
        Self {
            max_source_bytes,
            max_tokens,
        }
    }

    /// Tokeniza `source`. Aplica límites de bytes y tokens.
    pub fn tokenize(&self, source: &str) -> Result<LexerResult> {
        let source_bytes = source.len();
        if source_bytes > self.max_source_bytes {
            return Err(ShaderError::DslLimit(format!(
                "source too large: {source_bytes} bytes, max {}",
                self.max_source_bytes
            )));
        }

        let mut tokens = Vec::new();
        let mut chars = source.char_indices().peekable();
        let mut line = 1usize;
        let mut line_start = 0usize; // índice de byte del inicio de la línea actual

        while let Some((start, ch)) = chars.peek().copied() {
            let col = start - line_start + 1;
            let span = Span { line, col, start };
            match ch {
                '\n' => {
                    line += 1;
                    line_start = start + 1;
                    chars.next();
                }
                ' ' | '\t' | '\r' => {
                    chars.next();
                }
                c if c.is_alphabetic() || c == '_' => {
                    let end = scan_ident(&mut chars);
                    let text = &source[start..end];
                    let token =
                        keyword_token(text).unwrap_or_else(|| Token::Ident(text.to_string()));
                    tokens.push(SpannedToken { node: token, span });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                c if c.is_ascii_digit() || c == '.' => {
                    let token = scan_number(&mut chars, source, start)?;
                    tokens.push(SpannedToken { node: token, span });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '=' => {
                    chars.next();
                    if chars.peek().map(|(_, c)| *c) == Some('=') {
                        chars.next();
                        tokens.push(SpannedToken {
                            node: Token::BinOp(BinaryOp::Eq),
                            span,
                        });
                    } else {
                        tokens.push(SpannedToken {
                            node: Token::Eq,
                            span,
                        });
                    }
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '!' => {
                    chars.next();
                    if chars.peek().map(|(_, c)| *c) == Some('=') {
                        chars.next();
                        tokens.push(SpannedToken {
                            node: Token::BinOp(BinaryOp::Neq),
                            span,
                        });
                    } else {
                        tokens.push(SpannedToken {
                            node: Token::Not,
                            span,
                        });
                    }
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '<' => {
                    chars.next();
                    if chars.peek().map(|(_, c)| *c) == Some('=') {
                        chars.next();
                        tokens.push(SpannedToken {
                            node: Token::BinOp(BinaryOp::Le),
                            span,
                        });
                    } else {
                        tokens.push(SpannedToken {
                            node: Token::BinOp(BinaryOp::Lt),
                            span,
                        });
                    }
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '>' => {
                    chars.next();
                    if chars.peek().map(|(_, c)| *c) == Some('=') {
                        chars.next();
                        tokens.push(SpannedToken {
                            node: Token::BinOp(BinaryOp::Ge),
                            span,
                        });
                    } else {
                        tokens.push(SpannedToken {
                            node: Token::BinOp(BinaryOp::Gt),
                            span,
                        });
                    }
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '&' => {
                    chars.next();
                    if let Some('&') = chars.peek().map(|(_, c)| *c) {
                        chars.next();
                        tokens.push(SpannedToken {
                            node: Token::BinOp(BinaryOp::And),
                            span,
                        });
                    } else {
                        return unexpected(source, span, "&");
                    }
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '|' => {
                    chars.next();
                    if let Some('|') = chars.peek().map(|(_, c)| *c) {
                        chars.next();
                        tokens.push(SpannedToken {
                            node: Token::BinOp(BinaryOp::Or),
                            span,
                        });
                    } else {
                        return unexpected(source, span, "|");
                    }
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '+' => {
                    chars.next();
                    tokens.push(SpannedToken {
                        node: Token::BinOp(BinaryOp::Add),
                        span,
                    });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '-' => {
                    chars.next();
                    tokens.push(SpannedToken {
                        node: Token::Minus,
                        span,
                    });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '*' => {
                    chars.next();
                    tokens.push(SpannedToken {
                        node: Token::BinOp(BinaryOp::Mul),
                        span,
                    });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '/' => {
                    chars.next();
                    tokens.push(SpannedToken {
                        node: Token::BinOp(BinaryOp::Div),
                        span,
                    });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                ';' => {
                    chars.next();
                    tokens.push(SpannedToken {
                        node: Token::Semi,
                        span,
                    });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                ',' => {
                    chars.next();
                    tokens.push(SpannedToken {
                        node: Token::Comma,
                        span,
                    });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '.' => {
                    chars.next();
                    tokens.push(SpannedToken {
                        node: Token::Dot,
                        span,
                    });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                ':' => {
                    chars.next();
                    tokens.push(SpannedToken {
                        node: Token::Colon,
                        span,
                    });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                '(' => {
                    chars.next();
                    tokens.push(SpannedToken {
                        node: Token::LParen,
                        span,
                    });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                ')' => {
                    chars.next();
                    tokens.push(SpannedToken {
                        node: Token::RParen,
                        span,
                    });
                    check_token_count(&tokens, self.max_tokens)?;
                }
                c => {
                    return Err(ShaderError::DslParse {
                        line: span.line,
                        col: span.col,
                        message: format!("unexpected character '{c}' (U+{:04X})", c as u32),
                    });
                }
            }
        }

        tokens.push(SpannedToken {
            node: Token::Eof,
            span: Span {
                line,
                col: source.len() - line_start + 1,
                start: source.len(),
            },
        });
        Ok(LexerResult {
            tokens,
            source_bytes,
        })
    }
}

fn check_token_count(tokens: &[SpannedToken], max_tokens: usize) -> Result<()> {
    if tokens.len() > max_tokens {
        Err(ShaderError::DslLimit(format!(
            "too many tokens: {}, max {}",
            tokens.len(),
            max_tokens
        )))
    } else {
        Ok(())
    }
}

/// Escanea un identificador y devuelve el índice exclusivo de fin.
fn scan_ident(chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>) -> usize {
    let mut end = 0;
    while let Some((i, c)) = chars.peek().copied() {
        if c.is_alphanumeric() || c == '_' {
            end = i + c.len_utf8();
            chars.next();
        } else {
            break;
        }
    }
    end
}

/// Escanea un número (int o float) y devuelve el token.
fn scan_number(
    chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
    _source: &str,
    _start: usize,
) -> Result<Token> {
    let mut text = String::new();
    let mut is_float = false;

    while let Some((_, c)) = chars.peek().copied() {
        if c.is_ascii_digit() {
            text.push(c);
            chars.next();
        } else if c == '.' && !is_float {
            let next_is_digit = matches!(chars.clone().nth(1), Some((_, c)) if c.is_ascii_digit());
            if next_is_digit {
                is_float = true;
                text.push('.');
                chars.next();
            } else {
                break;
            }
        } else if c == 'e' || c == 'E' {
            let mut tmp = chars.clone();
            tmp.next(); // consume e/E
            let has_sign = matches!(tmp.peek(), Some((_, c)) if *c == '+' || *c == '-');
            if has_sign {
                tmp.next();
            }
            let next_is_digit = matches!(tmp.peek(), Some((_, c)) if c.is_ascii_digit());
            if next_is_digit {
                is_float = true;
                text.push(c);
                chars.next();
                if let Some((_, c)) = chars.peek().copied() {
                    if c == '+' || c == '-' {
                        text.push(c);
                        chars.next();
                    }
                }
                while let Some((_, c)) = chars.peek().copied() {
                    if c.is_ascii_digit() {
                        text.push(c);
                        chars.next();
                    } else {
                        break;
                    }
                }
            } else {
                break;
            }
        } else {
            break;
        }
    }

    if text.is_empty() {
        return Err(ShaderError::DslParse {
            line: 1,
            col: 1,
            message: "expected a numeric literal".into(),
        });
    }

    if is_float {
        match text.parse::<f64>() {
            Ok(v) => Ok(Token::Float(v)),
            Err(_) => Err(ShaderError::DslParse {
                line: 1,
                col: 1,
                message: format!("invalid numeric literal '{text}'"),
            }),
        }
    } else {
        match text.parse::<i64>() {
            Ok(v) => Ok(Token::Int(v)),
            Err(_) => Ok(Token::Float(text.parse::<f64>().map_err(|_| {
                ShaderError::DslParse {
                    line: 1,
                    col: 1,
                    message: format!("invalid numeric literal '{text}'"),
                }
            })?)),
        }
    }
}

fn unexpected(_source: &str, span: Span, what: &str) -> Result<LexerResult> {
    Err(ShaderError::DslParse {
        line: span.line,
        col: span.col,
        message: format!("unexpected '{what}'"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(source: &str) -> Vec<SpannedToken> {
        let limits = crate::limits::ShaderLimits::default();
        let lexer = Lexer::new(limits.max_source_bytes, limits.max_tokens);
        lexer
            .tokenize(source)
            .map(|r| r.tokens)
            .expect("tokenize should succeed for valid input")
    }

    #[test]
    fn simple_uniform_decl() {
        let toks = lex("uniform time: float = 1.0;");
        assert!(matches!(&toks[0].node, Token::Ident(ref s) if s == "uniform"));
        assert!(matches!(&toks[1].node, Token::Ident(ref s) if s == "time"));
        assert!(matches!(&toks[2].node, Token::Colon));
        assert!(matches!(&toks[3].node, Token::Ident(ref s) if s == "float"));
        assert!(matches!(&toks[4].node, Token::Eq));
        assert!(matches!(&toks[5].node, Token::Float(v) if (*v - 1.0).abs() < 1e-9));
        assert!(matches!(&toks[6].node, Token::Semi));
        assert!(matches!(&toks.last().map(|t| &t.node), Some(Token::Eof)));
        assert_eq!(toks[1].span.line, 1);
        assert_eq!(toks[1].span.col, 9);
    }

    #[test]
    fn keywords_and_operators() {
        let toks = lex("output = vec3(1.0, 2.0, 3.0) * 2.0 && true;");
        assert!(matches!(&toks[0].node, Token::Ident(ref s) if s == "output"));
        assert!(matches!(&toks[1].node, Token::Eq));
        assert!(matches!(&toks[2].node, Token::Ident(ref s) if s == "vec3"));
        assert!(matches!(&toks[3].node, Token::LParen));
        assert!(matches!(&toks[4].node, Token::Float(_)));
        assert!(matches!(&toks[5].node, Token::Comma));
        assert!(matches!(&toks[8].node, Token::Float(_)));
        assert!(matches!(&toks[9].node, Token::RParen));
        assert!(matches!(&toks[10].node, Token::BinOp(BinaryOp::Mul)));
        assert!(matches!(&toks[11].node, Token::Float(_)));
        assert!(matches!(&toks[12].node, Token::BinOp(BinaryOp::And)));
        assert!(matches!(&toks[13].node, Token::Bool(true)));
    }

    #[test]
    fn comparison_and_logical_ops() {
        let toks = lex("a == b && c != d || e < f <= g > h >= i;");
        let ops = [
            BinaryOp::Eq,
            BinaryOp::And,
            BinaryOp::Neq,
            BinaryOp::Or,
            BinaryOp::Lt,
            BinaryOp::Le,
            BinaryOp::Gt,
            BinaryOp::Ge,
        ];
        let mut idx = 1;
        for op in ops {
            assert!(
                matches!(&toks[idx].node, Token::BinOp(ref o) if *o == op),
                "token {idx}"
            );
            idx += 2;
        }
    }

    #[test]
    fn rejects_control_and_weird_chars() {
        let _ = lex("uniform a: float = 1.0;");
        let bad = "uniform a: float = 1.0;\u{0b}";
        assert!(matches!(
            Lexer::new(4096, 512).tokenize(bad),
            Err(ShaderError::DslParse { .. })
        ));
    }

    #[test]
    fn enforces_source_byte_limit() {
        let lexer = Lexer::new(10, 512);
        let err = lexer.tokenize("uniform a: float = 1.0;").unwrap_err();
        assert!(matches!(err, ShaderError::DslLimit(_)));
    }

    #[test]
    fn enforces_token_limit() {
        let lexer = Lexer::new(4096, 3);
        let err = lexer.tokenize("1 2 3 4").unwrap_err();
        assert!(matches!(err, ShaderError::DslLimit(_)));
    }

    #[test]
    fn scientific_notation() {
        let toks = lex("uniform t: float = 1e-3;");
        assert!(matches!(&toks[5].node, Token::Float(_)));
    }

    #[test]
    fn line_col_reporting() {
        let lexer = Lexer::new(4096, 512);
        let err = lexer
            .tokenize("uniform @bad;\nuniform ok: float = 1.0;")
            .unwrap_err();
        match err {
            ShaderError::DslParse { line, col, .. } => {
                assert_eq!(line, 1);
                assert_eq!(col, 9); // '@' is at column 9
            }
            _ => panic!("expected DslParse, got {err:?}"),
        }
    }
}
