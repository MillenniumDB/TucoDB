use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};

/// Discriminator for XSD temporal values stored inside an 8-byte `DateTime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DateTimeType {
    /// `xsd:date` — calendar date with optional timezone (timeline anchor `00:00:00.000`).
    Date,
    /// `xsd:dateTime` — calendar date + time-of-day with optional timezone.
    DateTime,
    /// `xsd:time` — time-of-day with optional timezone.
    Time,
}

/// 8-byte inline XSD temporal value covering `xsd:date`, `xsd:time`, and `xsd:dateTime`.
///
/// # 64-Bit Packed Layout (stored big-endian in B+Tree `Record<9>` payload)
///
/// ```text
/// Bit  63     (1 bit)  : domain   — 0 = Date / DateTime timeline, 1 = Time-of-day
/// Bits 62..12 (51 bits): utc_ms   — UTC-normalized instant in milliseconds (unsigned biased)
/// Bit  11     (1 bit)  : subkind  — when domain == 0: 0 = Date, 1 = DateTime; when domain == 1: 0 = Time
/// Bits 10..0  (11 bits): tz       — 0 = no timezone; 1..=1681 = tz_offset_minutes + 841 (-14:00..=+14:00)
/// ```
///
/// Because `domain` and `utc_ms` occupy the top 52 bits in big-endian order:
/// - `Date` and `DateTime` share a single chronological timeline (`Date` anchored at `00:00:00.000`),
///   enabling direct ordering and comparison between `Date` and `DateTime`.
/// - All `Date`/`DateTime` records sort chronologically in B+Trees, followed by all `Time` records
///   in chronological time-of-day order.
/// - All representations of the same instant across timezones / `Date` vs `DateTime` share the exact
///   same top 52 bits (`raw >> 12`), so B+Tree range lookups cover them in a single contiguous range.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct DateTime(u64);

const DOMAIN_SHIFT: u32 = 63;
const UTC_MS_SHIFT: u32 = 12;
const UTC_MS_MASK: u64 = (1u64 << 51) - 1;
const SUBKIND_SHIFT: u32 = 11;
const TZ_MASK: u64 = 0x7FF; // 11 bits
const LOW_META_MASK: u64 = 0xFFF; // subkind (1 bit) + tz (11 bits)

const TZ_NONE: u64 = 0;
const TZ_MIN_MINUTES: i16 = -840; // -14:00
const TZ_MAX_MINUTES: i16 = 840; // +14:00
const TZ_BIAS: i16 = 841;
const TZ_MAX_ENCODED: u64 = (TZ_MAX_MINUTES + TZ_BIAS) as u64; // 1681

/// Bias applied to signed UTC milliseconds since 1970-01-01T00:00:00.000Z so all supported
/// dates (`-30000..=+30000`) encode as non-negative 51-bit integers.
const EPOCH_MS_BIAS: i64 = 1i64 << 50;

/// Bias applied to `xsd:time` UTC milliseconds (`+14:00` = `50_400_000` ms) so `00:00:00+14:00`
/// encodes as `0` and `23:59:59.999-14:00` encodes as `187_199_999`.
const TIME_MS_BIAS: i64 = 14 * 3_600_000;
const MS_PER_DAY: i64 = 86_400_000;
const TIME_UTC_MS_MAX_BIASED: u64 = (MS_PER_DAY + 2 * TIME_MS_BIAS - 1) as u64; // 187_199_999

/// Inclusive year range guaranteed to fit inside the 51-bit UTC millisecond range with any XSD timezone.
pub const MIN_YEAR: i32 = -30_000;
pub const MAX_YEAR: i32 = 30_000;

impl Default for DateTime {
    fn default() -> Self {
        Self::new_datetime(1970, 1, 1, 0, 0, 0, 0, Some(0)).expect("Unix epoch is always valid")
    }
}

impl DateTime {
    /// Constructs an `xsd:date` value (`YYYY-MM-DD[tz]`).
    pub fn new_date(
        year: i32,
        month: u8,
        day: u8,
        tz_offset_minutes: Option<i16>,
    ) -> Result<Self, String> {
        validate_date(year, month, day)?;
        let tz_enc = encode_tz(tz_offset_minutes)?;
        let days = days_from_civil(year, month, day);
        let local_ms = days * MS_PER_DAY;
        let utc_ms = local_ms - (tz_offset_minutes.unwrap_or(0) as i64) * 60_000;
        let biased = encode_epoch_ms(utc_ms)?;
        let raw = (biased << UTC_MS_SHIFT) | tz_enc;
        Ok(Self(raw))
    }

