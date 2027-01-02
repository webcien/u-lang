//! O(N), UTF-8 byte-safe Lexer for U-Lang with exact source spans.

use crate::diagnostics::{Diagnostic, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Keywords
    Fn,
    Let,
    Var,
    Mut,
    If,
    Else,
    While,
    Loop,
    For,
    In,
    Return,
    Break,
    Continue,
    True,
    False,
    Null,
    Type,
    Struct,
    Enum,
    Match,
    Trait,
    Impl,
    Actor,
    Spawn,
    Async,
    Await,
    Extern,
    Unsafe,
    Ui,
    Import,
    Pub,
    Const,
    As,
    SelfValue,

    // Literals & identifiers
    Ident(String),
    Int(i64),
    Float(f64),
    Char(char),
    Str(String),
    FStr(String),

    // Operators
    Plus,       // +
    PlusEq,     // +=
    Minus,      // -
    MinusEq,    // -=
    Star,       // *
    StarEq,     // *=
    Slash,      // /
    SlashEq,    // /=
    Percent,    // %
    PercentEq,  // %=
    Eq,         // =
    EqEq,       // ==
    Bang,       // !
    BangEq,     // !=
    Lt,         // <
    LtEq,       // <=
    Gt,         // >
    GtEq,       // >=
    Amp,        // &
    AmpAmp,     // &&
    Pipe,       // |
    PipePipe,   // ||
    Caret,      // ^
    Tilde,      // ~
    Shl,        // <<
    Shr,        // >>
    Arrow,      // ->
    FatArrow,   // =>
    ColonColon, // ::

    // Delimiters & punctuation
    LParen,     // (
    RParen,     // )
    LBrace,     // {
    RBrace,     // }
    LBracket,   // [
    RBracket,   // ]
    Comma,      // ,
    Colon,      // :
    Semicolon,  // ;
    Dot,        // .
    DotDot,     // ..
    Ellipsis,   // ...
    Question,   // ?
    Hash,       // #
    Dollar,     // $

    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub struct Lexer<'a> {
    source: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    column: usize,
    after_dot: bool,
}

