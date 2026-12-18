use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;

use crate::catalog::Value;
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::expr::BindingExpr;

/// Supported string edit-distance metrics for `EDIT_DISTANCE(lhs, rhs[, metric])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EditDistanceMetric {
    #[default]
    Levenshtein,
    Lcs,
    Hamming,
    Jaro,
    JaroWinkler,
    Damerau,
}

impl EditDistanceMetric {
    /// Canonical uppercase name displayed in plans and error messages.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Levenshtein => "LEVENSHTEIN",
            Self::Lcs => "LCS",
            Self::Hamming => "HAMMING",
            Self::Jaro => "JARO",
            Self::JaroWinkler => "JARO_WINKLER",
            Self::Damerau => "DAMERAU",
        }
    }

    /// Parses a metric name (case-insensitive).
    pub fn parse(name: &str) -> std::result::Result<Self, String> {
        match name.to_ascii_uppercase().as_str() {
            "LEVENSHTEIN" => Ok(Self::Levenshtein),
            "LCS" => Ok(Self::Lcs),
            "HAMMING" => Ok(Self::Hamming),
            "JARO" => Ok(Self::Jaro),
            "JARO_WINKLER" | "JARO-WINKLER" => Ok(Self::JaroWinkler),
            "DAMERAU" | "DAMERAU_LEVENSHTEIN" | "DAMERAU-LEVENSHTEIN" => Ok(Self::Damerau),
            _ => Err(format!(
                "Invalid EDIT_DISTANCE metric '{}': supported metrics are LEVENSHTEIN, LCS, HAMMING, JARO, JARO_WINKLER, DAMERAU",
                name
            )),
        }
    }

    /// Evaluates this metric on two UTF-8 strings, returning `Value::Int`, `Value::Double`,
    /// or `Value::Null` (for `HAMMING` on unequal-length strings).
    pub fn eval(self, a: &str, b: &str) -> Value {
        match self {
            Self::Levenshtein => Value::Int(levenshtein_distance(a, b) as i64),
            Self::Lcs => Value::Int(lcs_distance(a, b) as i64),
            Self::Hamming => match hamming_distance(a, b) {
                Some(d) => Value::Int(d as i64),
                None => Value::Null,
            },
            Self::Jaro => Value::Double(jaro_distance(a, b)),
            Self::JaroWinkler => Value::Double(jaro_winkler_distance(a, b)),
            Self::Damerau => Value::Int(damerau_levenshtein_distance(a, b) as i64),
        }
    }
}

impl fmt::Display for EditDistanceMetric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Computes the Levenshtein edit distance between two UTF-8 strings in Unicode scalar values
/// (`char`), using $O(\min(m, n))$ auxiliary space and an ASCII fast path.
pub fn levenshtein_distance(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    if a.is_ascii() && b.is_ascii() {
        return levenshtein_slice(a.as_bytes(), b.as_bytes());
    }
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    levenshtein_slice(&a_chars, &b_chars)
}

fn strip_common_affixes<'a, T: Eq>(mut a: &'a [T], mut b: &'a [T]) -> (&'a [T], &'a [T]) {
    let prefix = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
    a = &a[prefix..];
    b = &b[prefix..];

    let suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    a = &a[..a.len() - suffix];
    b = &b[..b.len() - suffix];
    (a, b)
}

fn levenshtein_slice<'a, T: Eq>(a: &'a [T], b: &'a [T]) -> usize {
    let (mut a, mut b) = strip_common_affixes(a, b);
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }

    // Keep `b` as the shorter slice so the DP row uses O(min(m, n)) memory.
    if a.len() < b.len() {
        std::mem::swap(&mut a, &mut b);
    }

    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev_diag = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let old_above = row[j + 1];
            let sub_cost = if ca == cb { prev_diag } else { prev_diag + 1 };
            let ins_cost = row[j] + 1;
            let del_cost = old_above + 1;
            row[j + 1] = sub_cost.min(ins_cost).min(del_cost);
            prev_diag = old_above;
        }
    }
    row[b.len()]
}