    /// Constructs an `xsd:dateTime` value (`YYYY-MM-DDThh:mm:ss[.sss][tz]`).
    #[allow(clippy::too_many_arguments)]
    pub fn new_datetime(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        millisecond: u16,
        tz_offset_minutes: Option<i16>,
    ) -> Result<Self, String> {
        validate_date(year, month, day)?;
        validate_time(hour, minute, second, millisecond)?;
        let tz_enc = encode_tz(tz_offset_minutes)?;
        let days = days_from_civil(year, month, day);
        let tod_ms = (hour as i64) * 3_600_000
            + (minute as i64) * 60_000
            + (second as i64) * 1_000
            + (millisecond as i64);
        let local_ms = days * MS_PER_DAY + tod_ms;
        let utc_ms = local_ms - (tz_offset_minutes.unwrap_or(0) as i64) * 60_000;
        let biased = encode_epoch_ms(utc_ms)?;
        let raw = (biased << UTC_MS_SHIFT) | (1u64 << SUBKIND_SHIFT) | tz_enc;
        Ok(Self(raw))
    }

    /// Constructs an `xsd:time` value (`hh:mm:ss[.sss][tz]`).
    pub fn new_time(
        hour: u8,
        minute: u8,
        second: u8,
        millisecond: u16,
        tz_offset_minutes: Option<i16>,
    ) -> Result<Self, String> {
        validate_time(hour, minute, second, millisecond)?;
        let tz_enc = encode_tz(tz_offset_minutes)?;
        let local_ms = (hour as i64) * 3_600_000
            + (minute as i64) * 60_000
            + (second as i64) * 1_000
            + (millisecond as i64);
        let utc_ms = local_ms - (tz_offset_minutes.unwrap_or(0) as i64) * 60_000;
        let biased = (utc_ms + TIME_MS_BIAS) as u64;
        let raw = (1u64 << DOMAIN_SHIFT) | (biased << UTC_MS_SHIFT) | tz_enc;
        Ok(Self(raw))
    }

    /// Returns whether `name` (case-insensitive) is a recognized temporal datatype constructor.
    pub fn is_temporal_type_name(name: &str) -> bool {
        name.eq_ignore_ascii_case("date")
            || name.eq_ignore_ascii_case("time")
            || name.eq_ignore_ascii_case("datetime")
            || name.eq_ignore_ascii_case("datetimestamp")
    }

    /// Parses a temporal value given its datatype name (`date`, `time`, `datetime`, `dateTimeStamp`,
    /// case-insensitive). Returns `None` if `datatype` is not a recognized temporal type.
    pub fn parse_typed(datatype: &str, value: &str) -> Option<Result<Self, String>> {
        if datatype.eq_ignore_ascii_case("date") {
            Some(Self::parse_date(value))
        } else if datatype.eq_ignore_ascii_case("time") {
            Some(Self::parse_time(value))
        } else if datatype.eq_ignore_ascii_case("datetime") {
            Some(Self::parse_datetime(value))
        } else if datatype.eq_ignore_ascii_case("datetimestamp") {
            Some(Self::parse_datetime_stamp(value))
        } else {
            None
        }
    }

    /// Parses an `xsd:date` lexical string: `-?YYYY+-MM-DD(Z|[+-]HH:MM)?`.
    pub fn parse_date(input: &str) -> Result<Self, String> {
        let ((year, month, day), rest) = parse_date_prefix(input)?;
        let tz = parse_optional_tz(rest)?;
        Self::new_date(year, month, day, tz)
    }

    /// Parses an `xsd:time` lexical string: `hh:mm:ss(.s+)?(Z|[+-]HH:MM)?`.
    /// Per XSD, `24:00:00(.0+)?` normalizes to `00:00:00`.
    pub fn parse_time(input: &str) -> Result<Self, String> {
        let ((hour, minute, second, ms, end_of_day), rest) = parse_time_prefix(input)?;
        let tz = parse_optional_tz(rest)?;
        let h = if end_of_day { 0 } else { hour };
        Self::new_time(h, minute, second, ms, tz)
    }

    /// Parses an `xsd:dateTime` lexical string: `-?YYYY+-MM-DDThh:mm:ss(.s+)?(Z|[+-]HH:MM)?`.
    /// Per XSD, `YYYY-MM-DDT24:00:00(.0+)?` rolls over to `00:00:00` of the following day.
    pub fn parse_datetime(input: &str) -> Result<Self, String> {
        parse_datetime_inner(input, false)
    }

