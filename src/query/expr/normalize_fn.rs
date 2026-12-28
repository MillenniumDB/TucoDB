use std::borrow::Cow;
use std::fmt;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::catalog::Value;
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::expr::BindingExpr;
use crate::storage::text_search::nfkd_casefold;

/// Supported string normalization forms for `NORMALIZE(expr[, form])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NormalizeForm {
    Nfc,
    Nfd,
    Nfkc,
    Nfkd,
    NfcCasefold,
    NfdCasefold,
    NfkcCasefold,
    #[default]
    NfkdCasefold,
    /// Accent-stripping + case-folding matching TucoDB's `TEXT` / `BM25` indexes (preserves `ñ`).
    Search,
    /// Full NFKD + combining-mark stripping + case-folding (folds all diacritics including `ñ` -> `n`).
    AsciiFold,
}

impl NormalizeForm {
    /// Canonical uppercase name displayed in plans and error messages.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nfc => "NFC",
            Self::Nfd => "NFD",
            Self::Nfkc => "NFKC",
            Self::Nfkd => "NFKD",
            Self::NfcCasefold => "NFC_CASEFOLD",
            Self::NfdCasefold => "NFD_CASEFOLD",
            Self::NfkcCasefold => "NFKC_CASEFOLD",
            Self::NfkdCasefold => "NFKD_CASEFOLD",
            Self::Search => "SEARCH",
            Self::AsciiFold => "ASCII_FOLD",
        }
    }

    /// Parses a normalization form name (case-insensitive).
    pub fn parse(name: &str) -> std::result::Result<Self, String> {
        match name.to_ascii_uppercase().as_str() {
            "NFC" => Ok(Self::Nfc),
            "NFD" => Ok(Self::Nfd),
            "NFKC" => Ok(Self::Nfkc),
            "NFKD" => Ok(Self::Nfkd),
            "NFC_CASEFOLD" | "NFC-CASEFOLD" => Ok(Self::NfcCasefold),
            "NFD_CASEFOLD" | "NFD-CASEFOLD" => Ok(Self::NfdCasefold),
            "NFKC_CASEFOLD" | "NFKC-CASEFOLD" => Ok(Self::NfkcCasefold),
            "NFKD_CASEFOLD" | "NFKD-CASEFOLD" => Ok(Self::NfkdCasefold),
            "SEARCH" => Ok(Self::Search),
            "ASCII_FOLD" | "ASCII-FOLD" => Ok(Self::AsciiFold),
            _ => Err(format!(
                "Invalid NORMALIZE form '{}': supported forms are NFC, NFD, NFKC, NFKD, NFC_CASEFOLD, NFD_CASEFOLD, NFKC_CASEFOLD, NFKD_CASEFOLD, SEARCH, ASCII_FOLD",
                name
            )),
        }
    }

    /// Applies this normalization form to a UTF-8 string.
    pub fn apply(self, input: &str) -> String {
        match self {
            Self::Nfc => input.nfc().collect(),
            Self::Nfd => input.nfd().collect(),
            Self::Nfkc => input.nfkc().collect(),
            Self::Nfkd => input.nfkd().collect(),
            Self::NfcCasefold => casefold_iter(input.nfd()).nfc().collect(),
            Self::NfdCasefold => casefold_iter(input.nfd()).nfd().collect(),
            Self::NfkcCasefold => casefold_iter(input.nfkd()).nfkc().collect(),
            Self::NfkdCasefold => casefold_iter(input.nfkd()).nfkd().collect(),
            Self::Search => nfkd_casefold(input),
            Self::AsciiFold => ascii_fold(input),
        }
    }
}

