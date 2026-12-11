//! Index lookups for property equality (`?x.k == v`, `(?x {k: v})`).
//!
//! Under `==`, one value can match several stored encodings: `5` equals `Int(5)`, `Double(5.0)`
//! and `Decimal(5)`, and a `date` equals every `datetime` at the same instant. Each such
//! encoding is a separate key range in the `key_value_*` / `*_key_value` indexes.

use crate::catalog::ids::KeyId;
use crate::catalog::numeric::equal_numeric_encodings;
use crate::catalog::{DateTime, GraphCatalog, Value, ValueDiskType};
use crate::error::Result;
use crate::storage::bplus_tree::{BPlusTree, Record};

/// An inclusive range of 9-byte value records; a single point when `min == max`.
pub type ValueRange = ([u8; 9], [u8; 9]);

/// Every value range matching `value` under `==`, sorted. Empty when no stored value can match
/// (e.g. a long string that was never interned, or NaN).
pub fn equality_value_ranges(catalog: &GraphCatalog, value: &Value) -> Result<Vec<ValueRange>> {
    if let Some(ranges) = equal_numeric_encodings(value) {
        return Ok(ranges);
    }
    let Some(rec) = value.to_lookup_record(|b| catalog.get_ext_bytes_offset(b))? else {
        return Ok(Vec::new());
    };
    let rec = *rec.as_bytes();
    if rec[0] == ValueDiskType::DateTime as u8
        && let Ok(dt) = DateTime::from_bytes(rec[1..9].try_into().unwrap())
    {
        // `date`/`datetime` values at the same instant are equal: scan the instant's timeline.
        let (min_dt, max_dt) = dt.timeline_range_bytes();
        let mut min = [0u8; 9];
        let mut max = [0u8; 9];
        min[0] = ValueDiskType::DateTime as u8;
        max[0] = ValueDiskType::DateTime as u8;
        min[1..9].copy_from_slice(&min_dt);
        max[1..9].copy_from_slice(&max_dt);
        return Ok(vec![(min, max)]);
    }
    Ok(vec![(rec, rec)])
}

/// Whether `range` is a single value record.
pub fn is_point(range: &ValueRange) -> bool {
    range.0 == range.1
}

/// Drops ranges that hold no entry for `key` in `kv_tree` (a `key_value_node` or
/// `key_value_edge` index: Key (4) + Value (9) + Entity (6)). Usually only one numeric encoding
/// of a key is in use, so lookups then cost one seek, as for a single-type equality.
pub fn retain_present_ranges(
    kv_tree: &BPlusTree<19>,
    key: KeyId,
    ranges: &mut Vec<ValueRange>,
) -> Result<()> {
    if ranges.len() <= 1 {
        return Ok(());
    }
    let mut keep = Vec::with_capacity(ranges.len());
    for range in ranges.drain(..) {
        let mut min = [0u8; 19];
        let mut max = [0xFFu8; 19];
        min[0..4].copy_from_slice(&key.to_4_bytes());
        max[0..4].copy_from_slice(&key.to_4_bytes());
        min[4..13].copy_from_slice(&range.0);
        max[4..13].copy_from_slice(&range.1);
        if kv_tree
            .get_range(&Record::new(min), &Record::new(max))?
            .peek()?
            .is_some()
        {
            keep.push(range);
        }
    }
    *ranges = keep;
    Ok(())
}

/// The value range's disk type name for `EXPLAIN` (`Int`, `Double`, `Decimal`, ...).
pub fn value_tag_label(range: &ValueRange) -> &'static str {
    match ValueDiskType::try_from(range.0[0]) {
        Ok(ValueDiskType::Integer) => "Int",
        Ok(ValueDiskType::Double) => "Double",
        Ok(ValueDiskType::Decimal) => "Decimal",
        Ok(ValueDiskType::DateTime) => "DateTime",
        Ok(ValueDiskType::StrInl) => "StrInl",
        Ok(ValueDiskType::StrExt) => "StrExt",
        _ => "Value",
    }
}