    /// Parses an `xsd:dateTimeStamp` lexical string (identical to `xsd:dateTime`, except
    /// an explicit timezone `Z` or `[+-]HH:MM` is mandatory).
    pub fn parse_datetime_stamp(input: &str) -> Result<Self, String> {
        parse_datetime_inner(input, true)
    }

    /// Serializes this value into 8 big-endian bytes for inline storage in B+Trees.
    #[inline]
    pub fn to_bytes(&self) -> [u8; 8] {
        self.0.to_be_bytes()
    }

    /// Deserializes and validates an 8-byte big-endian representation.
    pub fn from_bytes(bytes: [u8; 8]) -> Result<Self, String> {
        Self::from_u64(u64::from_be_bytes(bytes))
    }

    /// Returns the raw 64-bit packed representation.
    #[inline]
    pub fn to_u64(&self) -> u64 {
        self.0
    }

    /// Validates and constructs a `DateTime` from its raw 64-bit packed representation.
    pub fn from_u64(raw: u64) -> Result<Self, String> {
        let is_time = (raw >> DOMAIN_SHIFT) != 0;
        let utc_ms_biased = (raw >> UTC_MS_SHIFT) & UTC_MS_MASK;
        let subkind = (raw >> SUBKIND_SHIFT) & 1;
        let tz_raw = raw & TZ_MASK;

        if tz_raw > TZ_MAX_ENCODED {
            return Err(format!("Invalid encoded timezone value: {}", tz_raw));
        }

        if is_time {
            if subkind != 0 {
                return Err("Invalid subkind bit for xsd:time".into());
            }
            if utc_ms_biased > TIME_UTC_MS_MAX_BIASED {
                return Err(format!("Encoded xsd:time out of range: {}", utc_ms_biased));
            }
            let tz_min = decode_tz_unchecked(tz_raw).unwrap_or(0) as i64;
            let local_ms = (utc_ms_biased as i64 - TIME_MS_BIAS) + tz_min * 60_000;
            if !(0..MS_PER_DAY).contains(&local_ms) {
                return Err("Encoded xsd:time local time-of-day out of range".into());
            }
        } else {
            let utc_ms = (utc_ms_biased as i64) - EPOCH_MS_BIAS;
            let tz_min = decode_tz_unchecked(tz_raw).unwrap_or(0) as i64;
            let local_ms = utc_ms + tz_min * 60_000;
            if subkind == 0 && local_ms.rem_euclid(MS_PER_DAY) != 0 {
                return Err("Encoded xsd:date has non-zero local time-of-day".into());
            }
        }

        Ok(Self(raw))
    }

    /// Returns the `(min_bytes, max_bytes)` inclusive 8-byte range covering all representations
    /// (all timezone offsets and `Date`/`DateTime` subkinds) that compare equal on the timeline.
    #[inline]
    pub fn timeline_range_bytes(&self) -> ([u8; 8], [u8; 8]) {
        let min = (self.0 & !LOW_META_MASK).to_be_bytes();
        let max = (self.0 | LOW_META_MASK).to_be_bytes();
        (min, max)
    }

    /// Returns the timeline comparison key `(domain << 51) | utc_ms_biased`.
    #[inline]
    fn timeline_key(&self) -> u64 {
        self.0 >> UTC_MS_SHIFT
    }

    /// Returns the concrete XSD temporal type (`Date`, `DateTime`, or `Time`).
    #[inline]
    pub fn kind(&self) -> DateTimeType {
        if (self.0 >> DOMAIN_SHIFT) != 0 {
            DateTimeType::Time
        } else if ((self.0 >> SUBKIND_SHIFT) & 1) != 0 {
            DateTimeType::DateTime
        } else {
            DateTimeType::Date
        }
    }

    #[inline]
    pub fn is_date(&self) -> bool {
        self.kind() == DateTimeType::Date
    }

    #[inline]
    pub fn is_datetime(&self) -> bool {
        self.kind() == DateTimeType::DateTime
    }

    #[inline]
    pub fn is_time(&self) -> bool {
        self.kind() == DateTimeType::Time
    }

    /// Returns the timezone offset in minutes (`-840..=+840`), or `None` if floating (no timezone).
    #[inline]
    pub fn tz_offset_minutes(&self) -> Option<i16> {
        decode_tz_unchecked(self.0 & TZ_MASK)
    }

