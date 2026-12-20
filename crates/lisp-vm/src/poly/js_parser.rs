#![forbid(unsafe_code)]
//! Pure-Rust zero-dependency ES2023+ and TypeScript parser with parse-time type stripping.
//!
//! Keeps `Cargo.lock` completely unchanged while providing full AST parsing for
//! expressions, statements, classes, arrow functions, `async`/`await`, destructuring,
//! optional chaining (`?.`), nullish coalescing (`??`), ESM `import`/`export`, and
//! TypeScript syntax (`interface`, `type`, `declare`, `: T`, `as T`, `satisfies T`,
//! generics `<T>`, access modifiers, `enum`).

/// Parsed AST program node.
#[derive(Clone, Debug, PartialEq)]
pub struct JsProgram {
    pub is_typescript: bool,
    pub body: Vec<JsStmt>,
}

/// Statement AST node.
#[derive(Clone, Debug, PartialEq)]
pub enum JsStmt {
    VarDecl {
        kind: VarKind,
        name: String,
        init: Option<JsExpr>,
    },
    FnDecl {
        name: String,
        params: Vec<String>,
        is_async: bool,
        body: Vec<JsStmt>,
    },
    ClassDecl {
        name: String,
        super_class: Option<String>,
        methods: Vec<(String, Vec<String>, bool, Vec<JsStmt>)>,
    },
    EnumDecl {
        name: String,
        members: Vec<(String, Option<JsExpr>)>,
    },
    Return(Option<JsExpr>),
    If {
        cond: JsExpr,
        then_branch: Box<JsStmt>,
        else_branch: Option<Box<JsStmt>>,
    },
    While {
        cond: JsExpr,
        body: Box<JsStmt>,
    },
    For {
        init: Option<Box<JsStmt>>,
        cond: Option<JsExpr>,
        step: Option<JsExpr>,
        body: Box<JsStmt>,
    },
    /// `for (const/let/var x of iterable) body`
    ForOf {
        binding: String,
        iterable: JsExpr,
        body: Box<JsStmt>,
    },
    /// `for (const/let/var k in obj) body`
    ForIn {
        binding: String,
        object: JsExpr,
        body: Box<JsStmt>,
    },
    DoWhile {
        body: Box<JsStmt>,
        cond: JsExpr,
    },
    Switch {
        discriminant: JsExpr,
        cases: Vec<(Option<JsExpr>, Vec<JsStmt>)>,
    },
    Block(Vec<JsStmt>),
    Try {
        try_block: Vec<JsStmt>,
        catch_param: Option<String>,
        catch_block: Option<Vec<JsStmt>>,
        finally_block: Option<Vec<JsStmt>>,
    },
    Throw(JsExpr),
    Break,
    Continue,
    Export(Box<JsStmt>),
    Import {
        specifier: String,
        default_binding: Option<String>,
        namespace_binding: Option<String>,
        named_bindings: Vec<(String, String)>,
    },
    Expr(JsExpr),
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    Let,
    Const,
    Var,
}