/// Computes the Longest Common Subsequence (indel) distance `|a| + |b| - 2 * LCS(a, b)`
/// in Unicode scalar values, using $O(\min(m, n))$ auxiliary space.
pub fn lcs_distance(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    if a.is_ascii() && b.is_ascii() {
        return lcs_distance_slice(a.as_bytes(), b.as_bytes());
    }
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    lcs_distance_slice(&a_chars, &b_chars)
}

fn lcs_distance_slice<'a, T: Eq>(a: &'a [T], b: &'a [T]) -> usize {
    let (mut a, mut b) = strip_common_affixes(a, b);
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }

    if a.len() < b.len() {
        std::mem::swap(&mut a, &mut b);
    }

    let mut row = vec![0usize; b.len() + 1];
    for ca in a {
        let mut prev_diag = 0usize;
        for (j, cb) in b.iter().enumerate() {
            let old_above = row[j + 1];
            row[j + 1] = if ca == cb {
                prev_diag + 1
            } else {
                old_above.max(row[j])
            };
            prev_diag = old_above;
        }
    }
    let lcs_len = row[b.len()];
    a.len() + b.len() - 2 * lcs_len
}

/// Computes strict Hamming distance (number of differing character positions).
/// Returns `None` if the strings have different character lengths.
pub fn hamming_distance(a: &str, b: &str) -> Option<usize> {
    if a.is_ascii() && b.is_ascii() {
        let ab = a.as_bytes();
        let bb = b.as_bytes();
        if ab.len() != bb.len() {
            return None;
        }
        return Some(ab.iter().zip(bb.iter()).filter(|(x, y)| x != y).count());
    }
    let mut it_a = a.chars();
    let mut it_b = b.chars();
    let mut dist = 0usize;
    loop {
        match (it_a.next(), it_b.next()) {
            (Some(ca), Some(cb)) => {
                if ca != cb {
                    dist += 1;
                }
            }
            (None, None) => return Some(dist),
            _ => return None,
        }
    }
}

/// Computes the Jaro similarity in `[0.0, 1.0]` over Unicode scalar values.
fn jaro_similarity_slice<T: Eq>(a: &[T], b: &[T]) -> f64 {
    let len_a = a.len();
    let len_b = b.len();
    if len_a == 0 && len_b == 0 {
        return 1.0;
    }
    if len_a == 0 || len_b == 0 {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }

    let match_window = (len_a.max(len_b) / 2).saturating_sub(1);
    let mut a_matched = vec![false; len_a];
    let mut b_matched = vec![false; len_b];
    let mut matches = 0usize;

    for i in 0..len_a {
        let start = i.saturating_sub(match_window);
        let end = (i + match_window + 1).min(len_b);
        for j in start..end {
            if !b_matched[j] && a[i] == b[j] {
                a_matched[i] = true;
                b_matched[j] = true;
                matches += 1;
                break;
            }
        }
    }

    if matches == 0 {
        return 0.0;
    }

    let mut transpositions = 0usize;
    let mut k = 0usize;
    for i in 0..len_a {
        if !a_matched[i] {
            continue;
        }
        while !b_matched[k] {
            k += 1;
        }
        if a[i] != b[k] {
            transpositions += 1;
        }
        k += 1;
    }

    let m = matches as f64;
    let t = (transpositions as f64) * 0.5;
    ((m / len_a as f64) + (m / len_b as f64) + ((m - t) / m)) / 3.0
}

#[inline]
fn similarity_to_unit_distance(sim: f64) -> f64 {
    let dist = (1.0 - sim).clamp(0.0, 1.0);
    if dist == 0.0 { 0.0 } else { dist }
}

/// Computes the Jaro distance `1.0 - jaro_similarity(a, b)` in `[0.0, 1.0]`.
pub fn jaro_distance(a: &str, b: &str) -> f64 {
    if a == b {
        return 0.0;
    }
    let sim = if a.is_ascii() && b.is_ascii() {
        jaro_similarity_slice(a.as_bytes(), b.as_bytes())
    } else {
        let a_chars: Vec<char> = a.chars().collect();
        let b_chars: Vec<char> = b.chars().collect();
        jaro_similarity_slice(&a_chars, &b_chars)
    };
    similarity_to_unit_distance(sim)
}