    /// Returns `true` iff both values have the exact same type, instant, and timezone offset
    /// (XSD 1.1 *identity*, as opposed to timeline *equality* `==`).
    #[inline]
    pub fn identical(&self, other: &Self) -> bool {
        self.0 == other.0
    }

    /// Returns `(year, month, day)` in local time for `Date` and `DateTime`, or `None` for `Time`.
    pub fn date_components(&self) -> Option<(i32, u8, u8)> {
        if self.is_time() {
            return None;
        }
        let local_ms = self.local_epoch_ms();
        let days = local_ms.div_euclid(MS_PER_DAY);
        Some(civil_from_days(days))
    }

    /// Returns `(hour, minute, second, millisecond)` in local time for `Time` and `DateTime`,
    /// or `None` for `Date`.
    pub fn time_components(&self) -> Option<(u8, u8, u8, u16)> {
        match self.kind() {
            DateTimeType::Date => None,
            DateTimeType::DateTime => {
                let tod_ms = self.local_epoch_ms().rem_euclid(MS_PER_DAY) as u32;
                Some(split_tod_ms(tod_ms))
            }
            DateTimeType::Time => {
                let utc_ms_biased = (self.0 >> UTC_MS_SHIFT) & UTC_MS_MASK;
                let tz_min = self.tz_offset_minutes().unwrap_or(0) as i64;
                let local_ms = ((utc_ms_biased as i64 - TIME_MS_BIAS) + tz_min * 60_000) as u32;
                Some(split_tod_ms(local_ms))
            }
        }
    }

    /// Formats the inner XSD lexical string (without `date("...")` / `datetime("...")` wrapper).
    pub fn to_iso_string(&self) -> String {
        let mut s = String::with_capacity(32);
        self.write_iso(&mut s).expect("writing to String cannot fail");
        s
    }

    #[inline]
    fn local_epoch_ms(&self) -> i64 {
        let utc_ms_biased = (self.0 >> UTC_MS_SHIFT) & UTC_MS_MASK;
        let utc_ms = (utc_ms_biased as i64) - EPOCH_MS_BIAS;
        let tz_min = self.tz_offset_minutes().unwrap_or(0) as i64;
        utc_ms + tz_min * 60_000
    }

    fn write_iso(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self.kind() {
            DateTimeType::Date => {
                let (y, m, d) = self.date_components().unwrap();
                write_year(f, y)?;
                write!(f, "-{:02}-{:02}", m, d)?;
                write_tz(f, self.tz_offset_minutes())
            }
            DateTimeType::DateTime => {
                let (y, m, d) = self.date_components().unwrap();
                let (hh, mm, ss, ms) = self.time_components().unwrap();
                write_year(f, y)?;
                write!(f, "-{:02}-{:02}T{:02}:{:02}:{:02}", m, d, hh, mm, ss)?;
                if ms != 0 {
                    write!(f, ".{:03}", ms)?;
                }
                write_tz(f, self.tz_offset_minutes())
            }
            DateTimeType::Time => {
                let (hh, mm, ss, ms) = self.time_components().unwrap();
                write!(f, "{:02}:{:02}:{:02}", hh, mm, ss)?;
                if ms != 0 {
                    write!(f, ".{:03}", ms)?;
                }
                write_tz(f, self.tz_offset_minutes())
            }
        }
    }
}

impl PartialEq for DateTime {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.timeline_key() == other.timeline_key()
    }
}

impl Eq for DateTime {}

impl PartialOrd for DateTime {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DateTime {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.timeline_key().cmp(&other.timeline_key())
    }
}

impl Hash for DateTime {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.timeline_key().hash(state);
    }
}

impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let prefix = match self.kind() {
            DateTimeType::Date => "date",
            DateTimeType::DateTime => "datetime",
            DateTimeType::Time => "time",
        };
        write!(f, "{}(\"", prefix)?;
        self.write_iso(f)?;
        write!(f, "\")")
    }
}

impl fmt::Debug for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self)
    }
}

// ---------------------------------------------------------------------------
// Internal helpers: validation, calendar math, parsing, formatting
// ---------------------------------------------------------------------------

fn encode_tz(tz: Option<i16>) -> Result<u64, String> {
    match tz {
        None => Ok(TZ_NONE),
        Some(mins) => {
            if !(TZ_MIN_MINUTES..=TZ_MAX_MINUTES).contains(&mins) {
                return Err(format!(
                    "Timezone offset {} minutes out of XSD range [-840, +840] (-14:00..=+14:00)",
                    mins
                ));
            }
            Ok((mins + TZ_BIAS) as u64)
        }
    }
}

