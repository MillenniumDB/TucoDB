use std::fmt;

#[path = "normalize_table.rs"]
mod table;

/// Text normalization strategy applied to every token before indexing and searching.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NormalizeType {
    /// Leave tokens unchanged.
    Identity = 0,
    /// NFKD-style accent/diacritic stripping and lowercasing, preserving Spanish `Ñ`/`ñ` -> `ñ`.
    #[default]
    NfkdCasefold = 1,
}

impl NormalizeType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::NfkdCasefold => "nfkdCasefold",
        }
    }

    pub fn from_option_str(s: &str) -> Option<Self> {
        match s {
            "identity" | "IDENTITY" => Some(Self::Identity),
            "nfkdCasefold" | "nfkd_casefold" | "NFKD_CASEFOLD" => Some(Self::NfkdCasefold),
            _ => None,
        }
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Identity),
            1 => Some(Self::NfkdCasefold),
            _ => None,
        }
    }

    pub fn normalize(&self, token: &str) -> String {
        match self {
            Self::Identity => token.to_string(),
            Self::NfkdCasefold => nfkd_casefold(token),
        }
    }
}

impl fmt::Display for NormalizeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Returns true if `c` is a Unicode nonspacing combining mark (Mn) that should be stripped
/// during diacritic removal.
#[inline]
fn is_combining_mark(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F // Combining Diacritical Marks
        | 0x1AB0..=0x1AFF // Combining Diacritical Marks Extended
        | 0x1DC0..=0x1DFF // Combining Diacritical Marks Supplement
        | 0x20D0..=0x20FF // Combining Diacritical Marks for Symbols
        | 0xFE20..=0xFE2F // Combining Half Marks
    )
}

