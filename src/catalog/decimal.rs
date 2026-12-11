//! Fixed-point decimal numbers with 4 fractional digits.
//!
//! A [`Decimal`] is an `i64` counting units of `10^-4` (so `Decimal(27_500)` is `2.75`). The disk
//! encoding is the same order-preserving `i64` as before; only its interpretation is scaled.
//! Results with more than 4 fractional digits are rounded half-to-even (banker's rounding).

use std::cmp::Ordering;
use std::fmt;

/// An exact decimal number: an `i64` count of `10^-4` units (range about ±922 trillion).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Decimal(pub i64);

impl Decimal {
    /// Number of fractional decimal digits.
    pub const SCALE: u32 = 4;
    /// Units per whole number (`10^SCALE`).
    pub const UNITS: i64 = 10_000;
    const UNITS_I128: i128 = Self::UNITS as i128;

    /// Wraps a raw count of `10^-4` units.
    pub const fn from_units(units: i64) -> Self {
        Self(units)
    }

    /// The raw count of `10^-4` units.
    pub const fn units(self) -> i64 {
        self.0
    }

    /// The exact value of a whole number, or `None` if it is out of range.
    pub fn from_int(i: i64) -> Option<Self> {
        i.checked_mul(Self::UNITS).map(Self)
    }

    /// The decimal closest to the shortest decimal representation of `x` (so `2.675` becomes
    /// exactly `2.675`, not the binary approximation), rounded half-to-even to 4 places.
    /// `None` for NaN, infinities and out-of-range values.
    pub fn from_f64(x: f64) -> Option<Self> {
        if !x.is_finite() || x.abs() >= 1e15 {
            return None;
        }
        // `Display` for f64 prints the shortest round-trip digits without an exponent.
        Self::parse(&x.to_string()).ok()
    }

    /// Parses `[+-]digits[.digits]` exactly. Extra fractional digits are rounded half-to-even.
    pub fn parse(input: &str) -> Result<Self, String> {
        let s = input.trim();
        let (negative, body) = match s.as_bytes().first() {
            Some(b'-') => (true, &s[1..]),
            Some(b'+') => (false, &s[1..]),
            _ => (false, s),
        };
        let (int_part, frac_part) = match body.split_once('.') {
            Some((i, f)) => (i, f),
            None => (body, ""),
        };
        let all_digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
        if (int_part.is_empty() && frac_part.is_empty())
            || !all_digits(int_part)
            || !all_digits(frac_part)
        {
            return Err(format!("'{}' is not a decimal number", input));
        }
        let out_of_range = || format!("'{}' is out of the decimal range", input);

        let mut units: i128 = 0;
        for b in int_part.bytes() {
            units = units * 10 + i128::from(b - b'0');
            if units > i128::from(i64::MAX) {
                return Err(out_of_range());
            }
        }
        let frac = frac_part.as_bytes();
        for i in 0..Self::SCALE as usize {
            units = units * 10 + frac.get(i).map_or(0, |b| i128::from(b - b'0'));
        }
        // Round half-to-even on the digits past the scale.
        if let Some(&first_dropped) = frac.get(Self::SCALE as usize) {
            let rest_nonzero = frac[Self::SCALE as usize + 1..].iter().any(|&b| b != b'0');
            let round_up = match first_dropped.cmp(&b'5') {
                Ordering::Greater => true,
                Ordering::Less => false,
                Ordering::Equal => rest_nonzero || units % 2 == 1,
            };
            if round_up {
                units += 1;
            }
        }
        if negative {
            units = -units;
        }
        i64::try_from(units).map(Self).map_err(|_| out_of_range())
    }

    /// Parses a typed literal (`decimal("2.75")`, case-insensitive datatype name). Returns `None`
    /// if `datatype` is not `decimal`.
    pub fn parse_typed(datatype: &str, value: &str) -> Option<Result<Self, String>> {
        datatype
            .eq_ignore_ascii_case("decimal")
            .then(|| Self::parse(value))
    }