/// Computes the Jaro-Winkler distance `1.0 - jaro_winkler_similarity(a, b)` in `[0.0, 1.0]`
/// using the standard Winkler prefix weight `p = 0.1` and max prefix length `4`.
pub fn jaro_winkler_distance(a: &str, b: &str) -> f64 {
    if a == b {
        return 0.0;
    }
    let (sim, prefix_len) = if a.is_ascii() && b.is_ascii() {
        let ab = a.as_bytes();
        let bb = b.as_bytes();
        let p = ab
            .iter()
            .zip(bb.iter())
            .take(4)
            .take_while(|(x, y)| x == y)
            .count();
        (jaro_similarity_slice(ab, bb), p)
    } else {
        let a_chars: Vec<char> = a.chars().collect();
        let b_chars: Vec<char> = b.chars().collect();
        let p = a_chars
            .iter()
            .zip(b_chars.iter())
            .take(4)
            .take_while(|(x, y)| x == y)
            .count();
        (jaro_similarity_slice(&a_chars, &b_chars), p)
    };
    let jw_sim = sim + (prefix_len as f64) * 0.1 * (1.0 - sim);
    similarity_to_unit_distance(jw_sim)
}

/// Computes the true (unrestricted) Damerau-Levenshtein distance using the Lowrance-Wagner
/// algorithm (insertions, deletions, substitutions, and adjacent transpositions, cost 1 each).
pub fn damerau_levenshtein_distance(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    if a.is_ascii() && b.is_ascii() {
        return damerau_slice(a.as_bytes(), b.as_bytes());
    }
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    damerau_slice(&a_chars, &b_chars)
}

fn damerau_slice<T: Eq + Hash + Copy>(a: &[T], b: &[T]) -> usize {
    let (a, b) = strip_common_affixes(a, b);
    let m = a.len();
    let n = b.len();
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }

    let max_dist = m + n;
    let cols = n + 2;
    let mut d = vec![0usize; (m + 2) * cols];

    // Row 0 and Column 0 sentinels
    for cell in d.iter_mut().take(cols) {
        *cell = max_dist;
    }
    for i in 0..=m {
        d[(i + 1) * cols] = max_dist;
        d[(i + 1) * cols + 1] = i;
    }
    for j in 0..=n {
        d[cols + j + 1] = j;
    }

    let mut da: HashMap<T, usize> = HashMap::new();
    for i in 1..=m {
        let mut db = 0usize;
        for j in 1..=n {
            let k = da.get(&b[j - 1]).copied().unwrap_or(0);
            let l = db;
            let cost = if a[i - 1] == b[j - 1] {
                db = j;
                0
            } else {
                1
            };
            let sub = d[i * cols + j] + cost;
            let ins = d[(i + 1) * cols + j] + 1;
            let del = d[i * cols + j + 1] + 1;
            let trans = d[k * cols + l].saturating_add((i - k) + (j - l) - 1);
            d[(i + 1) * cols + j + 1] = sub.min(ins).min(del).min(trans);
        }
        da.insert(a[i - 1], i);
    }

    d[(m + 1) * cols + (n + 1)]
}

#[derive(Debug)]
enum EditDistanceMode {
    /// Default (omitted) or constant literal metric resolved at plan time.
    Fixed {
        metric: EditDistanceMetric,
        explicit: bool,
    },
    /// Dynamic metric expression (e.g. `$param` or variable property).
    Dynamic(Box<dyn BindingExpr>),
}

/// Evaluates `EDIT_DISTANCE(lhs, rhs[, metric])`, returning `Value::Int` or `Value::Double`
/// for string inputs, or `Value::Null` when any input is `null`, non-string, or when
/// `HAMMING` receives strings of different lengths.
#[derive(Debug)]
pub struct EditDistanceExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
    mode: EditDistanceMode,
}

