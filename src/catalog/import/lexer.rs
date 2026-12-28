use std::borrow::Cow;
use std::str::FromStr;

use crate::catalog::node_name::is_uuid_bytes;
use crate::catalog::string_escape::decode_escape;

#[derive(Debug, Clone, PartialEq)]
pub enum Token<'a> {
    Identifier(&'a str),
    StringLiteral(Cow<'a, str>),
    HexId(&'a str),
    Uuid(&'a str),
    NodeNum(u64),
    Integer(i64),
    Double(f64),
    Bool(bool),
    Null,
    TypedString {
        datatype: &'a str,
        value: Cow<'a, str>,
    },
    /// The text between the parentheses of `tensor([...], TYPE)`.
    Tensor(&'a str),
    Colon,
    LArrow,   // <-
    RArrow,   // ->
    LBracket, // [
    RBracket, // ]
    LBrace,   // {
    RBrace,   // }
    Comma,    // ,
    Endline,
    Invalid(String),
}

pub struct Lexer<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(input: &'a str) -> Self {
        Self::new_at_line(input, 1)
    }

    pub fn new_at_line(input: &'a str, start_line: usize) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
            line: start_line,
        }
    }

    #[inline]
    pub fn current_line(&self) -> usize {
        self.line
    }

    /// Skips all remaining characters on the current line, consuming the trailing `\n` (if any).
    pub fn skip_to_endline(&mut self) {
        if let Some(rel) = self.bytes[self.pos..].iter().position(|&b| b == b'\n') {
            self.pos += rel + 1;
            self.line += 1;
        } else {
            self.pos = self.bytes.len();
        }
    }

    #[inline]
    pub fn next_token(&mut self) -> Option<Token<'a>> {
        let bytes = self.bytes;
        let len = bytes.len();

        while self.pos < len {
            let b = bytes[self.pos];
            match b {
                // Ignore horizontal whitespace
                b' ' | b'\t' | b'\r' => {
                    self.pos += 1;
                }
                // Endline
                b'\n' => {
                    self.pos += 1;
                    self.line += 1;
                    return Some(Token::Endline);
                }
                // Comments: skip until \n
                b'#' => {
                    if let Some(rel) = bytes[self.pos..].iter().position(|&c| c == b'\n') {
                        self.pos += rel;
                    } else {
                        self.pos = len;
                    }
                }
                b'/' => {
                    if bytes.get(self.pos + 1) == Some(&b'/') {
                        self.pos += 2;
                        if let Some(rel) = bytes[self.pos..].iter().position(|&c| c == b'\n') {
                            self.pos += rel;
                        } else {
                            self.pos = len;
                        }
                    } else {
                        self.pos += 1;
                        return Some(Token::Invalid("/".to_string()));
                    }
                }
                b':' => {
                    self.pos += 1;
                    return Some(Token::Colon);
                }
                b'[' => {
                    self.pos += 1;
                    return Some(Token::LBracket);
                }
                b']' => {
                    self.pos += 1;
                    return Some(Token::RBracket);
                }
                b'{' => {
                    self.pos += 1;
                    return Some(Token::LBrace);
                }
                b'}' => {
                    self.pos += 1;
                    return Some(Token::RBrace);
                }
                b',' => {
                    self.pos += 1;
                    return Some(Token::Comma);
                }
                b'<' => {
                    if bytes.get(self.pos + 1) == Some(&b'-') {
                        self.pos += 2;
                        return Some(Token::LArrow);
                    }
                    self.pos += 1;
                    return Some(Token::Invalid("<".to_string()));
                }
                b'-' => {
                    if bytes.get(self.pos + 1) == Some(&b'>') {
                        self.pos += 2;
                        return Some(Token::RArrow);
                    }
                    if bytes.get(self.pos + 1).is_some_and(|d| d.is_ascii_digit()) {
                        let start = self.pos;
                        self.pos += 1;
                        return Some(self.read_number(start));
                    }
                    self.pos += 1;
                    return Some(Token::Invalid("-".to_string()));
                }
                // A leading `+` on a number, as MQL queries accept (I10).
                b'+' if bytes.get(self.pos + 1).is_some_and(|d| d.is_ascii_digit()) => {
                    let start = self.pos;
                    self.pos += 1;
                    return Some(self.read_number(start));
                }
                b'"' => {
                    return Some(self.read_string_literal());
                }
                b'0'..=b'9' => {
                    if bytes.get(self.pos + 8) == Some(&b'-')
                        && let Some(uuid_tok) = self.try_read_uuid(self.pos)
                    {
                        return Some(uuid_tok);
                    }
                    if b == b'0' && matches!(bytes.get(self.pos + 1), Some(b'x' | b'X')) {
                        return Some(self.read_hex());
                    }
                    return Some(self.read_number(self.pos));
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                    if b.is_ascii_hexdigit()
                        && bytes.get(self.pos + 8) == Some(&b'-')
                        && let Some(uuid_tok) = self.try_read_uuid(self.pos)
                    {
                        return Some(uuid_tok);
                    }
                    return Some(self.read_word_or_typed());
                }
                _ => {
                    let ch = self.input[self.pos..].chars().next().unwrap();
                    self.pos += ch.len_utf8();
                    return Some(Token::Invalid(ch.to_string()));
                }
            }
        }
        None
    }

    fn validate_after_closing_quote(&self) -> Option<char> {
        let next_b = *self.bytes.get(self.pos)?;
        let valid = match next_b {
            b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}' | b')' | b':' | b'#' => true,
            b'/' => self.bytes.get(self.pos + 1) == Some(&b'/'),
            b'-' => self.bytes.get(self.pos + 1) == Some(&b'>'),
            b'<' => self.bytes.get(self.pos + 1) == Some(&b'-'),
            _ => false,
        };
        if valid {
            None
        } else {
            self.input[self.pos..].chars().next()
        }
    }

    fn read_string_literal(&mut self) -> Token<'a> {
        let bytes = self.bytes;
        let len = bytes.len();
        self.pos += 1; // consume opening quote
        let content_start = self.pos;

        // Fast path: scan for closing quote without any escapes (zero allocation)
        while self.pos < len {
            match bytes[self.pos] {
                b'"' => {
                    let content_end = self.pos;
                    self.pos += 1; // consume closing quote
                    if let Some(bad_ch) = self.validate_after_closing_quote() {
                        return Token::Invalid(format!(
                            "Unexpected character '{}' immediately after closing quote (unescaped quote inside string?)",
                            bad_ch
                        ));
                    }
                    return Token::StringLiteral(Cow::Borrowed(
                        &self.input[content_start..content_end],
                    ));
                }
                b'\\' => break,
                b'\n' => {
                    return Token::Invalid("Unterminated string literal".to_string());
                }
                _ => {
                    self.pos += 1;
                }
            }
        }

        if self.pos >= len {
            return Token::Invalid("Unterminated string literal".to_string());
        }

        // Slow path: string contains backslash escapes
        let mut s = String::with_capacity((self.pos - content_start) + 16);
        s.push_str(&self.input[content_start..self.pos]);

        while self.pos < len {
            let b = bytes[self.pos];
            if b == b'\n' {
                return Token::Invalid("Unterminated string literal".to_string());
            }
            if b == b'"' {
                self.pos += 1; // consume closing quote
                if let Some(bad_ch) = self.validate_after_closing_quote() {
                    return Token::Invalid(format!(
                        "Unexpected character '{}' immediately after closing quote (unescaped quote inside string?)",
                        bad_ch
                    ));
                }
                return Token::StringLiteral(Cow::Owned(s));
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= len {
                    return Token::Invalid("Unterminated string literal".to_string());
                }
                let ch = self.input[self.pos..].chars().next().unwrap();
                if ch == '\n' || ch == '\r' {
                    return Token::Invalid("Unterminated string escape".to_string());
                }
                match decode_escape(ch) {
                    Some(decoded) => s.push(decoded),
                    None => {
                        s.push('\\');
                        s.push(ch);
                    }
                }
                self.pos += ch.len_utf8();
            } else {
                // Copy maximal non-special slice in one go
                let seg_start = self.pos;
                self.pos += 1;
                while self.pos < len {
                    let nb = bytes[self.pos];
                    if nb == b'"' || nb == b'\\' || nb == b'\n' {
                        break;
                    }
                    self.pos += 1;
                }
                s.push_str(&self.input[seg_start..self.pos]);
            }
        }

        Token::Invalid("Unterminated string literal".to_string())
    }

    fn read_hex(&mut self) -> Token<'a> {
        let bytes = self.bytes;
        let len = bytes.len();
        let start = self.pos;
        self.pos += 2; // '0', 'x'|'X'
        let mut all_valid = true;
        let mut digit_count = 0usize;
        while self.pos < len {
            let b = bytes[self.pos];
            if b.is_ascii_alphanumeric() || b == b'_' {
                if !b.is_ascii_hexdigit() {
                    all_valid = false;
                }
                digit_count += 1;
                self.pos += 1;
            } else {
                break;
            }
        }
        let hex = &self.input[start..self.pos];
        if digit_count == 0 || !all_valid {
            Token::Invalid(format!("Invalid hex literal: {}", hex))
        } else {
            Token::HexId(hex)
        }
    }

    fn read_number(&mut self, start_idx: usize) -> Token<'a> {
        let bytes = self.bytes;
        let len = bytes.len();
        let mut has_dot = false;
        let mut has_exp = false;

        while self.pos < len {
            let b = bytes[self.pos];
            if b.is_ascii_digit() {
                self.pos += 1;
            } else if b == b'.' && !has_dot && !has_exp {
                if bytes.get(self.pos + 1).is_some_and(|d| d.is_ascii_digit()) {
                    has_dot = true;
                    self.pos += 1;
                } else {
                    break;
                }
            } else if (b == b'e' || b == b'E') && !has_exp {
                has_exp = true;
                self.pos += 1;
                if matches!(bytes.get(self.pos), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }

        let num_str = &self.input[start_idx..self.pos];

        if has_dot || has_exp {
            match f64::from_str(num_str) {
                Ok(val) if val.is_finite() => return Token::Double(val),
                // `1E400` parses as infinity: refuse it rather than store `inf` (I10).
                Ok(_) => {
                    return Token::Invalid(format!(
                        "Number literal '{}' is out of range for a Double",
                        num_str
                    ));
                }
                Err(_) => {}
            }
        } else if let Ok(val) = i64::from_str(num_str) {
            return Token::Integer(val);
        } else if num_str.bytes().skip(1).all(|b| b.is_ascii_digit()) {
            // Like MQL queries, an integer past the i64 range is an error, not a Double that
            // would silently lose digits (I10).
            return Token::Invalid(format!(
                "Integer literal '{}' is out of range ({} to {})",
                num_str,
                i64::MIN,
                i64::MAX
            ));
        }

        Token::Invalid(format!("Invalid number literal '{}'", num_str))
    }

    fn try_read_uuid(&mut self, start_idx: usize) -> Option<Token<'a>> {
        let bytes = self.bytes;
        let candidate_bytes = bytes.get(start_idx..start_idx + 36)?;
        if !is_uuid_bytes(candidate_bytes) {
            return None;
        }
        if let Some(&next) = bytes.get(start_idx + 36) {
            if next.is_ascii_alphanumeric() || next == b'_' {
                return None;
            }
            if next == b'-' && bytes.get(start_idx + 37) != Some(&b'>') {
                return None;
            }
        }
        // Safe to slice because all 36 bytes are verified ASCII
        self.pos = start_idx + 36;
        Some(Token::Uuid(&self.input[start_idx..start_idx + 36]))
    }

    fn read_word_or_typed(&mut self) -> Token<'a> {
        let bytes = self.bytes;
        let len = bytes.len();
        let start_idx = self.pos;
        self.pos += 1;
        while self.pos < len {
            let b = bytes[self.pos];
            if b.is_ascii_alphanumeric() || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        let word = &self.input[start_idx..self.pos];

        // Check if typed string: datatype("...")
        if self.pos < len && bytes[self.pos] == b'(' {
            let mut la = self.pos + 1;
            while la < len && matches!(bytes[la], b' ' | b'\t') {
                la += 1;
            }
            if la < len && bytes[la] == b'[' && word.eq_ignore_ascii_case("tensor") {
                let args_start = self.pos + 1;
                let end = bytes[args_start..]
                    .iter()
                    .position(|&b| b == b')' || b == b'\n')
                    .map(|rel| args_start + rel)
                    .filter(|&end| bytes[end] == b')');
                let Some(end) = end else {
                    return Token::Invalid("Unterminated tensor literal: expected ')'".to_string());
                };
                self.pos = end + 1;
                return Token::Tensor(&self.input[args_start..end]);
            }
            if la < len && bytes[la] == b'"' {
                // Confirmed typed string!
                self.pos = la;
                let val_str = match self.read_string_literal() {
                    Token::StringLiteral(s) => s,
                    Token::Invalid(msg) => return Token::Invalid(msg),
                    _ => unreachable!(),
                };
                while self.pos < len && matches!(bytes[self.pos], b' ' | b'\t') {
                    self.pos += 1;
                }
                if self.pos < len && bytes[self.pos] == b')' {
                    self.pos += 1;
                } else {
                    return Token::Invalid(format!(
                        "Expected closing ')' for typed literal {}(\"{}\")",
                        word, val_str
                    ));
                }
                return Token::TypedString {
                    datatype: word,
                    value: val_str,
                };
            }
        }

        // Check if boolean or null
        if word == "true" {
            return Token::Bool(true);
        }
        if word == "false" {
            return Token::Bool(false);
        }
        if word == "null" {
            return Token::Null;
        }

        // Check if uint64 node name: _n<u64>
        if let Some(rest) = word.strip_prefix("_n")
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            return match u64::from_str(rest) {
                Ok(id) => Token::NodeNum(id),
                Err(_) => Token::Invalid(format!(
                    "Invalid uint64 node name '{}': value exceeds u64::MAX ({})",
                    word,
                    u64::MAX
                )),
            };
        }

        Token::Identifier(word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lexer_node_and_edge() {
        let input = r#"
Alice :Person :Employee name:"Alice Cooper" age:30 active:true
Bob :Person
Alice -> Bob :KNOWS since:2020 score:9.5
0x01A3 -> 0x01A4 :CONNECTED
_n1 -> _n2 :LINKS
123e4567-e89b-12d3-a456-426614174000->Alice :REFERS
date_node :Event at:dateTime("2023-10-29T18:00:00Z")
"#;
        let mut lexer = Lexer::new(input);
        let mut tokens = Vec::new();
        while let Some(tok) = lexer.next_token() {
            tokens.push(tok);
        }

        assert!(tokens.contains(&Token::Identifier("Alice")));
        assert!(tokens.contains(&Token::Colon));
        assert!(tokens.contains(&Token::Identifier("Person")));
        assert!(tokens.contains(&Token::StringLiteral(Cow::Borrowed("Alice Cooper"))));
        assert!(tokens.contains(&Token::Integer(30)));
        assert!(tokens.contains(&Token::Bool(true)));
        assert!(tokens.contains(&Token::RArrow));
        assert!(tokens.contains(&Token::HexId("0x01A3")));
        assert!(tokens.contains(&Token::NodeNum(1)));
        assert!(tokens.contains(&Token::NodeNum(2)));
        assert!(tokens.contains(&Token::Uuid("123e4567-e89b-12d3-a456-426614174000")));
        assert!(tokens.contains(&Token::TypedString {
            datatype: "dateTime",
            value: Cow::Borrowed("2023-10-29T18:00:00Z"),
        }));
    }

    fn one(input: &str) -> Token<'_> {
        let mut lexer = Lexer::new(input);
        let tok = lexer.next_token().unwrap();
        assert_eq!(lexer.next_token(), None, "{input}: more than one token");
        tok
    }

    fn is_invalid(tok: &Token<'_>, needle: &str) -> bool {
        matches!(tok, Token::Invalid(msg) if msg.contains(needle))
    }

    /// I10: numeric literals follow MQL queries. A leading `+` is accepted, an integer past
    /// the i64 range and a Double that overflows to infinity are refused with a clear error.
    #[test]
    fn i10_numeric_literal_edge_cases() {
        assert_eq!(one("+5"), Token::Integer(5));
        assert_eq!(one("+5.5"), Token::Double(5.5));
        assert_eq!(one("+3e2"), Token::Double(300.0));
        assert_eq!(one("9223372036854775807"), Token::Integer(i64::MAX));
        assert_eq!(one("-9223372036854775808"), Token::Integer(i64::MIN));
        for big in [
            "9223372036854775808",
            "-9223372036854775809",
            "+99999999999999999999",
        ] {
            assert!(
                is_invalid(&one(big), "out of range ("),
                "{big}: {:?}",
                one(big)
            );
        }
        for inf in ["1E400", "-1e400", "1e999999"] {
            assert!(
                is_invalid(&one(inf), "out of range for a Double"),
                "{inf}: {:?}",
                one(inf)
            );
        }
        assert_eq!(
            one("1e-400"),
            Token::Double(0.0),
            "underflow rounds to zero"
        );
        assert_eq!(one("1E308"), Token::Double(1e308));
        // A lone `+` is still not a value.
        assert!(matches!(one("+"), Token::Invalid(_)));
    }
}