    /// The nearest `f64` (correctly rounded, ties to even), so an integral Decimal converts
    /// to exactly the same `f64` as the equal `i64`, and the conversion is monotonic.
    pub fn to_f64(self) -> f64 {
        const EXACT: u64 = 1 << f64::MANTISSA_DIGITS;
        let approx = self.0 as f64 / Self::UNITS as f64;
        if self.0.unsigned_abs() <= EXACT {
            // Both operands are exact, so the one IEEE division is correctly rounded.
            return approx;
        }
        // `units` was rounded first, so `approx` may be one ulp off: pick the candidate nearest
        // to units / UNITS exactly. Here |value| > 2^53 / 10^4 > 2^39, so every candidate is a
        // multiple of 2^-13 and `c * 2^13` is an exact integer below 2^63.
        let units = i128::from(self.0).abs();
        let dist = |c: f64| (((c * 8192.0) as i128) * Self::UNITS_I128 - units * 8192).abs();
        let mag = approx.abs();
        let mut best = mag;
        for c in [mag.next_down(), mag.next_up()] {
            let (dc, db) = (dist(c), dist(best));
            if dc < db || (dc == db && c.to_bits() & 1 == 0) {
                best = c;
            }
        }
        if self.0 < 0 { -best } else { best }
    }

    /// The value in units as `i128`, for exact mixed arithmetic.
    pub(crate) fn units_i128(self) -> i128 {
        i128::from(self.0)
    }

    /// An integer scaled to units, as `i128` (never overflows).
    pub(crate) fn int_units_i128(i: i64) -> i128 {
        i128::from(i) * Self::UNITS_I128
    }

    /// Wraps an `i128` unit count, or `None` if it is out of range.
    pub(crate) fn from_units_i128(units: i128) -> Option<Self> {
        i64::try_from(units).ok().map(Self)
    }

    /// `self * other`, rounded half-to-even; `None` on overflow.
    pub fn checked_mul(self, other: Self) -> Option<Self> {
        Self::from_units_i128(div_round_half_even(
            self.units_i128() * other.units_i128(),
            Self::UNITS_I128,
        ))
    }

    /// Exact quotient of two unit counts (`a_units / b_units`) as a decimal, rounded
    /// half-to-even. `None` if `b_units` is zero or the result is out of range.
    pub(crate) fn div_units(a_units: i128, b_units: i128) -> Option<Self> {
        if b_units == 0 {
            return None;
        }
        // |a_units| <= ~9.2e22 and UNITS = 1e4, so the product stays far below i128::MAX.
        Self::from_units_i128(div_round_half_even(a_units * Self::UNITS_I128, b_units))
    }

    /// Exact comparison with a whole number.
    pub fn cmp_int(self, i: i64) -> Ordering {
        self.units_i128().cmp(&Self::int_units_i128(i))
    }
}

/// `n / d` rounded to the nearest integer, ties to even. `d` must be non-zero.
fn div_round_half_even(n: i128, d: i128) -> i128 {
    let q = n / d;
    let r = n % d;
    if r == 0 {
        return q;
    }
    let twice_r = 2 * r.unsigned_abs();
    let d_abs = d.unsigned_abs();
    let away = twice_r > d_abs || (twice_r == d_abs && q % 2 != 0);
    if !away {
        q
    } else if (n < 0) == (d < 0) {
        q + 1
    } else {
        q - 1
    }
}

impl fmt::Display for Decimal {
    /// Plain notation without trailing fractional zeros: `2.75`, `3`, `-0.0001`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let units = self.units_i128();
        let abs = units.unsigned_abs();
        let unit = Self::UNITS as u128;
        let (int, frac) = (abs / unit, abs % unit);
        let sign = if units < 0 { "-" } else { "" };
        if frac == 0 {
            return write!(f, "{sign}{int}");
        }
        let digits = format!("{:0width$}", frac, width = Self::SCALE as usize);
        write!(f, "{sign}{int}.{}", digits.trim_end_matches('0'))
    }
}

