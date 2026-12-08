use std::str::FromStr;

use crate::catalog::node_name::is_uuid_bytes;

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Identifier(String),
    StringLiteral(String),
    HexId(String),
    Uuid(String),
    NodeNum(u64),
    Integer(i64),
    Double(f64),
    Bool(bool),
    Null,
    TypedString { datatype: String, value: String },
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
    chars: std::iter::Peekable<std::str::CharIndices<'a>>,
    line: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(input: &'a str) -> Self {
        Self {
            input,
            chars: input.char_indices().peekable(),
            line: 1,
        }
    }

    pub fn current_line(&self) -> usize {
        self.line
    }

    /// Skips all remaining characters on the current line, consuming the trailing `\n` (if any).
    pub fn skip_to_endline(&mut self) {
        for (_, ch) in self.chars.by_ref() {
            if ch == '\n' {
                self.line += 1;
                break;
            }
        }
    }

    pub fn next_token(&mut self) -> Option<Token> {
        while let Some(&(idx, ch)) = self.chars.peek() {
            match ch {
                // Ignore horizontal whitespace
                ' ' | '\t' | '\r' => {
                    self.chars.next();
                }
                // Endline
                '\n' => {
                    self.chars.next();
                    self.line += 1;
                    return Some(Token::Endline);
                }
                // Comments: skip until \n
                '#' => {
                    while let Some(&(_, c)) = self.chars.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.chars.next();
                    }
                }
                '/' => {
                    self.chars.next();
                    if let Some(&(_, '/')) = self.chars.peek() {
                        while let Some(&(_, c)) = self.chars.peek() {
                            if c == '\n' {
                                break;
                            }
                            self.chars.next();
                        }
                    } else {
                        return Some(Token::Invalid("/".to_string()));
                    }
                }
                ':' => {
                    self.chars.next();
                    return Some(Token::Colon);
                }
                '[' => {
                    self.chars.next();
                    return Some(Token::LBracket);
                }
                ']' => {
                    self.chars.next();
                    return Some(Token::RBracket);
                }
                '{' => {
                    self.chars.next();
                    return Some(Token::LBrace);
                }
                '}' => {
                    self.chars.next();
                    return Some(Token::RBrace);
                }
                ',' => {
                    self.chars.next();
                    return Some(Token::Comma);
                }
                '<' => {
                    self.chars.next();
                    if let Some(&(_, '-')) = self.chars.peek() {
                        self.chars.next();
                        return Some(Token::LArrow);
                    }
                    return Some(Token::Invalid("<".to_string()));
                }
                '-' => {
                    self.chars.next();
                    if let Some(&(_, '>')) = self.chars.peek() {
                        self.chars.next();
                        return Some(Token::RArrow);
                    }
                    // Could be negative number
                    if self.chars.peek().is_some_and(|&(_, d)| d.is_ascii_digit()) {
                        return Some(self.read_number(idx, true));
                    }
                    return Some(Token::Invalid("-".to_string()));
                }
                '"' => {
                    return Some(self.read_string_literal());
                }
                '0'..='9' => {
                    if let Some(uuid_tok) = self.try_read_uuid(idx) {
                        return Some(uuid_tok);
                    }
                    // Check if 0x hex
                    if ch == '0' {
                        let mut lookahead = self.chars.clone();
                        lookahead.next();
                        if let Some((_, 'x' | 'X')) = lookahead.peek() {
                            return Some(self.read_hex());
                        }
                    }
                    return Some(self.read_number(idx, false));
                }
                'a'..='z' | 'A'..='Z' | '_' => {
                    if let Some(uuid_tok) = self.try_read_uuid(idx) {
                        return Some(uuid_tok);
                    }
                    return Some(self.read_word_or_typed());
                }
                other => {
                    self.chars.next();
                    return Some(Token::Invalid(other.to_string()));
                }
            }
        }
        None
    }

    fn read_string_literal(&mut self) -> Token {
        self.chars.next(); // consume opening quote
        let mut s = String::new();
        while let Some(&(_, ch)) = self.chars.peek() {
            if ch == '\n' {
                return Token::Invalid("Unterminated string literal".to_string());
            }
            self.chars.next();
            if ch == '"' {
                let valid_after_quote = match self.chars.peek() {
                    None => true,
                    Some(&(_, next_ch)) => match next_ch {
                        ' ' | '\t' | '\r' | '\n' | ',' | ']' | '}' | ')' | ':' | '#' => true,
                        '/' => {
                            let mut la = self.chars.clone();
                            la.next();
                            matches!(la.peek(), Some(&(_, '/')))
                        }
                        '-' => {
                            let mut la = self.chars.clone();
                            la.next();
                            matches!(la.peek(), Some(&(_, '>')))
                        }
                        '<' => {
                            let mut la = self.chars.clone();
                            la.next();
                            matches!(la.peek(), Some(&(_, '-')))
                        }
                        _ => false,
                    },
                };
                if !valid_after_quote {
                    let bad_ch = self.chars.peek().unwrap().1;
                    return Token::Invalid(format!(
                        "Unexpected character '{}' immediately after closing quote (unescaped quote inside string?)",
                        bad_ch
                    ));
                }
                return Token::StringLiteral(s);
            } else if ch == '\\' {
                if let Some(&(_, escaped)) = self.chars.peek() {
                    if escaped == '\n' {
                        return Token::Invalid("Unterminated string escape".to_string());
                    }
                    self.chars.next();
                    match escaped {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'r' => s.push('\r'),
                        '\\' => s.push('\\'),
                        '"' => s.push('"'),
                        other => {
                            s.push('\\');
                            s.push(other);
                        }
                    }
                } else {
                    return Token::Invalid("Unterminated string literal".to_string());
                }
            } else {
                s.push(ch);
            }
        }
        Token::Invalid("Unterminated string literal".to_string())
    }

    fn read_hex(&mut self) -> Token {
        self.chars.next(); // '0'
        self.chars.next(); // 'x' or 'X'
        let mut hex = String::from("0x");
        let mut all_valid = true;
        let mut digit_count = 0usize;
        while let Some(&(_, ch)) = self.chars.peek() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                if !ch.is_ascii_hexdigit() {
                    all_valid = false;
                }
                hex.push(ch);
                digit_count += 1;
                self.chars.next();
            } else {
                break;
            }
        }
        if digit_count == 0 || !all_valid {
            Token::Invalid(format!("Invalid hex literal: {}", hex))
        } else {
            Token::HexId(hex)
        }
    }

    fn read_number(&mut self, start_idx: usize, _is_negative: bool) -> Token {
        let mut has_dot = false;
        let mut has_exp = false;

        while let Some(&(_, ch)) = self.chars.peek() {
            if ch.is_ascii_digit() {
                self.chars.next();
            } else if ch == '.' && !has_dot && !has_exp {
                // Lookahead: is the next character a digit?
                let mut lookahead = self.chars.clone();
                lookahead.next();
                if let Some((_, d)) = lookahead.peek() {
                    if d.is_ascii_digit() {
                        has_dot = true;
                        self.chars.next();
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            } else if (ch == 'e' || ch == 'E') && !has_exp {
                has_exp = true;
                self.chars.next();
                if self
                    .chars
                    .peek()
                    .is_some_and(|&(_, sign)| sign == '+' || sign == '-')
                {
                    self.chars.next();
                }
            } else {
                break;
            }
        }

        let end_idx = self
            .chars
            .peek()
            .map(|&(i, _)| i)
            .unwrap_or(self.input.len());
        let num_str = &self.input[start_idx..end_idx];

        if has_dot || has_exp {
            if let Ok(val) = f64::from_str(num_str) {
                return Token::Double(val);
            }
        } else if let Ok(val) = i64::from_str(num_str) {
            return Token::Integer(val);
        }

        Token::Invalid(format!("Invalid number literal '{}'", num_str))
    }

    fn try_read_uuid(&mut self, start_idx: usize) -> Option<Token> {
        let bytes = self.input.as_bytes();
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
        let candidate = &self.input[start_idx..start_idx + 36];
        for _ in 0..36 {
            self.chars.next();
        }
        Some(Token::Uuid(candidate.to_string()))
    }

    fn read_word_or_typed(&mut self) -> Token {
        let start_idx = self.chars.peek().unwrap().0;
        while let Some(&(_, ch)) = self.chars.peek() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                self.chars.next();
            } else {
                break;
            }
        }
        let end_idx = self
            .chars
            .peek()
            .map(|&(i, _)| i)
            .unwrap_or(self.input.len());
        let word = &self.input[start_idx..end_idx];

        // Check if typed string: datatype("...")
        if let Some(&(_, '(')) = self.chars.peek() {
            let mut lookahead = self.chars.clone();
            lookahead.next(); // '('
            while let Some((_, ws)) = lookahead.peek() {
                if *ws == ' ' || *ws == '\t' {
                    lookahead.next();
                } else {
                    break;
                }
            }
            if let Some((_, '"')) = lookahead.peek() {
                // Confirmed typed string!
                self.chars.next(); // consume '('
                while let Some(&(_, ws)) = self.chars.peek() {
                    if ws == ' ' || ws == '\t' {
                        self.chars.next();
                    } else {
                        break;
                    }
                }
                let str_tok = self.read_string_literal();
                let val_str = match str_tok {
                    Token::StringLiteral(s) => s,
                    Token::Invalid(msg) => return Token::Invalid(msg),
                    _ => unreachable!(),
                };
                // Consume optional whitespace and closing ')'
                while let Some(&(_, ws)) = self.chars.peek() {
                    if ws == ' ' || ws == '\t' {
                        self.chars.next();
                    } else {
                        break;
                    }
                }
                if let Some(&(_, ')')) = self.chars.peek() {
                    self.chars.next();
                } else {
                    return Token::Invalid(format!(
                        "Expected closing ')' for typed literal {}(\"{}\")",
                        word, val_str
                    ));
                }
                return Token::TypedString {
                    datatype: word.to_string(),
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

        Token::Identifier(word.to_string())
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

        assert!(tokens.contains(&Token::Identifier("Alice".into())));
        assert!(tokens.contains(&Token::Colon));
        assert!(tokens.contains(&Token::Identifier("Person".into())));
        assert!(tokens.contains(&Token::StringLiteral("Alice Cooper".into())));
        assert!(tokens.contains(&Token::Integer(30)));
        assert!(tokens.contains(&Token::Bool(true)));
        assert!(tokens.contains(&Token::RArrow));
        assert!(tokens.contains(&Token::HexId("0x01A3".into())));
        assert!(tokens.contains(&Token::NodeNum(1)));
        assert!(tokens.contains(&Token::NodeNum(2)));
        assert!(tokens.contains(&Token::Uuid(
            "123e4567-e89b-12d3-a456-426614174000".into()
        )));
        assert!(tokens.contains(&Token::TypedString {
            datatype: "dateTime".into(),
            value: "2023-10-29T18:00:00Z".into(),
        }));
    }
}