impl fmt::Display for NormalizeForm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Applies Unicode full case-folding to an iterator of characters, returning a `String`.
fn casefold_iter(chars: impl Iterator<Item = char>) -> String {
    let mut out = String::new();
    for c in chars {
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
            continue;
        }
        match c {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ς' => out.push('σ'),
            'µ' => out.push('μ'),
            'ſ' => out.push('s'),
            _ => {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

/// NFKD decomposition + combining-mark stripping + case-folding + common Latin base folds
/// (including `ñ` -> `n`).
fn ascii_fold(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.nfkd() {
        if is_combining_mark(c) {
            continue;
        }
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
            continue;
        }
        match c {
            'ß' | 'ẞ' => out.push_str("ss"),
            'Æ' | 'æ' => out.push_str("ae"),
            'Œ' | 'œ' => out.push_str("oe"),
            'Ø' | 'ø' => out.push('o'),
            'Đ' | 'đ' | 'Ð' | 'ð' => out.push('d'),
            'Ł' | 'ł' => out.push('l'),
            'Ħ' | 'ħ' => out.push('h'),
            'Ŧ' | 'ŧ' => out.push('t'),
            'Þ' | 'þ' => out.push_str("th"),
            'ı' => out.push('i'),
            'Ŋ' | 'ŋ' => out.push('n'),
            'ς' => out.push('σ'),
            'µ' => out.push('μ'),
            'ſ' => out.push('s'),
            '\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => {
                out.push(' ')
            }
            _ => {
                for lc in c.to_lowercase() {
                    if !is_combining_mark(lc) {
                        out.push(lc);
                    }
                }
            }
        }
    }
    out
}

#[derive(Debug)]
enum NormalizeMode {
    Fixed { form: NormalizeForm, explicit: bool },
    Dynamic(Box<dyn BindingExpr>),
}

/// Evaluates `NORMALIZE(expr[, form])`, returning `Value::String` for string inputs
/// or `Value::Null` when any argument evaluates to `null` or a non-string value.
#[derive(Debug)]
pub struct NormalizeExpr {
    pub inner: Box<dyn BindingExpr>,
    mode: NormalizeMode,
}

impl NormalizeExpr {
    pub fn new(inner: Box<dyn BindingExpr>) -> Self {
        Self::fixed(inner, NormalizeForm::NfkdCasefold, false)
    }

    pub fn fixed(inner: Box<dyn BindingExpr>, form: NormalizeForm, explicit: bool) -> Self {
        Self {
            inner,
            mode: NormalizeMode::Fixed { form, explicit },
        }
    }

    pub fn dynamic(inner: Box<dyn BindingExpr>, form: Box<dyn BindingExpr>) -> Self {
        Self {
            inner,
            mode: NormalizeMode::Dynamic(form),
        }
    }
}

impl fmt::Display for NormalizeExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.mode {
            NormalizeMode::Fixed {
                explicit: false, ..
            } => write!(f, "NORMALIZE({})", self.inner),
            NormalizeMode::Fixed {
                form,
                explicit: true,
            } => write!(f, "NORMALIZE({}, \"{}\")", self.inner, form),
            NormalizeMode::Dynamic(expr) => write!(f, "NORMALIZE({}, {})", self.inner, expr),
        }
    }
}