impl EditDistanceExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self::fixed(lhs, rhs, EditDistanceMetric::Levenshtein, false)
    }

    pub fn fixed(
        lhs: Box<dyn BindingExpr>,
        rhs: Box<dyn BindingExpr>,
        metric: EditDistanceMetric,
        explicit: bool,
    ) -> Self {
        Self {
            lhs,
            rhs,
            mode: EditDistanceMode::Fixed { metric, explicit },
        }
    }

    pub fn dynamic(
        lhs: Box<dyn BindingExpr>,
        rhs: Box<dyn BindingExpr>,
        metric: Box<dyn BindingExpr>,
    ) -> Self {
        Self {
            lhs,
            rhs,
            mode: EditDistanceMode::Dynamic(metric),
        }
    }
}

impl fmt::Display for EditDistanceExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.mode {
            EditDistanceMode::Fixed {
                explicit: false, ..
            } => write!(f, "EDIT_DISTANCE({}, {})", self.lhs, self.rhs),
            EditDistanceMode::Fixed {
                metric,
                explicit: true,
            } => write!(
                f,
                "EDIT_DISTANCE({}, {}, \"{}\")",
                self.lhs, self.rhs, metric
            ),
            EditDistanceMode::Dynamic(m) => {
                write!(f, "EDIT_DISTANCE({}, {}, {})", self.lhs, self.rhs, m)
            }
        }
    }
}