/// Maps precomposed accented / compatibility characters to their base ASCII/Latin/Greek/Cyrillic
/// equivalents while preserving `Ñ`/`ñ` -> `ñ`.
#[inline]
fn decompose_base(c: char) -> Option<&'static str> {
    match c {
        // Preserve Spanish Ñ/ñ
        'Ñ' | 'ñ' => Some("ñ"),

        // Latin-1 Supplement (U+00C0..=U+00FF)
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ª' => {
            Some("a")
        }
        'Ç' | 'ç' => Some("c"),
        'È' | 'É' | 'Ê' | 'Ë' | 'è' | 'é' | 'ê' | 'ë' => Some("e"),
        'Ì' | 'Í' | 'Î' | 'Ï' | 'ì' | 'í' | 'î' | 'ï' => Some("i"),
        'Ð' | 'ð' => Some("d"),
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'º' => {
            Some("o")
        }
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'ù' | 'ú' | 'û' | 'ü' => Some("u"),
        'Ý' | 'ý' | 'ÿ' => Some("y"),
        'Æ' | 'æ' => Some("ae"),
        'ß' | 'ẞ' => Some("ss"),
        'Þ' | 'þ' => Some("th"),

        // Latin Extended-A (U+0100..=U+017F)
        'Ā' | 'ā' | 'Ă' | 'ă' | 'Ą' | 'ą' => Some("a"),
        'Ć' | 'ć' | 'Ĉ' | 'ĉ' | 'Ċ' | 'ċ' | 'Č' | 'č' => Some("c"),
        'Ď' | 'ď' | 'Đ' | 'đ' => Some("d"),
        'Ē' | 'ē' | 'Ĕ' | 'ĕ' | 'Ė' | 'ė' | 'Ę' | 'ę' | 'Ě' | 'ě' => Some("e"),
        'Ĝ' | 'ĝ' | 'Ğ' | 'ğ' | 'Ġ' | 'ġ' | 'Ģ' | 'ģ' => Some("g"),
        'Ĥ' | 'ĥ' | 'Ħ' | 'ħ' => Some("h"),
        'Ĩ' | 'ĩ' | 'Ī' | 'ī' | 'Ĭ' | 'ĭ' | 'Į' | 'į' | 'İ' | 'ı' => Some("i"),
        'Ĳ' | 'ĳ' => Some("ij"),
        'Ĵ' | 'ĵ' => Some("j"),
        'Ķ' | 'ķ' | 'ĸ' => Some("k"),
        'Ĺ' | 'ĺ' | 'Ļ' | 'ļ' | 'Ľ' | 'ľ' | 'Ŀ' | 'ŀ' | 'Ł' | 'ł' => Some("l"),
        'Ń' | 'ń' | 'Ņ' | 'ņ' | 'Ň' | 'ň' | 'ŉ' | 'Ŋ' | 'ŋ' => Some("n"),
        'Ō' | 'ō' | 'Ŏ' | 'ŏ' | 'Ő' | 'ő' => Some("o"),
        'Œ' | 'œ' => Some("oe"),
        'Ŕ' | 'ŕ' | 'Ŗ' | 'ŗ' | 'Ř' | 'ř' => Some("r"),
        'Ś' | 'ś' | 'Ŝ' | 'ŝ' | 'Ş' | 'ş' | 'Š' | 'š' | 'ſ' => Some("s"),
        'Ţ' | 'ţ' | 'Ť' | 'ť' | 'Ŧ' | 'ŧ' => Some("t"),
        'Ũ' | 'ũ' | 'Ū' | 'ū' | 'Ŭ' | 'ŭ' | 'Ů' | 'ů' | 'Ű' | 'ű' | 'Ų' | 'ų' => {
            Some("u")
        }
        'Ŵ' | 'ŵ' => Some("w"),
        'Ŷ' | 'ŷ' | 'Ÿ' => Some("y"),
        'Ź' | 'ź' | 'Ż' | 'ż' | 'Ž' | 'ž' => Some("z"),

        // Latin Extended-B / Additional common diacritics
        'Ǎ' | 'ǎ' | 'Ǻ' | 'ǻ' | 'Ạ' | 'ạ' | 'Ả' | 'ả' | 'Ấ' | 'ấ' | 'Ầ' | 'ầ' | 'Ẩ' | 'ẩ' | 'Ẫ'
        | 'ẫ' | 'Ậ' | 'ậ' | 'Ắ' | 'ắ' | 'Ằ' | 'ằ' | 'Ẳ' | 'ẳ' | 'Ẵ' | 'ẵ' | 'Ặ' | 'ặ' => {
            Some("a")
        }
        'Ẹ' | 'ẹ' | 'Ẻ' | 'ẻ' | 'Ẽ' | 'ẽ' | 'Ế' | 'ế' | 'Ề' | 'ề' | 'Ể' | 'ể' | 'Ễ' | 'ễ' | 'Ệ'
        | 'ệ' => Some("e"),
        'Ǐ' | 'ǐ' | 'Ỉ' | 'ỉ' | 'Ị' | 'ị' => Some("i"),
        'Ǒ' | 'ǒ' | 'Ǿ' | 'ǿ' | 'Ọ' | 'ọ' | 'Ỏ' | 'ỏ' | 'Ố' | 'ố' | 'Ồ' | 'ồ' | 'Ổ' | 'ổ' | 'Ỗ'
        | 'ỗ' | 'Ộ' | 'ộ' | 'Ớ' | 'ớ' | 'Ờ' | 'ờ' | 'Ở' | 'ở' | 'Ỡ' | 'ỡ' | 'Ợ' | 'ợ' | 'Ơ'
        | 'ơ' => Some("o"),
        'Ǔ' | 'ǔ' | 'Ǖ' | 'ǖ' | 'Ǘ' | 'ǘ' | 'Ǚ' | 'ǚ' | 'Ǜ' | 'ǜ' | 'Ụ' | 'ụ' | 'Ủ' | 'ủ' | 'Ứ'
        | 'ứ' | 'Ừ' | 'ừ' | 'Ử' | 'ử' | 'Ữ' | 'ữ' | 'Ự' | 'ự' | 'Ư' | 'ư' => {
            Some("u")
        }
        'Ỳ' | 'ỳ' | 'Ỵ' | 'ỵ' | 'Ỷ' | 'ỷ' | 'Ỹ' | 'ỹ' => Some("y"),
        'Ș' | 'ș' => Some("s"),
        'Ț' | 'ț' => Some("t"),

        // Compatibility ligatures
        'ﬀ' => Some("ff"),
        'ﬁ' => Some("fi"),
        'ﬂ' => Some("fl"),
        'ﬃ' => Some("ffi"),
        'ﬄ' => Some("ffl"),

        // Superscript / subscript digits
        '⁰' | '₀' => Some("0"),
        '¹' | '₁' => Some("1"),
        '²' | '₂' => Some("2"),
        '³' | '₃' => Some("3"),
        '⁴' | '₄' => Some("4"),
        '⁵' | '₅' => Some("5"),
        '⁶' | '₆' => Some("6"),
        '⁷' | '₇' => Some("7"),
        '⁸' | '₈' => Some("8"),
        '⁹' | '₉' => Some("9"),

        // Greek monotonic/polytonic accents
        'Ά' | 'ά' => Some("α"),
        'Έ' | 'έ' => Some("ε"),
        'Ή' | 'ή' => Some("η"),
        'Ί' | 'Ϊ' | 'ί' | 'ϊ' | 'ΐ' => Some("ι"),
        'Ό' | 'ό' => Some("ο"),
        'Ύ' | 'Ϋ' | 'ύ' | 'ϋ' | 'ΰ' => Some("υ"),
        'Ώ' | 'ώ' => Some("ω"),
        'ς' => Some("σ"),

        // Cyrillic common diacritics
        'Ё' | 'ё' => Some("е"),
        'Й' | 'й' => Some("и"),
        'Ї' | 'ї' => Some("і"),

        // Non-breaking and compatibility spaces
        '\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => Some(" "),

        _ => None,
    }
}