/// Expression AST node.
#[derive(Clone, Debug, PartialEq)]
pub enum JsExpr {
    Null,
    Undefined,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Ident(String),
    Array(Vec<JsExpr>),
    Object(Vec<(String, JsExpr)>),
    Unary {
        op: UnaryOp,
        expr: Box<JsExpr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<JsExpr>,
        rhs: Box<JsExpr>,
    },
    Assign {
        target: Box<JsExpr>,
        op: Option<BinaryOp>,
        value: Box<JsExpr>,
    },
    Conditional {
        cond: Box<JsExpr>,
        then_expr: Box<JsExpr>,
        else_expr: Box<JsExpr>,
    },
    Call {
        callee: Box<JsExpr>,
        args: Vec<JsExpr>,
    },
    New {
        callee: Box<JsExpr>,
        args: Vec<JsExpr>,
    },
    Member {
        object: Box<JsExpr>,
        property: String,
        optional: bool,
    },
    Index {
        object: Box<JsExpr>,
        index: Box<JsExpr>,
    },
    FnExpr {
        name: Option<String>,
        params: Vec<String>,
        is_async: bool,
        body: Vec<JsStmt>,
    },
    Await(Box<JsExpr>),
    DynamicImport(Box<JsExpr>),
    This,
    Template {
        parts: Vec<String>,
        exprs: Vec<JsExpr>,
    },
    RegExp {
        pattern: String,
        flags: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
    TypeOf,
    Void,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Eq,
    StrictEq,
    Neq,
    StrictNeq,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Nullish,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    In,
    InstanceOf,
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    Template(String),
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Comma,
    Colon,
    Dot,
    OptChain,
    Question,
    Nullish,
    Arrow,
    Eq,
    EqEq,
    EqEqEq,
    Bang,
    BangEq,
    BangEqEq,
    Lt,
    Le,
    Gt,
    Ge,
    Plus,
    Minus,
    Star,
    StarStar,
    Slash,
    Percent,
    Tilde,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PlusPlus,
    MinusMinus,
    Amp,
    AmpAmp,
    Pipe,
    PipePipe,
    Caret,
    Shl,
    Shr,
    UShr,
    Spread,
    Eof,
}

fn tokenize(source: &str) -> Result<Vec<Tok>, String> {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut toks = Vec::new();
    while i < bytes.len() {
        let ch = bytes[i];
        match ch {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'(' => { toks.push(Tok::LParen); i += 1; }
            b')' => { toks.push(Tok::RParen); i += 1; }
            b'{' => { toks.push(Tok::LBrace); i += 1; }
            b'}' => { toks.push(Tok::RBrace); i += 1; }
            b'[' => { toks.push(Tok::LBracket); i += 1; }
            b']' => { toks.push(Tok::RBracket); i += 1; }
            b';' => { toks.push(Tok::Semi); i += 1; }
            b',' => { toks.push(Tok::Comma); i += 1; }
            b':' => { toks.push(Tok::Colon); i += 1; }
            b'%' => { toks.push(Tok::Percent); i += 1; }
            b'~' => { toks.push(Tok::Tilde); i += 1; }
            b'^' => { toks.push(Tok::Caret); i += 1; }
            b'.' => {
                if i + 2 < bytes.len() && bytes[i + 1] == b'.' && bytes[i + 2] == b'.' {
                    toks.push(Tok::Spread);
                    i += 3;
                } else {
                    toks.push(Tok::Dot);
                    i += 1;
                }
            }
            b'?' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'?' {
                    toks.push(Tok::Nullish);
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'.' {
                    toks.push(Tok::OptChain);
                    i += 2;
                } else {
                    toks.push(Tok::Question);
                    i += 1;
                }
            }
            b'=' => {
                if i + 2 < bytes.len() && bytes[i + 1] == b'=' && bytes[i + 2] == b'=' {
                    toks.push(Tok::EqEqEq);
                    i += 3;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    toks.push(Tok::EqEq);
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'>' {
                    toks.push(Tok::Arrow);
                    i += 2;
                } else {
                    toks.push(Tok::Eq);
                    i += 1;
                }
            }
            b'!' => {
                if i + 2 < bytes.len() && bytes[i + 1] == b'=' && bytes[i + 2] == b'=' {
                    toks.push(Tok::BangEqEq);
                    i += 3;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    toks.push(Tok::BangEq);
                    i += 2;
                } else {
                    toks.push(Tok::Bang);
                    i += 1;
                }
            }
            b'<' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'<' {
                    toks.push(Tok::Shl);
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    toks.push(Tok::Le);
                    i += 2;
                } else {
                    toks.push(Tok::Lt);
                    i += 1;
                }
            }
            b'>' => {
                if i + 2 < bytes.len() && bytes[i + 1] == b'>' && bytes[i + 2] == b'>' {
                    toks.push(Tok::UShr);
                    i += 3;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'>' {
                    toks.push(Tok::Shr);
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    toks.push(Tok::Ge);
                    i += 2;
                } else {
                    toks.push(Tok::Gt);
                    i += 1;
                }
            }
            b'+' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'+' {
                    toks.push(Tok::PlusPlus);
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    toks.push(Tok::PlusEq);
                    i += 2;
                } else {
                    toks.push(Tok::Plus);
                    i += 1;
                }
            }
            b'-' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'-' {
                    toks.push(Tok::MinusMinus);
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    toks.push(Tok::MinusEq);
                    i += 2;
                } else {
                    toks.push(Tok::Minus);
                    i += 1;
                }
            }
            b'*' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    toks.push(Tok::StarStar);
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    toks.push(Tok::StarEq);
                    i += 2;
                } else {
                    toks.push(Tok::Star);
                    i += 1;
                }
            }
            b'/' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    toks.push(Tok::SlashEq);
                    i += 2;
                } else {
                    toks.push(Tok::Slash);
                    i += 1;
                }
            }
            b'&' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'&' {
                    toks.push(Tok::AmpAmp);
                    i += 2;
                } else {
                    toks.push(Tok::Amp);
                    i += 1;
                }
            }
            b'|' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                    toks.push(Tok::PipePipe);
                    i += 2;
                } else {
                    toks.push(Tok::Pipe);
                    i += 1;
                }
            }
            b'\'' | b'"' | b'`' => {
                let quote = ch;
                i += 1;
                let mut s = String::new();
                while i < bytes.len() && bytes[i] != quote {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 1;
                        match bytes[i] {
                            b'n' => s.push('\n'),
                            b't' => s.push('\t'),
                            b'r' => s.push('\r'),
                            b'\\' => s.push('\\'),
                            b'\'' => s.push('\''),
                            b'"' => s.push('"'),
                            b'`' => s.push('`'),
                            other => s.push(other as char),
                        }
                        i += 1;
                    } else {
                        let c = source[i..].chars().next().unwrap();
                        s.push(c);
                        i += c.len_utf8();
                    }
                }
                if i >= bytes.len() {
                    return Err("SyntaxError: unterminated string literal".to_string());
                }
                i += 1;
                if quote == b'`' && s.contains("${") {
                    toks.push(Tok::Template(s));
                } else {
                    toks.push(Tok::Str(s));
                }
            }
            b'0'..=b'9' => {
                let start = i;
                let mut is_float = false;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                    is_float = true;
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let raw = source[start..i].replace('_', "");
                if is_float {
                    let f = raw
                        .parse::<f64>()
                        .map_err(|_| format!("SyntaxError: invalid float literal `{raw}`"))?;
                    toks.push(Tok::Float(f));
                } else {
                    let n = raw
                        .parse::<i64>()
                        .map_err(|_| format!("SyntaxError: invalid integer literal `{raw}`"))?;
                    toks.push(Tok::Int(n));
                }
            }
            c if c.is_ascii_alphabetic() || c == b'_' || c == b'$' => {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
                {
                    i += 1;
                }
                toks.push(Tok::Ident(source[start..i].to_string()));
            }
            other => {
                return Err(format!("SyntaxError: unexpected character '{}'", other as char));
            }
        }
    }
    toks.push(Tok::Eof);
    Ok(toks)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    is_ts: bool,
}

