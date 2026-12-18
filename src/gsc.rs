//! Static GSC lexer, recursive-descent AST parser, semantic linter, and zone asset-reference validator.
//!
//! Pure Rust, zero external dependencies, GPL-3.0-only. Targets **plain-text GSC** workflows
//! (CoDOL 3.19/QA, IW3, IW4, and IW5/T6 syntax checking). **No** GSCVM runtime or bytecode
//! execution engine is included here (live execution belongs in the game engine via Live Link
//! or a standalone runtime).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Target Call of Duty GSC dialect for lint rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GscDialect {
    #[default]
    Codol319,
    Iw4,
    Iw3,
    T6,
}

impl GscDialect {
    pub fn code(self) -> &'static str {
        match self {
            GscDialect::Codol319 => "codol-3.19",
            GscDialect::Iw4 => "iw4",
            GscDialect::Iw3 => "iw3",
            GscDialect::T6 => "t6",
        }
    }

    pub fn from_target(target: crate::project::TargetGame) -> Self {
        match target {
            crate::project::TargetGame::Codol319 | crate::project::TargetGame::CodolQa => GscDialect::Codol319,
            crate::project::TargetGame::Iw3 => GscDialect::Iw3,
            crate::project::TargetGame::T6 => GscDialect::T6,
            _ => GscDialect::Iw4,
        }
    }
}

/// Severity of a GSC diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GscSeverity {
    Warn,
    Error,
}

impl GscSeverity {
    pub fn tag(self) -> &'static str {
        match self {
            GscSeverity::Warn => "WARN",
            GscSeverity::Error => "ERR",
        }
    }
}

/// One diagnostic with 1-based line and column location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GscDiagnostic {
    pub severity: GscSeverity,
    pub file: PathBuf,
    pub line: usize,
    pub col: usize,
    pub message: String,
}

/// Extracted asset reference found in a precache/load/sound call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetRef {
    /// Logical kind matching zone manifest conventions (`xmodel`, `material`, `fx`, `sound`, `weapon`, `localize`, ...).
    pub kind: String,
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub call: String,
}

