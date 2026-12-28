//! BM25 stemming: optional morphological conflation applied to normalized, non-stopword
//! tokens at index and query time alike (the reserved hook in `Bm25Index::analyze_text`).
//!
//! - **English** ([`StemmerType::English`]): the classic Porter (1980) algorithm, implemented
//!   here in pure Rust with no dependencies. ASCII words only; anything else passes through.
//! - **Spanish** ([`StemmerType::Spanish`]): a *simplified* Snowball-inspired stemmer —
//!   attached-pronoun stripping on verb forms, conservative plural/verb/derivational suffix
//!   removal with stem-length guards, and acute-accent folding (`ñ` preserved). It is not
//!   the full Snowball Spanish algorithm (no RV/R1/R2 region machinery); it trades some
//!   linguistic precision for a small, auditable rule set. Stemming only needs to be
//!   *consistent* between documents and queries to improve recall.
//!
//! Both stemmers are deterministic. The Spanish rules are idempotent on their golden
//! vocabulary; Porter is the standard 1980 algorithm (which is not idempotent in general,
//! e.g. `agreed → agre → agr`) — that is expected and matches the reference output.

use std::fmt;

/// Stemming strategy stored in [`crate::storage::sparse_search::Bm25Config`] (config v3 byte).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StemmerType {
    /// No stemming (default; indexes created before config v3 behave exactly as before).
    #[default]
    None = 0,
    /// Porter (1980) English stemmer.
    English = 1,
    /// Simplified Snowball-inspired Spanish stemmer.
    Spanish = 2,
}

impl StemmerType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::English => "en",
            Self::Spanish => "es",
        }
    }

    pub fn from_option_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "en" | "english" => Some(Self::English),
            "es" | "spanish" | "español" => Some(Self::Spanish),
            _ => None,
        }
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::None),
            1 => Some(Self::English),
            2 => Some(Self::Spanish),
            _ => None,
        }
    }

    /// Stems one normalized token. `None` returns it unchanged.
    pub fn stem(&self, word: &str) -> String {
        match self {
            Self::None => word.to_string(),
            Self::English => stem_english(word),
            Self::Spanish => stem_spanish(word),
        }
    }
}

impl fmt::Display for StemmerType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---------------------------------------------------------------------------
// English: Porter (1980)
// ---------------------------------------------------------------------------

/// A letter is a vowel if it is a/e/i/o/u, or `y` preceded by a consonant.
#[inline]
fn en_vowel(w: &[u8], i: usize) -> bool {
    match w[i] {
        b'a' | b'e' | b'i' | b'o' | b'u' => true,
        b'y' => i > 0 && !en_vowel(w, i - 1),
        _ => false,
    }
}

#[inline]
fn en_cons(w: &[u8], i: usize) -> bool {
    !en_vowel(w, i)
}

/// Porter measure `m`: the number of vowel→consonant transitions in `w[..end]`.
fn en_measure(w: &[u8], end: usize) -> usize {
    let mut m = 0;
    let mut prev_vowel = false;
    for i in 0..end {
        let v = en_vowel(w, i);
        if prev_vowel && !v {
            m += 1;
        }
        prev_vowel = v;
    }
    m
}

fn en_has_vowel(w: &[u8], end: usize) -> bool {
    (0..end).any(|i| en_vowel(w, i))
}

/// `*d`: the stem ends with a double consonant.
fn en_double_cons(w: &[u8], end: usize) -> bool {
    end >= 2 && w[end - 1] == w[end - 2] && en_cons(w, end - 1)
}

/// `*o`: the stem ends CVC, where the final C is not W, X or Y.
fn en_cvc(w: &[u8], end: usize) -> bool {
    end >= 3
        && en_cons(w, end - 3)
        && !en_cons(w, end - 2)
        && en_cons(w, end - 1)
        && !matches!(w[end - 1], b'w' | b'x' | b'y')
}

fn en_ends(w: &[u8], end: usize, suf: &[u8]) -> bool {
    end >= suf.len() && &w[end - suf.len()..end] == suf
}

/// Replaces the suffix `suf` (which must match) with `rep`, returning the new end.
fn en_replace(w: &mut Vec<u8>, end: usize, suf: &[u8], rep: &[u8]) -> usize {
    let base = end - suf.len();
    w.truncate(base);
    w.extend_from_slice(rep);
    w.len()
}