impl std::str::FromStr for Decimal {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_f64_is_correctly_rounded() {
        // The decimal text parses to the nearest f64, which is the reference.
        let check = |units: i64| {
            let d = Decimal::from_units(units);
            assert_eq!(d.to_f64(), d.to_string().parse::<f64>().unwrap(), "{d}");
        };
        // Integral values convert like the equal i64 (units/10^4 rounded twice did not).
        let i = 237_446_527_811_843_i64;
        assert_eq!(Decimal::from_units(i * Decimal::UNITS).to_f64(), i as f64);
        for units in [
            i * Decimal::UNITS,
            -i * Decimal::UNITS,
            6_000_000_000_000_002,
            1 << 53,
            (1 << 53) + 1,
            i64::MAX,
            i64::MIN,
            i64::MIN + 1,
            1,
            -3,
        ] {
            check(units);
        }
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..200_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            check(x as i64);
            check((x >> 12) as i64);
        }
    }

    fn d(s: &str) -> Decimal {
        Decimal::parse(s).unwrap()
    }

    #[test]
    fn parse_and_display() {
        assert_eq!(d("2.75").units(), 27_500);
        assert_eq!(d("-0.0001").units(), -1);
        assert_eq!(d(".5").units(), 5_000);
        assert_eq!(d("7.").units(), 70_000);
        assert_eq!(d("+3").to_string(), "3");
        assert_eq!(d("2.7500").to_string(), "2.75");
        assert_eq!(d("-0.0001").to_string(), "-0.0001");
        assert_eq!(Decimal(i64::MIN).to_string(), "-922337203685477.5808");
        assert_eq!(d("922337203685477.5807"), Decimal(i64::MAX));
        assert!(Decimal::parse("922337203685477.5808").is_err());
        for bad in ["", "-", ".", "1e5", "1.2.3", "abc", "1,5", " - 1"] {
            assert!(Decimal::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn parse_rounds_half_even() {
        assert_eq!(d("0.00005").units(), 0);
        assert_eq!(d("0.00015").units(), 2);
        assert_eq!(d("0.000051").units(), 1);
        assert_eq!(d("0.00025").units(), 2);
        assert_eq!(d("-0.00015").units(), -2);
        assert_eq!(d("2.71828").units(), 27_183);
    }

    #[test]
    fn from_f64_uses_shortest_digits() {
        assert_eq!(Decimal::from_f64(2.675), Some(d("2.675")));
        assert_eq!(Decimal::from_f64(0.1), Some(d("0.1")));
        assert_eq!(Decimal::from_f64(-1.5), Some(d("-1.5")));
        assert_eq!(Decimal::from_f64(f64::NAN), None);
        assert_eq!(Decimal::from_f64(1e20), None);
    }

    #[test]
    fn multiply_and_divide_round_half_even() {
        assert_eq!(d("1.5").checked_mul(d("2.5")), Some(d("3.75")));
        // 0.0001 * 0.5 = 0.00005 -> ties to even 0
        assert_eq!(d("0.0001").checked_mul(d("0.5")), Some(d("0")));
        // 0.0003 * 0.5 = 0.00015 -> 0.0002
        assert_eq!(d("0.0003").checked_mul(d("0.5")), Some(d("0.0002")));
        assert_eq!(d("-0.0003").checked_mul(d("0.5")), Some(d("-0.0002")));
        assert_eq!(Decimal(i64::MAX).checked_mul(d("2")), None);
        let div = |a: &str, b: &str| Decimal::div_units(d(a).units_i128(), d(b).units_i128());
        assert_eq!(div("1", "3"), Some(d("0.3333")));
        assert_eq!(div("2", "3"), Some(d("0.6667")));
        assert_eq!(div("-2", "3"), Some(d("-0.6667")));
        assert_eq!(div("0.0001", "2"), Some(d("0")));
        assert_eq!(div("0.0003", "2"), Some(d("0.0002")));
        assert_eq!(div("1", "0"), None);
    }

    #[test]
    fn compares_with_ints_exactly() {
        assert_eq!(d("5").cmp_int(5), Ordering::Equal);
        assert_eq!(d("4.9999").cmp_int(5), Ordering::Less);
        assert_eq!(Decimal(i64::MAX).cmp_int(i64::MAX), Ordering::Less);
        assert_eq!(Decimal(i64::MIN).cmp_int(i64::MIN), Ordering::Greater);
    }
}