/// Parsed GSC AST root.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Program {
    pub directives: Vec<Directive>,
    pub functions: Vec<FunctionDef>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Directive {
    Include { path: String, line: usize, col: usize },
    UsingAnimtree { name: String, line: usize, col: usize },
    Using { path: String, line: usize, col: usize },
    Precache { kind: String, asset: String, line: usize, col: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub struct FunctionDef {
    pub name: String,
    pub params: Vec<String>,
    pub line: usize,
    pub col: usize,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Empty,
    Block(Vec<Stmt>),
    If { cond: Expr, then_branch: Box<Stmt>, else_branch: Option<Box<Stmt>>, line: usize, col: usize },
    While { cond: Expr, body: Box<Stmt>, line: usize, col: usize },
    DoWhile { body: Box<Stmt>, cond: Expr, line: usize, col: usize },
    For { init: Option<Expr>, cond: Option<Expr>, step: Option<Expr>, body: Box<Stmt>, line: usize, col: usize },
    Foreach { key: Option<String>, val: String, iter: Expr, body: Box<Stmt>, line: usize, col: usize },
    Switch { expr: Expr, cases: Vec<(Option<Expr>, Vec<Stmt>)>, line: usize, col: usize },
    Return { value: Option<Expr>, line: usize, col: usize },
    Break { line: usize, col: usize },
    Continue { line: usize, col: usize },
    Wait { duration: Expr, line: usize, col: usize },
    WaitTillFrameEnd { line: usize, col: usize },
    Expr { expr: Expr, line: usize, col: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Ident(String),
    Str(String),
    LocStr(String),
    Number(String),
    AnimRef(String),
    Bool(bool),
    Undefined,
    EmptyArray,
    Vector(Box<Expr>, Box<Expr>, Box<Expr>),
    FuncPtr { scope: Option<String>, name: String },
    Unary { op: String, rhs: Box<Expr> },
    Binary { op: String, lhs: Box<Expr>, rhs: Box<Expr> },
    Ternary { cond: Box<Expr>, then_expr: Box<Expr>, else_expr: Box<Expr> },
    Assign { op: String, lhs: Box<Expr>, rhs: Box<Expr> },
    Field { obj: Box<Expr>, name: String },
    Index { obj: Box<Expr>, idx: Box<Expr> },
    Call { receiver: Option<Box<Expr>>, scope: Option<String>, name: String, args: Vec<Expr>, threaded: bool, line: usize, col: usize },
    IndirectCall { receiver: Option<Box<Expr>>, callee: Box<Expr>, args: Vec<Expr>, threaded: bool, line: usize, col: usize },
    EventCall { receiver: Option<Box<Expr>>, kind: String, args: Vec<Expr>, line: usize, col: usize },
}

/// Result of statically analyzing one `.gsc` file.
#[derive(Clone, Debug, Default)]
pub struct GscReport {
    pub file: PathBuf,
    pub ast: Program,
    pub includes: Vec<(String, usize)>,
    pub animtrees: Vec<(String, usize)>,
    pub functions: Vec<String>,
    pub calls: Vec<(String, usize, usize)>,
    pub dvars: Vec<(String, usize, usize)>,
    pub asset_refs: Vec<AssetRef>,
    pub diagnostics: Vec<GscDiagnostic>,
}

impl GscReport {
    pub fn errors(&self) -> usize {
        self.diagnostics.iter().filter(|d| d.severity == GscSeverity::Error).count()
    }

    pub fn warnings(&self) -> usize {
        self.diagnostics.iter().filter(|d| d.severity == GscSeverity::Warn).count()
    }
}

// ============================================================================
// Lexer
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    Str(String),
    LocStr(String),
    Number(String),
    DoubleColon,
    DoubleLBracket,
    DoubleRBracket,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Comma,
    Dot,
    Colon,
    Question,
    Hash,
    Backslash,
    Percent,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Bang,
    Plus,
    Minus,
    Star,
    Slash,
    Eq,
    Lt,
    Gt,
    EqEq,
    BangEq,
    LtEq,
    GtEq,
    AndAnd,
    OrOr,
    PlusPlus,
    MinusMinus,
    Shl,
    Shr,
    AssignOp(String),
    Eof,
}

impl TokenKind {
    fn describe(&self) -> String {
        match self {
            TokenKind::Ident(s) => format!("'{s}'"),
            TokenKind::Str(s) => format!("\"{s}\""),
            TokenKind::LocStr(s) => format!("&\"{s}\""),
            TokenKind::Number(s) => format!("'{s}'"),
            TokenKind::DoubleColon => "'::'".into(),
            TokenKind::DoubleLBracket => "'[['".into(),
            TokenKind::DoubleRBracket => "']]'".into(),
            TokenKind::LParen => "'('".into(),
            TokenKind::RParen => "')'".into(),
            TokenKind::LBrace => "'{'".into(),
            TokenKind::RBrace => "'}'".into(),
            TokenKind::LBracket => "'['".into(),
            TokenKind::RBracket => "']'".into(),
            TokenKind::Semi => "';'".into(),
            TokenKind::Comma => "','".into(),
            TokenKind::Dot => "'.'".into(),
            TokenKind::Colon => "':'".into(),
            TokenKind::Question => "'?'".into(),
            TokenKind::Hash => "'#'".into(),
            TokenKind::Backslash => "'\\'".into(),
            TokenKind::Percent => "'%'".into(),
            TokenKind::Amp => "'&'".into(),
            TokenKind::Pipe => "'|'".into(),
            TokenKind::Caret => "'^'".into(),
            TokenKind::Tilde => "'~'".into(),
            TokenKind::Bang => "'!'".into(),
            TokenKind::Plus => "'+'".into(),
            TokenKind::Minus => "'-'".into(),
            TokenKind::Star => "'*'".into(),
            TokenKind::Slash => "'/'".into(),
            TokenKind::Eq => "'='".into(),
            TokenKind::Lt => "'<'".into(),
            TokenKind::Gt => "'>'".into(),
            TokenKind::EqEq => "'=='".into(),
            TokenKind::BangEq => "'!='".into(),
            TokenKind::LtEq => "'<='".into(),
            TokenKind::GtEq => "'>='".into(),
            TokenKind::AndAnd => "'&&'".into(),
            TokenKind::OrOr => "'||'".into(),
            TokenKind::PlusPlus => "'++'".into(),
            TokenKind::MinusMinus => "'--'".into(),
            TokenKind::Shl => "'<<'".into(),
            TokenKind::Shr => "'>>'".into(),
            TokenKind::AssignOp(s) => format!("'{s}'"),
            TokenKind::Eof => "end of file".into(),
        }
    }
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    line: usize,
    col: usize,
}

fn tokenize(source: &str, file: &Path, diags: &mut Vec<GscDiagnostic>) -> Vec<Token> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut col = 1usize;

    let advance = |i: &mut usize, line: &mut usize, col: &mut usize| -> Option<char> {
        let ch = *chars.get(*i)?;
        *i += 1;
        if ch == '\n' {
            *line += 1;
            *col = 1;
        } else {
            *col += 1;
        }
        Some(ch)
    };

    let peek = |idx: usize| -> Option<char> { chars.get(idx).copied() };

    while i < chars.len() {
        let ch = chars[i];
        let sl = line;
        let sc = col;

        if ch.is_ascii_whitespace() {
            advance(&mut i, &mut line, &mut col);
            continue;
        }

        // Comments: //, /* ... */, /# ... #/
        if ch == '/' {
            match peek(i + 1) {
                Some('/') => {
                    while let Some(c) = advance(&mut i, &mut line, &mut col) {
                        if c == '\n' {
                            break;
                        }
                    }
                    continue;
                }
                Some('*') => {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    let mut closed = false;
                    while i < chars.len() {
                        if chars[i] == '*' && peek(i + 1) == Some('/') {
                            advance(&mut i, &mut line, &mut col);
                            advance(&mut i, &mut line, &mut col);
                            closed = true;
                            break;
                        }
                        advance(&mut i, &mut line, &mut col);
                    }
                    if !closed {
                        diags.push(GscDiagnostic {
                            severity: GscSeverity::Error,
                            file: file.to_path_buf(),
                            line: sl,
                            col: sc,
                            message: "unterminated block comment".into(),
                        });
                    }
                    continue;
                }
                Some('#') => {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    let mut closed = false;
                    while i < chars.len() {
                        if chars[i] == '#' && peek(i + 1) == Some('/') {
                            advance(&mut i, &mut line, &mut col);
                            advance(&mut i, &mut line, &mut col);
                            closed = true;
                            break;
                        }
                        advance(&mut i, &mut line, &mut col);
                    }
                    if !closed {
                        diags.push(GscDiagnostic {
                            severity: GscSeverity::Error,
                            file: file.to_path_buf(),
                            line: sl,
                            col: sc,
                            message: "unterminated dev comment '/# ... #/'".into(),
                        });
                    }
                    continue;
                }
                _ => {}
            }
        }

        // Localized string &"..."
        if ch == '&' && peek(i + 1) == Some('"') {
            advance(&mut i, &mut line, &mut col);
            advance(&mut i, &mut line, &mut col);
            let mut s = String::new();
            let mut closed = false;
            while let Some(c) = advance(&mut i, &mut line, &mut col) {
                if c == '\\' {
                    if let Some(esc) = advance(&mut i, &mut line, &mut col) {
                        s.push(esc);
                    }
                } else if c == '"' {
                    closed = true;
                    break;
                } else {
                    s.push(c);
                }
            }
            if !closed {
                diags.push(GscDiagnostic {
                    severity: GscSeverity::Error,
                    file: file.to_path_buf(),
                    line: sl,
                    col: sc,
                    message: "unterminated localized string literal".into(),
                });
            }
            tokens.push(Token { kind: TokenKind::LocStr(s), line: sl, col: sc });
            continue;
        }

        // String literal "..."
        if ch == '"' {
            advance(&mut i, &mut line, &mut col);
            let mut s = String::new();
            let mut closed = false;
            while let Some(c) = advance(&mut i, &mut line, &mut col) {
                if c == '\\' {
                    if let Some(esc) = advance(&mut i, &mut line, &mut col) {
                        s.push(esc);
                    }
                } else if c == '"' {
                    closed = true;
                    break;
                } else {
                    s.push(c);
                }
            }
            if !closed {
                diags.push(GscDiagnostic {
                    severity: GscSeverity::Error,
                    file: file.to_path_buf(),
                    line: sl,
                    col: sc,
                    message: "unterminated string literal".into(),
                });
            }
            tokens.push(Token { kind: TokenKind::Str(s), line: sl, col: sc });
            continue;
        }

        // Identifier
        if ch.is_ascii_alphabetic() || ch == '_' {
            let mut ident = String::new();
            while let Some(c) = peek(i) {
                if c.is_ascii_alphanumeric() || c == '_' {
                    ident.push(advance(&mut i, &mut line, &mut col).unwrap());
                } else {
                    break;
                }
            }
            tokens.push(Token { kind: TokenKind::Ident(ident), line: sl, col: sc });
            continue;
        }

        // Number (int, float, hex, leading dot float)
        if ch.is_ascii_digit() || (ch == '.' && peek(i + 1).is_some_and(|c| c.is_ascii_digit())) {
            let mut num = String::new();
            while let Some(c) = peek(i) {
                if c.is_ascii_alphanumeric() || c == '.' {
                    num.push(advance(&mut i, &mut line, &mut col).unwrap());
                } else {
                    break;
                }
            }
            tokens.push(Token { kind: TokenKind::Number(num), line: sl, col: sc });
            continue;
        }

        let next = peek(i + 1);
        let next2 = peek(i + 2);
        let kind = match (ch, next, next2) {
            ('<', Some('<'), Some('=')) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::AssignOp("<<=".into())
            }
            ('>', Some('>'), Some('=')) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::AssignOp(">>=".into())
            }
            (':', Some(':'), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::DoubleColon
            }
            ('[', Some('['), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::DoubleLBracket
            }
            (']', Some(']'), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::DoubleRBracket
            }
            ('=', Some('='), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::EqEq
            }
            ('!', Some('='), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::BangEq
            }
            ('<', Some('='), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::LtEq
            }
            ('>', Some('='), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::GtEq
            }
            ('&', Some('&'), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::AndAnd
            }
            ('|', Some('|'), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::OrOr
            }
            ('+', Some('+'), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::PlusPlus
            }
            ('-', Some('-'), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::MinusMinus
            }
            ('<', Some('<'), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::Shl
            }
            ('>', Some('>'), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::Shr
            }
            (op @ ('+' | '-' | '*' | '/' | '%' | '&' | '|' | '^'), Some('='), _) => {
                advance(&mut i, &mut line, &mut col);
                advance(&mut i, &mut line, &mut col);
                TokenKind::AssignOp(format!("{op}="))
            }
            _ => {
                advance(&mut i, &mut line, &mut col);
                match ch {
                    '(' => TokenKind::LParen,
                    ')' => TokenKind::RParen,
                    '{' => TokenKind::LBrace,
                    '}' => TokenKind::RBrace,
                    '[' => TokenKind::LBracket,
                    ']' => TokenKind::RBracket,
                    ';' => TokenKind::Semi,
                    ',' => TokenKind::Comma,
                    '.' => TokenKind::Dot,
                    ':' => TokenKind::Colon,
                    '?' => TokenKind::Question,
                    '#' => TokenKind::Hash,
                    '\\' => TokenKind::Backslash,
                    '%' => TokenKind::Percent,
                    '&' => TokenKind::Amp,
                    '|' => TokenKind::Pipe,
                    '^' => TokenKind::Caret,
                    '~' => TokenKind::Tilde,
                    '!' => TokenKind::Bang,
                    '+' => TokenKind::Plus,
                    '-' => TokenKind::Minus,
                    '*' => TokenKind::Star,
                    '/' => TokenKind::Slash,
                    '=' => TokenKind::Eq,
                    '<' => TokenKind::Lt,
                    '>' => TokenKind::Gt,
                    other => {
                        diags.push(GscDiagnostic {
                            severity: GscSeverity::Error,
                            file: file.to_path_buf(),
                            line: sl,
                            col: sc,
                            message: format!("unexpected character '{other}'"),
                        });
                        continue;
                    }
                }
            }
        };
        tokens.push(Token { kind, line: sl, col: sc });
    }

    tokens.push(Token { kind: TokenKind::Eof, line, col });
    tokens
}