impl BindingExpr for EditDistanceExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        let metric = match &self.mode {
            EditDistanceMode::Fixed { metric, .. } => *metric,
            EditDistanceMode::Dynamic(expr) => {
                let mv = expr.eval(ctx)?;
                let Value::String(ms) = &*mv else {
                    return Ok(Cow::Owned(Value::Null));
                };
                EditDistanceMetric::parse(ms).map_err(DatabaseError::QueryExecution)?
            }
        };
        match (&*l, &*r) {
            (Value::String(a), Value::String(b)) => Ok(Cow::Owned(metric.eval(a, b))),
            _ => Ok(Cow::Owned(Value::Null)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_metric_parsing() {
        assert_eq!(
            EditDistanceMetric::parse("levenshtein"),
            Ok(EditDistanceMetric::Levenshtein)
        );
        assert_eq!(
            EditDistanceMetric::parse("LCS"),
            Ok(EditDistanceMetric::Lcs)
        );
        assert_eq!(
            EditDistanceMetric::parse("hamming"),
            Ok(EditDistanceMetric::Hamming)
        );
        assert_eq!(
            EditDistanceMetric::parse("Jaro"),
            Ok(EditDistanceMetric::Jaro)
        );
        assert_eq!(
            EditDistanceMetric::parse("jaro_winkler"),
            Ok(EditDistanceMetric::JaroWinkler)
        );
        assert_eq!(
            EditDistanceMetric::parse("JARO-WINKLER"),
            Ok(EditDistanceMetric::JaroWinkler)
        );
        assert_eq!(
            EditDistanceMetric::parse("DAMERAU"),
            Ok(EditDistanceMetric::Damerau)
        );
        assert_eq!(
            EditDistanceMetric::parse("damerau_levenshtein"),
            Ok(EditDistanceMetric::Damerau)
        );
        assert!(EditDistanceMetric::parse("unknown").is_err());
    }

    #[test]
    fn test_levenshtein_basic_and_unicode() {
        assert_eq!(levenshtein_distance("", ""), 0);
        assert_eq!(levenshtein_distance("", "abc"), 3);
        assert_eq!(levenshtein_distance("abc", ""), 3);
        assert_eq!(levenshtein_distance("same", "same"), 0);
        assert_eq!(levenshtein_distance("kitten", "sitting"), 3);
        assert_eq!(levenshtein_distance("sitting", "kitten"), 3);
        assert_eq!(levenshtein_distance("saturday", "sunday"), 3);
        assert_eq!(levenshtein_distance("Alpha", "alpha"), 1);
        assert_eq!(levenshtein_distance("ab", "ba"), 2);
        assert_eq!(levenshtein_distance("café", "cafe"), 1);
        assert_eq!(levenshtein_distance("ñandú", "nandu"), 2);
        assert_eq!(levenshtein_distance("🦀rust", "🐍rust"), 1);
        assert_eq!(levenshtein_distance("日本語", "日本"), 1);
    }

    #[test]
    fn test_lcs_distance() {
        assert_eq!(lcs_distance("", ""), 0);
        assert_eq!(lcs_distance("", "abc"), 3);
        assert_eq!(lcs_distance("abc", "abc"), 0);
        // "kitten" vs "sitting": LCS is "ittn" (4) -> 6 + 7 - 8 = 5
        assert_eq!(lcs_distance("kitten", "sitting"), 5);
        // "ab" vs "ba": LCS is 1 -> 2 + 2 - 2 = 2
        assert_eq!(lcs_distance("ab", "ba"), 2);
        // Substitution costs 2 (delete + insert) in LCS distance
        assert_eq!(lcs_distance("café", "cafe"), 2);
        assert_eq!(lcs_distance("abcdef", "acdf"), 2);
    }

    #[test]
    fn test_hamming_distance() {
        assert_eq!(hamming_distance("", ""), Some(0));
        assert_eq!(hamming_distance("karolin", "kathrin"), Some(3));
        assert_eq!(hamming_distance("1011101", "1001001"), Some(2));
        assert_eq!(hamming_distance("abc", "abcd"), None);
        assert_eq!(hamming_distance("café", "cafe"), Some(1));
        assert_eq!(hamming_distance("🦀a", "🐍b"), Some(2));
        assert_eq!(hamming_distance("🦀", "ab"), None);
    }

    #[test]
    fn test_jaro_and_jaro_winkler_distance() {
        assert_eq!(jaro_distance("", ""), 0.0);
        assert_eq!(jaro_distance("abc", "abc"), 0.0);
        assert_eq!(jaro_distance("", "abc"), 1.0);
        assert_eq!(jaro_distance("abc", "xyz"), 1.0);
        assert_eq!(jaro_winkler_distance("", ""), 0.0);
        assert_eq!(jaro_winkler_distance("abc", "abc"), 0.0);
        assert_eq!(jaro_winkler_distance("abc", "xyz"), 1.0);

        // MARTHA vs MARHTA: jaro_sim = 17/18, prefix = 3 -> jw_sim = 17/18 + 0.3*(1/18) = 17.3/18
        let jd = jaro_distance("MARTHA", "MARHTA");
        assert!((jd - (1.0 - 17.0 / 18.0)).abs() < 1e-12, "jd={jd}");
        let jwd = jaro_winkler_distance("MARTHA", "MARHTA");
        let expected_jw_sim = (17.0 / 18.0) + 3.0 * 0.1 * (1.0 - 17.0 / 18.0);
        assert!((jwd - (1.0 - expected_jw_sim)).abs() < 1e-12, "jwd={jwd}");
        assert!(jwd < jd);

        // DWAYNE vs DUANE: jaro_sim = (4/6 + 4/5 + 4/4)/3 = 37/45, prefix = 1 -> jw_sim = 0.84
        let jd2 = jaro_distance("DWAYNE", "DUANE");
        assert!((jd2 - (1.0 - 37.0 / 45.0)).abs() < 1e-12, "jd2={jd2}");
        let jwd2 = jaro_winkler_distance("DWAYNE", "DUANE");
        assert!((jwd2 - 0.16).abs() < 1e-12, "jwd2={jwd2}");

        // Unicode
        assert!(jaro_distance("café", "cafe") > 0.0 && jaro_distance("café", "cafe") < 0.5);
        assert!(jaro_winkler_distance("café", "cafe") < jaro_distance("café", "cafe"));
    }

    #[test]
    fn test_damerau_levenshtein_distance() {
        assert_eq!(damerau_levenshtein_distance("", ""), 0);
        assert_eq!(damerau_levenshtein_distance("", "abc"), 3);
        assert_eq!(damerau_levenshtein_distance("abc", "abc"), 0);
        assert_eq!(damerau_levenshtein_distance("ab", "ba"), 1);
        // True unrestricted Damerau-Levenshtein: "ca" -> "ac" -> "abc" = 2 (OSA would return 3)
        assert_eq!(damerau_levenshtein_distance("ca", "abc"), 2);
        assert_eq!(damerau_levenshtein_distance("abc", "ca"), 2);
        assert_eq!(damerau_levenshtein_distance("MARTHA", "MARHTA"), 1);
        assert_eq!(damerau_levenshtein_distance("café", "caéf"), 1);
    }
}