#[inline]
fn decode_tz_unchecked(raw: u64) -> Option<i16> {
    if raw == TZ_NONE {
        None
    } else {
        Some((raw as i16) - TZ_BIAS)
    }
}

fn encode_epoch_ms(utc_ms: i64) -> Result<u64, String> {
    let biased = utc_ms
        .checked_add(EPOCH_MS_BIAS)
        .ok_or_else(|| "Timestamp overflows 64-bit encoding".to_string())?;
    if biased < 0 || (biased as u64) > UTC_MS_MASK {
        return Err("Timestamp out of representable 51-bit UTC range".into());
    }
    Ok(biased as u64)
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn validate_date(year: i32, month: u8, day: u8) -> Result<(), String> {
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return Err(format!(
            "Year {} out of supported range [{}, {}]",
            year, MIN_YEAR, MAX_YEAR
        ));
    }
    if !(1..=12).contains(&month) {
        return Err(format!("Month {} out of range 01..=12", month));
    }
    let max_day = days_in_month(year, month);
    if day < 1 || day > max_day {
        return Err(format!(
            "Day {} out of range 01..={:02} for {:04}-{:02}",
            day, max_day, year, month
        ));
    }
    Ok(())
}

fn validate_time(hour: u8, minute: u8, second: u8, millisecond: u16) -> Result<(), String> {
    if hour > 23 {
        return Err(format!("Hour {} out of range 00..=23", hour));
    }
    if minute > 59 {
        return Err(format!("Minute {} out of range 00..=59", minute));
    }
    if second > 59 {
        return Err(format!("Second {} out of range 00..=59", second));
    }
    if millisecond > 999 {
        return Err(format!("Millisecond {} out of range 0..=999", millisecond));
    }
    Ok(())
}

#[inline]
fn split_tod_ms(tod_ms: u32) -> (u8, u8, u8, u16) {
    let hour = (tod_ms / 3_600_000) as u8;
    let rem = tod_ms % 3_600_000;
    let minute = (rem / 60_000) as u8;
    let rem = rem % 60_000;
    let second = (rem / 1_000) as u8;
    let ms = (rem % 1_000) as u16;
    (hour, minute, second, ms)
}

/// Howard Hinnant's proleptic Gregorian `days_from_civil` (days since 1970-01-01; year 0 = 1 BCE).
fn days_from_civil(y: i32, m: u8, d: u8) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let d = d as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Howard Hinnant's proleptic Gregorian `civil_from_days` (inverse of `days_from_civil`).
fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y as i32, m as u8, d as u8)
}

fn write_year(f: &mut impl fmt::Write, year: i32) -> fmt::Result {
    if year < 0 {
        write!(f, "-{:04}", year.unsigned_abs())
    } else {
        write!(f, "{:04}", year)
    }
}

fn write_tz(f: &mut impl fmt::Write, tz: Option<i16>) -> fmt::Result {
    match tz {
        None => Ok(()),
        Some(0) => write!(f, "Z"),
        Some(mins) if mins > 0 => write!(f, "+{:02}:{:02}", mins / 60, mins % 60),
        Some(mins) => {
            let abs = mins.unsigned_abs();
            write!(f, "-{:02}:{:02}", abs / 60, abs % 60)
        }
    }
}

fn parse_two_digits(bytes: &[u8]) -> Result<u8, String> {
    if bytes.len() < 2 || !bytes[0].is_ascii_digit() || !bytes[1].is_ascii_digit() {
        return Err("Expected 2 ASCII digits".into());
    }
    Ok((bytes[0] - b'0') * 10 + (bytes[1] - b'0'))
}

fn parse_date_prefix(input: &str) -> Result<((i32, u8, u8), &str), String> {
    let bytes = input.as_bytes();
    let mut pos = 0;

    let negative = if bytes.first() == Some(&b'-') {
        pos += 1;
        true
    } else {
        false
    };

    let year_start = pos;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    let year_digits = &input[year_start..pos];
    if year_digits.len() < 4 {
        return Err(format!(
            "Expected at least 4 year digits in date '{}'",
            input
        ));
    }
    if year_digits.len() > 4 && year_digits.starts_with('0') {
        return Err(format!(
            "Year with more than 4 digits cannot have leading zeros in '{}'",
            input
        ));
    }
    let abs_year: i32 = year_digits
        .parse()
        .map_err(|_| format!("Year out of range in '{}'", input))?;
    let year = if negative { -abs_year } else { abs_year };

    // Expect "-MM-DD"
    if pos + 6 > bytes.len() || bytes[pos] != b'-' || bytes[pos + 3] != b'-' {
        return Err(format!("Expected YYYY-MM-DD format in '{}'", input));
    }
    let month = parse_two_digits(&bytes[pos + 1..pos + 3])
        .map_err(|_| format!("Invalid month in '{}'", input))?;
    let day = parse_two_digits(&bytes[pos + 4..pos + 6])
        .map_err(|_| format!("Invalid day in '{}'", input))?;

    validate_date(year, month, day)?;
    Ok(((year, month, day), &input[pos + 6..]))
}

