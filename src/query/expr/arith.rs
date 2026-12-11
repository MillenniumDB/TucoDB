//! Numeric semantics of the MQL arithmetic operators over `Int`, `Decimal` and `Double`.
//!
//! - Any `Double` operand makes the result a `Double`.
//! - Otherwise, any `Decimal` operand makes the result an exact `Decimal` (Ints are exact
//!   Decimals), rounded half-to-even to 4 places where needed.
//! - Two Ints give an Int, except that `/` always gives a Double.
//! - Int or Decimal results that do not fit promote to Double.
//! - A zero divisor or a non-numeric operand gives NULL.

use crate::catalog::{Decimal, Value};

#[derive(Clone, Copy)]
enum Num {
    Int(i64),
    Dec(Decimal),
    Dbl(f64),
}

impl Num {
    #[inline]
    fn of(v: &Value) -> Option<Self> {
        match v {
            Value::Int(i) => Some(Self::Int(*i)),
            Value::Decimal(d) => Some(Self::Dec(*d)),
            Value::Double(d) => Some(Self::Dbl(*d)),
            _ => None,
        }
    }

    fn f64(self) -> f64 {
        match self {
            Self::Int(i) => i as f64,
            Self::Dec(d) => d.to_f64(),
            Self::Dbl(d) => d,
        }
    }

    /// The value in `Decimal` units; `None` for Doubles.
    fn units(self) -> Option<i128> {
        match self {
            Self::Int(i) => Some(Decimal::int_units_i128(i)),
            Self::Dec(d) => Some(d.units_i128()),
            Self::Dbl(_) => None,
        }
    }
}

/// Both operands in `Decimal` units, or `None` when a Double is involved (use `f64` then).
#[inline]
fn classify(a: Num, b: Num) -> Option<(i128, i128)> {
    Some((a.units()?, b.units()?))
}

fn decimal_or_double(units: Option<i128>, fallback: impl FnOnce() -> f64) -> Value {
    match units.and_then(Decimal::from_units_i128) {
        Some(d) => Value::Decimal(d),
        None => Value::Double(fallback()),
    }
}

/// `l + r`.
#[inline]
pub fn add(l: &Value, r: &Value) -> Value {
    if let (Value::Int(a), Value::Int(b)) = (l, r) {
        return a
            .checked_add(*b)
            .map_or_else(|| Value::Double(*a as f64 + *b as f64), Value::Int);
    }
    let (Some(a), Some(b)) = (Num::of(l), Num::of(r)) else {
        return Value::Null;
    };
    match classify(a, b) {
        None => Value::Double(a.f64() + b.f64()),
        Some((x, y)) => decimal_or_double(Some(x + y), || a.f64() + b.f64()),
    }
}

/// `l - r` (unary minus is `0 - r`).
#[inline]
pub fn sub(l: &Value, r: &Value) -> Value {
    if let (Value::Int(a), Value::Int(b)) = (l, r) {
        return a
            .checked_sub(*b)
            .map_or_else(|| Value::Double(*a as f64 - *b as f64), Value::Int);
    }
    let (Some(a), Some(b)) = (Num::of(l), Num::of(r)) else {
        return Value::Null;
    };
    match classify(a, b) {
        None => Value::Double(a.f64() - b.f64()),
        Some((x, y)) => decimal_or_double(Some(x - y), || a.f64() - b.f64()),
    }
}

/// `l * r`.
#[inline]
pub fn mul(l: &Value, r: &Value) -> Value {
    if let (Value::Int(a), Value::Int(b)) = (l, r) {
        return a
            .checked_mul(*b)
            .map_or_else(|| Value::Double(*a as f64 * *b as f64), Value::Int);
    }
    let (Some(a), Some(b)) = (Num::of(l), Num::of(r)) else {
        return Value::Null;
    };
    let dbl = || a.f64() * b.f64();
    match (a, b) {
        (Num::Dbl(_), _) | (_, Num::Dbl(_)) => Value::Double(dbl()),
        // Two Ints took the fast path above. An Int factor needs no rounding.
        (Num::Int(x), Num::Int(y)) => x
            .checked_mul(y)
            .map_or_else(|| Value::Double(dbl()), Value::Int),
        (Num::Dec(d), Num::Int(i)) | (Num::Int(i), Num::Dec(d)) => {
            decimal_or_double(Some(d.units_i128() * i128::from(i)), dbl)
        }
        (Num::Dec(x), Num::Dec(y)) => match x.checked_mul(y) {
            Some(p) => Value::Decimal(p),
            None => Value::Double(dbl()),
        },
    }
}

/// `l / r`: Double for Int / Int, Decimal if a Decimal is involved, Double if a Double is.
#[inline]
pub fn div(l: &Value, r: &Value) -> Value {
    if let (Value::Int(a), Value::Int(b)) = (l, r) {
        return if *b == 0 {
            Value::Null
        } else {
            Value::Double(*a as f64 / *b as f64)
        };
    }
    let (Some(a), Some(b)) = (Num::of(l), Num::of(r)) else {
        return Value::Null;
    };
    if b.f64() == 0.0 {
        return Value::Null;
    }
    // Two Ints took the fast path above, so a Decimal is involved unless a Double is.
    let dbl = || a.f64() / b.f64();
    match classify(a, b) {
        None => Value::Double(dbl()),
        Some((x, y)) => match Decimal::div_units(x, y) {
            Some(q) => Value::Decimal(q),
            None => Value::Double(dbl()),
        },
    }
}

/// `l % r`: remainder with the sign of the dividend.
#[inline]
pub fn rem(l: &Value, r: &Value) -> Value {
    if let (Value::Int(a), Value::Int(b)) = (l, r) {
        // `checked_rem` only fails for i64::MIN % -1, whose remainder is 0.
        return if *b == 0 {
            Value::Null
        } else {
            Value::Int(a.checked_rem(*b).unwrap_or(0))
        };
    }
    let (Some(a), Some(b)) = (Num::of(l), Num::of(r)) else {
        return Value::Null;
    };
    if b.f64() == 0.0 {
        return Value::Null;
    }
    match classify(a, b) {
        None => Value::Double(a.f64() % b.f64()),
        // |remainder| <= the Decimal operand, so it always fits.
        Some((x, y)) => decimal_or_double(Some(x % y), || a.f64() % b.f64()),
    }
}
