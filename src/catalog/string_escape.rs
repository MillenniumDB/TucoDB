//! String-literal escape rules shared by the `.qm` import lexer and the MQL lexer, so the same
//! quoted text always decodes to the same value in both languages.
//!
//! | Escape | Decodes to |
//! | :--- | :--- |
//! | `\n` `\t` `\r` | newline, tab, carriage return |
//! | `\0` | U+0000 (see the trailing-NUL rule) |
//! | `\\` `\"` `\'` | backslash, double quote, single quote |
//! | `\` + line break | error (unterminated escape) |
//! | `\` + any other char | kept verbatim, backslash included (`"C:\data"` is `C:\data`) |
//!
//! **Trailing NULs:** U+0000 characters at the end of a decoded literal are dropped, so `"a\0"`
//! is the same value as `"a"`. This matches storage, where inline strings are NUL-padded and
//! decoded without their trailing NULs; interior NULs (`"a\0b"`) are preserved.

/// Decodes the character following a backslash. Returns `None` for an unknown escape, which
/// callers keep verbatim (`\` followed by `c`). Line breaks are rejected separately by callers.
#[inline]
pub fn decode_escape(c: char) -> Option<char> {
    match c {
        'n' => Some('\n'),
        't' => Some('\t'),
        'r' => Some('\r'),
        '0' => Some('\0'),
        '\\' => Some('\\'),
        '"' => Some('"'),
        '\'' => Some('\''),
        _ => None,
    }
}

/// Returns `s` without trailing U+0000 characters.
#[inline]
pub fn trim_trailing_nul(s: &str) -> &str {
    s.trim_end_matches('\0')
}

/// Removes trailing U+0000 characters from `s` in place.
#[inline]
pub fn truncate_trailing_nul(s: &mut String) {
    let len = trim_trailing_nul(s).len();
    s.truncate(len);
}

#[cfg(test)]
mod tests {
    use crate::catalog::import::lexer::{Lexer as QmLexer, Token as QmToken};
    use crate::query::parser::lexer::{Lexer as MqlLexer, TokenKind};

    /// Decodes a double-quoted literal with the `.qm` import lexer.
    fn qm(literal: &str) -> Result<String, String> {
        match QmLexer::new(literal).next_token() {
            Some(QmToken::StringLiteral(s)) => Ok(s.into_owned()),
            other => Err(format!("{other:?}")),
        }
    }

    /// Decodes a quoted literal with the MQL lexer.
    fn mql(literal: &str) -> Result<String, String> {
        let tok = MqlLexer::new(literal).next_token()?;
        match tok.kind {
            TokenKind::String(s) => Ok(s),
            other => Err(format!("{other:?}")),
        }
    }

    #[test]
    fn both_lexers_decode_every_escape_identically() {
        let cases: &[(&str, &str)] = &[
            (r#""plain""#, "plain"),
            (r#""a\nb\tc\rd""#, "a\nb\tc\rd"),
            (r#""q\"q""#, "q\"q"),
            (r#""it\'s""#, "it's"),
            (r#""back\\slash""#, "back\\slash"),
            (r#""a\0b""#, "a\0b"),
            // Trailing NULs are dropped: "a\0" == "a" (escaped or raw).
            (r#""a\0""#, "a"),
            (r#""a\0\0""#, "a"),
            (r#""\0""#, ""),
            ("\"a\0\"", "a"),
            ("\"longer than eight\0\"", "longer than eight"),
            // Unknown escapes keep the backslash.
            (r#""C:\data\x""#, "C:\\data\\x"),
            (r#""\d+""#, "\\d+"),
            (r#""\é""#, "\\é"),
            (r#""\\\\""#, "\\\\"),
        ];
        for (literal, expected) in cases {
            assert_eq!(qm(literal).as_deref(), Ok(*expected), ".qm {literal}");
            assert_eq!(mql(literal).as_deref(), Ok(*expected), "MQL {literal}");
        }
        // MQL single-quoted strings share the table.
        assert_eq!(mql(r#"'it\'s \"x\" a\0'"#).as_deref(), Ok("it's \"x\" a"));
    }

    #[test]
    fn both_lexers_reject_backslash_before_line_break() {
        for literal in ["\"a\\\nb\"", "\"a\\\r\nb\"", "\"a\\"] {
            assert!(qm(literal).is_err(), ".qm {literal:?}");
            assert!(mql(literal).is_err(), "MQL {literal:?}");
        }
    }

    #[test]
    fn node_name_display_round_trips_through_both_lexers() {
        use crate::catalog::NodeName;
        for raw in ["it's \"q\" \\ \n\t\r", "a\0b", "C:\\data"] {
            let shown = NodeName::String(raw.to_string()).to_string();
            assert_eq!(qm(&shown).as_deref(), Ok(raw), "{shown}");
            assert_eq!(mql(&shown).as_deref(), Ok(raw), "{shown}");
        }
    }
}
