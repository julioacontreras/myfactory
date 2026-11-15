//! Subconjunto de FEEL, el lenguaje de expresiones de DMN.
//!
//! Es lo único que pueden llevar las condiciones de las reglas y las celdas
//! de las tablas de decisión. A propósito es pequeño: comparaciones,
//! aritmética, `and`/`or`/`not(...)`, `in` con listas o rangos, `between`,
//! literales (números, textos, booleanos, `null`, fechas `@"2024-01-31"`) y
//! unas pocas funciones de la librería estándar. No hay bucles, ni
//! definiciones de funciones, ni contextos: si algo no se puede escribir así,
//! tiene que ser una tabla de decisión o una regla más.
//!
//! El parser no evalúa nada. Sirve para comprobar la sintaxis, sacar los
//! identificadores (que deben estar en el vocabulario) y, con literales,
//! detectar filas solapadas en las tablas (ver [`crate::table`]).

use std::fmt;

/// Funciones permitidas y su número de argumentos (mínimo, máximo).
const FUNCTIONS: &[(&str, usize, usize)] = &[
    ("date", 1, 1),
    ("time", 1, 1),
    ("duration", 1, 1),
    ("today", 0, 0),
    ("now", 0, 0),
    ("count", 1, 1),
    ("sum", 1, 1),
    ("min", 1, usize::MAX),
    ("max", 1, usize::MAX),
    ("mean", 1, 1),
    ("abs", 1, 1),
    ("floor", 1, 1),
    ("ceiling", 1, 1),
    ("decimal", 2, 2),
];

/// Palabras reservadas: no pueden ser identificadores.
const KEYWORDS: &[&str] = &["and", "or", "not", "in", "between", "true", "false", "null"];

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f64),
    String(String),
    Bool(bool),
    Null,
    /// `@"2024-01-31"`, `date("2024-01-31")` o `time("10:00:00")`.
    Temporal(String),
    /// `order.customer.tier`.
    Path(Vec<String>),
    Call(String, Vec<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    /// `x in [1, 2]` o `x in [1..10]`.
    In(Box<Expr>, Box<Expr>),
    Between(Box<Expr>, Box<Expr>, Box<Expr>),
    List(Vec<Expr>),
    Range(Range),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Range {
    pub low: Box<Expr>,
    pub low_inclusive: bool,
    pub high: Box<Expr>,
    pub high_inclusive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
}

/// Comparación de un test unario (`< 100`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Un test de una celda de entrada.
#[derive(Debug, Clone, PartialEq)]
pub enum Test {
    /// `< 100`, `!= "x"`.
    Cmp(CmpOp, Expr),
    /// `[1..10]`, `(0..1]`.
    Range(Range),
    /// Un valor: igualdad.
    Eq(Expr),
}

/// Celda de entrada de una tabla de decisión.
#[derive(Debug, Clone, PartialEq)]
pub enum UnaryTests {
    /// `-`: cualquier valor.
    Any,
    /// Alguno de los tests; con `negated`, ninguno (`not("a", "b")`).
    Tests { negated: bool, tests: Vec<Test> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// Posición (en caracteres) donde falla.
    pub at: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (posición {})", self.message, self.at)
    }
}

impl std::error::Error for ParseError {}

/// Analiza una expresión FEEL.
pub fn parse_expr(src: &str) -> Result<Expr, ParseError> {
    let mut p = Parser::new(src)?;
    let e = p.expr()?;
    p.end()?;
    Ok(e)
}

/// Analiza una celda de entrada (tests unarios).
pub fn parse_unary_tests(src: &str) -> Result<UnaryTests, ParseError> {
    let mut p = Parser::new(src)?;
    if p.peek() == &Tok::Minus && p.tokens.len() == 2 {
        return Ok(UnaryTests::Any);
    }
    let negated = matches!(p.peek(), Tok::Ident(s) if s == "not")
        && p.tokens.get(p.pos + 1).map(|t| &t.tok) == Some(&Tok::LParen);
    if negated {
        p.pos += 2;
    }
    let mut tests = vec![p.test()?];
    while p.eat(&Tok::Comma) {
        tests.push(p.test()?);
    }
    if negated {
        p.expect(&Tok::RParen)?;
    }
    p.end()?;
    Ok(UnaryTests::Tests { negated, tests })
}

impl Expr {
    /// Todos los identificadores (rutas) que usa, en orden de aparición.
    pub fn paths(&self) -> Vec<&[String]> {
        let mut out = Vec::new();
        self.collect_paths(&mut out);
        out
    }

    fn collect_paths<'a>(&'a self, out: &mut Vec<&'a [String]>) {
        match self {
            Expr::Path(p) => out.push(p),
            Expr::Call(_, args) | Expr::List(args) => {
                args.iter().for_each(|a| a.collect_paths(out))
            }
            Expr::Neg(e) | Expr::Not(e) => e.collect_paths(out),
            Expr::Binary(_, a, b) | Expr::In(a, b) => {
                a.collect_paths(out);
                b.collect_paths(out);
            }
            Expr::Between(a, b, c) => {
                a.collect_paths(out);
                b.collect_paths(out);
                c.collect_paths(out);
            }
            Expr::Range(r) => {
                r.low.collect_paths(out);
                r.high.collect_paths(out);
            }
            Expr::Number(_) | Expr::String(_) | Expr::Bool(_) | Expr::Null | Expr::Temporal(_) => {}
        }
    }
}