type ParsedTime = (u8, u8, u8, u16, bool);

/// Parses `hh:mm:ss(.s+)?` and returns `((hour, min, sec, ms, is_24_00_00), rest)`.
fn parse_time_prefix(input: &str) -> Result<(ParsedTime, &str), String> {
    let bytes = input.as_bytes();
    if bytes.len() < 8 || bytes[2] != b':' || bytes[5] != b':' {
        return Err(format!("Expected hh:mm:ss format in '{}'", input));
    }

    let hour = parse_two_digits(&bytes[0..2]).map_err(|_| format!("Invalid hour in '{}'", input))?;
    let minute =
        parse_two_digits(&bytes[3..5]).map_err(|_| format!("Invalid minute in '{}'", input))?;
    let second =
        parse_two_digits(&bytes[6..8]).map_err(|_| format!("Invalid second in '{}'", input))?;

    let mut pos = 8;
    let mut ms: u16 = 0;
    let mut has_nonzero_frac = false;

    if pos < bytes.len() && bytes[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            if bytes[pos] != b'0' {
                has_nonzero_frac = true;
            }
            pos += 1;
        }
        let frac_len = pos - frac_start;
        if frac_len == 0 {
            return Err(format!(
                "Expected at least one digit after '.' in '{}'",
                input
            ));
        }
        let d0 = (bytes[frac_start] - b'0') as u16;
        let d1 = if frac_len >= 2 {
            (bytes[frac_start + 1] - b'0') as u16
        } else {
            0
        };
        let d2 = if frac_len >= 3 {
            (bytes[frac_start + 2] - b'0') as u16
        } else {
            0
        };
        ms = d0 * 100 + d1 * 10 + d2;
    }

    if hour == 24 {
        if minute != 0 || second != 0 || has_nonzero_frac {
            return Err(format!(
                "Hour 24 is only valid as 24:00:00(.0+)? in '{}'",
                input
            ));
        }
        return Ok(((0, 0, 0, 0, true), &input[pos..]));
    }

    validate_time(hour, minute, second, ms)?;
    Ok(((hour, minute, second, ms, false), &input[pos..]))
}

fn parse_optional_tz(rest: &str) -> Result<Option<i16>, String> {
    if rest.is_empty() {
        return Ok(None);
    }
    if rest == "Z" {
        return Ok(Some(0));
    }
    let bytes = rest.as_bytes();
    if bytes.len() != 6 || (bytes[0] != b'+' && bytes[0] != b'-') || bytes[3] != b':' {
        return Err(format!("Invalid timezone suffix '{}'", rest));
    }
    let hh = parse_two_digits(&bytes[1..3])
        .map_err(|_| format!("Invalid timezone hour in '{}'", rest))?;
    let mm = parse_two_digits(&bytes[4..6])
        .map_err(|_| format!("Invalid timezone minute in '{}'", rest))?;
    if hh > 14 || mm > 59 || (hh == 14 && mm != 0) {
        return Err(format!(
            "Timezone '{}' out of XSD range -14:00..=+14:00",
            rest
        ));
    }
    let total = (hh as i16) * 60 + (mm as i16);
    let signed = if bytes[0] == b'-' { -total } else { total };
    Ok(Some(signed))
}