impl<'a> Lexer<'a> {
    pub fn new(source: &'a str) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            pos: 0,
            line: 1,
            column: 1,
            after_dot: false,
        }
    }

    pub fn tokenize(&mut self) -> Result<Vec<Token>, Diagnostic> {
        let mut tokens = Vec::new();
        loop {
            self.skip_whitespace_and_comments()?;
            if self.is_at_end() {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    span: Span::new(self.pos, self.pos, self.line, self.column),
                });
                break;
            }
            tokens.push(self.next_token()?);
        }
        Ok(tokens)
    }

    fn is_at_end(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek_char(&self) -> Option<char> {
        self.source[self.pos..].chars().next()
    }

    fn peek_second_char(&self) -> Option<char> {
        let mut chars = self.source[self.pos..].chars();
        chars.next()?;
        chars.next()
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(ch)
    }

    fn match_char(&mut self, expected: char) -> bool {
        if self.peek_char() == Some(expected) {
            self.advance_char();
            true
        } else {
            false
        }
    }

    fn skip_whitespace_and_comments(&mut self) -> Result<(), Diagnostic> {
        loop {
            match self.peek_char() {
                Some(' ' | '\t' | '\r' | '\n') => {
                    self.advance_char();
                }
                Some('/') if self.peek_second_char() == Some('/') => {
                    // Single-line comment
                    self.advance_char();
                    self.advance_char();
                    while let Some(c) = self.peek_char() {
                        if c == '\n' {
                            break;
                        }
                        self.advance_char();
                    }
                }
                Some('/') if self.peek_second_char() == Some('*') => {
                    // Block comment (supports nesting)
                    let start_pos = self.pos;
                    let start_line = self.line;
                    let start_col = self.column;
                    self.advance_char();
                    self.advance_char();
                    let mut depth = 1usize;
                    while depth > 0 {
                        if self.is_at_end() {
                            return Err(Diagnostic::error(
                                "E0002",
                                "unterminated block comment",
                                Some(Span::new(start_pos, self.pos, start_line, start_col)),
                            ));
                        }
                        if self.peek_char() == Some('/') && self.peek_second_char() == Some('*') {
                            self.advance_char();
                            self.advance_char();
                            depth += 1;
                        } else if self.peek_char() == Some('*') && self.peek_second_char() == Some('/')
                        {
                            self.advance_char();
                            self.advance_char();
                            depth -= 1;
                        } else {
                            self.advance_char();
                        }
                    }
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn next_token(&mut self) -> Result<Token, Diagnostic> {
        let start_pos = self.pos;
        let start_line = self.line;
        let start_col = self.column;

        let ch = self.advance_char().unwrap();

        let kind = match ch {
            '(' => TokenKind::LParen,
            ')' => TokenKind::RParen,
            '{' => TokenKind::LBrace,
            '}' => TokenKind::RBrace,
            '[' => TokenKind::LBracket,
            ']' => TokenKind::RBracket,
            ',' => TokenKind::Comma,
            ':' => {
                if self.match_char(':') {
                    TokenKind::ColonColon
                } else {
                    TokenKind::Colon
                }
            }
            ';' => TokenKind::Semicolon,
            '?' => TokenKind::Question,
            '#' => TokenKind::Hash,
            '$' => TokenKind::Dollar,
            '+' => {
                if self.match_char('=') {
                    TokenKind::PlusEq
                } else {
                    TokenKind::Plus
                }
            }
            '*' => {
                if self.match_char('=') {
                    TokenKind::StarEq
                } else {
                    TokenKind::Star
                }
            }
            '/' => {
                if self.match_char('=') {
                    TokenKind::SlashEq
                } else {
                    TokenKind::Slash
                }
            }
            '%' => {
                if self.match_char('=') {
                    TokenKind::PercentEq
                } else {
                    TokenKind::Percent
                }
            }
            '-' => {
                if self.match_char('>') {
                    TokenKind::Arrow
                } else if self.match_char('=') {
                    TokenKind::MinusEq
                } else {
                    TokenKind::Minus
                }
            }
            '=' => {
                if self.match_char('=') {
                    TokenKind::EqEq
                } else if self.match_char('>') {
                    TokenKind::FatArrow
                } else {
                    TokenKind::Eq
                }
            }
            '!' => {
                if self.match_char('=') {
                    TokenKind::BangEq
                } else {
                    TokenKind::Bang
                }
            }
            '<' => {
                if self.match_char('=') {
                    TokenKind::LtEq
                } else if self.match_char('<') {
                    TokenKind::Shl
                } else {
                    TokenKind::Lt
                }
            }
            '>' => {
                if self.match_char('=') {
                    TokenKind::GtEq
                } else if self.match_char('>') {
                    TokenKind::Shr
                } else {
                    TokenKind::Gt
                }
            }
            '&' => {
                if self.match_char('&') {
                    TokenKind::AmpAmp
                } else {
                    TokenKind::Amp
                }
            }
            '|' => {
                if self.match_char('|') {
                    TokenKind::PipePipe
                } else {
                    TokenKind::Pipe
                }
            }
            '^' => TokenKind::Caret,
            '~' => TokenKind::Tilde,
            '.' => {
                if self.match_char('.') {
                    if self.match_char('.') {
                        TokenKind::Ellipsis
                    } else {
                        TokenKind::DotDot
                    }
                } else {
                    TokenKind::Dot
                }
            }
            '\'' => self.lex_char(start_pos, start_line, start_col)?,
            '"' => self.lex_string(start_pos, start_line, start_col)?,
            'f' if self.peek_char() == Some('"') => {
                self.advance_char(); // consume opening '"'
                self.lex_fstring(start_pos, start_line, start_col)?
            }
            c if c.is_ascii_digit() => self.lex_number(start_pos, start_line, start_col, c)?,
            c if is_ident_start(c) => self.lex_ident(start_pos),
            other => {
                return Err(Diagnostic::error(
                    "E0001",
                    format!("unexpected character '{}'", other),
                    Some(Span::new(start_pos, self.pos, start_line, start_col)),
                ));
            }
        };

        self.after_dot = matches!(kind, TokenKind::Dot);

        Ok(Token {
            kind,
            span: Span::new(start_pos, self.pos, start_line, start_col),
        })
    }

    fn lex_char(
        &mut self,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Result<TokenKind, Diagnostic> {
        let ch = match self.peek_char() {
            None | Some('\n') => {
                return Err(Diagnostic::error(
                    "E0101",
                    "unterminated character literal",
                    Some(Span::new(start_pos, self.pos, start_line, start_col)),
                ));
            }
            Some('\'') => {
                self.advance_char();
                return Err(Diagnostic::error(
                    "E0101",
                    "empty character literal ''",
                    Some(Span::new(start_pos, self.pos, start_line, start_col)),
                ));
            }
            Some('\\') => {
                self.advance_char();
                let esc = self.advance_char().ok_or_else(|| {
                    Diagnostic::error(
                        "E0101",
                        "unterminated character literal after backslash",
                        Some(Span::new(start_pos, self.pos, start_line, start_col)),
                    )
                })?;
                match esc {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    '0' => '\0',
                    '\\' => '\\',
                    '\'' => '\'',
                    '"' => '"',
                    'u' => {
                        if !self.match_char('{') {
                            return Err(Diagnostic::error(
                                "E0101",
                                "expected '{' after '\\u' in character literal",
                                Some(Span::new(start_pos, self.pos, start_line, start_col)),
                            ));
                        }
                        let hex_start = self.pos;
                        while let Some(c) = self.peek_char() {
                            if c == '}' || c == '\'' || c == '\n' {
                                break;
                            }
                            self.advance_char();
                        }
                        let hex = &self.source[hex_start..self.pos];
                        if !self.match_char('}') {
                            return Err(Diagnostic::error(
                                "E0101",
                                "unterminated unicode escape in character literal; expected '}'",
                                Some(Span::new(start_pos, self.pos, start_line, start_col)),
                            ));
                        }
                        if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                            return Err(Diagnostic::error(
                                "E0101",
                                format!("invalid unicode escape '\\u{{{}}}' in character literal", hex),
                                Some(Span::new(start_pos, self.pos, start_line, start_col)),
                            ));
                        }
                        let code = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
                        match code {
                            Some(c) => c,
                            None => {
                                return Err(Diagnostic::error(
                                    "E0101",
                                    format!(
                                        "invalid unicode scalar value '\\u{{{}}}' in character literal",
                                        hex
                                    ),
                                    Some(Span::new(start_pos, self.pos, start_line, start_col)),
                                ));
                            }
                        }
                    }
                    other => {
                        return Err(Diagnostic::error(
                            "E0101",
                            format!("invalid escape sequence '\\{}' in character literal", other),
                            Some(Span::new(start_pos, self.pos, start_line, start_col)),
                        ));
                    }
                }
            }
            Some(c) => {
                self.advance_char();
                c
            }
        };

        match self.peek_char() {
            Some('\'') => {
                self.advance_char();
                Ok(TokenKind::Char(ch))
            }
            None | Some('\n') => Err(Diagnostic::error(
                "E0101",
                "unterminated character literal",
                Some(Span::new(start_pos, self.pos, start_line, start_col)),
            )),
            Some(_) => {
                while let Some(c) = self.peek_char() {
                    if c == '\n' {
                        break;
                    }
                    self.advance_char();
                    if c == '\'' {
                        break;
                    }
                }
                Err(Diagnostic::error(
                    "E0101",
                    "character literal may only contain a single Unicode scalar value",
                    Some(Span::new(start_pos, self.pos, start_line, start_col)),
                ))
            }
        }
    }

    fn lex_string(
        &mut self,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Result<TokenKind, Diagnostic> {
        let value = self.lex_string_body(start_pos, start_line, start_col)?;
        Ok(TokenKind::Str(value))
    }

    fn lex_fstring(
        &mut self,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Result<TokenKind, Diagnostic> {
        let value = self.lex_string_body(start_pos, start_line, start_col)?;
        Ok(TokenKind::FStr(value))
    }

    fn lex_string_body(
        &mut self,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Result<String, Diagnostic> {
        let mut value = String::new();
        while let Some(c) = self.peek_char() {
            match c {
                '"' => {
                    self.advance_char();
                    return Ok(value);
                }
                '\\' => {
                    self.advance_char();
                    let esc = self.advance_char().ok_or_else(|| {
                        Diagnostic::error(
                            "E0003",
                            "unterminated string literal after backslash",
                            Some(Span::new(start_pos, self.pos, start_line, start_col)),
                        )
                    })?;
                    match esc {
                        'n' => value.push('\n'),
                        'r' => value.push('\r'),
                        't' => value.push('\t'),
                        '0' => value.push('\0'),
                        '\\' => value.push('\\'),
                        '"' => value.push('"'),
                        other => {
                            return Err(Diagnostic::error(
                                "E0004",
                                format!("invalid escape sequence '\\{}'", other),
                                Some(Span::new(start_pos, self.pos, start_line, start_col)),
                            ));
                        }
                    }
                }
                '\n' => {
                    return Err(Diagnostic::error(
                        "E0003",
                        "unterminated string literal",
                        Some(Span::new(start_pos, self.pos, start_line, start_col)),
                    ));
                }
                _ => {
                    value.push(c);
                    self.advance_char();
                }
            }
        }
        Err(Diagnostic::error(
            "E0003",
            "unterminated string literal",
            Some(Span::new(start_pos, self.pos, start_line, start_col)),
        ))
    }

    fn lex_number(
        &mut self,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
        first: char,
    ) -> Result<TokenKind, Diagnostic> {
        // Hex (0x...) or binary (0b...)
        if first == '0' {
            if matches!(self.peek_char(), Some('x' | 'X')) {
                self.advance_char();
                let digits_start = self.pos;
                while matches!(self.peek_char(), Some(c) if c.is_ascii_hexdigit() || c == '_') {
                    self.advance_char();
                }
                let raw: String = self.source[digits_start..self.pos]
                    .chars()
                    .filter(|&c| c != '_')
                    .collect();
                if raw.is_empty() {
                    return Err(Diagnostic::error(
                        "E0005",
                        "expected hexadecimal digits after '0x'",
                        Some(Span::new(start_pos, self.pos, start_line, start_col)),
                    ));
                }
                let val = i64::from_str_radix(&raw, 16).map_err(|_| {
                    Diagnostic::error(
                        "E0005",
                        format!("hexadecimal integer literal out of range: 0x{}", raw),
                        Some(Span::new(start_pos, self.pos, start_line, start_col)),
                    )
                })?;
                return Ok(TokenKind::Int(val));
            } else if matches!(self.peek_char(), Some('b' | 'B')) {
                self.advance_char();
                let digits_start = self.pos;
                while matches!(self.peek_char(), Some('0' | '1' | '_')) {
                    self.advance_char();
                }
                let raw: String = self.source[digits_start..self.pos]
                    .chars()
                    .filter(|&c| c != '_')
                    .collect();
                if raw.is_empty() {
                    return Err(Diagnostic::error(
                        "E0005",
                        "expected binary digits after '0b'",
                        Some(Span::new(start_pos, self.pos, start_line, start_col)),
                    ));
                }
                let val = i64::from_str_radix(&raw, 2).map_err(|_| {
                    Diagnostic::error(
                        "E0005",
                        format!("binary integer literal out of range: 0b{}", raw),
                        Some(Span::new(start_pos, self.pos, start_line, start_col)),
                    )
                })?;
                return Ok(TokenKind::Int(val));
            }
        }

        while matches!(self.peek_char(), Some(c) if c.is_ascii_digit() || c == '_') {
            self.advance_char();
        }

        // Check for float decimal point (must be followed by a digit, not `..`, method call, or tuple index chain)
        let mut is_float = false;
        if !self.after_dot
            && self.peek_char() == Some('.')
            && matches!(self.peek_second_char(), Some(c) if c.is_ascii_digit())
        {
            is_float = true;
            self.advance_char();
            while matches!(self.peek_char(), Some(c) if c.is_ascii_digit() || c == '_') {
                self.advance_char();
            }
        }

        // Check for scientific notation exponent (e.g., 1.0e-15, 2.5e3, 1E+6, 1e5)
        if !self.after_dot && matches!(self.peek_char(), Some('e' | 'E')) {
            is_float = true;
            self.advance_char();
            if matches!(self.peek_char(), Some('+' | '-')) {
                self.advance_char();
            }
            let exp_start = self.pos;
            while matches!(self.peek_char(), Some(c) if c.is_ascii_digit() || c == '_') {
                self.advance_char();
            }
            let has_digit = self.source[exp_start..self.pos]
                .bytes()
                .any(|b| b.is_ascii_digit());
            if !has_digit {
                return Err(Diagnostic::error(
                    "E0001",
                    "expected at least one digit in floating-point exponent",
                    Some(Span::new(start_pos, self.pos, start_line, start_col)),
                ));
            }
        }

        let cleaned: String = self.source[start_pos..self.pos]
            .chars()
            .filter(|&c| c != '_')
            .collect();

        if is_float {
            let val = cleaned.parse::<f64>().map_err(|_| {
                Diagnostic::error(
                    "E0005",
                    format!("invalid floating-point literal '{}'", cleaned),
                    Some(Span::new(start_pos, self.pos, start_line, start_col)),
                )
            })?;
            Ok(TokenKind::Float(val))
        } else {
            let val = cleaned.parse::<i64>().map_err(|_| {
                Diagnostic::error(
                    "E0005",
                    format!("integer literal out of 64-bit range: '{}'", cleaned),
                    Some(Span::new(start_pos, self.pos, start_line, start_col)),
                )
            })?;
            Ok(TokenKind::Int(val))
        }
    }

    fn lex_ident(&mut self, start_pos: usize) -> TokenKind {
        while matches!(self.peek_char(), Some(c) if is_ident_continue(c)) {
            self.advance_char();
        }
        let text = &self.source[start_pos..self.pos];
        match text {
            "fn" => TokenKind::Fn,
            "let" => TokenKind::Let,
            "var" => TokenKind::Var,
            "mut" => TokenKind::Mut,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "while" => TokenKind::While,
            "loop" => TokenKind::Loop,
            "for" => TokenKind::For,
            "in" => TokenKind::In,
            "return" => TokenKind::Return,
            "break" => TokenKind::Break,
            "continue" => TokenKind::Continue,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "null" | "nil" => TokenKind::Null,
            "type" => TokenKind::Type,
            "struct" => TokenKind::Struct,
            "enum" => TokenKind::Enum,
            "match" => TokenKind::Match,
            "trait" => TokenKind::Trait,
            "impl" => TokenKind::Impl,
            "actor" => TokenKind::Actor,
            "spawn" => TokenKind::Spawn,
            "async" => TokenKind::Async,
            "await" => TokenKind::Await,
            "extern" => TokenKind::Extern,
            "unsafe" => TokenKind::Unsafe,
            "ui" => TokenKind::Ui,
            "import" => TokenKind::Import,
            "pub" => TokenKind::Pub,
            "const" => TokenKind::Const,
            "as" => TokenKind::As,
            "self" => TokenKind::SelfValue,
            _ => TokenKind::Ident(text.to_string()),
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Returns the canonical variant label for a [`TokenKind`].
pub fn token_kind_label(kind: &TokenKind) -> &'static str {
    match kind {
        TokenKind::Fn => "Fn",
        TokenKind::Let => "Let",
        TokenKind::Var => "Var",
        TokenKind::Mut => "Mut",
        TokenKind::If => "If",
        TokenKind::Else => "Else",
        TokenKind::While => "While",
        TokenKind::Loop => "Loop",
        TokenKind::For => "For",
        TokenKind::In => "In",
        TokenKind::Return => "Return",
        TokenKind::Break => "Break",
        TokenKind::Continue => "Continue",
        TokenKind::True => "True",
        TokenKind::False => "False",
        TokenKind::Null => "Null",
        TokenKind::Type => "Type",
        TokenKind::Struct => "Struct",
        TokenKind::Enum => "Enum",
        TokenKind::Match => "Match",
        TokenKind::Trait => "Trait",
        TokenKind::Impl => "Impl",
        TokenKind::Actor => "Actor",
        TokenKind::Spawn => "Spawn",
        TokenKind::Async => "Async",
        TokenKind::Await => "Await",
        TokenKind::Extern => "Extern",
        TokenKind::Unsafe => "Unsafe",
        TokenKind::Ui => "Ui",
        TokenKind::Import => "Import",
        TokenKind::Pub => "Pub",
        TokenKind::Const => "Const",
        TokenKind::As => "As",
        TokenKind::SelfValue => "SelfValue",
        TokenKind::Ident(_) => "Ident",
        TokenKind::Int(_) => "Int",
        TokenKind::Float(_) => "Float",
        TokenKind::Char(_) => "Char",
        TokenKind::Str(_) => "Str",
        TokenKind::FStr(_) => "FStr",
        TokenKind::Plus => "Plus",
        TokenKind::PlusEq => "PlusEq",
        TokenKind::Minus => "Minus",
        TokenKind::MinusEq => "MinusEq",
        TokenKind::Star => "Star",
        TokenKind::StarEq => "StarEq",
        TokenKind::Slash => "Slash",
        TokenKind::SlashEq => "SlashEq",
        TokenKind::Percent => "Percent",
        TokenKind::PercentEq => "PercentEq",
        TokenKind::Eq => "Eq",
        TokenKind::EqEq => "EqEq",
        TokenKind::Bang => "Bang",
        TokenKind::BangEq => "BangEq",
        TokenKind::Lt => "Lt",
        TokenKind::LtEq => "LtEq",
        TokenKind::Gt => "Gt",
        TokenKind::GtEq => "GtEq",
        TokenKind::Amp => "Amp",
        TokenKind::AmpAmp => "AmpAmp",
        TokenKind::Pipe => "Pipe",
        TokenKind::PipePipe => "PipePipe",
        TokenKind::Caret => "Caret",
        TokenKind::Tilde => "Tilde",
        TokenKind::Shl => "Shl",
        TokenKind::Shr => "Shr",
        TokenKind::Arrow => "Arrow",
        TokenKind::FatArrow => "FatArrow",
        TokenKind::ColonColon => "ColonColon",
        TokenKind::LParen => "LParen",
        TokenKind::RParen => "RParen",
        TokenKind::LBrace => "LBrace",
        TokenKind::RBrace => "RBrace",
        TokenKind::LBracket => "LBracket",
        TokenKind::RBracket => "RBracket",
        TokenKind::Comma => "Comma",
        TokenKind::Colon => "Colon",
        TokenKind::Semicolon => "Semicolon",
        TokenKind::Dot => "Dot",
        TokenKind::DotDot => "DotDot",
        TokenKind::Ellipsis => "Ellipsis",
        TokenKind::Question => "Question",
        TokenKind::Hash => "Hash",
        TokenKind::Dollar => "Dollar",
        TokenKind::Eof => "Eof",
    }
}

/// Returns the JSON representation of a token's payload (`null` for tokens without payload).
pub fn token_value_json(kind: &TokenKind) -> serde_json::Value {
    match kind {
        TokenKind::Ident(s) | TokenKind::Str(s) | TokenKind::FStr(s) => {
            serde_json::Value::String(s.clone())
        }
        TokenKind::Int(v) => serde_json::json!(v),
        TokenKind::Float(v) => serde_json::Number::from_f64(*v)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(v.to_string())),
        TokenKind::Char(c) => serde_json::Value::String(c.to_string()),
        _ => serde_json::Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_utf8_comments_and_crlf() {
        let src = "// Comentario con acentos: áéíóú — 🚀\r\nfn main() -> i32 {\r\n    let x = true;\r\n    return 0;\r\n}\r\n";
        let tokens = Lexer::new(src).tokenize().expect("lex should succeed");
        assert_eq!(tokens[0].kind, TokenKind::Fn);
        assert_eq!(tokens[1].kind, TokenKind::Ident("main".into()));
        assert_eq!(tokens[4].kind, TokenKind::Arrow);
        assert_eq!(tokens[5].kind, TokenKind::Ident("i32".into()));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::True));
        assert_eq!(tokens.last().unwrap().kind, TokenKind::Eof);
    }

    #[test]
    fn test_unterminated_string_errors() {
        let src = "fn main() { let s = \"unterminated; }";
        let err = Lexer::new(src).tokenize().unwrap_err();
        assert_eq!(err.code, "E0003");
    }

    #[test]
    fn test_invalid_char_errors() {
        let src = "fn main() { let x = @; }";
        let err = Lexer::new(src).tokenize().unwrap_err();
        assert_eq!(err.code, "E0001");
    }

    #[test]
    fn test_numbers_and_ranges() {
        let src = "0xFF 0b1010 3.14 0..10 ...";
        let tokens = Lexer::new(src).tokenize().unwrap();
        assert_eq!(tokens[0].kind, TokenKind::Int(255));
        assert_eq!(tokens[1].kind, TokenKind::Int(10));
        assert_eq!(tokens[2].kind, TokenKind::Float(3.14));
        assert_eq!(tokens[3].kind, TokenKind::Int(0));
        assert_eq!(tokens[4].kind, TokenKind::DotDot);
        assert_eq!(tokens[5].kind, TokenKind::Int(10));
        assert_eq!(tokens[6].kind, TokenKind::Ellipsis);
    }

    #[test]
    fn test_hash_attribute_tokens() {
        let src = r#"#[cfg(feature = "extra")]"#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        assert_eq!(tokens[0].kind, TokenKind::Hash);
        assert_eq!(tokens[1].kind, TokenKind::LBracket);
        assert_eq!(tokens[2].kind, TokenKind::Ident("cfg".into()));
        assert_eq!(tokens[3].kind, TokenKind::LParen);
        assert_eq!(tokens[4].kind, TokenKind::Ident("feature".into()));
        assert_eq!(tokens[5].kind, TokenKind::Eq);
        assert_eq!(tokens[6].kind, TokenKind::Str("extra".into()));
        assert_eq!(tokens[7].kind, TokenKind::RParen);
        assert_eq!(tokens[8].kind, TokenKind::RBracket);
    }

    #[test]
    fn test_scientific_notation_floats() {
        let src = "1.0e-15 2.5e3 1E+6 1e5 t.0.1";
        let tokens = Lexer::new(src).tokenize().unwrap();
        assert_eq!(tokens[0].kind, TokenKind::Float(1.0e-15));
        assert_eq!(tokens[1].kind, TokenKind::Float(2.5e3));
        assert_eq!(tokens[2].kind, TokenKind::Float(1E+6));
        assert_eq!(tokens[3].kind, TokenKind::Float(1e5));
        assert_eq!(tokens[4].kind, TokenKind::Ident("t".into()));
        assert_eq!(tokens[5].kind, TokenKind::Dot);
        assert_eq!(tokens[6].kind, TokenKind::Int(0));
        assert_eq!(tokens[7].kind, TokenKind::Dot);
        assert_eq!(tokens[8].kind, TokenKind::Int(1));
        assert_eq!(tokens[9].kind, TokenKind::Eof);

        let err = Lexer::new("1e").tokenize().unwrap_err();
        assert_eq!(err.code, "E0001");
    }

    #[test]
    fn test_loop_keyword_and_char_literals() {
        let src = r"loop 'a' '\n' '\r' '\t' '\\' '\'' '\0' '\u{2764}'";
        let tokens = Lexer::new(src).tokenize().unwrap();
        assert_eq!(tokens[0].kind, TokenKind::Loop);
        assert_eq!(tokens[1].kind, TokenKind::Char('a'));
        assert_eq!(tokens[2].kind, TokenKind::Char('\n'));
        assert_eq!(tokens[3].kind, TokenKind::Char('\r'));
        assert_eq!(tokens[4].kind, TokenKind::Char('\t'));
        assert_eq!(tokens[5].kind, TokenKind::Char('\\'));
        assert_eq!(tokens[6].kind, TokenKind::Char('\''));
        assert_eq!(tokens[7].kind, TokenKind::Char('\0'));
        assert_eq!(tokens[8].kind, TokenKind::Char('\u{2764}'));

        for bad in ["''", "'ab'", "'\\u{D800}'", "'\\u{110000}'", "'\\u{}'"] {
            let err = Lexer::new(bad).tokenize().unwrap_err();
            assert_eq!(err.code, "E0101", "expected E0101 for {bad}, got {err:?}");
        }
    }
}