impl UnaryTests {
    pub fn paths(&self) -> Vec<&[String]> {
        let mut out = Vec::new();
        if let UnaryTests::Tests { tests, .. } = self {
            for t in tests {
                match t {
                    Test::Cmp(_, e) | Test::Eq(e) => e.collect_paths(&mut out),
                    Test::Range(r) => {
                        r.low.collect_paths(&mut out);
                        r.high.collect_paths(&mut out);
                    }
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Number(f64),
    Str(String),
    /// `@"..."`.
    Temporal(String),
    Ident(String),
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Dot,
    DotDot,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Plus,
    Minus,
    Star,
    Slash,
    End,
}

impl fmt::Display for Tok {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Tok::Number(n) => write!(f, "{n}"),
            Tok::Str(s) => write!(f, "\"{s}\""),
            Tok::Temporal(s) => write!(f, "@\"{s}\""),
            Tok::Ident(s) => write!(f, "{s}"),
            Tok::LParen => f.write_str("("),
            Tok::RParen => f.write_str(")"),
            Tok::LBracket => f.write_str("["),
            Tok::RBracket => f.write_str("]"),
            Tok::Comma => f.write_str(","),
            Tok::Dot => f.write_str("."),
            Tok::DotDot => f.write_str(".."),
            Tok::Eq => f.write_str("="),
            Tok::Ne => f.write_str("!="),
            Tok::Lt => f.write_str("<"),
            Tok::Le => f.write_str("<="),
            Tok::Gt => f.write_str(">"),
            Tok::Ge => f.write_str(">="),
            Tok::Plus => f.write_str("+"),
            Tok::Minus => f.write_str("-"),
            Tok::Star => f.write_str("*"),
            Tok::Slash => f.write_str("/"),
            Tok::End => f.write_str("el final"),
        }
    }
}

struct Spanned {
    tok: Tok,
    at: usize,
}

fn err<T>(at: usize, message: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError {
        at,
        message: message.into(),
    })
}

fn lex(src: &str) -> Result<Vec<Spanned>, ParseError> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let at = i;
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let tok = match c {
            '(' => Tok::LParen,
            ')' => Tok::RParen,
            '[' => Tok::LBracket,
            ']' => Tok::RBracket,
            ',' => Tok::Comma,
            '+' => Tok::Plus,
            '-' => Tok::Minus,
            '*' => Tok::Star,
            '/' => Tok::Slash,
            '=' => Tok::Eq,
            '.' if chars.get(i + 1) == Some(&'.') => {
                i += 1;
                Tok::DotDot
            }
            '.' => Tok::Dot,
            '!' if chars.get(i + 1) == Some(&'=') => {
                i += 1;
                Tok::Ne
            }
            '<' | '>' => {
                let eq = chars.get(i + 1) == Some(&'=');
                if eq {
                    i += 1;
                }
                match (c, eq) {
                    ('<', false) => Tok::Lt,
                    ('<', true) => Tok::Le,
                    ('>', false) => Tok::Gt,
                    _ => Tok::Ge,
                }
            }
            '"' => Tok::Str(string(&chars, &mut i)?),
            '@' if chars.get(i + 1) == Some(&'"') => {
                i += 1;
                Tok::Temporal(string(&chars, &mut i)?)
            }
            c if c.is_ascii_digit() => {
                let start = i;
                while chars.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                    i += 1;
                }
                // Decimales: `1.5`, pero no `1..5` (rango).
                if chars.get(i + 1) == Some(&'.')
                    && chars.get(i + 2).is_some_and(|c| c.is_ascii_digit())
                {
                    i += 2;
                    while chars.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                        i += 1;
                    }
                }
                let text: String = chars[start..=i].iter().collect();
                Tok::Number(text.parse().map_err(|_| ParseError {
                    at: start,
                    message: format!("número no válido: {text}"),
                })?)
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while chars
                    .get(i + 1)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
                {
                    i += 1;
                }
                Tok::Ident(chars[start..=i].iter().collect())
            }
            other => return err(at, format!("carácter no permitido: {other:?}")),
        };
        out.push(Spanned { tok, at });
        i += 1;
    }
    out.push(Spanned {
        tok: Tok::End,
        at: chars.len(),
    });
    Ok(out)
}