/// Step 2 / 3 / 4 suffix tables, longest first so e.g. `ization` beats `ation`.
const EN_STEP2: &[(&[u8], &[u8])] = &[
    (b"ization", b"ize"),
    (b"iveness", b"ive"),
    (b"fulness", b"ful"),
    (b"ousness", b"ous"),
    (b"ational", b"ate"),
    (b"tional", b"tion"),
    (b"enci", b"ence"),
    (b"anci", b"ance"),
    (b"izer", b"ize"),
    (b"abli", b"able"),
    (b"alli", b"al"),
    (b"entli", b"ent"),
    (b"ousli", b"ous"),
    (b"alism", b"al"),
    (b"aliti", b"al"),
    (b"iviti", b"ive"),
    (b"biliti", b"ble"),
    (b"eli", b"e"),
    (b"ation", b"ate"),
    (b"ator", b"ate"),
];

const EN_STEP3: &[(&[u8], &[u8])] = &[
    (b"icate", b"ic"),
    (b"ative", b""),
    (b"alize", b"al"),
    (b"iciti", b"ic"),
    (b"ical", b"ic"),
    (b"ful", b""),
    (b"ness", b""),
];

const EN_STEP4: &[&[u8]] = &[
    b"ement", b"ance", b"ence", b"able", b"ible", b"ment", b"ant", b"ent", b"ion", b"ou", b"ism",
    b"ate", b"iti", b"ous", b"ive", b"ize", b"al", b"er", b"ic",
];

/// The Porter stemmer. Lowercase ASCII words of ≥ 3 letters are stemmed; shorter,
/// non-ASCII, or non-lowercase tokens (e.g. under `identity` normalization) pass through.
pub fn stem_english(word: &str) -> String {
    if word.len() <= 2 || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return word.to_string();
    }
    let mut w = word.as_bytes().to_vec();
    let mut end = w.len();

    // Step 1a
    if en_ends(&w, end, b"sses") {
        end = en_replace(&mut w, end, b"sses", b"ss");
    } else if en_ends(&w, end, b"ies") {
        end = en_replace(&mut w, end, b"ies", b"i");
    } else if en_ends(&w, end, b"ss") {
        // keep
    } else if en_ends(&w, end, b"s") {
        end -= 1;
        w.truncate(end);
    }

    // Step 1b
    let mut step1b_extra = false;
    if en_ends(&w, end, b"eed") {
        if en_measure(&w, end - 3) > 0 {
            end -= 1;
            w.truncate(end);
        }
    } else if en_ends(&w, end, b"ed") && en_has_vowel(&w, end - 2) {
        end -= 2;
        w.truncate(end);
        step1b_extra = true;
    } else if en_ends(&w, end, b"ing") && en_has_vowel(&w, end - 3) {
        end -= 3;
        w.truncate(end);
        step1b_extra = true;
    }
    if step1b_extra {
        if en_ends(&w, end, b"at") || en_ends(&w, end, b"bl") || en_ends(&w, end, b"iz") {
            w.push(b'e');
            end += 1;
        } else if en_double_cons(&w, end) && !matches!(w[end - 1], b'l' | b's' | b'z') {
            end -= 1;
            w.truncate(end);
        } else if en_measure(&w, end) == 1 && en_cvc(&w, end) {
            w.push(b'e');
            end += 1;
        }
    }

    // Step 1c
    if en_ends(&w, end, b"y") && en_has_vowel(&w, end - 1) {
        w[end - 1] = b'i';
    }

    // Step 2
    for (suf, rep) in EN_STEP2 {
        if en_ends(&w, end, suf) {
            if en_measure(&w, end - suf.len()) > 0 {
                end = en_replace(&mut w, end, suf, rep);
            }
            break;
        }
    }

    // Step 3
    for (suf, rep) in EN_STEP3 {
        if en_ends(&w, end, suf) {
            if en_measure(&w, end - suf.len()) > 0 {
                end = en_replace(&mut w, end, suf, rep);
            }
            break;
        }
    }

    // Step 4
    for suf in EN_STEP4 {
        if en_ends(&w, end, suf) {
            let base = end - suf.len();
            let ok = if *suf == b"ion" {
                base > 0 && matches!(w[base - 1], b's' | b't')
            } else {
                true
            };
            if ok && en_measure(&w, base) > 1 {
                end = base;
                w.truncate(end);
            }
            break;
        }
    }

    // Step 5a
    if en_ends(&w, end, b"e") {
        let m = en_measure(&w, end - 1);
        if m > 1 || (m == 1 && !en_cvc(&w, end - 1)) {
            end -= 1;
            w.truncate(end);
        }
    }

    // Step 5b
    if en_measure(&w, end) > 1 && en_double_cons(&w, end) && w[end - 1] == b'l' {
        end -= 1;
        w.truncate(end);
    }

    String::from_utf8(w).expect("ASCII stemming preserves UTF-8")
}

