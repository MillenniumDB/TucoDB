use std::fmt;

/// Tokenization strategy applied to string property values and search queries.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TokenizeType {
    /// Keep the entire string as a single token.
    Identity = 0,
    /// Split on whitespace and punctuation (default).
    /// `"Spider-Man 3 (2007)"` -> `["Spider", "Man", "3", "2007"]`
    #[default]
    WhitespaceSplitPunctuation = 1,
    /// Split on whitespace and strip punctuation characters inside tokens.
    /// `"Spider-Man 3 (2007)"` -> `["SpiderMan", "3", "2007"]`
    WhitespaceRemovePunctuation = 2,
    /// Split on whitespace only, keeping punctuation attached to tokens.
    /// `"Spider-Man 3 (2007)"` -> `["Spider-Man", "3", "(2007)"]`
    WhitespaceKeepPunctuation = 3,
}

impl TokenizeType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::WhitespaceSplitPunctuation => "wsSplitPunc",
            Self::WhitespaceRemovePunctuation => "wsRmPunc",
            Self::WhitespaceKeepPunctuation => "wsKeepPunc",
        }
    }

    pub fn from_option_str(s: &str) -> Option<Self> {
        match s {
            "identity" | "IDENTITY" => Some(Self::Identity),
            "wsSplitPunc" | "WHITESPACE_SPLIT_PUNCTUATION" => {
                Some(Self::WhitespaceSplitPunctuation)
            }
            "wsRmPunc" | "WHITESPACE_REMOVE_PUNCTUATION" => Some(Self::WhitespaceRemovePunctuation),
            "wsKeepPunc" | "WHITESPACE_KEEP_PUNCTUATION" => Some(Self::WhitespaceKeepPunctuation),
            _ => None,
        }
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Identity),
            1 => Some(Self::WhitespaceSplitPunctuation),
            2 => Some(Self::WhitespaceRemovePunctuation),
            3 => Some(Self::WhitespaceKeepPunctuation),
            _ => None,
        }
    }

    pub fn tokenize(&self, input: &str) -> Vec<String> {
        let mut tokens = Vec::new();
        self.tokenize_into(input, &mut tokens);
        tokens
    }

    /// Like [`Self::tokenize`], but reuses `tokens`' vector and string buffers across calls
    /// (bulk indexing scans one document after another with the same scratch vector).
    pub fn tokenize_into(&self, input: &str, tokens: &mut Vec<String>) {
        let mut n = 0usize;
        match self {
            Self::Identity => {
                if !input.is_empty() {
                    emit_token(tokens, &mut n, input);
                }
            }
            Self::WhitespaceSplitPunctuation => {
                let mut current = String::new();
                for ch in input.chars() {
                    if ch.is_whitespace() || is_punctuation(ch) {
                        if !current.is_empty() {
                            emit_token(tokens, &mut n, &current);
                            current.clear();
                        }
                    } else {
                        current.push(ch);
                    }
                }
                if !current.is_empty() {
                    emit_token(tokens, &mut n, &current);
                }
            }
            Self::WhitespaceRemovePunctuation => {
                let mut current = String::new();
                for ch in input.chars() {
                    if ch.is_whitespace() {
                        if !current.is_empty() {
                            emit_token(tokens, &mut n, &current);
                            current.clear();
                        }
                    } else if !is_punctuation(ch) {
                        current.push(ch);
                    }
                }
                if !current.is_empty() {
                    emit_token(tokens, &mut n, &current);
                }
            }
            Self::WhitespaceKeepPunctuation => {
                let mut current = String::new();
                for ch in input.chars() {
                    if ch.is_whitespace() {
                        if !current.is_empty() {
                            emit_token(tokens, &mut n, &current);
                            current.clear();
                        }
                    } else {
                        current.push(ch);
                    }
                }
                if !current.is_empty() {
                    emit_token(tokens, &mut n, &current);
                }
            }
        }
        tokens.truncate(n);
    }
}

/// Writes `token` into slot `n`, reusing the slot's string buffer when it exists.
fn emit_token(tokens: &mut Vec<String>, n: &mut usize, token: &str) {
    if *n < tokens.len() {
        tokens[*n].clear();
        tokens[*n].push_str(token);
    } else {
        tokens.push(token.to_string());
    }
    *n += 1;
}

impl fmt::Display for TokenizeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[inline]
fn is_punctuation(c: char) -> bool {
    if c.is_ascii_punctuation() {
        return true;
    }
    matches!(
        c,
        '\u{00A1}' // ¡
        | '\u{00AB}' // «
        | '\u{00B7}' // ·
        | '\u{00BB}' // »
        | '\u{00BF}' // ¿
        | '\u{2010}'..='\u{2027}' // dashes, quotes, daggers, bullets, ellipsis
        | '\u{2030}'..='\u{205E}' // per mille, prime, guillemets, etc.
        | '\u{3001}'..='\u{3003}' // CJK comma/period
        | '\u{3008}'..='\u{301F}' // CJK brackets
        | '\u{FF01}'..='\u{FF0F}'
        | '\u{FF1A}'..='\u{FF20}'
        | '\u{FF3B}'..='\u{FF40}'
        | '\u{FF5B}'..='\u{FF65}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_tokenizers() {
        let s = "Spider-Man 3 (2007)";
        assert_eq!(
            TokenizeType::Identity.tokenize(s),
            vec!["Spider-Man 3 (2007)"]
        );
        assert_eq!(
            TokenizeType::WhitespaceSplitPunctuation.tokenize(s),
            vec!["Spider", "Man", "3", "2007"]
        );
        assert_eq!(
            TokenizeType::WhitespaceRemovePunctuation.tokenize(s),
            vec!["SpiderMan", "3", "2007"]
        );
        assert_eq!(
            TokenizeType::WhitespaceKeepPunctuation.tokenize(s),
            vec!["Spider-Man", "3", "(2007)"]
        );
    }

    #[test]
    fn test_spanish_punctuation() {
        assert_eq!(
            TokenizeType::WhitespaceSplitPunctuation.tokenize("¡Hola, España! ¿Qué tal?"),
            vec!["Hola", "España", "Qué", "tal"]
        );
    }
}