/// Texto entre comillas dobles, con `\"` y `\\`. `i` apunta a la comilla de
/// apertura y queda en la de cierre.
fn string(chars: &[char], i: &mut usize) -> Result<String, ParseError> {
    let start = *i;
    let mut s = String::new();
    *i += 1;
    loop {
        match chars.get(*i) {
            None => return err(start, "texto sin cerrar"),
            Some('"') => return Ok(s),
            Some('\\') => {
                match chars.get(*i + 1) {
                    Some(c @ ('"' | '\\')) => s.push(*c),
                    _ => return err(*i, "escape no válido: solo \\\" y \\\\"),
                }
                *i += 2;
            }
            Some(c) => {
                s.push(*c);
                *i += 1;
            }
        }
    }
}

struct Parser {
    tokens: Vec<Spanned>,
    pos: usize,
}

impl Parser {
    fn new(src: &str) -> Result<Self, ParseError> {
        let tokens = lex(src)?;
        if tokens.len() == 1 {
            return err(0, "expresión vacía");
        }
        Ok(Self { tokens, pos: 0 })
    }

    fn peek(&self) -> &Tok {
        &self.tokens[self.pos].tok
    }

    fn at(&self) -> usize {
        self.tokens[self.pos].at
    }

    fn next(&mut self) -> Tok {
        let t = self.tokens[self.pos].tok.clone();
        if t != Tok::End {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == t {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if matches!(self.peek(), Tok::Ident(s) if s == kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, t: &Tok) -> Result<(), ParseError> {
        if self.eat(t) {
            Ok(())
        } else {
            err(self.at(), format!("se esperaba {t}, hay {}", self.peek()))
        }
    }

    fn end(&self) -> Result<(), ParseError> {
        match self.peek() {
            Tok::End => Ok(()),
            t => err(self.at(), format!("sobra {t}")),
        }
    }

    fn expr(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.and()?;
        while self.eat_kw("or") {
            e = Expr::Binary(BinOp::Or, Box::new(e), Box::new(self.and()?));
        }
        Ok(e)
    }

    fn and(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.comparison()?;
        while self.eat_kw("and") {
            e = Expr::Binary(BinOp::And, Box::new(e), Box::new(self.comparison()?));
        }
        Ok(e)
    }

    fn comparison(&mut self) -> Result<Expr, ParseError> {
        let left = self.additive()?;
        let op = match self.peek() {
            Tok::Eq => BinOp::Eq,
            Tok::Ne => BinOp::Ne,
            Tok::Lt => BinOp::Lt,
            Tok::Le => BinOp::Le,
            Tok::Gt => BinOp::Gt,
            Tok::Ge => BinOp::Ge,
            Tok::Ident(s) if s == "in" => {
                self.pos += 1;
                let at = self.at();
                let right = self.additive()?;
                if !matches!(right, Expr::List(_) | Expr::Range(_) | Expr::Path(_)) {
                    return err(at, "después de `in` va una lista, un rango o un atributo");
                }
                return Ok(Expr::In(Box::new(left), Box::new(right)));
            }
            Tok::Ident(s) if s == "between" => {
                self.pos += 1;
                let low = self.additive()?;
                if !self.eat_kw("and") {
                    return err(self.at(), "se esperaba `and` en `between ... and ...`");
                }
                let high = self.additive()?;
                return Ok(Expr::Between(Box::new(left), Box::new(low), Box::new(high)));
            }
            _ => return Ok(left),
        };
        self.pos += 1;
        let right = self.additive()?;
        Ok(Expr::Binary(op, Box::new(left), Box::new(right)))
    }

    fn additive(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.multiplicative()?;
        loop {
            let op = match self.peek() {
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                _ => return Ok(e),
            };
            self.pos += 1;
            e = Expr::Binary(op, Box::new(e), Box::new(self.multiplicative()?));
        }
    }

    fn multiplicative(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.unary()?;
        loop {
            let op = match self.peek() {
                Tok::Star => BinOp::Mul,
                Tok::Slash => BinOp::Div,
                _ => return Ok(e),
            };
            self.pos += 1;
            e = Expr::Binary(op, Box::new(e), Box::new(self.unary()?));
        }
    }

    fn unary(&mut self) -> Result<Expr, ParseError> {
        if self.eat(&Tok::Minus) {
            return Ok(match self.unary()? {
                Expr::Number(n) => Expr::Number(-n),
                e => Expr::Neg(Box::new(e)),
            });
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, ParseError> {
        let at = self.at();
        match self.next() {
            Tok::Number(n) => Ok(Expr::Number(n)),
            Tok::Str(s) => Ok(Expr::String(s)),
            Tok::Temporal(s) => Ok(Expr::Temporal(s)),
            Tok::LParen => {
                let e = self.expr()?;
                if self.eat(&Tok::DotDot) {
                    return self.range_rest(e, false);
                }
                self.expect(&Tok::RParen)?;
                Ok(e)
            }
            Tok::LBracket => {
                if self.eat(&Tok::RBracket) {
                    return Ok(Expr::List(Vec::new()));
                }
                let first = self.expr()?;
                if self.eat(&Tok::DotDot) {
                    return self.range_rest(first, true);
                }
                let mut items = vec![first];
                while self.eat(&Tok::Comma) {
                    items.push(self.expr()?);
                }
                self.expect(&Tok::RBracket)?;
                Ok(Expr::List(items))
            }
            Tok::Ident(name) => self.ident(name, at),
            t => err(at, format!("no se esperaba {t}")),
        }
    }

    /// Resto de un rango después de `..`: el límite superior y su cierre.
    fn range_rest(&mut self, low: Expr, low_inclusive: bool) -> Result<Expr, ParseError> {
        let high = self.expr()?;
        let high_inclusive = match self.next() {
            Tok::RBracket => true,
            Tok::RParen => false,
            t => {
                return err(
                    self.at(),
                    format!("se esperaba ] o ) para cerrar el rango, hay {t}"),
                );
            }
        };
        Ok(Expr::Range(Range {
            low: Box::new(low),
            low_inclusive,
            high: Box::new(high),
            high_inclusive,
        }))
    }

    fn ident(&mut self, name: String, at: usize) -> Result<Expr, ParseError> {
        match name.as_str() {
            "true" => return Ok(Expr::Bool(true)),
            "false" => return Ok(Expr::Bool(false)),
            "null" => return Ok(Expr::Null),
            "not" => {
                self.expect(&Tok::LParen)?;
                let e = self.expr()?;
                self.expect(&Tok::RParen)?;
                return Ok(Expr::Not(Box::new(e)));
            }
            kw if KEYWORDS.contains(&kw) => return err(at, format!("no se esperaba `{kw}`")),
            _ => {}
        }
        if self.eat(&Tok::LParen) {
            let Some(&(_, min, max)) = FUNCTIONS.iter().find(|(f, _, _)| *f == name) else {
                return err(at, format!("función no permitida: {name}"));
            };
            let mut args = Vec::new();
            if !self.eat(&Tok::RParen) {
                args.push(self.expr()?);
                while self.eat(&Tok::Comma) {
                    args.push(self.expr()?);
                }
                self.expect(&Tok::RParen)?;
            }
            if args.len() < min || args.len() > max {
                return err(at, format!("{name} no admite {} argumentos", args.len()));
            }
            // Las fechas y horas con texto literal son literales.
            if matches!(name.as_str(), "date" | "time")
                && let [Expr::String(s)] = args.as_slice()
            {
                return Ok(Expr::Temporal(s.clone()));
            }
            return Ok(Expr::Call(name, args));
        }
        let mut path = vec![name];
        while self.eat(&Tok::Dot) {
            let at = self.at();
            match self.next() {
                Tok::Ident(s) if !KEYWORDS.contains(&s.as_str()) => path.push(s),
                t => {
                    return err(
                        at,
                        format!("se esperaba un atributo después de `.`, hay {t}"),
                    );
                }
            }
        }
        Ok(Expr::Path(path))
    }

    /// Un test de una celda.
    fn test(&mut self) -> Result<Test, ParseError> {
        let op = match self.peek() {
            Tok::Eq => Some(CmpOp::Eq),
            Tok::Ne => Some(CmpOp::Ne),
            Tok::Lt => Some(CmpOp::Lt),
            Tok::Le => Some(CmpOp::Le),
            Tok::Gt => Some(CmpOp::Gt),
            Tok::Ge => Some(CmpOp::Ge),
            _ => None,
        };
        if let Some(op) = op {
            self.pos += 1;
            return Ok(Test::Cmp(op, self.additive()?));
        }
        Ok(match self.additive()? {
            Expr::Range(r) => Test::Range(r),
            e => Test::Eq(e),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(s: &str) -> Expr {
        Expr::Path(s.split('.').map(str::to_owned).collect())
    }

    #[test]
    fn parses_comparison_with_paths() {
        let e = parse_expr("order.total < settings.min_order_amount").unwrap();
        assert_eq!(
            e,
            Expr::Binary(
                BinOp::Lt,
                Box::new(path("order.total")),
                Box::new(path("settings.min_order_amount"))
            )
        );
        let paths: Vec<String> = e.paths().iter().map(|p| p.join(".")).collect();
        assert_eq!(paths, ["order.total", "settings.min_order_amount"]);
    }

    #[test]
    fn precedence_and_or_arithmetic() {
        let e = parse_expr("a.x + 2 * 3 > 10 and b.y or not(c.z)").unwrap();
        let Expr::Binary(BinOp::Or, left, right) = e else {
            panic!("or arriba")
        };
        assert!(matches!(*left, Expr::Binary(BinOp::And, _, _)));
        assert!(matches!(*right, Expr::Not(_)));
    }

    #[test]
    fn in_list_range_and_between() {
        assert!(matches!(
            parse_expr(r#"customer.tier in ["gold", "vip"]"#).unwrap(),
            Expr::In(_, r) if matches!(*r, Expr::List(ref l) if l.len() == 2)
        ));
        assert!(matches!(
            parse_expr("order.items in [1..10)").unwrap(),
            Expr::In(_, r) if matches!(*r, Expr::Range(Range { low_inclusive: true, high_inclusive: false, .. }))
        ));
        assert!(matches!(
            parse_expr("order.total between 10 and 20.5").unwrap(),
            Expr::Between(..)
        ));
    }

    #[test]
    fn temporal_literals_and_functions() {
        assert_eq!(
            parse_expr(r#"date("2024-01-31")"#).unwrap(),
            Expr::Temporal("2024-01-31".into())
        );
        assert_eq!(
            parse_expr(r#"@"2024-01-31""#).unwrap(),
            Expr::Temporal("2024-01-31".into())
        );
        assert!(parse_expr("count(order.lines) >= 1").is_ok());
        assert!(parse_expr("today() > order.created_on").is_ok());
    }

    #[test]
    fn rejects_code() {
        for src in [
            "order.total.toFixed(2) > 1",
            "eval(order)",
            "order.total == 3",
            "order.total < 3; drop()",
            "x => x",
            "order.status && true",
            "{ a: 1 }",
            "",
            "order.",
            "now(1)",
        ] {
            assert!(parse_expr(src).is_err(), "debería fallar: {src}");
        }
    }

    #[test]
    fn unary_tests() {
        assert_eq!(parse_unary_tests("-").unwrap(), UnaryTests::Any);
        assert_eq!(
            parse_unary_tests("< 100").unwrap(),
            UnaryTests::Tests {
                negated: false,
                tests: vec![Test::Cmp(CmpOp::Lt, Expr::Number(100.0))]
            }
        );
        let UnaryTests::Tests { negated, tests } =
            parse_unary_tests(r#"not("gold", "vip")"#).unwrap()
        else {
            panic!()
        };
        assert!(negated);
        assert_eq!(tests.len(), 2);
        assert!(matches!(
            parse_unary_tests("[1..10]").unwrap(),
            UnaryTests::Tests { tests, .. } if matches!(tests[0], Test::Range(_))
        ));
        assert!(parse_unary_tests("-5").is_ok());
        assert!(parse_unary_tests("< 1 >").is_err());
    }
}
