use std::fmt;

/// Built-in stopword filtering strategy applied to normalized tokens during BM25 indexing and querying.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StopwordList {
    /// Do not filter stopwords.
    #[default]
    None = 0,
    /// Standard English stopwords (normalized / lowercase ASCII).
    English = 1,
    /// Standard Spanish stopwords (normalized under `nfkdCasefold`: accents folded, `ñ` preserved).
    Spanish = 2,
}

impl StopwordList {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::English => "en",
            Self::Spanish => "es",
        }
    }

    pub fn from_option_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "none" | "off" | "" => Some(Self::None),
            "en" | "eng" | "english" => Some(Self::English),
            "es" | "spa" | "spanish" | "espanol" | "español" => Some(Self::Spanish),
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

    /// Returns `true` if `normalized_token` is a stopword in this list.
    #[inline]
    pub fn is_stopword(&self, normalized_token: &str) -> bool {
        match self {
            Self::None => false,
            Self::English => ENGLISH_STOPWORDS.binary_search(&normalized_token).is_ok(),
            Self::Spanish => SPANISH_STOPWORDS.binary_search(&normalized_token).is_ok(),
        }
    }
}

impl fmt::Display for StopwordList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Strictly sorted standard English stopwords (Lucene / Snowball baseline).
const ENGLISH_STOPWORDS: &[&str] = &[
    "a", "about", "above", "after", "again", "against", "all", "am", "an", "and", "any", "are",
    "as", "at", "be", "because", "been", "before", "being", "below", "between", "both", "but",
    "by", "can", "could", "did", "do", "does", "doing", "down", "during", "each", "few", "for",
    "from", "further", "had", "has", "have", "having", "he", "her", "here", "hers", "herself",
    "him", "himself", "his", "how", "i", "if", "in", "into", "is", "it", "its", "itself", "just",
    "me", "more", "most", "my", "myself", "no", "nor", "not", "now", "of", "off", "on", "once",
    "only", "or", "other", "our", "ours", "ourselves", "out", "over", "own", "s", "same", "she",
    "should", "so", "some", "such", "t", "than", "that", "the", "their", "theirs", "them",
    "themselves", "then", "there", "these", "they", "this", "those", "through", "to", "too",
    "under", "until", "up", "very", "was", "we", "were", "what", "when", "where", "which",
    "while", "who", "whom", "why", "will", "with", "would", "you", "your", "yours", "yourself",
    "yourselves",
];

/// Strictly sorted Spanish stopwords normalized with `nfkdCasefold` (diacritics stripped, `ñ` kept).
const SPANISH_STOPWORDS: &[&str] = &[
    "a", "al", "algo", "algunas", "algunos", "ante", "antes", "asi", "aun", "bajo", "bien",
    "cada", "casi", "como", "con", "contra", "cual", "cuales", "cuando", "de", "del", "desde",
    "donde", "durante", "e", "el", "ella", "ellas", "ello", "ellos", "en", "entre", "era",
    "erais", "eramos", "eran", "eras", "eres", "es", "esa", "esas", "ese", "eso", "esos", "esta",
    "estaba", "estaban", "estado", "estais", "estamos", "estan", "estar", "estas", "este", "esto",
    "estos", "estoy", "estuvo", "fue", "fuera", "fueron", "fui", "ha", "habia", "habian",
    "habra", "hace", "hacen", "hacer", "hacia", "han", "has", "hasta", "hay", "he", "hemos", "la",
    "las", "le", "les", "lo", "los", "mas", "me", "mi", "mis", "mucho", "muchos", "muy", "nada",
    "ni", "no", "nos", "nosotras", "nosotros", "nuestra", "nuestras", "nuestro", "nuestros", "o",
    "os", "otra", "otras", "otro", "otros", "para", "pero", "poco", "por", "porque", "que",
    "quien", "quienes", "se", "sea", "segun", "ser", "sera", "si", "sido", "siempre", "sin",
    "sino", "sobre", "sois", "solamente", "solo", "somos", "son", "soy", "su", "sus", "suya",
    "suyas", "suyo", "suyos", "tambien", "tan", "tanto", "te", "tendria", "tenemos", "tener",
    "tengo", "ti", "tiene", "tienen", "toda", "todas", "todo", "todos", "tras", "tu", "tus",
    "tuya", "tuyas", "tuyo", "tuyos", "u", "un", "una", "unas", "uno", "unos", "usted", "ustedes",
    "va", "vamos", "van", "varias", "varios", "vaya", "vosotras", "vosotros", "vuestra",
    "vuestras", "vuestro", "vuestros", "y", "ya", "yo",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stopword_lists_strictly_sorted() {
        for pair in ENGLISH_STOPWORDS.windows(2) {
            assert!(
                pair[0] < pair[1],
                "ENGLISH_STOPWORDS out of order: {:?} >= {:?}",
                pair[0],
                pair[1]
            );
        }
        for pair in SPANISH_STOPWORDS.windows(2) {
            assert!(
                pair[0] < pair[1],
                "SPANISH_STOPWORDS out of order: {:?} >= {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn test_stopword_lookup() {
        assert!(!StopwordList::None.is_stopword("the"));
        assert!(StopwordList::English.is_stopword("the"));
        assert!(!StopwordList::English.is_stopword("graph"));
        assert!(StopwordList::Spanish.is_stopword("tambien"));
        assert!(StopwordList::Spanish.is_stopword("para"));
        assert!(!StopwordList::Spanish.is_stopword("grafo"));
    }
}