fn parse_datetime_inner(input: &str, require_tz: bool) -> Result<DateTime, String> {
    let ((year, month, day), rest) = parse_date_prefix(input)?;
    let Some(time_and_tz) = rest.strip_prefix('T') else {
        return Err(format!("Expected 'T' separator in dateTime '{}'", input));
    };
    let ((hour, minute, second, ms, end_of_day), tz_rest) = parse_time_prefix(time_and_tz)?;
    let tz = parse_optional_tz(tz_rest)?;
    if require_tz && tz.is_none() {
        return Err(format!(
            "dateTimeStamp '{}' requires an explicit timezone ('Z' or '[+-]HH:MM')",
            input
        ));
    }

    if end_of_day {
        let next_day = days_from_civil(year, month, day) + 1;
        let (ny, nm, nd) = civil_from_days(next_day);
        DateTime::new_datetime(ny, nm, nd, 0, 0, 0, 0, tz)
    } else {
        DateTime::new_datetime(year, month, day, hour, minute, second, ms, tz)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_size_is_8_bytes() {
        assert_eq!(std::mem::size_of::<DateTime>(), 8);
    }

    #[test]
    fn test_date_roundtrip_and_display() {
        let cases = [
            ("2026-12-04", "date(\"2026-12-04\")"),
            ("2026-12-04Z", "date(\"2026-12-04Z\")"),
            ("2026-12-04+00:00", "date(\"2026-12-04Z\")"),
            ("2026-12-04-00:00", "date(\"2026-12-04Z\")"),
            ("2026-12-04-03:00", "date(\"2026-12-04-03:00\")"),
            ("2026-12-04+05:30", "date(\"2026-12-04+05:30\")"),
            ("2000-02-29", "date(\"2000-02-29\")"),
            ("0000-02-29", "date(\"0000-02-29\")"),
            ("-0044-03-15", "date(\"-0044-03-15\")"),
            ("-10000-01-01", "date(\"-10000-01-01\")"),
            ("12000-12-31+14:00", "date(\"12000-12-31+14:00\")"),
        ];

        for (input, expected) in cases {
            let dt = DateTime::parse_date(input).unwrap_or_else(|e| panic!("{}: {}", input, e));
            assert_eq!(dt.kind(), DateTimeType::Date);
            assert_eq!(dt.to_string(), expected);
            let bytes = dt.to_bytes();
            let decoded = DateTime::from_bytes(bytes).unwrap();
            assert!(dt.identical(&decoded));
            assert_eq!(decoded.to_string(), expected);
        }
    }

    #[test]
    fn test_datetime_roundtrip_and_display() {
        let cases = [
            ("2002-05-30T09:00:00", "datetime(\"2002-05-30T09:00:00\")"),
            (
                "2026-12-04T09:14:00.500Z",
                "datetime(\"2026-12-04T09:14:00.500Z\")",
            ),
            (
                "2026-12-04T09:14:00.5Z",
                "datetime(\"2026-12-04T09:14:00.500Z\")",
            ),
            (
                "2026-12-04T09:14:00.05Z",
                "datetime(\"2026-12-04T09:14:00.050Z\")",
            ),
            (
                "2026-12-04T09:14:00.000Z",
                "datetime(\"2026-12-04T09:14:00Z\")",
            ),
            (
                "2026-12-04T09:14:00.123456-03:00",
                "datetime(\"2026-12-04T09:14:00.123-03:00\")",
            ),
            (
                "2026-12-31T24:00:00Z",
                "datetime(\"2027-01-01T00:00:00Z\")",
            ),
            (
                "2024-02-28T24:00:00",
                "datetime(\"2024-02-29T00:00:00\")",
            ),
            (
                "-0001-12-31T23:59:59.999Z",
                "datetime(\"-0001-12-31T23:59:59.999Z\")",
            ),
        ];

        for (input, expected) in cases {
            let dt = DateTime::parse_datetime(input).unwrap_or_else(|e| panic!("{}: {}", input, e));
            assert_eq!(dt.kind(), DateTimeType::DateTime);
            assert_eq!(dt.to_string(), expected);
            let bytes = dt.to_bytes();
            let decoded = DateTime::from_bytes(bytes).unwrap();
            assert!(dt.identical(&decoded));
            assert_eq!(decoded.to_string(), expected);
        }
    }

    #[test]
    fn test_time_roundtrip_and_display() {
        let cases = [
            ("09:00:00", "time(\"09:00:00\")"),
            ("09:14:00.500Z", "time(\"09:14:00.500Z\")"),
            ("00:00:00+14:00", "time(\"00:00:00+14:00\")"),
            ("23:59:59.999-14:00", "time(\"23:59:59.999-14:00\")"),
            ("24:00:00", "time(\"00:00:00\")"),
            ("24:00:00.000Z", "time(\"00:00:00Z\")"),
        ];

        for (input, expected) in cases {
            let t = DateTime::parse_time(input).unwrap_or_else(|e| panic!("{}: {}", input, e));
            assert_eq!(t.kind(), DateTimeType::Time);
            assert_eq!(t.to_string(), expected);
            let bytes = t.to_bytes();
            let decoded = DateTime::from_bytes(bytes).unwrap();
            assert!(t.identical(&decoded));
            assert_eq!(decoded.to_string(), expected);
        }
    }

    #[test]
    fn test_comparisons_and_byte_order() {
        let d_1999 = DateTime::parse_date("1999-12-31").unwrap();
        let dt_1999_late = DateTime::parse_datetime("1999-12-31T23:59:59.999").unwrap();
        let d_2000 = DateTime::parse_date("2000-01-01").unwrap();
        let dt_2000_mid = DateTime::parse_datetime("2000-01-01T00:00:00").unwrap();
        let dt_2000_noon = DateTime::parse_datetime("2000-01-01T12:00:00").unwrap();

        assert!(d_1999 < dt_1999_late);
        assert!(dt_1999_late < d_2000);
        assert_eq!(d_2000, dt_2000_mid);
        assert!(!d_2000.identical(&dt_2000_mid));
        assert!(dt_2000_mid < dt_2000_noon);
        assert!(d_2000 < dt_2000_noon);

        // Timezone normalization equality & ordering
        let dt_cl = DateTime::parse_datetime("2026-12-04T09:14:00-03:00").unwrap();
        let dt_utc = DateTime::parse_datetime("2026-12-04T12:14:00Z").unwrap();
        let dt_earlier = DateTime::parse_datetime("2026-12-04T12:13:59Z").unwrap();
        assert_eq!(dt_cl, dt_utc);
        assert!(!dt_cl.identical(&dt_utc));
        assert!(dt_earlier < dt_cl);
        assert!(dt_earlier.to_bytes() < dt_cl.to_bytes());
        assert!(dt_earlier.to_bytes() < dt_utc.to_bytes());

        // Time comparisons
        let t_morning = DateTime::parse_time("09:00:00").unwrap();
        let t_afternoon = DateTime::parse_time("14:30:00").unwrap();
        let t_cl = DateTime::parse_time("09:00:00-03:00").unwrap();
        let t_utc = DateTime::parse_time("12:00:00Z").unwrap();
        assert!(t_morning < t_afternoon);
        assert_eq!(t_cl, t_utc);
        assert!(t_morning < t_cl);

        // Date/DateTime domain < Time domain (both in Ord and B+Tree byte order)
        assert!(dt_2000_noon < t_morning);
        assert!(dt_2000_noon.to_bytes() < t_morning.to_bytes());
        assert_ne!(d_2000, DateTime::parse_time("00:00:00").unwrap());

        // B+Tree byte order matches strict timeline ordering
        assert!(d_1999.to_bytes() < dt_1999_late.to_bytes());
        assert!(dt_1999_late.to_bytes() < d_2000.to_bytes());
        assert!(dt_2000_mid.to_bytes() < dt_2000_noon.to_bytes());
    }

    #[test]
    fn test_invalid_inputs() {
        for bad_date in [
            "",
            "2026-2-04",
            "2026-13-01",
            "2026-00-01",
            "2026-02-29",
            "1900-02-29",
            "2026-04-31",
            "01234-01-01",
            "+2026-01-01",
            "2026-01-01T00:00:00",
            "2026-01-01+14:01",
            "2026-01-01-15:00",
            "2026-01-01z",
            "2026-01-01 ",
        ] {
            assert!(
                DateTime::parse_date(bad_date).is_err(),
                "Expected error for date '{}'",
                bad_date
            );
        }

        for bad_time in [
            "",
            "9:00:00",
            "25:00:00",
            "12:60:00",
            "12:00:60",
            "12:00:00.",
            "24:00:01",
            "24:00:00.5",
            "12:00:00+14:30",
        ] {
            assert!(
                DateTime::parse_time(bad_time).is_err(),
                "Expected error for time '{}'",
                bad_time
            );
        }

        for bad_dt in [
            "2026-12-04",
            "2026-12-04 09:00:00",
            "2026-12-04t09:00:00",
            "2026-02-29T09:00:00",
            "2026-12-04T24:01:00",
        ] {
            assert!(
                DateTime::parse_datetime(bad_dt).is_err(),
                "Expected error for datetime '{}'",
                bad_dt
            );
        }

        assert!(DateTime::parse_datetime_stamp("2026-12-04T09:00:00").is_err());
        assert!(DateTime::parse_datetime_stamp("2026-12-04T09:00:00Z").is_ok());
    }
}
