use std::fmt;

use crate::catalog::node_name::is_uuid_bytes;
use crate::catalog::string_escape::decode_escape;
use crate::catalog::{Value, parse_tensor_args};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub col: usize,
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(line: usize, col: usize, start: usize, end: usize) -> Self {
        Self {
            line,
            col,
            start,
            end,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Keywords
    Explain,
    Analyze,
    Match,
    Where,
    Order,
    By,
    Return,
    Distinct,
    Limit,
    Offset,
    Asc,
    Desc,
    And,
    Or,
    Not,
    Is,
    Null,
    True,
    False,
    As,
    Let,
    Set,
    Delete,
    Detach,
    Insert,
    Remove,
    Count,
    Sum,
    Avg,
    Min,
    Max,
    Collect,
    Group,
    Having,
    Optional,
    Union,
    All,
    Exists,

    // Identifiers & Variables
    Variable(String),
    Parameter(String),
    Ident(String),
    Label(String),
    PropertyKey(String),

    // Literals
    Integer(i64),
    /// Unsigned literal `9223372036854775808` (`|i64::MIN|`), valid only when immediately negated.
    IntMinMagnitude,
    Float(f64),
    String(String),
    Hex(String),
    Uuid(String),
    /// A whole `tensor([...], TYPE)` literal.
    Tensor(Value),

    // Punctuation & Operators
    LPar,
    RPar,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Colon,
    Dot,
    At,
    Semicolon,
    Star,
    Plus,
    Minus,
    Slash,
    Percent,
    Pipe,
    Caret,

    // Comparison Operators
    Eq,
    Neq,
    Lt,
    Gt,
    Lte,
    Gte,

    // Graph Edge Arrows
    ArrowRight,         // ->
    ArrowLeft,          // <-
    DashBracket,        // -[
    BracketDash,        // ]-
    BracketRightArrow,  // ]->
    LeftArrowBracket,   // <-[
    EqBracket,          // =[
    BracketEqArrow,     // ]=>
    LeftArrowEqBracket, // <=[
    BracketEq,          // ]=

    Eof,
}

impl fmt::Display for TokenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Explain => write!(f, "EXPLAIN"),
            Self::Analyze => write!(f, "ANALYZE"),
            Self::Match => write!(f, "MATCH"),
            Self::Where => write!(f, "WHERE"),
            Self::Order => write!(f, "ORDER"),
            Self::By => write!(f, "BY"),
            Self::Return => write!(f, "RETURN"),
            Self::Distinct => write!(f, "DISTINCT"),
            Self::Limit => write!(f, "LIMIT"),
            Self::Offset => write!(f, "OFFSET"),
            Self::Asc => write!(f, "ASC"),
            Self::Desc => write!(f, "DESC"),
            Self::And => write!(f, "AND"),
            Self::Or => write!(f, "OR"),
            Self::Not => write!(f, "NOT"),
            Self::Is => write!(f, "IS"),
            Self::Null => write!(f, "NULL"),
            Self::True => write!(f, "true"),
            Self::False => write!(f, "false"),
            Self::As => write!(f, "AS"),
            Self::Let => write!(f, "LET"),
            Self::Set => write!(f, "SET"),
            Self::Delete => write!(f, "DELETE"),
            Self::Detach => write!(f, "DETACH"),
            Self::Insert => write!(f, "INSERT"),
            Self::Remove => write!(f, "REMOVE"),
            Self::Count => write!(f, "COUNT"),
            Self::Sum => write!(f, "SUM"),
            Self::Avg => write!(f, "AVG"),
            Self::Min => write!(f, "MIN"),
            Self::Max => write!(f, "MAX"),
            Self::Collect => write!(f, "COLLECT"),
            Self::Group => write!(f, "GROUP"),
            Self::Having => write!(f, "HAVING"),
            Self::Optional => write!(f, "OPTIONAL"),
            Self::Union => write!(f, "UNION"),
            Self::All => write!(f, "ALL"),
            Self::Exists => write!(f, "EXISTS"),
            Self::Variable(v) => write!(f, "?{}", v),
            Self::Parameter(p) => write!(f, "${}", p),
            Self::Ident(i) => write!(f, "{}", i),
            Self::Label(l) => write!(f, ":{}", l),
            Self::PropertyKey(k) => write!(f, ".{}", k),
            Self::Integer(i) => write!(f, "{}", i),
            Self::IntMinMagnitude => write!(f, "9223372036854775808"),
            Self::Float(fl) => write!(f, "{}", fl),
            Self::String(s) => write!(f, "\"{}\"", s),
            Self::Hex(h) => write!(f, "{}", h),
            Self::Uuid(u) => write!(f, "{}", u),
            Self::Tensor(v) => write!(f, "{}", v),
            Self::LPar => write!(f, "("),
            Self::RPar => write!(f, ")"),
            Self::LBracket => write!(f, "["),
            Self::RBracket => write!(f, "]"),
            Self::LBrace => write!(f, "{{"),
            Self::RBrace => write!(f, "}}"),
            Self::Comma => write!(f, ","),
            Self::Colon => write!(f, ":"),
            Self::Dot => write!(f, "."),
            Self::At => write!(f, "@"),
            Self::Semicolon => write!(f, ";"),
            Self::Star => write!(f, "*"),
            Self::Plus => write!(f, "+"),
            Self::Minus => write!(f, "-"),
            Self::Slash => write!(f, "/"),
            Self::Percent => write!(f, "%"),
            Self::Pipe => write!(f, "|"),
            Self::Caret => write!(f, "^"),
            Self::Eq => write!(f, "=="),
            Self::Neq => write!(f, "!="),
            Self::Lt => write!(f, "<"),
            Self::Gt => write!(f, ">"),
            Self::Lte => write!(f, "<="),
            Self::Gte => write!(f, ">="),
            Self::ArrowRight => write!(f, "->"),
            Self::ArrowLeft => write!(f, "<-"),
            Self::DashBracket => write!(f, "-["),
            Self::BracketDash => write!(f, "]-"),
            Self::BracketRightArrow => write!(f, "]->"),
            Self::LeftArrowBracket => write!(f, "<-["),
            Self::EqBracket => write!(f, "=["),
            Self::BracketEqArrow => write!(f, "]=>"),
            Self::LeftArrowEqBracket => write!(f, "<=["),
            Self::BracketEq => write!(f, "]="),
            Self::Eof => write!(f, "<EOF>"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

impl Token {
    pub fn new(kind: TokenKind, span: Span) -> Self {
        Self { kind, span }
    }
}

pub struct Lexer<'a> {
    input: &'a str,
    chars: Vec<(usize, char)>,
    pos: usize,
    line: usize,
    col: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(input: &'a str) -> Self {
        let chars: Vec<(usize, char)> = input.char_indices().collect();
        Self {
            input,
            chars,
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).map(|(_, c)| *c)
    }

    fn peek_next(&self) -> Option<char> {
        self.chars.get(self.pos + 1).map(|(_, c)| *c)
    }

    fn peek_n(&self, n: usize) -> Option<char> {
        self.chars.get(self.pos + n).map(|(_, c)| *c)
    }

    fn advance(&mut self) -> Option<char> {
        if let Some((_, c)) = self.chars.get(self.pos) {
            self.pos += 1;
            if *c == '\n' {
                self.line += 1;
                self.col = 1;
            } else {
                self.col += 1;
            }
            Some(*c)
        } else {
            None
        }
    }

    fn current_byte_pos(&self) -> usize {
        self.chars
            .get(self.pos)
            .map(|(b, _)| *b)
            .unwrap_or(self.input.len())
    }

    fn skip_whitespace_and_comments(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.advance();
            } else if c == '/' && self.peek_next() == Some('/') {
                // Line comment
                self.advance();
                self.advance();
                while let Some(c) = self.peek() {
                    self.advance();
                    if c == '\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    pub fn next_token(&mut self) -> Result<Token, String> {
        self.skip_whitespace_and_comments();

        let start_pos = self.current_byte_pos();
        let start_line = self.line;
        let start_col = self.col;

        let Some(c) = self.peek() else {
            return Ok(Token::new(
                TokenKind::Eof,
                Span::new(start_line, start_col, start_pos, start_pos),
            ));
        };

        // Multi-character operator detection (Arrows, comparison operators)
        if c == '<' {
            if self.peek_next() == Some('-') && self.peek_n(2) == Some('[') {
                self.advance();
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::LeftArrowBracket,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else if self.peek_next() == Some('-') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::ArrowLeft,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else if self.peek_next() == Some('=') && self.peek_n(2) == Some('[') {
                self.advance();
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::LeftArrowEqBracket,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else if self.peek_next() == Some('=') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Lte,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else if self.peek_next() == Some('>') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Neq,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Lt,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
        }

        if c == '-' {
            if self.peek_next() == Some('[') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::DashBracket,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else if self.peek_next() == Some('>') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::ArrowRight,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Minus,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
        }

        if c == ']' {
            if self.peek_next() == Some('-') && self.peek_n(2) == Some('>') {
                self.advance();
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::BracketRightArrow,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else if self.peek_next() == Some('=') && self.peek_n(2) == Some('>') {
                self.advance();
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::BracketEqArrow,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else if self.peek_next() == Some('=') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::BracketEq,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else if self.peek_next() == Some('-') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::BracketDash,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::RBracket,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
        }

        if c == '>' {
            if self.peek_next() == Some('=') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Gte,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Gt,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
        }

        if c == '=' {
            if self.peek_next() == Some('[') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::EqBracket,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else if self.peek_next() == Some('=') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Eq,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else {
                // In Cypher/SQL, '=' can mean equality in WHERE or assignment in SET
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Eq,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
        }

        if c == '!' {
            if self.peek_next() == Some('=') {
                self.advance();
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Neq,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else {
                return Err(format!(
                    "Unexpected character '!' at line {}, col {}",
                    self.line, self.col
                ));
            }
        }

        // Variable `?var`
        if c == '?' {
            self.advance(); // consume '?'
            let mut name = String::new();
            while let Some(ch) = self.peek() {
                if ch.is_alphanumeric() || ch == '_' {
                    name.push(ch);
                    self.advance();
                } else {
                    break;
                }
            }
            let end = self.current_byte_pos();
            return Ok(Token::new(
                TokenKind::Variable(name),
                Span::new(start_line, start_col, start_pos, end),
            ));
        }

        // Query parameter `$param`
        if c == '$' {
            self.advance(); // consume '$'
            let Some(first) = self.peek() else {
                return Err(format!(
                    "Expected parameter identifier after '$' at line {}, col {}",
                    start_line, start_col
                ));
            };
            if !(first.is_alphabetic() || first == '_') {
                return Err(format!(
                    "Invalid parameter name after '$' at line {}, col {}: must start with a letter or '_'",
                    start_line, start_col
                ));
            }
            let mut name = String::new();
            while let Some(ch) = self.peek() {
                if ch.is_alphanumeric() || ch == '_' {
                    name.push(ch);
                    self.advance();
                } else {
                    break;
                }
            }
            let end = self.current_byte_pos();
            return Ok(Token::new(
                TokenKind::Parameter(name),
                Span::new(start_line, start_col, start_pos, end),
            ));
        }

        // Label `:LabelName`
        if c == ':' {
            if let Some(next) = self.peek_next()
                && (next.is_alphabetic() || next == '_')
            {
                self.advance(); // consume ':'
                let mut name = String::new();
                while let Some(ch) = self.peek() {
                    if ch.is_alphanumeric() || ch == '_' {
                        name.push(ch);
                        self.advance();
                    } else {
                        break;
                    }
                }
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Label(name),
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            self.advance();
            let end = self.current_byte_pos();
            return Ok(Token::new(
                TokenKind::Colon,
                Span::new(start_line, start_col, start_pos, end),
            ));
        }

        // Property access `.key`
        if c == '.' {
            if let Some(next) = self.peek_next()
                && (next.is_alphabetic() || next == '_')
            {
                self.advance(); // consume '.'
                let mut name = String::new();
                while let Some(ch) = self.peek() {
                    if ch.is_alphanumeric() || ch == '_' {
                        name.push(ch);
                        self.advance();
                    } else {
                        break;
                    }
                }
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::PropertyKey(name),
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            self.advance();
            let end = self.current_byte_pos();
            return Ok(Token::new(
                TokenKind::Dot,
                Span::new(start_line, start_col, start_pos, end),
            ));
        }

        if c == '@' {
            self.advance();
            let end = self.current_byte_pos();
            return Ok(Token::new(
                TokenKind::At,
                Span::new(start_line, start_col, start_pos, end),
            ));
        }

        // String literals `"..."` or `'...'`
        if c == '"' || c == '\'' {
            return self.scan_string(c);
        }

        // Raw string literals `r"..."`, `r'...'`, `r#"..."#`, `r#'...'#` (and uppercase `R`)
        if (c == 'r' || c == 'R')
            && let Some(raw_res) = self.try_scan_raw_string()
        {
            return raw_res;
        }

        // UUID literals `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` (can start with 0-9 or a-f/A-F)
        if c.is_ascii_hexdigit()
            && let Some(uuid_tok) = self.try_scan_uuid()
        {
            return Ok(uuid_tok);
        }

        // Hex literals `0x...` / `0X...` and Numbers
        if c.is_ascii_digit() {
            if c == '0' && matches!(self.peek_next(), Some('x' | 'X')) {
                return self.scan_hex();
            }
            return self.scan_number();
        }

        // Single punctuation symbols
        match c {
            '(' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::LPar,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            ')' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::RPar,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            '[' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::LBracket,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            '{' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::LBrace,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            '}' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::RBrace,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            '|' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Pipe,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            '^' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Caret,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            ',' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Comma,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            ';' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Semicolon,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            '*' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Star,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            '+' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Plus,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            '/' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Slash,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            '%' => {
                self.advance();
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::Percent,
                    Span::new(start_line, start_col, start_pos, end),
                ));
            }
            _ => {}
        }

        // Identifiers & Keywords
        if c.is_alphabetic() || c == '_' {
            let mut text = String::new();
            while let Some(ch) = self.peek() {
                if ch.is_alphanumeric() || ch == '_' {
                    text.push(ch);
                    self.advance();
                } else {
                    break;
                }
            }
            if text.eq_ignore_ascii_case("tensor")
                && let Some(args_start) = self.tensor_args_start()
            {
                return self.scan_tensor_args(args_start, start_line, start_col, start_pos);
            }
            let end = self.current_byte_pos();

            let kind = match text.to_uppercase().as_str() {
                "EXPLAIN" => TokenKind::Explain,
                "ANALYZE" => TokenKind::Analyze,
                "MATCH" => TokenKind::Match,
                "WHERE" => TokenKind::Where,
                "ORDER" => TokenKind::Order,
                "BY" => TokenKind::By,
                "RETURN" => TokenKind::Return,
                "DISTINCT" => TokenKind::Distinct,
                "LIMIT" => TokenKind::Limit,
                "OFFSET" => TokenKind::Offset,
                "ASC" => TokenKind::Asc,
                "DESC" => TokenKind::Desc,
                "AND" => TokenKind::And,
                "OR" => TokenKind::Or,
                "NOT" => TokenKind::Not,
                "IS" => TokenKind::Is,
                "NULL" => TokenKind::Null,
                "TRUE" => TokenKind::True,
                "FALSE" => TokenKind::False,
                "AS" => TokenKind::As,
                "LET" => TokenKind::Let,
                "SET" => TokenKind::Set,
                "DELETE" => TokenKind::Delete,
                "DETACH" => TokenKind::Detach,
                "INSERT" => TokenKind::Insert,
                "REMOVE" => TokenKind::Remove,
                "COUNT" => TokenKind::Count,
                "SUM" => TokenKind::Sum,
                "AVG" => TokenKind::Avg,
                "MIN" => TokenKind::Min,
                "MAX" => TokenKind::Max,
                "COLLECT" => TokenKind::Collect,
                "GROUP" => TokenKind::Group,
                "HAVING" => TokenKind::Having,
                "OPTIONAL" => TokenKind::Optional,
                "UNION" => TokenKind::Union,
                "ALL" => TokenKind::All,
                "EXISTS" => TokenKind::Exists,
                _ => TokenKind::Ident(text),
            };

            return Ok(Token::new(
                kind,
                Span::new(start_line, start_col, start_pos, end),
            ));
        }

        Err(format!(
            "Unexpected character '{}' at line {}, col {}",
            c, start_line, start_col
        ))
    }

    /// After the word `tensor`: the position just past `(` if a list follows it.
    fn tensor_args_start(&self) -> Option<usize> {
        let skip_ws = |mut i: usize| {
            while self.chars.get(i).is_some_and(|(_, c)| c.is_whitespace()) {
                i += 1;
            }
            i
        };
        let open = skip_ws(self.pos);
        if self.chars.get(open)?.1 != '(' {
            return None;
        }
        (self.chars.get(skip_ws(open + 1))?.1 == '[').then_some(open + 1)
    }

    /// Scans the rest of a `tensor([...], TYPE)` literal, whose arguments start at `args_start`.
    fn scan_tensor_args(
        &mut self,
        args_start: usize,
        line: usize,
        col: usize,
        start: usize,
    ) -> Result<Token, String> {
        while self.pos < args_start {
            self.advance();
        }
        let raw_start = self.current_byte_pos();
        while self.peek().is_some_and(|c| c != ')') {
            self.advance();
        }
        let raw = &self.input[raw_start..self.current_byte_pos()];
        if self.advance().is_none() {
            return Err(format!(
                "Unterminated tensor literal: expected ')' at line {}, col {}",
                line, col
            ));
        }
        let tensor = parse_tensor_args(raw).map_err(|msg| {
            format!(
                "Invalid tensor literal: {} at line {}, col {}",
                msg, line, col
            )
        })?;
        Ok(Token::new(
            TokenKind::Tensor(Value::Tensor(tensor)),
            Span::new(line, col, start, self.current_byte_pos()),
        ))
    }

    fn scan_string(&mut self, quote: char) -> Result<Token, String> {
        let start_pos = self.current_byte_pos();
        let start_line = self.line;
        let start_col = self.col;

        self.advance(); // consume opening quote
        let mut text = String::new();

        while let Some(c) = self.peek() {
            if c == quote {
                self.advance(); // consume closing quote
                let end = self.current_byte_pos();
                return Ok(Token::new(
                    TokenKind::String(text),
                    Span::new(start_line, start_col, start_pos, end),
                ));
            } else if c == '\\' {
                self.advance();
                match self.advance() {
                    None | Some('\n' | '\r') => {
                        return Err("Unterminated string escape".to_string());
                    }
                    Some(esc) => match decode_escape(esc) {
                        Some(decoded) => text.push(decoded),
                        None => {
                            text.push('\\');
                            text.push(esc);
                        }
                    },
                }
            } else {
                text.push(c);
                self.advance();
            }
        }

        Err("Unterminated string literal".to_string())
    }

    fn try_scan_raw_string(&mut self) -> Option<Result<Token, String>> {
        let mut offset = 1usize; // skip leading 'r' / 'R'
        let mut hash_count = 0usize;
        while self.peek_n(offset) == Some('#') {
            hash_count += 1;
            offset += 1;
        }
        let quote = match self.peek_n(offset) {
            Some(q @ ('"' | '\'')) => q,
            _ => return None,
        };

        let start_pos = self.current_byte_pos();
        let start_line = self.line;
        let start_col = self.col;

        for _ in 0..=offset {
            self.advance();
        }

        let mut text = String::new();
        while let Some(c) = self.peek() {
            if c == quote {
                let mut hashes_match = true;
                for i in 1..=hash_count {
                    if self.peek_n(i) != Some('#') {
                        hashes_match = false;
                        break;
                    }
                }
                if hashes_match {
                    for _ in 0..=hash_count {
                        self.advance();
                    }
                    let end = self.current_byte_pos();
                    return Some(Ok(Token::new(
                        TokenKind::String(text),
                        Span::new(start_line, start_col, start_pos, end),
                    )));
                }
            }
            text.push(c);
            self.advance();
        }

        Some(Err(format!(
            "Unterminated raw string literal at line {}, col {}",
            start_line, start_col
        )))
    }

    fn try_scan_uuid(&mut self) -> Option<Token> {
        let start_pos = self.current_byte_pos();
        let start_line = self.line;
        let start_col = self.col;

        let bytes = self.input.as_bytes();
        let candidate_bytes = bytes.get(start_pos..start_pos + 36)?;
        if !is_uuid_bytes(candidate_bytes) {
            return None;
        }
        if let Some(&next) = bytes.get(start_pos + 36) {
            if next.is_ascii_alphanumeric() || next == b'_' {
                return None;
            }
            if next == b'-' && bytes.get(start_pos + 37) != Some(&b'>') {
                return None;
            }
        }

        // Safe to slice because all 36 bytes are verified ASCII
        let text = self.input[start_pos..start_pos + 36].to_string();
        for _ in 0..36 {
            self.advance();
        }
        let end = self.current_byte_pos();
        Some(Token::new(
            TokenKind::Uuid(text),
            Span::new(start_line, start_col, start_pos, end),
        ))
    }

    fn scan_hex(&mut self) -> Result<Token, String> {
        let start_pos = self.current_byte_pos();
        let start_line = self.line;
        let start_col = self.col;

        self.advance(); // '0'
        self.advance(); // 'x' or 'X'

        let mut hex = String::from("0x");
        let mut all_valid = true;
        let mut digit_count = 0usize;

        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == '_' {
                if !c.is_ascii_hexdigit() {
                    all_valid = false;
                }
                hex.push(c);
                digit_count += 1;
                self.advance();
            } else {
                break;
            }
        }

        if digit_count == 0 || !all_valid {
            return Err(format!(
                "Invalid hex literal '{}' at line {}, col {}",
                hex, start_line, start_col
            ));
        }

        let end = self.current_byte_pos();
        Ok(Token::new(
            TokenKind::Hex(hex),
            Span::new(start_line, start_col, start_pos, end),
        ))
    }

    fn scan_number(&mut self) -> Result<Token, String> {
        let start_pos = self.current_byte_pos();
        let start_line = self.line;
        let start_col = self.col;

        let mut num_str = String::new();
        let mut is_float = false;

        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                num_str.push(c);
                self.advance();
            } else if c == '.' && !is_float && self.peek_next().is_some_and(|n| n.is_ascii_digit())
            {
                is_float = true;
                num_str.push(c);
                self.advance();
            } else {
                break;
            }
        }

        let end = self.current_byte_pos();

        if is_float {
            let val: f64 = num_str
                .parse()
                .map_err(|e| format!("Invalid float '{}': {}", num_str, e))?;
            Ok(Token::new(
                TokenKind::Float(val),
                Span::new(start_line, start_col, start_pos, end),
            ))
        } else if num_str == "9223372036854775808" {
            Ok(Token::new(
                TokenKind::IntMinMagnitude,
                Span::new(start_line, start_col, start_pos, end),
            ))
        } else {
            // Only digits reach here, so parsing fails only on overflow.
            let val: i64 = num_str.parse().map_err(|_| {
                format!(
                    "Integer literal '{}' at line {}, col {} is out of range ({} to {})",
                    num_str,
                    start_line,
                    start_col,
                    i64::MIN,
                    i64::MAX
                )
            })?;
            Ok(Token::new(
                TokenKind::Integer(val),
                Span::new(start_line, start_col, start_pos, end),
            ))
        }
    }

    pub fn tokenize(&mut self) -> Result<Vec<Token>, String> {
        let mut tokens = Vec::new();
        loop {
            let token = self.next_token()?;
            let is_eof = token.kind == TokenKind::Eof;
            tokens.push(token);
            if is_eof {
                break;
            }
        }
        Ok(tokens)
    }
}

pub(crate) fn int_min_magnitude_out_of_range(span: Span) -> String {
    format!(
        "Integer literal '9223372036854775808' at line {}, col {} is out of range ({} to {})",
        span.line,
        span.col,
        i64::MIN,
        i64::MAX
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex_single_string(input: &str) -> String {
        let mut lexer = Lexer::new(input);
        let tokens = lexer.tokenize().expect("lexing failed");
        assert_eq!(tokens.len(), 2, "expected 1 token + EOF for {input}");
        assert_eq!(tokens[1].kind, TokenKind::Eof);
        match &tokens[0].kind {
            TokenKind::String(s) => s.clone(),
            other => panic!("expected TokenKind::String, got {other:?} for {input}"),
        }
    }

    #[test]
    fn test_raw_strings() {
        assert_eq!(lex_single_string(r#"r"""#), "");
        assert_eq!(lex_single_string(r#"r''"#), "");
        assert_eq!(
            lex_single_string(r#"r"^\d{4}-\d{2}-\d{2}$""#),
            r"^\d{4}-\d{2}-\d{2}$"
        );
        assert_eq!(lex_single_string(r#"r"a\nb\t\r\0\\""#), r"a\nb\t\r\0\\");
        assert_eq!(lex_single_string(r#"r"trailing\""#), r"trailing\");
        assert_eq!(
            lex_single_string(r#"r'single \d+ \n quote'"#),
            r"single \d+ \n quote"
        );
        assert_eq!(
            lex_single_string(r##"r#'single \d+ \' quote'#"##),
            r"single \d+ \' quote"
        );
        assert_eq!(lex_single_string(r#"R"UPPER \w+""#), r"UPPER \w+");
        assert_eq!(lex_single_string(r#"R'upper \s+'"#), r"upper \s+");
        assert_eq!(lex_single_string(r##"r#""#"##), "");
        assert_eq!(lex_single_string(r##"r#"""#"##), "\"");
        assert_eq!(
            lex_single_string(r##"r#"say "hi" \d+"#"##),
            r#"say "hi" \d+"#
        );
        assert_eq!(lex_single_string(r##"r#"a""#"##), "a\"");
        assert_eq!(lex_single_string(r###"r##"a"#b"##"###), "a\"#b");
        assert_eq!(lex_single_string(r##"r#'it's "ok"'#"##), "it's \"ok\"");
        assert_eq!(
            lex_single_string(r##"R#"café \d+ 日本語"#"##),
            r"café \d+ 日本語"
        );
        assert_eq!(lex_single_string("r\"line1\nline2\""), "line1\nline2");
    }

    #[test]
    fn test_raw_string_does_not_conflict_with_identifiers_or_keywords() {
        let mut lexer = Lexer::new("MATCH (r) WHERE REGEX(?r.k, r\"\\d+\") RETURN r");
        let tokens = lexer.tokenize().expect("lexing failed");
        assert_eq!(tokens[0].kind, TokenKind::Match);
        assert_eq!(tokens[2].kind, TokenKind::Ident("r".to_string()));
        assert_eq!(tokens[5].kind, TokenKind::Ident("REGEX".to_string()));
        assert!(
            tokens
                .iter()
                .any(|t| t.kind == TokenKind::String(r"\d+".to_string()))
        );
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Return));
    }

    #[test]
    fn test_unterminated_raw_strings() {
        for bad in [r#"r"abc"#, r#"r'abc"#, r##"r#"abc""##, r###"r##"abc"#"###] {
            let mut lexer = Lexer::new(bad);
            let err = lexer
                .tokenize()
                .expect_err(&format!("expected error for {bad}"));
            assert!(
                err.contains("Unterminated raw string literal"),
                "unexpected error for {bad}: {err}"
            );
        }
    }
}