/// Performs NFKD-style diacritic removal and case-folding, with explicit preservation of
/// Spanish `Ñ`/`ñ` (both precomposed `Ñ`/`ñ` and decomposed `N`/`n` + U+0303 combining tilde).
pub fn nfkd_casefold(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        // Fast path for ASCII
        if c.is_ascii() {
            let lower = c.to_ascii_lowercase();
            // Handle decomposed N/n + U+0303 (combining tilde) -> 'ñ'
            if lower == 'n' && chars.peek() == Some(&'\u{0303}') {
                chars.next();
                out.push('ñ');
            } else {
                out.push(lower);
            }
            continue;
        }

        // Fullwidth ASCII variants (U+FF01..=U+FF5E -> U+0021..=U+007E)
        let code = c as u32;
        if (0xFF01..=0xFF5E).contains(&code)
            && let Some(ascii) = char::from_u32(code - 0xFEE0)
        {
            let lower = ascii.to_ascii_lowercase();
            if lower == 'n' && chars.peek() == Some(&'\u{0303}') {
                chars.next();
                out.push('ñ');
            } else {
                out.push(lower);
            }
            continue;
        }

        // Strip standalone combining marks
        if is_combining_mark(c) {
            continue;
        }

        if let Some(mapped) = decompose_base(c) {
            out.push_str(mapped);
            continue;
        }

        // Every other precomposed letter: its decomposed form's normalization (T3).
        if let Ok(i) = table::DECOMPOSED_BASE.binary_search_by_key(&c, |&(k, _)| k) {
            out.push_str(table::DECOMPOSED_BASE[i].1);
            continue;
        }

        // Default: standard Unicode lowercase, filtering any generated combining marks
        for lc in c.to_lowercase() {
            if !is_combining_mark(lc) {
                out.push(lc);
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_spanish_nfkd_casefold() {
        assert_eq!(nfkd_casefold("Ñandú"), "ñandu");
        assert_eq!(nfkd_casefold("ESPAÑA"), "españa");
        assert_eq!(nfkd_casefold("niño"), "niño");
        // Decomposed N + combining tilde U+0303
        assert_eq!(nfkd_casefold("ESPAN\u{0303}A"), "españa");
        assert_eq!(nfkd_casefold("nin\u{0303}o"), "niño");
        // Vowels with acute accents & diaeresis
        assert_eq!(nfkd_casefold("ÁÉÍÓÚÜ"), "aeiouu");
        assert_eq!(nfkd_casefold("áéíóúü"), "aeiouu");
        assert_eq!(nfkd_casefold("San José"), "san jose");
        assert_eq!(nfkd_casefold("Pingüino"), "pinguino");
    }

    /// T3: precomposed letters missing from the hand-written table (and polytonic Greek) used
    /// to keep their accents while their decomposed forms lost them.
    #[test]
    fn t3_precomposed_and_decomposed_forms_match() {
        for (nfc, nfd, want) in [
            ("\u{1F9}", "n\u{300}", "n"),                     // ǹ
            ("\u{1E83}", "w\u{301}", "w"),                    // ẃ
            ("\u{1E31}", "k\u{301}", "k"),                    // ḱ
            ("\u{1F04}", "\u{3B1}\u{313}\u{301}", "\u{3B1}"), // ἄ
            ("\u{1FB3}", "\u{3B1}\u{345}", "\u{3B1}"),        // ᾳ
            ("\u{1F6C}", "\u{3A9}\u{313}\u{300}", "\u{3C9}"), // Ὤ
            ("\u{4E7}", "\u{43E}\u{308}", "\u{43E}"),         // ӧ
        ] {
            assert_eq!(nfkd_casefold(nfc), want, "{nfc}");
            assert_eq!(nfkd_casefold(nfd), want, "{nfd}");
        }
        // Spanish ñ is still kept, in both forms.
        assert_eq!(nfkd_casefold("\u{D1}"), nfkd_casefold("N\u{303}"));
    }

    /// The generated table is sorted (for the binary search) and maps to mark-free text.
    #[test]
    fn t3_table_is_sorted_and_mark_free() {
        assert!(table::DECOMPOSED_BASE.windows(2).all(|w| w[0].0 < w[1].0));
        for (c, s) in table::DECOMPOSED_BASE {
            assert!(!s.chars().any(is_combining_mark), "{c}: {s}");
        }
    }

    #[test]
    fn test_identity_normalize() {
        assert_eq!(NormalizeType::Identity.normalize("Ñandú ÁÉÍ"), "Ñandú ÁÉÍ");
    }
}
