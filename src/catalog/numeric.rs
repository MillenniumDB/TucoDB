//! Cross-type numeric semantics shared by comparisons, `==`, hash joins and index lookups.
//!
//! `Int`, `Double` and `Decimal` values compare by numeric value:
//! - `Int` vs `Double` is exact (no rounding through `f64`).
//! - `Int` vs `Decimal` is exact.
//! - `Decimal` vs `Double` converts the Decimal to the nearest `f64` (like PostgreSQL), so
//!   `decimal("0.1") == 0.1`. Above about 4.5e11, adjacent Decimals share one `f64`, so two
//!   different Decimals can both equal the same Double.

use std::cmp::Ordering;

use crate::catalog::decimal::Decimal;
use crate::catalog::value::{Value, ValueDiskType};

const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;

/// Exact comparison of an integer with a double; `None` if `x` is NaN.
pub fn cmp_int_f64(i: i64, x: f64) -> Option<Ordering> {
    if x.is_nan() {
        return None;
    }
    if x >= TWO_POW_63 {
        return Some(Ordering::Less);
    }
    if x < -TWO_POW_63 {
        return Some(Ordering::Greater);
    }
    // |t| < 2^63 (or t == -2^63), so the cast is exact.
    let t = x.trunc();
    Some(match i.cmp(&(t as i64)) {
        Ordering::Equal => t.partial_cmp(&x).expect("not NaN"),
        other => other,
    })
}

/// The integer equal to `x`, if `x` is integral and within the `i64` range.
pub fn f64_as_exact_int(x: f64) -> Option<i64> {
    (x.fract() == 0.0 && (-TWO_POW_63..TWO_POW_63).contains(&x)).then_some(x as i64)
}

/// Inclusive range of Decimal units whose `to_f64` equals `x` (empty: `None`). The range is
/// contiguous because `to_f64` is monotonic; it has one element below about 4.5e11.
pub fn decimal_units_equal_to_f64(x: f64) -> Option<(i64, i64)> {
    if !x.is_finite() || x.abs() > 1e15 {
        return None;
    }
    let eq = |u: i64| Decimal::from_units(u).to_f64() == x;
    let center = (x * Decimal::UNITS as f64).round() as i64;
    let seed = (-2..=2)
        .filter_map(|d| center.checked_add(d))
        .find(|&u| eq(u))?;
    let (mut lo, mut hi) = (seed, seed);
    while lo > i64::MIN && eq(lo - 1) {
        lo -= 1;
    }
    while hi < i64::MAX && eq(hi + 1) {
        hi += 1;
    }
    Some((lo, hi))
}

fn record(tag: ValueDiskType, payload: [u8; 8]) -> [u8; 9] {
    let mut r = [0u8; 9];
    r[0] = tag as u8;
    r[1..9].copy_from_slice(&payload);
    r
}

fn int_rec(i: i64) -> [u8; 9] {
    record(ValueDiskType::Integer, Value::encode_sortable_i64(i))
}

fn dec_rec(u: i64) -> [u8; 9] {
    record(ValueDiskType::Decimal, Value::encode_sortable_i64(u))
}

fn push_double(out: &mut Vec<([u8; 9], [u8; 9])>, x: f64) {
    let r = record(ValueDiskType::Double, Value::encode_sortable_f64(x));
    out.push((r, r));
    // 0.0 and -0.0 are equal but encoded differently.
    if x == 0.0 {
        let r = record(ValueDiskType::Double, Value::encode_sortable_f64(-x));
        out.push((r, r));
    }
}

/// Every stored 9-byte encoding equal to the numeric `value` under `==`, as inclusive
/// `(min, max)` record ranges (most are single points). `None` if `value` is not a number;
/// an empty list if nothing can equal it (NaN).
pub fn equal_numeric_encodings(value: &Value) -> Option<Vec<([u8; 9], [u8; 9])>> {
    let mut out = Vec::with_capacity(3);
    match *value {
        Value::Int(i) => {
            out.push((int_rec(i), int_rec(i)));
            let x = i as f64;
            if cmp_int_f64(i, x) == Some(Ordering::Equal) {
                push_double(&mut out, x);
            }
            if let Some(d) = Decimal::from_int(i) {
                out.push((dec_rec(d.units()), dec_rec(d.units())));
            }
        }
        Value::Double(x) => {
            if x.is_nan() {
                return Some(out);
            }
            push_double(&mut out, x);
            if let Some(i) = f64_as_exact_int(x) {
                out.push((int_rec(i), int_rec(i)));
            }
            if let Some((lo, hi)) = decimal_units_equal_to_f64(x) {
                out.push((dec_rec(lo), dec_rec(hi)));
            }
        }
        Value::Decimal(d) => {
            out.push((dec_rec(d.units()), dec_rec(d.units())));
            if d.units() % Decimal::UNITS == 0 {
                let i = d.units() / Decimal::UNITS;
                out.push((int_rec(i), int_rec(i)));
            }
            push_double(&mut out, d.to_f64());
        }
        _ => return None,
    }
    out.sort_unstable();
    Some(out)
}