impl BindingExpr for NormalizeExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let val = self.inner.eval(ctx)?;
        let form = match &self.mode {
            NormalizeMode::Fixed { form, .. } => *form,
            NormalizeMode::Dynamic(expr) => {
                let fv = expr.eval(ctx)?;
                let Value::String(fs) = &*fv else {
                    return Ok(Cow::Owned(Value::Null));
                };
                NormalizeForm::parse(fs).map_err(DatabaseError::QueryExecution)?
            }
        };
        match &*val {
            Value::String(s) => Ok(Cow::Owned(Value::string(form.apply(s)))),
            _ => Ok(Cow::Owned(Value::Null)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_normalize_forms() {
        assert_eq!(NormalizeForm::parse("nfc"), Ok(NormalizeForm::Nfc));
        assert_eq!(NormalizeForm::parse("NFD"), Ok(NormalizeForm::Nfd));
        assert_eq!(NormalizeForm::parse("nfkc"), Ok(NormalizeForm::Nfkc));
        assert_eq!(NormalizeForm::parse("NFKD"), Ok(NormalizeForm::Nfkd));
        assert_eq!(
            NormalizeForm::parse("nfc_casefold"),
            Ok(NormalizeForm::NfcCasefold)
        );
        assert_eq!(
            NormalizeForm::parse("NFD-CASEFOLD"),
            Ok(NormalizeForm::NfdCasefold)
        );
        assert_eq!(
            NormalizeForm::parse("NFKC_CASEFOLD"),
            Ok(NormalizeForm::NfkcCasefold)
        );
        assert_eq!(
            NormalizeForm::parse("nfkd_casefold"),
            Ok(NormalizeForm::NfkdCasefold)
        );
        assert_eq!(NormalizeForm::parse("search"), Ok(NormalizeForm::Search));
        assert_eq!(
            NormalizeForm::parse("ascii_fold"),
            Ok(NormalizeForm::AsciiFold)
        );
        assert!(NormalizeForm::parse("unknown").is_err());
    }

    #[test]
    fn test_unicode_normalization_and_casefold_forms() {
        // Canonical composition vs decomposition: precomposed é (U+00E9) vs e + U+0301
        let pre = "Café";
        let dec = "Cafe\u{0301}";

        assert_eq!(NormalizeForm::Nfc.apply(dec), pre);
        assert_eq!(NormalizeForm::Nfd.apply(pre), dec);
        assert_eq!(NormalizeForm::Nfc.apply(pre), pre);
        assert_eq!(NormalizeForm::Nfd.apply(dec), dec);

        // Compatibility ligature & fullwidth
        assert_eq!(NormalizeForm::Nfc.apply("ﬁle²"), "ﬁle²");
        assert_eq!(NormalizeForm::Nfkc.apply("ﬁle²"), "file2");
        assert_eq!(NormalizeForm::Nfkd.apply("ﬁle²"), "file2");
        assert_eq!(NormalizeForm::Nfkc.apply("ＡＢＣ"), "ABC");

        // Casefold variants preserve combining marks in strict Unicode form
        assert_eq!(NormalizeForm::NfcCasefold.apply("Café"), "café");
        assert_eq!(NormalizeForm::NfcCasefold.apply("Cafe\u{0301}"), "café");
        assert_eq!(NormalizeForm::NfdCasefold.apply("Café"), "cafe\u{0301}");
        assert_eq!(NormalizeForm::NfkcCasefold.apply("ﬁLE²"), "file2");
        assert_eq!(NormalizeForm::NfkcCasefold.apply("Café"), "café");
        assert_eq!(NormalizeForm::NfkdCasefold.apply("ﬁLE²"), "file2");
        assert_eq!(NormalizeForm::NfkdCasefold.apply("Café"), "cafe\u{0301}");
        assert_eq!(
            NormalizeForm::NfkdCasefold.apply("Cafe\u{0301}"),
            "cafe\u{0301}"
        );

        // Full casefold: German ß -> ss, Greek final sigma ς -> σ
        assert_eq!(NormalizeForm::NfcCasefold.apply("Straße"), "strasse");
        assert_eq!(NormalizeForm::NfkdCasefold.apply("STRAẞE"), "strasse");
        assert_eq!(
            NormalizeForm::NfcCasefold.apply("ΟΣ"),
            NormalizeForm::NfcCasefold.apply("ος")
        );

        // SEARCH matches TucoDB's TEXT/BM25 index normalizer (strips accents, keeps ñ)
        assert_eq!(NormalizeForm::Search.apply("San José"), "san jose");
        assert_eq!(NormalizeForm::Search.apply("ESPAÑA"), "españa");
        assert_eq!(NormalizeForm::Search.apply("ESPAN\u{0303}A"), "españa");

        // ASCII_FOLD strips all diacritics including ñ -> n and non-decomposing Latin letters
        assert_eq!(NormalizeForm::AsciiFold.apply("San José"), "san jose");
        assert_eq!(NormalizeForm::AsciiFold.apply("ESPAÑA"), "espana");
        assert_eq!(NormalizeForm::AsciiFold.apply("Łódź"), "lodz");
        assert_eq!(NormalizeForm::AsciiFold.apply("Straße"), "strasse");
        assert_eq!(NormalizeForm::AsciiFold.apply("ﬁle"), "file");
    }
}