// ============================================================================
// Recursive-descent parser
// ============================================================================

struct Parser<'a> {
    file: &'a Path,
    tokens: Vec<Token>,
    pos: usize,
    dialect: GscDialect,
    diags: Vec<GscDiagnostic>,
}

impl<'a> Parser<'a> {
    fn new(file: &'a Path, tokens: Vec<Token>, dialect: GscDialect, diags: Vec<GscDiagnostic>) -> Self {
        Self { file, tokens, pos: 0, dialect, diags }
    }

    fn cur(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn peek(&self, offset: usize) -> &Token {
        self.tokens.get(self.pos + offset).unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn at_eof(&self) -> bool {
        matches!(self.cur().kind, TokenKind::Eof)
    }

    fn bump(&mut self) -> Token {
        let tok = self.cur().clone();
        if !self.at_eof() {
            self.pos += 1;
        }
        tok
    }

    fn error(&mut self, line: usize, col: usize, message: impl Into<String>) {
        self.diags.push(GscDiagnostic {
            severity: GscSeverity::Error,
            file: self.file.to_path_buf(),
            line,
            col,
            message: message.into(),
        });
    }

    fn warn(&mut self, line: usize, col: usize, message: impl Into<String>) {
        self.diags.push(GscDiagnostic {
            severity: GscSeverity::Warn,
            file: self.file.to_path_buf(),
            line,
            col,
            message: message.into(),
        });
    }

    fn expect(&mut self, expected: &TokenKind, label: &str) -> bool {
        if std::mem::discriminant(&self.cur().kind) == std::mem::discriminant(expected) {
            self.bump();
            true
        } else {
            let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
            self.error(l, c, format!("expected {label}, got {got}"));
            false
        }
    }

    fn expect_semi(&mut self) {
        if matches!(self.cur().kind, TokenKind::Semi) {
            self.bump();
        } else {
            let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
            self.error(l, c, format!("expected ';', got {got}"));
        }
    }

    fn sync_stmt(&mut self) {
        while !self.at_eof() {
            if matches!(self.cur().kind, TokenKind::Semi) {
                self.bump();
                return;
            }
            if matches!(self.cur().kind, TokenKind::RBrace) {
                return;
            }
            self.bump();
        }
    }

    fn parse_program(&mut self) -> Program {
        let mut prog = Program::default();
        while !self.at_eof() {
            match &self.cur().kind {
                TokenKind::Hash => {
                    if let Some(d) = self.parse_directive() {
                        prog.directives.push(d);
                    }
                }
                TokenKind::Ident(kw) if kw.eq_ignore_ascii_case("function") => {
                    self.bump();
                    if let Some(f) = self.parse_function() {
                        prog.functions.push(f);
                    }
                }
                TokenKind::Ident(_) => {
                    if let Some(f) = self.parse_function() {
                        prog.functions.push(f);
                    }
                }
                _ => {
                    let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
                    self.error(l, c, format!("expected directive or function definition, got {got}"));
                    self.bump();
                }
            }
        }
        prog
    }

    fn parse_directive(&mut self) -> Option<Directive> {
        let hash = self.bump();
        let TokenKind::Ident(dir_name) = self.cur().kind.clone() else {
            let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
            self.error(l, c, format!("expected directive name after '#', got {got}"));
            return None;
        };
        self.bump();
        let dl = dir_name.to_ascii_lowercase();
        match dl.as_str() {
            "include" => {
                let path = self.parse_path_until_semi();
                self.expect_semi();
                Some(Directive::Include { path, line: hash.line, col: hash.col })
            }
            "using" => {
                if self.dialect != GscDialect::T6 {
                    self.warn(
                        hash.line,
                        hash.col,
                        format!("'#using' is T6+ syntax (active dialect: {})", self.dialect.code()),
                    );
                }
                let path = self.parse_path_until_semi();
                self.expect_semi();
                Some(Directive::Using { path, line: hash.line, col: hash.col })
            }
            "using_animtree" => {
                self.expect(&TokenKind::LParen, "'('");
                let name = match self.cur().kind.clone() {
                    TokenKind::Str(s) => {
                        self.bump();
                        s
                    }
                    _ => {
                        let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
                        self.error(l, c, format!("expected animtree string literal, got {got}"));
                        String::new()
                    }
                };
                self.expect(&TokenKind::RParen, "')'");
                self.expect_semi();
                Some(Directive::UsingAnimtree { name, line: hash.line, col: hash.col })
            }
            "precache" => {
                if self.dialect != GscDialect::T6 {
                    self.warn(
                        hash.line,
                        hash.col,
                        format!("'#precache' is T6+ syntax (active dialect: {})", self.dialect.code()),
                    );
                }
                self.expect(&TokenKind::LParen, "'('");
                let kind = match self.cur().kind.clone() {
                    TokenKind::Str(s) => {
                        self.bump();
                        s
                    }
                    _ => String::new(),
                };
                if matches!(self.cur().kind, TokenKind::Comma) {
                    self.bump();
                }
                let asset = match self.cur().kind.clone() {
                    TokenKind::Str(s) => {
                        self.bump();
                        s
                    }
                    _ => String::new(),
                };
                self.expect(&TokenKind::RParen, "')'");
                self.expect_semi();
                Some(Directive::Precache { kind, asset, line: hash.line, col: hash.col })
            }
            _ => {
                self.warn(hash.line, hash.col, format!("unknown directive '#{dir_name}'"));
                self.sync_stmt();
                None
            }
        }
    }

    fn parse_path_until_semi(&mut self) -> String {
        let mut out = String::new();
        while !self.at_eof() {
            match &self.cur().kind {
                TokenKind::Ident(s) => {
                    out.push_str(s);
                    self.bump();
                }
                TokenKind::Backslash => {
                    out.push('\\');
                    self.bump();
                }
                TokenKind::Slash => {
                    out.push('/');
                    self.bump();
                }
                TokenKind::Dot => {
                    out.push('.');
                    self.bump();
                }
                TokenKind::Number(n) => {
                    out.push_str(n);
                    self.bump();
                }
                _ => break,
            }
        }
        out
    }

    fn parse_function(&mut self) -> Option<FunctionDef> {
        let name_tok = self.bump();
        let TokenKind::Ident(name) = name_tok.kind else {
            return None;
        };
        if !self.expect(&TokenKind::LParen, "'('") {
            return None;
        }
        let mut params = Vec::new();
        if !matches!(self.cur().kind, TokenKind::RParen) {
            loop {
                match self.cur().kind.clone() {
                    TokenKind::Ident(p) => {
                        params.push(p);
                        self.bump();
                        // Optional default parameter value (T6+ / extended dialects)
                        if matches!(self.cur().kind, TokenKind::Eq) {
                            self.bump();
                            let _ = self.parse_expr();
                        }
                    }
                    TokenKind::RParen => break,
                    _ => {
                        let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
                        self.error(l, c, format!("expected parameter name, got {got}"));
                        break;
                    }
                }
                if matches!(self.cur().kind, TokenKind::Comma) {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        self.expect(&TokenKind::RParen, "')'");
        let body = if matches!(self.cur().kind, TokenKind::LBrace) {
            self.parse_block()
        } else {
            let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
            self.error(l, c, format!("expected '{{' to start function '{name}', got {got}"));
            Vec::new()
        };
        Some(FunctionDef { name, params, line: name_tok.line, col: name_tok.col, body })
    }

    fn parse_block(&mut self) -> Vec<Stmt> {
        if !self.expect(&TokenKind::LBrace, "'{'") {
            return Vec::new();
        }
        let mut stmts = Vec::new();
        while !self.at_eof() && !matches!(self.cur().kind, TokenKind::RBrace) {
            let before = self.pos;
            stmts.push(self.parse_stmt());
            if self.pos == before {
                self.bump();
            }
        }
        self.expect(&TokenKind::RBrace, "'}'");
        stmts
    }

    fn parse_stmt(&mut self) -> Stmt {
        let tok = self.cur().clone();
        match &tok.kind {
            TokenKind::Semi => {
                self.bump();
                Stmt::Empty
            }
            TokenKind::LBrace => Stmt::Block(self.parse_block()),
            TokenKind::Ident(kw) => match kw.to_ascii_lowercase().as_str() {
                "if" => {
                    self.bump();
                    self.expect(&TokenKind::LParen, "'('");
                    let cond = self.parse_expr();
                    self.expect(&TokenKind::RParen, "')'");
                    let then_branch = Box::new(self.parse_stmt());
                    let else_branch = if matches!(&self.cur().kind, TokenKind::Ident(e) if e.eq_ignore_ascii_case("else")) {
                        self.bump();
                        Some(Box::new(self.parse_stmt()))
                    } else {
                        None
                    };
                    Stmt::If { cond, then_branch, else_branch, line: tok.line, col: tok.col }
                }
                "while" => {
                    self.bump();
                    self.expect(&TokenKind::LParen, "'('");
                    let cond = self.parse_expr();
                    self.expect(&TokenKind::RParen, "')'");
                    let body = Box::new(self.parse_stmt());
                    Stmt::While { cond, body, line: tok.line, col: tok.col }
                }
                "do" => {
                    self.bump();
                    let body = Box::new(self.parse_stmt());
                    if matches!(&self.cur().kind, TokenKind::Ident(w) if w.eq_ignore_ascii_case("while")) {
                        self.bump();
                    } else {
                        let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
                        self.error(l, c, format!("expected 'while' after 'do' body, got {got}"));
                    }
                    self.expect(&TokenKind::LParen, "'('");
                    let cond = self.parse_expr();
                    self.expect(&TokenKind::RParen, "')'");
                    self.expect_semi();
                    Stmt::DoWhile { body, cond, line: tok.line, col: tok.col }
                }
                "for" => {
                    self.bump();
                    self.expect(&TokenKind::LParen, "'('");
                    let init = if matches!(self.cur().kind, TokenKind::Semi) { None } else { Some(self.parse_expr()) };
                    self.expect_semi();
                    let cond = if matches!(self.cur().kind, TokenKind::Semi) { None } else { Some(self.parse_expr()) };
                    self.expect_semi();
                    let step = if matches!(self.cur().kind, TokenKind::RParen) { None } else { Some(self.parse_expr()) };
                    self.expect(&TokenKind::RParen, "')'");
                    let body = Box::new(self.parse_stmt());
                    Stmt::For { init, cond, step, body, line: tok.line, col: tok.col }
                }
                "foreach" => {
                    self.bump();
                    if self.dialect == GscDialect::Iw3 {
                        self.warn(tok.line, tok.col, "'foreach' is not supported in IW3 GSC (use 'for')");
                    }
                    self.expect(&TokenKind::LParen, "'('");
                    let first = match self.cur().kind.clone() {
                        TokenKind::Ident(s) => {
                            self.bump();
                            s
                        }
                        _ => {
                            let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
                            self.error(l, c, format!("expected loop variable in 'foreach', got {got}"));
                            String::new()
                        }
                    };
                    let (key, val) = if matches!(self.cur().kind, TokenKind::Comma) {
                        self.bump();
                        let second = match self.cur().kind.clone() {
                            TokenKind::Ident(s) => {
                                self.bump();
                                s
                            }
                            _ => String::new(),
                        };
                        (Some(first), second)
                    } else {
                        (None, first)
                    };
                    if matches!(&self.cur().kind, TokenKind::Ident(s) if s.eq_ignore_ascii_case("in")) {
                        self.bump();
                    } else {
                        let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
                        self.error(l, c, format!("expected 'in' in 'foreach', got {got}"));
                    }
                    let iter = self.parse_expr();
                    self.expect(&TokenKind::RParen, "')'");
                    let body = Box::new(self.parse_stmt());
                    Stmt::Foreach { key, val, iter, body, line: tok.line, col: tok.col }
                }
                "switch" => {
                    self.bump();
                    self.expect(&TokenKind::LParen, "'('");
                    let expr = self.parse_expr();
                    self.expect(&TokenKind::RParen, "')'");
                    self.expect(&TokenKind::LBrace, "'{'");
                    let mut cases = Vec::new();
                    while !self.at_eof() && !matches!(self.cur().kind, TokenKind::RBrace) {
                        let label = match &self.cur().kind {
                            TokenKind::Ident(s) if s.eq_ignore_ascii_case("case") => {
                                self.bump();
                                let e = self.parse_expr();
                                self.expect(&TokenKind::Colon, "':'");
                                Some(e)
                            }
                            TokenKind::Ident(s) if s.eq_ignore_ascii_case("default") => {
                                self.bump();
                                self.expect(&TokenKind::Colon, "':'");
                                None
                            }
                            _ => {
                                let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
                                self.error(l, c, format!("expected 'case' or 'default' in switch, got {got}"));
                                self.bump();
                                continue;
                            }
                        };
                        let mut body = Vec::new();
                        while !self.at_eof()
                            && !matches!(self.cur().kind, TokenKind::RBrace)
                            && !matches!(&self.cur().kind, TokenKind::Ident(s) if s.eq_ignore_ascii_case("case") || s.eq_ignore_ascii_case("default"))
                        {
                            body.push(self.parse_stmt());
                        }
                        cases.push((label, body));
                    }
                    self.expect(&TokenKind::RBrace, "'}'");
                    Stmt::Switch { expr, cases, line: tok.line, col: tok.col }
                }
                "return" => {
                    self.bump();
                    let value = if matches!(self.cur().kind, TokenKind::Semi) { None } else { Some(self.parse_expr()) };
                    self.expect_semi();
                    Stmt::Return { value, line: tok.line, col: tok.col }
                }
                "break" => {
                    self.bump();
                    self.expect_semi();
                    Stmt::Break { line: tok.line, col: tok.col }
                }
                "continue" => {
                    self.bump();
                    self.expect_semi();
                    Stmt::Continue { line: tok.line, col: tok.col }
                }
                "wait" => {
                    self.bump();
                    let duration = self.parse_expr();
                    self.expect_semi();
                    Stmt::Wait { duration, line: tok.line, col: tok.col }
                }
                "waittillframeend" => {
                    self.bump();
                    self.expect_semi();
                    Stmt::WaitTillFrameEnd { line: tok.line, col: tok.col }
                }
                _ => {
                    let expr = self.parse_expr();
                    self.expect_semi();
                    Stmt::Expr { expr, line: tok.line, col: tok.col }
                }
            },
            _ => {
                let expr = self.parse_expr();
                self.expect_semi();
                Stmt::Expr { expr, line: tok.line, col: tok.col }
            }
        }
    }

    fn parse_expr(&mut self) -> Expr {
        self.parse_assign()
    }

    fn parse_assign(&mut self) -> Expr {
        let lhs = self.parse_ternary();
        match &self.cur().kind {
            TokenKind::Eq => {
                self.bump();
                let rhs = self.parse_assign();
                Expr::Assign { op: "=".into(), lhs: Box::new(lhs), rhs: Box::new(rhs) }
            }
            TokenKind::AssignOp(op) => {
                let op = op.clone();
                self.bump();
                let rhs = self.parse_assign();
                Expr::Assign { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }
            }
            _ => lhs,
        }
    }

    fn parse_ternary(&mut self) -> Expr {
        let cond = self.parse_or();
        if matches!(self.cur().kind, TokenKind::Question) {
            self.bump();
            let then_expr = self.parse_expr();
            self.expect(&TokenKind::Colon, "':'");
            let else_expr = self.parse_ternary();
            Expr::Ternary { cond: Box::new(cond), then_expr: Box::new(then_expr), else_expr: Box::new(else_expr) }
        } else {
            cond
        }
    }

    fn parse_or(&mut self) -> Expr {
        let mut lhs = self.parse_and();
        while matches!(self.cur().kind, TokenKind::OrOr) {
            self.bump();
            let rhs = self.parse_and();
            lhs = Expr::Binary { op: "||".into(), lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        lhs
    }

    fn parse_and(&mut self) -> Expr {
        let mut lhs = self.parse_bitor();
        while matches!(self.cur().kind, TokenKind::AndAnd) {
            self.bump();
            let rhs = self.parse_bitor();
            lhs = Expr::Binary { op: "&&".into(), lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        lhs
    }

    fn parse_bitor(&mut self) -> Expr {
        let mut lhs = self.parse_bitxor();
        while matches!(self.cur().kind, TokenKind::Pipe) {
            self.bump();
            let rhs = self.parse_bitxor();
            lhs = Expr::Binary { op: "|".into(), lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        lhs
    }

    fn parse_bitxor(&mut self) -> Expr {
        let mut lhs = self.parse_bitand();
        while matches!(self.cur().kind, TokenKind::Caret) {
            self.bump();
            let rhs = self.parse_bitand();
            lhs = Expr::Binary { op: "^".into(), lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        lhs
    }

    fn parse_bitand(&mut self) -> Expr {
        let mut lhs = self.parse_eq();
        while matches!(self.cur().kind, TokenKind::Amp) {
            self.bump();
            let rhs = self.parse_eq();
            lhs = Expr::Binary { op: "&".into(), lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        lhs
    }

    fn parse_eq(&mut self) -> Expr {
        let mut lhs = self.parse_rel();
        loop {
            let op = match self.cur().kind {
                TokenKind::EqEq => "==",
                TokenKind::BangEq => "!=",
                _ => break,
            };
            self.bump();
            let rhs = self.parse_rel();
            lhs = Expr::Binary { op: op.into(), lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        lhs
    }

    fn parse_rel(&mut self) -> Expr {
        let mut lhs = self.parse_shift();
        loop {
            let op = match self.cur().kind {
                TokenKind::Lt => "<",
                TokenKind::LtEq => "<=",
                TokenKind::Gt => ">",
                TokenKind::GtEq => ">=",
                _ => break,
            };
            self.bump();
            let rhs = self.parse_shift();
            lhs = Expr::Binary { op: op.into(), lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        lhs
    }

    fn parse_shift(&mut self) -> Expr {
        let mut lhs = self.parse_add();
        loop {
            let op = match self.cur().kind {
                TokenKind::Shl => "<<",
                TokenKind::Shr => ">>",
                _ => break,
            };
            self.bump();
            let rhs = self.parse_add();
            lhs = Expr::Binary { op: op.into(), lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        lhs
    }

    fn parse_add(&mut self) -> Expr {
        let mut lhs = self.parse_mul();
        loop {
            let op = match self.cur().kind {
                TokenKind::Plus => "+",
                TokenKind::Minus => "-",
                _ => break,
            };
            self.bump();
            let rhs = self.parse_mul();
            lhs = Expr::Binary { op: op.into(), lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        lhs
    }

    fn parse_mul(&mut self) -> Expr {
        let mut lhs = self.parse_unary();
        loop {
            let op = match self.cur().kind {
                TokenKind::Star => "*",
                TokenKind::Slash => "/",
                TokenKind::Percent => "%",
                _ => break,
            };
            self.bump();
            let rhs = self.parse_unary();
            lhs = Expr::Binary { op: op.into(), lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        lhs
    }

    fn parse_unary(&mut self) -> Expr {
        match &self.cur().kind {
            TokenKind::Bang => {
                self.bump();
                Expr::Unary { op: "!".into(), rhs: Box::new(self.parse_unary()) }
            }
            TokenKind::Tilde => {
                self.bump();
                Expr::Unary { op: "~".into(), rhs: Box::new(self.parse_unary()) }
            }
            TokenKind::Minus => {
                self.bump();
                Expr::Unary { op: "-".into(), rhs: Box::new(self.parse_unary()) }
            }
            TokenKind::Plus => {
                self.bump();
                Expr::Unary { op: "+".into(), rhs: Box::new(self.parse_unary()) }
            }
            TokenKind::PlusPlus => {
                self.bump();
                Expr::Unary { op: "++".into(), rhs: Box::new(self.parse_unary()) }
            }
            TokenKind::MinusMinus => {
                self.bump();
                Expr::Unary { op: "--".into(), rhs: Box::new(self.parse_unary()) }
            }
            TokenKind::Ident(kw) if kw.eq_ignore_ascii_case("thread") || kw.eq_ignore_ascii_case("childthread") || kw.eq_ignore_ascii_case("call") => {
                let tok = self.bump();
                self.parse_call_with_receiver(None, true, tok.line, tok.col)
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_call_with_receiver(&mut self, receiver: Option<Expr>, threaded: bool, line: usize, col: usize) -> Expr {
        if matches!(self.cur().kind, TokenKind::DoubleLBracket) {
            self.bump();
            let callee = self.parse_expr();
            self.expect(&TokenKind::DoubleRBracket, "']]'");
            let args = self.parse_arg_list();
            return Expr::IndirectCall { receiver: receiver.map(Box::new), callee: Box::new(callee), args, threaded, line, col };
        }
        let (scope, name) = self.parse_scoped_ident();
        let args = if matches!(self.cur().kind, TokenKind::LParen) { self.parse_arg_list() } else { Vec::new() };
        Expr::Call { receiver: receiver.map(Box::new), scope, name, args, threaded, line, col }
    }

    fn parse_scoped_ident(&mut self) -> (Option<String>, String) {
        let mut path = String::new();
        while !self.at_eof() {
            match &self.cur().kind {
                TokenKind::Ident(s) => {
                    path.push_str(s);
                    self.bump();
                }
                TokenKind::Backslash => {
                    path.push('\\');
                    self.bump();
                }
                _ => break,
            }
        }
        if matches!(self.cur().kind, TokenKind::DoubleColon) {
            self.bump();
            let fn_name = match self.cur().kind.clone() {
                TokenKind::Ident(s) => {
                    self.bump();
                    s
                }
                _ => {
                    let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
                    self.error(l, c, format!("expected function name after '::', got {got}"));
                    String::new()
                }
            };
            (Some(path), fn_name)
        } else {
            (None, path)
        }
    }

    fn parse_arg_list(&mut self) -> Vec<Expr> {
        self.expect(&TokenKind::LParen, "'('");
        let mut args = Vec::new();
        if !matches!(self.cur().kind, TokenKind::RParen) {
            loop {
                args.push(self.parse_expr());
                if matches!(self.cur().kind, TokenKind::Comma) {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        self.expect(&TokenKind::RParen, "')'");
        args
    }

    fn parse_postfix(&mut self) -> Expr {
        let mut expr = self.parse_primary();
        loop {
            match self.cur().kind.clone() {
                TokenKind::Dot => {
                    self.bump();
                    let name = match self.cur().kind.clone() {
                        TokenKind::Ident(s) => {
                            self.bump();
                            s
                        }
                        _ => {
                            let (l, c, got) = (self.cur().line, self.cur().col, self.cur().kind.describe());
                            self.error(l, c, format!("expected field name after '.', got {got}"));
                            String::new()
                        }
                    };
                    expr = Expr::Field { obj: Box::new(expr), name };
                }
                TokenKind::LBracket => {
                    self.bump();
                    let idx = self.parse_expr();
                    self.expect(&TokenKind::RBracket, "']'");
                    expr = Expr::Index { obj: Box::new(expr), idx: Box::new(idx) };
                }
                TokenKind::LParen => {
                    let (l, c) = (self.cur().line, self.cur().col);
                    let args = self.parse_arg_list();
                    expr = match expr {
                        Expr::Ident(name) => Expr::Call { receiver: None, scope: None, name, args, threaded: false, line: l, col: c },
                        other => Expr::IndirectCall { receiver: None, callee: Box::new(other), args, threaded: false, line: l, col: c },
                    };
                }
                TokenKind::PlusPlus => {
                    self.bump();
                    expr = Expr::Unary { op: "post++".into(), rhs: Box::new(expr) };
                }
                TokenKind::MinusMinus => {
                    self.bump();
                    expr = Expr::Unary { op: "post--".into(), rhs: Box::new(expr) };
                }
                // Method call or event call on receiver: `self thread foo()`, `self playSound("x")`, `level waittill("end")`
                TokenKind::Ident(next_id) => {
                    let lower = next_id.to_ascii_lowercase();
                    let is_method_start = lower == "thread"
                        || lower == "childthread"
                        || lower == "call"
                        || lower == "waittill"
                        || lower == "waittillmatch"
                        || lower == "endon"
                        || lower == "notify"
                        || matches!(self.peek(1).kind, TokenKind::LParen | TokenKind::DoubleColon | TokenKind::Backslash);
                    if !is_method_start {
                        break;
                    }
                    let tok = self.bump();
                    if lower == "thread" || lower == "childthread" || lower == "call" {
                        expr = self.parse_call_with_receiver(Some(expr), true, tok.line, tok.col);
                    } else if lower == "waittill" || lower == "waittillmatch" || lower == "endon" || lower == "notify" {
                        let args = self.parse_arg_list();
                        expr = Expr::EventCall { receiver: Some(Box::new(expr)), kind: lower, args, line: tok.line, col: tok.col };
                    } else if matches!(self.cur().kind, TokenKind::Backslash | TokenKind::DoubleColon) {
                        // Scoped method call: `self maps\mp\_utility::foo()`
                        let mut scope = next_id;
                        while matches!(self.cur().kind, TokenKind::Backslash | TokenKind::Ident(_)) {
                            match self.cur().kind.clone() {
                                TokenKind::Backslash => {
                                    scope.push('\\');
                                    self.bump();
                                }
                                TokenKind::Ident(s) => {
                                    scope.push_str(&s);
                                    self.bump();
                                }
                                _ => break,
                            }
                        }
                        self.expect(&TokenKind::DoubleColon, "'::'");
                        let fn_name = match self.cur().kind.clone() {
                            TokenKind::Ident(s) => {
                                self.bump();
                                s
                            }
                            _ => String::new(),
                        };
                        let args = self.parse_arg_list();
                        expr = Expr::Call { receiver: Some(Box::new(expr)), scope: Some(scope), name: fn_name, args, threaded: false, line: tok.line, col: tok.col };
                    } else {
                        let args = self.parse_arg_list();
                        expr = Expr::Call { receiver: Some(Box::new(expr)), scope: None, name: next_id, args, threaded: false, line: tok.line, col: tok.col };
                    }
                }
                TokenKind::DoubleLBracket => {
                    let tok = self.bump();
                    let callee = self.parse_expr();
                    self.expect(&TokenKind::DoubleRBracket, "']]'");
                    let args = self.parse_arg_list();
                    expr = Expr::IndirectCall { receiver: Some(Box::new(expr)), callee: Box::new(callee), args, threaded: false, line: tok.line, col: tok.col };
                }
                _ => break,
            }
        }
        expr
    }

    fn parse_primary(&mut self) -> Expr {
        let tok = self.cur().clone();
        match tok.kind {
            TokenKind::Str(s) => {
                self.bump();
                Expr::Str(s)
            }
            TokenKind::LocStr(s) => {
                self.bump();
                Expr::LocStr(s)
            }
            TokenKind::Number(n) => {
                self.bump();
                Expr::Number(n)
            }
            TokenKind::Percent => {
                self.bump();
                let name = match self.cur().kind.clone() {
                    TokenKind::Ident(s) => {
                        self.bump();
                        s
                    }
                    _ => String::new(),
                };
                Expr::AnimRef(name)
            }
            TokenKind::LBracket => {
                self.bump();
                self.expect(&TokenKind::RBracket, "']'");
                Expr::EmptyArray
            }
            TokenKind::DoubleColon => {
                self.bump();
                let name = match self.cur().kind.clone() {
                    TokenKind::Ident(s) => {
                        self.bump();
                        s
                    }
                    _ => String::new(),
                };
                Expr::FuncPtr { scope: None, name }
            }
            TokenKind::DoubleLBracket => {
                self.bump();
                let callee = self.parse_expr();
                self.expect(&TokenKind::DoubleRBracket, "']]'");
                let args = self.parse_arg_list();
                Expr::IndirectCall { receiver: None, callee: Box::new(callee), args, threaded: false, line: tok.line, col: tok.col }
            }
            TokenKind::LParen => {
                self.bump();
                let first = self.parse_expr();
                if matches!(self.cur().kind, TokenKind::Comma) {
                    self.bump();
                    let second = self.parse_expr();
                    self.expect(&TokenKind::Comma, "','");
                    let third = self.parse_expr();
                    self.expect(&TokenKind::RParen, "')'");
                    Expr::Vector(Box::new(first), Box::new(second), Box::new(third))
                } else {
                    self.expect(&TokenKind::RParen, "')'");
                    first
                }
            }
            TokenKind::Ident(ref s) => {
                let lower = s.to_ascii_lowercase();
                if lower == "true" {
                    self.bump();
                    Expr::Bool(true)
                } else if lower == "false" {
                    self.bump();
                    Expr::Bool(false)
                } else if lower == "undefined" {
                    self.bump();
                    Expr::Undefined
                } else if matches!(self.peek(1).kind, TokenKind::Backslash | TokenKind::DoubleColon) {
                    let (scope, name) = self.parse_scoped_ident();
                    if matches!(self.cur().kind, TokenKind::LParen) {
                        let args = self.parse_arg_list();
                        Expr::Call { receiver: None, scope, name, args, threaded: false, line: tok.line, col: tok.col }
                    } else {
                        Expr::FuncPtr { scope, name }
                    }
                } else {
                    self.bump();
                    Expr::Ident(s.clone())
                }
            }
            _ => {
                self.error(tok.line, tok.col, format!("expected expression, got {}", tok.kind.describe()));
                Expr::Undefined
            }
        }
    }
}

// ============================================================================
// Semantic linter & asset extraction
// ============================================================================

fn asset_kind_for_call(call_lower: &str) -> Option<&'static str> {
    match call_lower {
        "precachemodel" => Some("xmodel"),
        "precacheshader" | "precachematerial" | "precacheheadicon" | "precachestatusicon" | "precacheminimapicon" => Some("material"),
        "loadfx" => Some("fx"),
        "precacheitem" | "giveweapon" => Some("weapon"),
        "precachestring" => Some("localize"),
        "playsound" | "playsoundatposition" | "playlocalsound" | "playloopsound" => Some("sound"),
        _ => None,
    }
}

fn analyze_ast(report: &mut GscReport) {
    let mut seen_funcs: BTreeSet<String> = BTreeSet::new();
    for d in &report.ast.directives {
        match d {
            Directive::Include { path, line, .. } => report.includes.push((path.clone(), *line)),
            Directive::UsingAnimtree { name, line, .. } => report.animtrees.push((name.clone(), *line)),
            Directive::Precache { kind, asset, line, col } => {
                if !asset.is_empty() {
                    report.asset_refs.push(AssetRef {
                        kind: kind.clone(),
                        name: asset.clone(),
                        line: *line,
                        col: *col,
                        call: "#precache".into(),
                    });
                }
            }
            Directive::Using { .. } => {}
        }
    }

    for f in &report.ast.functions {
        let lower = f.name.to_ascii_lowercase();
        if !seen_funcs.insert(lower) {
            report.diagnostics.push(GscDiagnostic {
                severity: GscSeverity::Error,
                file: report.file.clone(),
                line: f.line,
                col: f.col,
                message: format!("duplicate function definition '{}'", f.name),
            });
        }
        report.functions.push(f.name.clone());
    }

    let body_clone = report.ast.functions.clone();
    for f in &body_clone {
        walk_block(&f.body, report);
    }
}

fn walk_block(stmts: &[Stmt], report: &mut GscReport) {
    let mut terminated = false;
    for stmt in stmts {
        if terminated {
            if let Some((line, col)) = stmt_pos(stmt) {
                report.diagnostics.push(GscDiagnostic {
                    severity: GscSeverity::Warn,
                    file: report.file.clone(),
                    line,
                    col,
                    message: "unreachable statement after return/break/continue".into(),
                });
            }
            break;
        }
        walk_stmt(stmt, report);
        if matches!(stmt, Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. }) {
            terminated = true;
        }
    }
}

fn stmt_pos(stmt: &Stmt) -> Option<(usize, usize)> {
    match stmt {
        Stmt::Empty | Stmt::Block(_) => None,
        Stmt::If { line, col, .. }
        | Stmt::While { line, col, .. }
        | Stmt::DoWhile { line, col, .. }
        | Stmt::For { line, col, .. }
        | Stmt::Foreach { line, col, .. }
        | Stmt::Switch { line, col, .. }
        | Stmt::Return { line, col, .. }
        | Stmt::Break { line, col }
        | Stmt::Continue { line, col }
        | Stmt::Wait { line, col, .. }
        | Stmt::WaitTillFrameEnd { line, col }
        | Stmt::Expr { line, col, .. } => Some((*line, *col)),
    }
}

fn walk_stmt(stmt: &Stmt, report: &mut GscReport) {
    match stmt {
        Stmt::Empty | Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::WaitTillFrameEnd { .. } => {}
        Stmt::Block(b) => walk_block(b, report),
        Stmt::If { cond, then_branch, else_branch, .. } => {
            walk_expr(cond, report);
            walk_stmt(then_branch, report);
            if let Some(eb) = else_branch {
                walk_stmt(eb, report);
            }
        }
        Stmt::While { cond, body, .. } | Stmt::DoWhile { body, cond, .. } => {
            walk_expr(cond, report);
            walk_stmt(body, report);
        }
        Stmt::For { init, cond, step, body, .. } => {
            if let Some(e) = init {
                walk_expr(e, report);
            }
            if let Some(e) = cond {
                walk_expr(e, report);
            }
            if let Some(e) = step {
                walk_expr(e, report);
            }
            walk_stmt(body, report);
        }
        Stmt::Foreach { iter, body, .. } => {
            walk_expr(iter, report);
            walk_stmt(body, report);
        }
        Stmt::Switch { expr, cases, .. } => {
            walk_expr(expr, report);
            for (lbl, body) in cases {
                if let Some(e) = lbl {
                    walk_expr(e, report);
                }
                walk_block(body, report);
            }
        }
        Stmt::Return { value: Some(e), .. } | Stmt::Wait { duration: e, .. } | Stmt::Expr { expr: e, .. } => walk_expr(e, report),
        Stmt::Return { value: None, .. } => {}
    }
}

fn walk_expr(expr: &Expr, report: &mut GscReport) {
    match expr {
        Expr::Call { receiver, name, args, line, col, .. } => {
            if let Some(r) = receiver {
                walk_expr(r, report);
            }
            report.calls.push((name.clone(), *line, *col));
            let lower = name.to_ascii_lowercase();
            if let Some(Expr::Str(arg)) = args.first() {
                if matches!(lower.as_str(), "getdvar" | "setdvar" | "getdvarint" | "getdvarfloat") {
                    report.dvars.push((arg.clone(), *line, *col));
                }
                if let Some(kind) = asset_kind_for_call(&lower) {
                    report.asset_refs.push(AssetRef {
                        kind: kind.to_string(),
                        name: arg.clone(),
                        line: *line,
                        col: *col,
                        call: name.clone(),
                    });
                }
            }
            for a in args {
                walk_expr(a, report);
            }
        }
        Expr::IndirectCall { receiver, callee, args, .. } => {
            if let Some(r) = receiver {
                walk_expr(r, report);
            }
            walk_expr(callee, report);
            for a in args {
                walk_expr(a, report);
            }
        }
        Expr::EventCall { receiver, args, .. } => {
            if let Some(r) = receiver {
                walk_expr(r, report);
            }
            for a in args {
                walk_expr(a, report);
            }
        }
        Expr::Vector(x, y, z) => {
            walk_expr(x, report);
            walk_expr(y, report);
            walk_expr(z, report);
        }
        Expr::Unary { rhs, .. } => walk_expr(rhs, report),
        Expr::Binary { lhs, rhs, .. } | Expr::Assign { lhs, rhs, .. } => {
            walk_expr(lhs, report);
            walk_expr(rhs, report);
        }
        Expr::Ternary { cond, then_expr, else_expr } => {
            walk_expr(cond, report);
            walk_expr(then_expr, report);
            walk_expr(else_expr, report);
        }
        Expr::Field { obj, .. } => walk_expr(obj, report),
        Expr::Index { obj, idx } => {
            walk_expr(obj, report);
            walk_expr(idx, report);
        }
        Expr::Ident(_) | Expr::Str(_) | Expr::LocStr(_) | Expr::Number(_) | Expr::AnimRef(_) | Expr::Bool(_) | Expr::Undefined | Expr::EmptyArray | Expr::FuncPtr { .. } => {}
    }
}

/// Statically parses and lints one GSC source string into a [`GscReport`].
pub fn lint_gsc(file: &Path, source: &str, dialect: GscDialect) -> GscReport {
    let mut lex_diags = Vec::new();
    let tokens = tokenize(source, file, &mut lex_diags);
    let mut parser = Parser::new(file, tokens, dialect, lex_diags);
    let ast = parser.parse_program();
    let mut report = GscReport {
        file: file.to_path_buf(),
        ast,
        diagnostics: parser.diags,
        ..Default::default()
    };
    analyze_ast(&mut report);
    report
}

/// Validates a project's GSC `asset_refs` against the declared assets in a zone manifest
/// (map of lowercase `kind -> set of lowercase asset names`). Missing assets are reported as warnings.
pub fn validate_asset_refs(report: &mut GscReport, declared: &BTreeMap<String, BTreeSet<String>>) {
    for r in &report.asset_refs {
        let kind_key = r.kind.to_ascii_lowercase();
        let name_key = r.name.to_ascii_lowercase();
        let found = declared.get(&kind_key).is_some_and(|set| set.contains(&name_key));
        if !found {
            report.diagnostics.push(GscDiagnostic {
                severity: GscSeverity::Warn,
                file: report.file.clone(),
                line: r.line,
                col: r.col,
                message: format!("{}('{}') references {} '{}' not declared in zone manifest", r.call, r.name, r.kind, r.name),
            });
        }
    }
}

/// Checks `#include` directives against a list of search roots (e.g. `project/raw`).
pub fn validate_includes(report: &mut GscReport, search_roots: &[PathBuf]) {
    for (inc, line) in &report.includes {
        let rel = format!("{}.gsc", inc.replace('\\', "/"));
        let exists = search_roots.iter().any(|root| root.join(&rel).is_file());
        if !exists {
            report.diagnostics.push(GscDiagnostic {
                severity: GscSeverity::Warn,
                file: report.file.clone(),
                line: *line,
                col: 1,
                message: format!("#include '{inc}' could not be resolved in project raw directories"),
            });
        }
    }
}

/// Collects and lints all `.gsc` files under `dir`.
pub fn lint_directory(dir: &Path, dialect: GscDialect) -> Vec<GscReport> {
    let mut reports = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("gsc")) {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    reports.push(lint_gsc(&path, &text, dialect));
                }
            }
        }
    }
    reports.sort_by(|a, b| a.file.cmp(&b.file));
    reports
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_world_codol_iw4_gsc_idioms() {
        let src = r#"
#include maps\mp\_utility;
#using_animtree("multiplayer");

/* block comment */
/# dev comment with "fake_asset" #/
init()
{
    level.fx_boom = loadFX("explosions/grenadeexp_default");
    precacheModel("prop_barrel_red");
    precacheShader("hud_icon_ak47");
    level.origin = (0, 128, 32.5);
    level.arr = [];
    self thread watch_player(&"MP_HELLO", ::on_event);
    if (getDvarInt("scr_test") > 0)
    {
        self playSound("weap_ak47_fire");
    }
}

watch_player(label, cb)
{
    self endon("disconnect");
    foreach (k, v in level.arr)
    {
        self [[cb]](k, v);
    }
    switch (label)
    {
        case &"MP_HELLO":
            wait 0.05;
            break;
        default:
            waittillframeend;
            break;
    }
    self maps\mp\_utility::helper(1, 2);
}

on_event(a, b)
{
    return a + b;
}
"#;
        let report = lint_gsc(Path::new("test.gsc"), src, GscDialect::Codol319);
        assert_eq!(report.errors(), 0, "diags: {:?}", report.diagnostics);
        assert_eq!(report.includes.len(), 1);
        assert_eq!(report.includes[0].0, r"maps\mp\_utility");
        assert_eq!(report.animtrees.len(), 1);
        assert_eq!(report.functions, vec!["init", "watch_player", "on_event"]);
        assert_eq!(report.dvars.len(), 1);
        assert_eq!(report.dvars[0].0, "scr_test");
        assert_eq!(report.asset_refs.len(), 4);
    }

    #[test]
    fn catches_missing_semicolon_like_gsc_tool() {
        let bad = "init()\n{\n    precacheModel(\"missing_prop\")\n    if (true) {\n}\n";
        let mut report = lint_gsc(Path::new("bad.gsc"), bad, GscDialect::Iw4);
        assert!(report.errors() >= 1, "expected missing semicolon error, got {:?}", report.diagnostics);
        assert!(
            report.diagnostics.iter().any(|d| d.message.contains("expected ';'") && d.line == 4),
            "expected ';' error on line 4, got {:?}",
            report.diagnostics
        );

        let mut declared = BTreeMap::new();
        declared.insert("xmodel".to_string(), BTreeSet::from(["other_prop".to_string()]));
        validate_asset_refs(&mut report, &declared);
        assert!(report.diagnostics.iter().any(|d| d.message.contains("missing_prop")));
    }

    #[test]
    fn detects_duplicate_functions_and_unreachable_code() {
        let src = r#"
foo() {
    return 1;
    wait 1;
}
foo() {}
"#;
        let report = lint_gsc(Path::new("sem.gsc"), src, GscDialect::Codol319);
        assert!(report.diagnostics.iter().any(|d| d.message.contains("unreachable")));
        assert!(report.diagnostics.iter().any(|d| d.message.contains("duplicate function")));
    }

    #[test]
    fn lint_gsc_flags_dialect_mismatches() {
        let t6_src = "#using scripts\\codescripts\\struct;\ninit() {}";
        assert!(lint_gsc(Path::new("t6.gsc"), t6_src, GscDialect::Iw4).diagnostics.iter().any(|d| d.message.contains("#using")));
        assert!(lint_gsc(Path::new("t6.gsc"), t6_src, GscDialect::T6).diagnostics.is_empty());

        let iw3_foreach = "init() { foreach (v in level.x) {} }";
        assert!(lint_gsc(Path::new("iw3.gsc"), iw3_foreach, GscDialect::Iw3).diagnostics.iter().any(|d| d.message.contains("foreach")));
    }
}