// ---------------------------------------------------------------------------
// Spanish: simplified Snowball-inspired stemmer
// ---------------------------------------------------------------------------

fn es_vowel(c: char) -> bool {
    matches!(
        c,
        'a' | 'e' | 'i' | 'o' | 'u' | 'á' | 'é' | 'í' | 'ó' | 'ú' | 'ü'
    )
}

fn es_fold(c: char) -> char {
    match c {
        'á' => 'a',
        'é' => 'e',
        'í' => 'i',
        'ó' => 'o',
        'ú' | 'ü' => 'u',
        _ => c,
    }
}

/// Attached pronouns that can follow verb endings (`dándome`, `comerlo`, `comerlos`...).
const ES_PRONOUNS: &[&str] = &[
    "nos", "les", "los", "las", "me", "te", "se", "la", "le", "lo", "os",
];

/// Indirect-object pronouns that can precede a direct-object pronoun in two-pronoun clusters
/// (`comérselo`, `dándoselo`, `decírmelo`, `enviárnoslos`...).
const ES_INDIRECT_PRONOUNS: &[&str] = &["nos", "me", "te", "se", "os"];
const ES_DIRECT_PRONOUNS: &[&str] = &["los", "las", "lo", "la"];

/// Folded verb endings that license an attached pronoun.
const ES_VERB_ENDINGS: &[&str] = &["iendo", "ando", "yendo", "ar", "er", "ir"];

/// Minimum base length (in chars, including the verb ending) to license pronoun stripping.
/// Guards short nouns like `carlos` (`car` + `los`) while keeping `dando`, `comer`, `hablar`.
const ES_MIN_PRONOUN_BASE_CHARS: usize = 4;

fn es_has_verb_ending(base: &str) -> bool {
    base.chars().count() >= ES_MIN_PRONOUN_BASE_CHARS
        && ES_VERB_ENDINGS.iter().any(|v| base.ends_with(v))
}

fn es_strip_pronoun(w: &mut Vec<char>) {
    let s: String = w.iter().collect();
    // Try two-pronoun clusters first (e.g. "se" + "lo" in "comérselo", "hablándoselo").
    for p2 in ES_DIRECT_PRONOUNS {
        if let Some(before_p2) = s.strip_suffix(p2) {
            for p1 in ES_INDIRECT_PRONOUNS {
                if let Some(base) = before_p2.strip_suffix(p1)
                    && es_has_verb_ending(base)
                {
                    w.truncate(base.chars().count());
                    return;
                }
            }
        }
    }
    // Otherwise try a single attached pronoun.
    for p in ES_PRONOUNS {
        if let Some(base) = s.strip_suffix(p)
            && es_has_verb_ending(base)
        {
            w.truncate(base.chars().count());
            return;
        }
    }
}

/// Suffix rules `(suffix, replacement, min_stem_chars)`, longest first (applied after accent folding).
const ES_SUFFIXES: &[(&str, &str, usize)] = &[
    ("idades", "idad", 3),
    ("iciones", "icion", 3),
    ("aciones", "acion", 3),
    ("mente", "", 3),
    ("idad", "", 3),
    ("cion", "", 3),
    ("sion", "", 3),
    ("iendo", "", 3),
    ("yendo", "", 3),
    ("ando", "", 3),
    ("ado", "", 3),
    ("ido", "", 3),
    ("ar", "", 3),
    ("er", "", 3),
    ("ir", "", 3),
    ("ces", "z", 2),
    ("es", "", 2),
    ("s", "", 2),
];