/// A hashable stand-in for a numeric join key such that `canonical(a) == canonical(b)` exactly
/// when `a == b` (except for non-integral values above about 4.5e11, where a Double matches no
/// Decimal). Integral values become `Int`; other Doubles become the Decimal they equal, if any.
pub fn canonical_numeric_key(value: &Value) -> Option<Value> {
    Some(match *value {
        Value::Int(_) => return None,
        Value::Double(x) => match f64_as_exact_int(x) {
            Some(i) => Value::Int(i),
            None => match decimal_units_equal_to_f64(x) {
                Some((lo, hi)) if lo == hi => Value::Decimal(Decimal::from_units(lo)),
                // -0.0 and 0.0 are integral, so only NaN, infinities and huge values get here.
                _ => return None,
            },
        },
        Value::Decimal(d) if d.units() % Decimal::UNITS == 0 => {
            Value::Int(d.units() / Decimal::UNITS)
        }
        Value::Decimal(_) => return None,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_vs_double_is_exact() {
        assert_eq!(cmp_int_f64(5, 5.0), Some(Ordering::Equal));
        assert_eq!(cmp_int_f64(5, 5.5), Some(Ordering::Less));
        assert_eq!(cmp_int_f64(-5, -5.5), Some(Ordering::Greater));
        assert_eq!(cmp_int_f64(9_007_199_254_740_993, 9_007_199_254_740_992.0), Some(Ordering::Greater));
        assert_eq!(cmp_int_f64(i64::MAX, TWO_POW_63), Some(Ordering::Less));
        assert_eq!(cmp_int_f64(i64::MIN, -TWO_POW_63), Some(Ordering::Equal));
        assert_eq!(cmp_int_f64(0, f64::NAN), None);
        assert_eq!(cmp_int_f64(0, -0.0), Some(Ordering::Equal));
    }

    #[test]
    fn decimal_preimage_of_double() {
        assert_eq!(decimal_units_equal_to_f64(0.1), Some((1000, 1000)));
        assert_eq!(decimal_units_equal_to_f64(-2.75), Some((-27500, -27500)));
        assert_eq!(decimal_units_equal_to_f64(0.30000000000000004), None);
        assert_eq!(decimal_units_equal_to_f64(0.00001), None);
        let (lo, hi) = decimal_units_equal_to_f64(9e14).unwrap();
        assert!(hi > lo, "adjacent Decimals share an f64 at 9e14");
        assert!((lo..=hi).all(|u| Decimal::from_units(u).to_f64() == 9e14));
    }

    #[test]
    fn encodings_cover_all_numeric_types() {
        let tags = |v: Value| {
            equal_numeric_encodings(&v)
                .unwrap()
                .iter()
                .map(|(a, _)| a[0])
                .collect::<Vec<_>>()
        };
        let (i, d, x) = (
            ValueDiskType::Integer as u8,
            ValueDiskType::Decimal as u8,
            ValueDiskType::Double as u8,
        );
        let mut all = vec![i, d, x];
        all.sort_unstable();
        assert_eq!(tags(Value::Int(5)), all);
        assert_eq!(tags(Value::Double(5.0)), all);
        assert_eq!(tags(Value::Decimal(Decimal::parse("5").unwrap())), all);
        let mut dx = vec![d, x];
        dx.sort_unstable();
        assert_eq!(tags(Value::Double(0.1)), dx);
        assert_eq!(tags(Value::Double(0.30000000000000004)), vec![x]);
        assert_eq!(tags(Value::Int(9_007_199_254_740_993)), vec![i]);
        assert!(tags(Value::Double(f64::NAN)).is_empty());
        // Both zeros.
        assert_eq!(tags(Value::Int(0)).iter().filter(|&&t| t == x).count(), 2);
        assert_eq!(equal_numeric_encodings(&Value::string("5")), None);
    }

    #[test]
    fn canonical_keys_match_equality() {
        let dec = |s: &str| Value::Decimal(Decimal::parse(s).unwrap());
        assert_eq!(canonical_numeric_key(&Value::Double(5.0)), Some(Value::Int(5)));
        assert_eq!(canonical_numeric_key(&dec("5")), Some(Value::Int(5)));
        assert_eq!(canonical_numeric_key(&Value::Double(0.1)), Some(dec("0.1")));
        assert_eq!(canonical_numeric_key(&dec("0.1")), None);
        assert_eq!(canonical_numeric_key(&Value::Double(-0.0)), Some(Value::Int(0)));
        assert_eq!(canonical_numeric_key(&Value::Double(0.30000000000000004)), None);
        assert_eq!(canonical_numeric_key(&Value::Int(3)), None);
    }
}
