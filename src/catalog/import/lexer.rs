use std::str::FromStr;

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Identifier(String),
    StringLiteral(String),
    HexId(String),
    Uuid(String),
    Anon(i64),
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
                        // Bare slash treated as unrecognized, skip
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
                _ => {
                    self.chars.next();
                }
            }
        }
        None
    }

    fn read_string_literal(&mut self) -> Token {
        self.chars.next(); // consume opening quote
        let mut s = String::new();
        while let Some(&(_, ch)) = self.chars.peek() {
            self.chars.next();
            if ch == '"' {
                break;
            } else if ch == '\\' {
                if let Some(&(_, escaped)) = self.chars.peek() {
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
                }
            } else {
                s.push(ch);
            }
        }
        Token::StringLiteral(s)
    }

    fn read_hex(&mut self) -> Token {
        self.chars.next(); // '0'
        self.chars.next(); // 'x'
        let mut hex = String::from("0x");
        while let Some(&(_, ch)) = self.chars.peek() {
            if ch.is_ascii_hexdigit() {
                hex.push(ch);
                self.chars.next();
            } else {
                break;
            }
        }
        Token::HexId(hex)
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

        Token::Identifier(num_str.to_string())
    }

    fn try_read_uuid(&mut self, start_idx: usize) -> Option<Token> {
        if start_idx + 36 <= self.input.len() {
            let candidate = &self.input[start_idx..start_idx + 36];
            if is_uuid(candidate) {
                if self.input[start_idx + 36..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    return None;
                }
                for _ in 0..36 {
                    self.chars.next();
                }
                return Some(Token::Uuid(candidate.to_string()));
            }
        }
        None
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
                let str_tok = self.read_string_literal();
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
                }
                let val_str = match str_tok {
                    Token::StringLiteral(s) => s,
                    _ => String::new(),
                };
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

        // Check if anonymous node: _a<int>
        if let Some(id) = word.strip_prefix("_a").and_then(|r| i64::from_str(r).ok()) {
            return Token::Anon(id);
        }

        Token::Identifier(word.to_string())
    }
}

fn is_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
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
_a1 -> _a2 :LINKS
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
        assert!(tokens.contains(&Token::Anon(1)));
        assert!(tokens.contains(&Token::TypedString {
            datatype: "dateTime".into(),
            value: "2023-10-29T18:00:00Z".into(),
        }));
    }
}