/// Simplified Spanish stemmer: accent folding (`ñ` preserved), pronoun stripping, and
/// conservative suffix removal with stem-length guards. Expects lowercased tokens (the
/// default `nfkdCasefold` normalization); non-lowercase tokens pass through unchanged.
pub fn stem_spanish(word: &str) -> String {
    if word.chars().any(|c| c.is_uppercase()) {
        return word.to_string();
    }
    // Fold acute accents up front so accented verb stems (e.g. `hablándome` -> `hablando`)
    // match the suffix rules and conflate with unaccented forms (`hablando` -> `habl`).
    let mut w: Vec<char> = word.chars().map(es_fold).collect();
    if w.len() <= 3 {
        return w.into_iter().collect();
    }

    es_strip_pronoun(&mut w);

    // Suffix removal to a fixed point (e.g. amistades → amistad → amist), longest match
    // first, with stem-length and phonotactic guards. Stops at short stems.
    for _ in 0..6 {
        if w.len() <= 3 {
            break;
        }
        let s: String = w.iter().collect();
        let mut changed = false;
        for (suf, rep, min_stem) in ES_SUFFIXES {
            if let Some(base) = s.strip_suffix(suf) {
                let base_chars: Vec<char> = base.chars().collect();
                if base_chars.len() < *min_stem {
                    continue;
                }
                let last = base_chars.last().copied();
                let ok = match *suf {
                    // -es only after a consonant (mujeres → mujer); -s only after a vowel
                    // and only in words of ≥ 4 letters (casas → casa, but mes → mes).
                    "es" => last.is_some_and(|c| !es_vowel(c) && c != 's'),
                    "s" => s.chars().count() >= 4 && last.is_some_and(es_vowel),
                    _ => true,
                };
                if ok {
                    w = base_chars;
                    w.extend(rep.chars());
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }

    w.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden pairs from Porter's own sample vocabulary (voc.txt / output.txt).
    #[test]
    fn porter_golden_vocabulary() {
        let pairs = [
            ("caresses", "caress"),
            ("ponies", "poni"),
            ("ties", "ti"),
            ("caress", "caress"),
            ("cats", "cat"),
            ("feed", "feed"),
            ("agreed", "agre"),
            ("disabled", "disabl"),
            ("matting", "mat"),
            ("mating", "mate"),
            ("meeting", "meet"),
            ("milling", "mill"),
            ("messing", "mess"),
            ("meetings", "meet"),
            ("plastered", "plaster"),
            ("bled", "bled"),
            ("motoring", "motor"),
            ("sing", "sing"),
            ("conflated", "conflat"),
            ("troubled", "troubl"),
            ("sized", "size"),
            ("hopping", "hop"),
            ("tanned", "tan"),
            ("falling", "fall"),
            ("hissing", "hiss"),
            ("fizzed", "fizz"),
            ("failing", "fail"),
            ("filing", "file"),
            ("happy", "happi"),
            ("sky", "sky"),
            ("relational", "relat"),
            ("conditional", "condit"),
            ("rational", "ration"),
            ("valenci", "valenc"),
            ("hesitanci", "hesit"),
            ("digitizer", "digit"),
            ("conformabli", "conform"),
            ("radicalli", "radic"),
            ("differentli", "differ"),
            ("vileli", "vile"),
            ("analogousli", "analog"),
            ("vietnamization", "vietnam"),
            ("predication", "predic"),
            ("operator", "oper"),
            ("feudalism", "feudal"),
            ("decisiveness", "decis"),
            ("hopefulness", "hope"),
            ("callousness", "callous"),
            ("formality", "formal"),
            ("sensitivity", "sensit"),
            ("sensitiveness", "sensit"),
            ("irritability", "irrit"),
            ("allowance", "allow"),
            ("inference", "infer"),
            ("airliner", "airlin"),
            ("gyroscopic", "gyroscop"),
            ("adjustable", "adjust"),
            ("defensible", "defens"),
            ("irritant", "irrit"),
            ("replacement", "replac"),
            ("adjustment", "adjust"),
            ("dependent", "depend"),
            ("adoption", "adopt"),
            ("homologous", "homolog"),
            ("communism", "commun"),
            ("activate", "activ"),
            ("angularity", "angular"),
            ("effective", "effect"),
            ("bowdlerize", "bowdler"),
            ("probate", "probat"),
            ("rate", "rate"),
            ("cease", "ceas"),
            ("controll", "control"),
            ("roll", "roll"),
        ];
        for (word, want) in pairs {
            assert_eq!(stem_english(word), want, "{word}");
        }
    }

    #[test]
    fn porter_stable_on_already_stemmed_forms() {
        // Porter is not idempotent in general (agreed → agre → agr); these forms are stable.
        for word in [
            "run", "cat", "mate", "meet", "mill", "mess", "fail", "file", "sky", "control", "roll",
            "rate", "probat",
        ] {
            assert_eq!(stem_english(word), word, "{word}");
        }
        // Conflation is what matters: variants share a stem.
        assert_eq!(stem_english("running"), stem_english("runs"));
        assert_eq!(stem_english("cats"), stem_english("cat"));
    }

    #[test]
    fn porter_passthrough() {
        assert_eq!(stem_english("a"), "a");
        assert_eq!(stem_english("be"), "be");
        assert_eq!(stem_english("niño"), "niño"); // non-ASCII untouched
        assert_eq!(stem_english("Acting"), "Acting"); // non-lowercase untouched
        assert_eq!(stem_english("RUNNING"), "RUNNING");
        assert_eq!(StemmerType::None.stem("running"), "running");
    }

    #[test]
    fn spanish_golden_vocabulary() {
        let pairs = [
            ("casa", "casa"),
            ("casas", "casa"),
            ("gato", "gato"),
            ("gatos", "gato"),
            ("pez", "pez"),
            ("peces", "pez"),
            ("luz", "luz"),
            ("luces", "luz"),
            ("mujer", "muj"),
            ("mujeres", "muj"),
            ("color", "color"),
            ("colores", "color"),
            ("hablar", "habl"),
            ("hablando", "habl"),
            ("hablado", "habl"),
            ("comer", "com"),
            ("comiendo", "com"),
            ("comido", "com"),
            ("vivir", "viv"),
            ("viviendo", "viv"),
            ("vivido", "viv"),
            ("amistad", "amistad"),
            ("amistades", "amistad"),
            ("nacion", "nacion"),
            ("naciones", "nacion"),
            ("cancion", "can"),
            ("canciones", "can"),
            ("rapidamente", "rapida"),
            ("mes", "mes"), // short words guarded
            ("dos", "dos"),
            ("series", "serie"),
        ];
        for (word, want) in pairs {
            assert_eq!(stem_spanish(word), want, "{word}");
        }
    }

    #[test]
    fn spanish_pronouns_and_accents() {
        assert_eq!(stem_spanish("dándome"), "dando");
        assert_eq!(stem_spanish("dándoselo"), "dando");
        assert_eq!(stem_spanish("comerlo"), "com");
        assert_eq!(stem_spanish("comerlos"), "com");
        assert_eq!(stem_spanish("comérselo"), "com");
        assert_eq!(stem_spanish("hablándome"), "habl");
        assert_eq!(stem_spanish("hablándoselo"), "habl");
        assert_eq!(stem_spanish("canción"), "can");
        assert_eq!(stem_spanish("rápidamente"), "rapida");
        assert_eq!(stem_spanish("niño"), "niño"); // ñ preserved, short word guarded
        assert_eq!(stem_spanish("carlos"), "carlo"); // not stripped as car+los
        assert_eq!(stem_spanish("CASAS"), "CASAS"); // non-lowercase untouched
    }

    #[test]
    fn spanish_idempotent_on_golden() {
        for word in [
            "casas",
            "peces",
            "hablando",
            "hablándome",
            "hablándoselo",
            "comiendo",
            "comérselo",
            "amistades",
            "canciones",
            "dándome",
            "dándoselo",
            "comerlos",
        ] {
            let once = stem_spanish(word);
            assert_eq!(stem_spanish(&once), once, "{word}");
        }
    }

    #[test]
    fn option_strings_roundtrip() {
        for s in [
            StemmerType::None,
            StemmerType::English,
            StemmerType::Spanish,
        ] {
            assert_eq!(StemmerType::from_option_str(s.as_str()), Some(s));
            assert_eq!(StemmerType::from_u8(s as u8), Some(s));
        }
        assert_eq!(
            StemmerType::from_option_str("english"),
            Some(StemmerType::English)
        );
        assert_eq!(
            StemmerType::from_option_str("spanish"),
            Some(StemmerType::Spanish)
        );
        assert_eq!(StemmerType::from_option_str("klingon"), None);
    }
}