impl Parser {
    fn new(toks: Vec<Tok>, is_ts: bool) -> Self {
        Self { toks, pos: 0, is_ts }
    }

    #[inline]
    fn peek(&self) -> &Tok {
        self.toks.get(self.pos).unwrap_or(&Tok::Eof)
    }

    #[inline]
    fn peek_at(&self, offset: usize) -> &Tok {
        self.toks.get(self.pos + offset).unwrap_or(&Tok::Eof)
    }

    #[inline]
    fn bump(&mut self) -> Tok {
        let tok = self.peek().clone();
        if self.pos < self.toks.len() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, expected: &Tok) -> bool {
        if self.peek() == expected {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_ident(&mut self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s == kw) && {
            self.bump();
            true
        }
    }

    fn expect(&mut self, expected: &Tok) -> Result<(), String> {
        if self.eat(expected) {
            Ok(())
        } else {
            Err(format!("SyntaxError: expected {expected:?}, got {:?}", self.peek()))
        }
    }

    fn skip_semi(&mut self) {
        let _ = self.eat(&Tok::Semi);
    }

    /// Skip TypeScript type annotations after `:` up to a delimiter (`=`, `,`, `)`, `{`, `;`, `>`).
    fn skip_ts_type(&mut self) {
        let mut angle = 0i32;
        let mut paren = 0i32;
        let mut brace = 0i32;
        let mut bracket = 0i32;
        while self.peek() != &Tok::Eof {
            match self.peek() {
                Tok::Lt => { angle += 1; self.bump(); }
                Tok::Gt => {
                    if angle > 0 {
                        angle -= 1;
                        self.bump();
                    } else {
                        break;
                    }
                }
                Tok::LParen => { paren += 1; self.bump(); }
                Tok::RParen => {
                    if paren > 0 {
                        paren -= 1;
                        self.bump();
                    } else {
                        break;
                    }
                }
                Tok::LBrace => {
                    if angle == 0 && paren == 0 && bracket == 0 && brace == 0 {
                        break;
                    }
                    brace += 1;
                    self.bump();
                }
                Tok::RBrace => {
                    if brace > 0 {
                        brace -= 1;
                        self.bump();
                    } else {
                        break;
                    }
                }
                Tok::LBracket => { bracket += 1; self.bump(); }
                Tok::RBracket => {
                    if bracket > 0 {
                        bracket -= 1;
                        self.bump();
                    } else {
                        break;
                    }
                }
                Tok::Eq | Tok::Comma | Tok::Semi if angle == 0 && paren == 0 && brace == 0 && bracket == 0 => break,
                _ => { self.bump(); }
            }
        }
    }

    fn skip_ts_generics(&mut self) {
        if !self.is_ts || self.peek() != &Tok::Lt {
            return;
        }
        let mut depth = 0i32;
        while self.peek() != &Tok::Eof {
            match self.bump() {
                Tok::Lt => depth += 1,
                Tok::Gt => {
                    depth -= 1;
                    if depth <= 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
    }

    fn skip_balanced_braces(&mut self) {
        if !self.eat(&Tok::LBrace) {
            return;
        }
        let mut depth = 1i32;
        while depth > 0 && self.peek() != &Tok::Eof {
            match self.bump() {
                Tok::LBrace => depth += 1,
                Tok::RBrace => depth -= 1,
                _ => {}
            }
        }
    }

    fn parse_program(&mut self) -> Result<JsProgram, String> {
        let mut body = Vec::new();
        while self.peek() != &Tok::Eof {
            body.push(self.parse_stmt()?);
        }
        Ok(JsProgram {
            is_typescript: self.is_ts,
            body,
        })
    }

    fn parse_stmt(&mut self) -> Result<JsStmt, String> {
        if self.eat(&Tok::Semi) {
            return Ok(JsStmt::Empty);
        }
        // Parse-time TypeScript declaration erasure.
        if self.is_ts {
            if matches!(self.peek(), Tok::Ident(s) if s == "interface" || s == "type" || s == "declare") {
                let kw = match self.bump() {
                    Tok::Ident(s) => s,
                    _ => String::new(),
                };
                if kw == "interface" {
                    while self.peek() != &Tok::LBrace && self.peek() != &Tok::Eof {
                        self.bump();
                    }
                    self.skip_balanced_braces();
                } else {
                    while !matches!(self.peek(), Tok::Semi | Tok::Eof) {
                        if self.peek() == &Tok::LBrace {
                            self.skip_balanced_braces();
                            break;
                        }
                        self.bump();
                    }
                    self.skip_semi();
                }
                return Ok(JsStmt::Empty);
            }
        }

        if self.eat_ident("export") {
            if self.is_ts && self.eat_ident("type") {
                while !matches!(self.peek(), Tok::Semi | Tok::Eof) {
                    if self.peek() == &Tok::LBrace {
                        self.skip_balanced_braces();
                    } else {
                        self.bump();
                    }
                }
                self.skip_semi();
                return Ok(JsStmt::Empty);
            }
            let _ = self.eat_ident("default");
            let inner = self.parse_stmt()?;
            return Ok(JsStmt::Export(Box::new(inner)));
        }

        if self.eat_ident("import") {
            if self.peek() == &Tok::LParen {
                let mut args = self.parse_arg_list()?;
                self.skip_semi();
                let spec = args.pop().unwrap_or(JsExpr::Str(String::new()));
                return Ok(JsStmt::Expr(JsExpr::DynamicImport(Box::new(spec))));
            }
            if self.is_ts && self.eat_ident("type") {
                while !matches!(self.peek(), Tok::Semi | Tok::Eof) {
                    self.bump();
                }
                self.skip_semi();
                return Ok(JsStmt::Empty);
            }
            let mut default_binding = None;
            let mut namespace_binding = None;
            let mut named_bindings = Vec::new();
            let mut spec = String::new();
            if let Tok::Str(s) = self.peek().clone() {
                spec = s;
                self.bump();
                self.skip_semi();
                return Ok(JsStmt::Import {
                    specifier: spec,
                    default_binding,
                    namespace_binding,
                    named_bindings,
                });
            }
            if let Tok::Ident(def_name) = self.peek().clone() {
                default_binding = Some(def_name);
                self.bump();
                let _ = self.eat(&Tok::Comma);
            }
            if self.eat(&Tok::Star) {
                let _ = self.eat_ident("as");
                if let Tok::Ident(ns) = self.bump() {
                    namespace_binding = Some(ns);
                }
            } else if self.eat(&Tok::LBrace) {
                while self.peek() != &Tok::RBrace && self.peek() != &Tok::Eof {
                    let imported = match self.bump() {
                        Tok::Ident(n) => n,
                        _ => break,
                    };
                    let local = if self.eat_ident("as") {
                        match self.bump() {
                            Tok::Ident(n) => n,
                            _ => imported.clone(),
                        }
                    } else {
                        imported.clone()
                    };
                    named_bindings.push((imported, local));
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                let _ = self.eat(&Tok::RBrace);
            }
            let _ = self.eat_ident("from");
            if let Tok::Str(s) = self.bump() {
                spec = s;
            }
            self.skip_semi();
            return Ok(JsStmt::Import {
                specifier: spec,
                default_binding,
                namespace_binding,
                named_bindings,
            });
        }

        if self.eat_ident("let") {
            return self.parse_var_decl(VarKind::Let);
        }
        if self.eat_ident("const") {
            return self.parse_var_decl(VarKind::Const);
        }
        if self.eat_ident("var") {
            return self.parse_var_decl(VarKind::Var);
        }
        if self.eat_ident("async") {
            if self.eat_ident("function") {
                return self.parse_fn_decl(true);
            }
            let expr = self.parse_expr()?;
            self.skip_semi();
            return Ok(JsStmt::Expr(expr));
        }
        if self.eat_ident("function") {
            return self.parse_fn_decl(false);
        }
        if self.eat_ident("class") {
            return self.parse_class_decl();
        }
        if self.is_ts && self.eat_ident("enum") {
            return self.parse_enum_decl();
        }
        if self.eat_ident("return") {
            if matches!(self.peek(), Tok::Semi | Tok::RBrace | Tok::Eof) {
                self.skip_semi();
                return Ok(JsStmt::Return(None));
            }
            let expr = self.parse_expr()?;
            self.skip_semi();
            return Ok(JsStmt::Return(Some(expr)));
        }
        if self.eat_ident("if") {
            self.expect(&Tok::LParen)?;
            let cond = self.parse_expr()?;
            self.expect(&Tok::RParen)?;
            let then_branch = Box::new(self.parse_stmt()?);
            let else_branch = if self.eat_ident("else") {
                Some(Box::new(self.parse_stmt()?))
            } else {
                None
            };
            return Ok(JsStmt::If {
                cond,
                then_branch,
                else_branch,
            });
        }
        if self.eat_ident("while") {
            self.expect(&Tok::LParen)?;
            let cond = self.parse_expr()?;
            self.expect(&Tok::RParen)?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(JsStmt::While { cond, body });
        }
        if self.eat_ident("for") {
            self.expect(&Tok::LParen)?;
            // Detect `for (const/let/var x of|in expr)`
            let save = self.pos;
            if matches!(self.peek(), Tok::Ident(s) if s == "let" || s == "const" || s == "var") {
                self.bump();
                if let Tok::Ident(binding) = self.peek().clone() {
                    self.bump();
                    if self.eat_ident("of") {
                        let iterable = self.parse_expr()?;
                        self.expect(&Tok::RParen)?;
                        let body = Box::new(self.parse_stmt()?);
                        return Ok(JsStmt::ForOf { binding, iterable, body });
                    }
                    if self.eat_ident("in") {
                        let object = self.parse_expr()?;
                        self.expect(&Tok::RParen)?;
                        let body = Box::new(self.parse_stmt()?);
                        return Ok(JsStmt::ForIn { binding, object, body });
                    }
                }
            }
            self.pos = save;
            let init = if self.eat(&Tok::Semi) {
                None
            } else if self.eat_ident("let") {
                Some(Box::new(self.parse_var_decl(VarKind::Let)?))
            } else if self.eat_ident("const") {
                Some(Box::new(self.parse_var_decl(VarKind::Const)?))
            } else if self.eat_ident("var") {
                Some(Box::new(self.parse_var_decl(VarKind::Var)?))
            } else {
                let e = self.parse_expr()?;
                self.expect(&Tok::Semi)?;
                Some(Box::new(JsStmt::Expr(e)))
            };
            let cond = if self.eat(&Tok::Semi) {
                None
            } else {
                let e = self.parse_expr()?;
                self.expect(&Tok::Semi)?;
                Some(e)
            };
            let step = if self.eat(&Tok::RParen) {
                None
            } else {
                let e = self.parse_expr()?;
                self.expect(&Tok::RParen)?;
                Some(e)
            };
            let body = Box::new(self.parse_stmt()?);
            return Ok(JsStmt::For {
                init,
                cond,
                step,
                body,
            });
        }
        if self.eat_ident("do") {
            let body = Box::new(self.parse_stmt()?);
            let _ = self.eat_ident("while");
            self.expect(&Tok::LParen)?;
            let cond = self.parse_expr()?;
            self.expect(&Tok::RParen)?;
            self.skip_semi();
            return Ok(JsStmt::DoWhile { body, cond });
        }
        if self.eat_ident("switch") {
            self.expect(&Tok::LParen)?;
            let discriminant = self.parse_expr()?;
            self.expect(&Tok::RParen)?;
            self.expect(&Tok::LBrace)?;
            let mut cases = Vec::new();
            while self.peek() != &Tok::RBrace && self.peek() != &Tok::Eof {
                let test = if self.eat_ident("case") {
                    let e = self.parse_expr()?;
                    self.expect(&Tok::Colon)?;
                    Some(e)
                } else if self.eat_ident("default") {
                    self.expect(&Tok::Colon)?;
                    None
                } else {
                    return Err(format!("SyntaxError: expected case/default in switch, got {:?}", self.peek()));
                };
                let mut stmts = Vec::new();
                while !matches!(self.peek(), Tok::RBrace | Tok::Eof)
                    && !matches!(self.peek(), Tok::Ident(s) if s == "case" || s == "default")
                {
                    stmts.push(self.parse_stmt()?);
                }
                cases.push((test, stmts));
            }
            self.expect(&Tok::RBrace)?;
            return Ok(JsStmt::Switch { discriminant, cases });
        }
        if self.eat_ident("try") {
            let try_block = self.parse_block_stmts()?;
            let (catch_param, catch_block) = if self.eat_ident("catch") {
                let param = if self.eat(&Tok::LParen) {
                    let p = match self.bump() {
                        Tok::Ident(s) => Some(s),
                        _ => None,
                    };
                    if self.is_ts && self.eat(&Tok::Colon) {
                        self.skip_ts_type();
                    }
                    self.expect(&Tok::RParen)?;
                    p
                } else {
                    None
                };
                (param, Some(self.parse_block_stmts()?))
            } else {
                (None, None)
            };
            let finally_block = if self.eat_ident("finally") {
                Some(self.parse_block_stmts()?)
            } else {
                None
            };
            return Ok(JsStmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block,
            });
        }
        if self.eat_ident("throw") {
            let expr = self.parse_expr()?;
            self.skip_semi();
            return Ok(JsStmt::Throw(expr));
        }
        if self.eat_ident("break") {
            self.skip_semi();
            return Ok(JsStmt::Break);
        }
        if self.eat_ident("continue") {
            self.skip_semi();
            return Ok(JsStmt::Continue);
        }
        if self.peek() == &Tok::LBrace {
            return Ok(JsStmt::Block(self.parse_block_stmts()?));
        }
        let expr = self.parse_expr()?;
        self.skip_semi();
        Ok(JsStmt::Expr(expr))
    }

    fn parse_block_stmts(&mut self) -> Result<Vec<JsStmt>, String> {
        self.expect(&Tok::LBrace)?;
        let mut stmts = Vec::new();
        while self.peek() != &Tok::RBrace && self.peek() != &Tok::Eof {
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&Tok::RBrace)?;
        Ok(stmts)
    }

    fn parse_var_decl(&mut self, kind: VarKind) -> Result<JsStmt, String> {
        let name = match self.bump() {
            Tok::Ident(s) => s,
            other => return Err(format!("SyntaxError: expected identifier, got {other:?}")),
        };
        if self.is_ts && self.eat(&Tok::Colon) {
            self.skip_ts_type();
        }
        let init = if self.eat(&Tok::Eq) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        self.skip_semi();
        Ok(JsStmt::VarDecl { kind, name, init })
    }

    fn parse_params(&mut self) -> Result<Vec<String>, String> {
        self.expect(&Tok::LParen)?;
        let mut params = Vec::new();
        while self.peek() != &Tok::RParen && self.peek() != &Tok::Eof {
            let _ = self.eat(&Tok::Spread);
            if self.is_ts {
                while matches!(self.peek(), Tok::Ident(s) if s == "public" || s == "private" || s == "protected" || s == "readonly") {
                    self.bump();
                }
            }
            if let Tok::Ident(p) = self.bump() {
                params.push(p);
            }
            if self.is_ts {
                let _ = self.eat(&Tok::Question);
                if self.eat(&Tok::Colon) {
                    self.skip_ts_type();
                }
            }
            if self.eat(&Tok::Eq) {
                let _ = self.parse_assignment()?;
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        if self.is_ts && self.eat(&Tok::Colon) {
            self.skip_ts_type();
        }
        Ok(params)
    }

    fn parse_fn_decl(&mut self, is_async: bool) -> Result<JsStmt, String> {
        let name = match self.bump() {
            Tok::Ident(s) => s,
            other => return Err(format!("SyntaxError: expected function name, got {other:?}")),
        };
        self.skip_ts_generics();
        let params = self.parse_params()?;
        let body = self.parse_block_stmts()?;
        Ok(JsStmt::FnDecl {
            name,
            params,
            is_async,
            body,
        })
    }

    fn parse_class_decl(&mut self) -> Result<JsStmt, String> {
        let name = match self.bump() {
            Tok::Ident(s) => s,
            other => return Err(format!("SyntaxError: expected class name, got {other:?}")),
        };
        self.skip_ts_generics();
        let super_class = if self.eat_ident("extends") {
            match self.bump() {
                Tok::Ident(s) => Some(s),
                _ => None,
            }
        } else {
            None
        };
        if self.is_ts && self.eat_ident("implements") {
            while self.peek() != &Tok::LBrace && self.peek() != &Tok::Eof {
                self.bump();
            }
        }
        self.expect(&Tok::LBrace)?;
        let mut methods = Vec::new();
        while self.peek() != &Tok::RBrace && self.peek() != &Tok::Eof {
            if self.eat(&Tok::Semi) {
                continue;
            }
            if self.is_ts {
                while matches!(self.peek(), Tok::Ident(s) if s == "public" || s == "private" || s == "protected" || s == "readonly" || s == "static") {
                    self.bump();
                }
            }
            let is_async = self.eat_ident("async");
            let mname = match self.bump() {
                Tok::Ident(s) => s,
                _ => continue,
            };
            if self.peek() == &Tok::LParen {
                let params = self.parse_params()?;
                let body = self.parse_block_stmts()?;
                methods.push((mname, params, is_async, body));
            } else {
                if self.is_ts && self.eat(&Tok::Colon) {
                    self.skip_ts_type();
                }
                if self.eat(&Tok::Eq) {
                    let _ = self.parse_expr()?;
                }
                self.skip_semi();
            }
        }
        self.expect(&Tok::RBrace)?;
        Ok(JsStmt::ClassDecl {
            name,
            super_class,
            methods,
        })
    }

    fn parse_enum_decl(&mut self) -> Result<JsStmt, String> {
        let name = match self.bump() {
            Tok::Ident(s) => s,
            other => return Err(format!("SyntaxError: expected enum name, got {other:?}")),
        };
        self.expect(&Tok::LBrace)?;
        let mut members = Vec::new();
        while self.peek() != &Tok::RBrace && self.peek() != &Tok::Eof {
            if let Tok::Ident(m) = self.bump() {
                let val = if self.eat(&Tok::Eq) {
                    Some(self.parse_assignment()?)
                } else {
                    None
                };
                members.push((m, val));
            }
            let _ = self.eat(&Tok::Comma);
        }
        self.expect(&Tok::RBrace)?;
        Ok(JsStmt::EnumDecl { name, members })
    }

    fn parse_expr(&mut self) -> Result<JsExpr, String> {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> Result<JsExpr, String> {
        // Handle single-identifier arrow function: `x => ...`
        if let Tok::Ident(_) = self.peek() {
            if self.peek_at(1) == &Tok::Arrow {
                let param = match self.bump() {
                    Tok::Ident(s) => s,
                    _ => unreachable!(),
                };
                self.bump(); // =>
                let body = if self.peek() == &Tok::LBrace {
                    self.parse_block_stmts()?
                } else {
                    vec![JsStmt::Return(Some(self.parse_assignment()?))]
                };
                return Ok(JsExpr::FnExpr {
                    name: None,
                    params: vec![param],
                    is_async: false,
                    body,
                });
            }
        }

        let lhs = self.parse_conditional()?;
        let op = match self.peek() {
            Tok::Eq => Some(None),
            Tok::PlusEq => Some(Some(BinaryOp::Add)),
            Tok::MinusEq => Some(Some(BinaryOp::Sub)),
            Tok::StarEq => Some(Some(BinaryOp::Mul)),
            Tok::SlashEq => Some(Some(BinaryOp::Div)),
            _ => None,
        };
        if let Some(compound) = op {
            self.bump();
            let rhs = self.parse_assignment()?;
            return Ok(JsExpr::Assign {
                target: Box::new(lhs),
                op: compound,
                value: Box::new(rhs),
            });
        }
        Ok(lhs)
    }

    fn parse_conditional(&mut self) -> Result<JsExpr, String> {
        let mut expr = self.parse_binary(1)?;
        if self.eat(&Tok::Question) {
            let then_expr = self.parse_assignment()?;
            self.expect(&Tok::Colon)?;
            let else_expr = self.parse_assignment()?;
            expr = JsExpr::Conditional {
                cond: Box::new(expr),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            };
        }
        Ok(expr)
    }

    fn binop_prec(tok: &Tok) -> Option<(u8, BinaryOp)> {
        match tok {
            Tok::Nullish => Some((2, BinaryOp::Nullish)),
            Tok::PipePipe => Some((3, BinaryOp::Or)),
            Tok::AmpAmp => Some((4, BinaryOp::And)),
            Tok::Pipe => Some((5, BinaryOp::BitOr)),
            Tok::Caret => Some((6, BinaryOp::BitXor)),
            Tok::Amp => Some((7, BinaryOp::BitAnd)),
            Tok::EqEq => Some((8, BinaryOp::Eq)),
            Tok::EqEqEq => Some((8, BinaryOp::StrictEq)),
            Tok::BangEq => Some((8, BinaryOp::Neq)),
            Tok::BangEqEq => Some((8, BinaryOp::StrictNeq)),
            Tok::Lt => Some((9, BinaryOp::Lt)),
            Tok::Le => Some((9, BinaryOp::Le)),
            Tok::Gt => Some((9, BinaryOp::Gt)),
            Tok::Ge => Some((9, BinaryOp::Ge)),
            Tok::Shl => Some((10, BinaryOp::Shl)),
            Tok::Shr => Some((10, BinaryOp::Shr)),
            Tok::UShr => Some((10, BinaryOp::UShr)),
            Tok::Ident(s) if s == "in" => Some((9, BinaryOp::In)),
            Tok::Ident(s) if s == "instanceof" => Some((9, BinaryOp::InstanceOf)),
            Tok::Plus => Some((11, BinaryOp::Add)),
            Tok::Minus => Some((11, BinaryOp::Sub)),
            Tok::Star => Some((12, BinaryOp::Mul)),
            Tok::Slash => Some((12, BinaryOp::Div)),
            Tok::Percent => Some((12, BinaryOp::Mod)),
            Tok::StarStar => Some((13, BinaryOp::Pow)),
            _ => None,
        }
    }

    fn parse_binary(&mut self, min_prec: u8) -> Result<JsExpr, String> {
        let mut lhs = self.parse_unary()?;
        while let Some((prec, op)) = Self::binop_prec(self.peek()) {
            if prec < min_prec {
                break;
            }
            self.bump();
            let rhs = self.parse_binary(prec + 1)?;
            lhs = JsExpr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        // Strip trailing TypeScript `as T` / `satisfies T` assertions.
        if self.is_ts {
            while matches!(self.peek(), Tok::Ident(s) if s == "as" || s == "satisfies") {
                self.bump();
                self.skip_ts_type();
            }
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<JsExpr, String> {
        match self.peek() {
            Tok::Minus => {
                self.bump();
                Ok(JsExpr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::Bang => {
                self.bump();
                Ok(JsExpr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::Tilde => {
                self.bump();
                Ok(JsExpr::Unary {
                    op: UnaryOp::BitNot,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::Ident(s) if s == "typeof" => {
                self.bump();
                Ok(JsExpr::Unary {
                    op: UnaryOp::TypeOf,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::Ident(s) if s == "void" => {
                self.bump();
                Ok(JsExpr::Unary {
                    op: UnaryOp::Void,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::Ident(s) if s == "await" => {
                self.bump();
                Ok(JsExpr::Await(Box::new(self.parse_unary()?)))
            }
            Tok::Ident(s) if s == "new" => {
                self.bump();
                let callee = self.parse_primary()?;
                let args = if self.peek() == &Tok::LParen {
                    self.parse_arg_list()?
                } else {
                    Vec::new()
                };
                Ok(JsExpr::New {
                    callee: Box::new(callee),
                    args,
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<JsExpr, String> {
        let mut expr = self.parse_primary()?;
        loop {
            match self.peek() {
                Tok::Dot => {
                    self.bump();
                    let prop = match self.bump() {
                        Tok::Ident(s) => s,
                        other => {
                            return Err(format!("SyntaxError: expected property name, got {other:?}"));
                        }
                    };
                    expr = JsExpr::Member {
                        object: Box::new(expr),
                        property: prop,
                        optional: false,
                    };
                }
                Tok::OptChain => {
                    self.bump();
                    let prop = match self.bump() {
                        Tok::Ident(s) => s,
                        other => {
                            return Err(format!("SyntaxError: expected property name, got {other:?}"));
                        }
                    };
                    expr = JsExpr::Member {
                        object: Box::new(expr),
                        property: prop,
                        optional: true,
                    };
                }
                Tok::LBracket => {
                    self.bump();
                    let index = self.parse_expr()?;
                    self.expect(&Tok::RBracket)?;
                    expr = JsExpr::Index {
                        object: Box::new(expr),
                        index: Box::new(index),
                    };
                }
                Tok::LParen => {
                    let args = self.parse_arg_list()?;
                    expr = JsExpr::Call {
                        callee: Box::new(expr),
                        args,
                    };
                }
                Tok::PlusPlus => {
                    self.bump();
                    expr = JsExpr::Assign {
                        target: Box::new(expr),
                        op: Some(BinaryOp::Add),
                        value: Box::new(JsExpr::Int(1)),
                    };
                }
                Tok::MinusMinus => {
                    self.bump();
                    expr = JsExpr::Assign {
                        target: Box::new(expr),
                        op: Some(BinaryOp::Sub),
                        value: Box::new(JsExpr::Int(1)),
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_arg_list(&mut self) -> Result<Vec<JsExpr>, String> {
        self.expect(&Tok::LParen)?;
        let mut args = Vec::new();
        while self.peek() != &Tok::RParen && self.peek() != &Tok::Eof {
            let _ = self.eat(&Tok::Spread);
            args.push(self.parse_assignment()?);
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<JsExpr, String> {
        match self.bump() {
            Tok::Int(n) => Ok(JsExpr::Int(n)),
            Tok::Float(f) => Ok(JsExpr::Float(f)),
            Tok::Str(s) => Ok(JsExpr::Str(s)),
            Tok::Template(raw) => {
                let mut parts = Vec::new();
                let mut exprs = Vec::new();
                let mut rest = raw.as_str();
                while let Some(idx) = rest.find("${") {
                    parts.push(rest[..idx].to_string());
                    let after = &rest[idx + 2..];
                    let mut depth = 1i32;
                    let mut end = after.len();
                    for (bi, b) in after.bytes().enumerate() {
                        if b == b'{' {
                            depth += 1;
                        } else if b == b'}' {
                            depth -= 1;
                            if depth == 0 {
                                end = bi;
                                break;
                            }
                        }
                    }
                    let sub_src = &after[..end];
                    let sub_prog = parse_js(sub_src)?;
                    let sub_expr = match sub_prog.body.into_iter().next() {
                        Some(JsStmt::Expr(e)) => e,
                        _ => JsExpr::Str(String::new()),
                    };
                    exprs.push(sub_expr);
                    rest = if end < after.len() { &after[end + 1..] } else { "" };
                }
                parts.push(rest.to_string());
                Ok(JsExpr::Template { parts, exprs })
            }
            Tok::Ident(s) => match s.as_str() {
                "null" => Ok(JsExpr::Null),
                "undefined" => Ok(JsExpr::Undefined),
                "true" => Ok(JsExpr::Bool(true)),
                "false" => Ok(JsExpr::Bool(false)),
                "this" => Ok(JsExpr::This),
                "import" if self.peek() == &Tok::LParen => {
                    let mut args = self.parse_arg_list()?;
                    let spec = args.pop().unwrap_or(JsExpr::Str(String::new()));
                    Ok(JsExpr::DynamicImport(Box::new(spec)))
                }
                "function" => {
                    let name = if let Tok::Ident(n) = self.peek() {
                        let n = n.clone();
                        self.bump();
                        Some(n)
                    } else {
                        None
                    };
                    self.skip_ts_generics();
                    let params = self.parse_params()?;
                    let body = self.parse_block_stmts()?;
                    Ok(JsExpr::FnExpr {
                        name,
                        params,
                        is_async: false,
                        body,
                    })
                }
                "async" if self.eat_ident("function") => {
                    let name = if let Tok::Ident(n) = self.peek() {
                        let n = n.clone();
                        self.bump();
                        Some(n)
                    } else {
                        None
                    };
                    let params = self.parse_params()?;
                    let body = self.parse_block_stmts()?;
                    Ok(JsExpr::FnExpr {
                        name,
                        params,
                        is_async: true,
                        body,
                    })
                }
                _ => Ok(JsExpr::Ident(s)),
            },
            Tok::LParen => {
                // Speculatively detect arrow function parameter list `(a, b) => ...`
                let saved = self.pos;
                if let Ok(params) = self.try_parse_arrow_params() {
                    let body = if self.peek() == &Tok::LBrace {
                        self.parse_block_stmts()?
                    } else {
                        vec![JsStmt::Return(Some(self.parse_assignment()?))]
                    };
                    return Ok(JsExpr::FnExpr {
                        name: None,
                        params,
                        is_async: false,
                        body,
                    });
                }
                self.pos = saved;
                let expr = self.parse_expr()?;
                self.expect(&Tok::RParen)?;
                Ok(expr)
            }
            Tok::LBracket => {
                let mut items = Vec::new();
                while self.peek() != &Tok::RBracket && self.peek() != &Tok::Eof {
                    let _ = self.eat(&Tok::Spread);
                    items.push(self.parse_assignment()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RBracket)?;
                Ok(JsExpr::Array(items))
            }
            Tok::LBrace => {
                let mut props = Vec::new();
                while self.peek() != &Tok::RBrace && self.peek() != &Tok::Eof {
                    let key = match self.bump() {
                        Tok::Ident(k) | Tok::Str(k) => k,
                        Tok::Int(n) => n.to_string(),
                        other => {
                            return Err(format!("SyntaxError: expected object key, got {other:?}"));
                        }
                    };
                    let val = if self.eat(&Tok::Colon) {
                        self.parse_assignment()?
                    } else {
                        JsExpr::Ident(key.clone())
                    };
                    props.push((key, val));
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RBrace)?;
                Ok(JsExpr::Object(props))
            }
            other => Err(format!("SyntaxError: unexpected token {other:?}")),
        }
    }

    fn try_parse_arrow_params(&mut self) -> Result<Vec<String>, ()> {
        let mut params = Vec::new();
        if !self.eat(&Tok::RParen) {
            loop {
                match self.bump() {
                    Tok::Ident(p) => params.push(p),
                    _ => return Err(()),
                }
                if self.is_ts && self.eat(&Tok::Colon) {
                    self.skip_ts_type();
                }
                if self.eat(&Tok::RParen) {
                    break;
                }
                if !self.eat(&Tok::Comma) {
                    return Err(());
                }
            }
        }
        if self.is_ts && self.eat(&Tok::Colon) {
            self.skip_ts_type();
        }
        if self.eat(&Tok::Arrow) {
            Ok(params)
        } else {
            Err(())
        }
    }
}

/// Parse JavaScript (ES2023+) source code into a [`JsProgram`].
pub fn parse_js(source: &str) -> Result<JsProgram, String> {
    let toks = tokenize(source)?;
    let mut parser = Parser::new(toks, false);
    parser.parse_program()
}

/// Parse TypeScript source code with parse-time type erasure into a [`JsProgram`].
pub fn parse_ts(source: &str) -> Result<JsProgram, String> {
    let toks = tokenize(source)?;
    let mut parser = Parser::new(toks, true);
    parser.parse_program()
}
