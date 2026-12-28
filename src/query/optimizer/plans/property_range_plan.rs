use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, KeyId, NodeId};
use crate::catalog::{Decimal, GraphCatalog, Value, ValueDiskType};
use crate::error::Result;
use crate::query::executor::binding_id_iter::assign_range::{AssignRange, Term, TermRange};
use crate::query::executor::binding_id_iter::{
    BindingIdIter, EmptyBindingIdIter, IndexScan, ProfiledBindingIdIter, UnionBindingIdIter,
};
use crate::query::explain::PlanEstimate;
use crate::query::logical::pattern::{PropertyBound, VarOr};
use crate::query::optimizer::plan::{Plan, check_set_input_var, get_assign_range_var_or};
use crate::query::var::Var;

/// Builds the index ranges for a property range predicate: a superset of the values that
/// satisfy it (the residual `WHERE` filter stays and is exact).
///
/// The bound's own family (Numeric `Int`/`Double`/`Decimal`, `DateTime`, or `String` as
/// `StrInl` + 2-byte prefix `StrExt`) is scanned by value. Values of other types compare by
/// type rank (`Value::partial_cmp`), so a lower bound also matches every higher-ranked type and
/// an upper bound every lower-ranked one; those are scanned whole (see [`other_type_ranges`]).
fn build_property_value_ranges(
    min: Option<&PropertyBound>,
    max: Option<&PropertyBound>,
) -> Vec<([u8; 9], [u8; 9])> {
    let sample = min.or(max).map(|b| &b.value);
    let Some(family_rank) = sample.map(Value::type_order) else {
        return Vec::new();
    };
    let mut ranges = match sample {
        Some(Value::Int(_)) | Some(Value::Double(_)) | Some(Value::Decimal(_)) => {
            build_numeric_value_ranges(min, max)
        }
        Some(Value::DateTime(_)) => build_datetime_value_ranges(min, max),
        Some(Value::String(_)) => build_string_value_ranges(min, max),
        _ => return Vec::new(),
    };
    ranges.extend(other_type_ranges(family_rank, min.is_some(), max.is_some()));
    ranges
}

// `Value::type_order` ranks used by range pushdown (checked by `rank_constants_match_value`).
// Int, Double and Decimal (ranks 1..=3) compare by value, so they count as one rank here.
const NUMERIC_RANK: u8 = 1;
const DECIMAL_RANK: u8 = 3;
const BOOL_RANK: u8 = 4;
const DATETIME_RANK: u8 = 5;
const STRING_RANK: u8 = 6;
const NODE_RANK: u8 = 7;
const EDGE_RANK: u8 = 8;
const LABEL_RANK: u8 = 9;
const KEY_RANK: u8 = 10;
const LIST_RANK: u8 = 11;
const DICT_RANK: u8 = 12;
const TENSOR_F32_RANK: u8 = 13;
const TENSOR_F64_RANK: u8 = 14;

/// The rank of values stored with disk tag `tag` (`None` for tags never stored as property
/// values), with all numerics at [`NUMERIC_RANK`].
fn disk_tag_rank(tag: u8) -> Option<u8> {
    Some(match ValueDiskType::try_from(tag).ok()? {
        ValueDiskType::Integer | ValueDiskType::Double | ValueDiskType::Decimal => NUMERIC_RANK,
        ValueDiskType::Bool => BOOL_RANK,
        ValueDiskType::DateTime => DATETIME_RANK,
        // All of these read back as `Value::String`.
        ValueDiskType::StrInl
        | ValueDiskType::StrExt
        | ValueDiskType::HexInl
        | ValueDiskType::HexExt
        | ValueDiskType::Uuid
        | ValueDiskType::Uint64 => STRING_RANK,
        ValueDiskType::Node => NODE_RANK,
        ValueDiskType::Edge => EDGE_RANK,
        ValueDiskType::Label => LABEL_RANK,
        ValueDiskType::Key => KEY_RANK,
        ValueDiskType::List => LIST_RANK,
        ValueDiskType::Dict => DICT_RANK,
        ValueDiskType::TensorF32 => TENSOR_F32_RANK,
        ValueDiskType::TensorF64 => TENSOR_F64_RANK,
        ValueDiskType::Invalid => return None,
    })
}

/// Whole-tag ranges, besides the family's own value ranges, that may satisfy a range predicate
/// whose bound has rank `family_rank` (numerics normalized to one rank): higher-ranked types for
/// a lower bound, lower-ranked types for an upper bound, and same-rank tags that cannot be
/// scanned by value (hex/UUID/uint64 strings). Adjacent tags are merged into one range, also
/// across values that are not a tag, since no record has them.
fn other_type_ranges(family_rank: u8, has_min: bool, has_max: bool) -> Vec<([u8; 9], [u8; 9])> {
    let family_rank = if family_rank <= DECIMAL_RANK {
        NUMERIC_RANK
    } else {
        family_rank
    };
    let own_tags: &[ValueDiskType] = match family_rank {
        NUMERIC_RANK => &[
            ValueDiskType::Integer,
            ValueDiskType::Double,
            ValueDiskType::Decimal,
        ],
        DATETIME_RANK => &[ValueDiskType::DateTime],
        _ => &[ValueDiskType::StrInl, ValueDiskType::StrExt],
    };
    let mut ranges: Vec<([u8; 9], [u8; 9])> = Vec::new();
    let mut extend_last = false;
    for tag in 0..=u8::MAX {
        if ValueDiskType::try_from(tag).is_err() {
            continue;
        }
        let include = disk_tag_rank(tag).is_some_and(|rank| {
            !own_tags.iter().any(|t| *t as u8 == tag)
                && ((rank == family_rank)
                    || (has_min && !has_max && rank > family_rank)
                    || (has_max && !has_min && rank < family_rank))
        });
        if !include {
            extend_last = false;
            continue;
        }
        match ranges.last_mut() {
            Some(last) if extend_last => last.1[0] = tag,
            _ => {
                let mut lo = [0u8; 9];
                let mut hi = [0xFFu8; 9];
                lo[0] = tag;
                hi[0] = tag;
                ranges.push((lo, hi));
            }
        }
        extend_last = true;
    }
    ranges
}

/// Computes an inclusive `[min_rec, max_rec]` 9-byte range for `ValueDiskType::DateTime`.
///
/// The top 52 bits (`domain << 51 | utc_ms_biased`) define chronological timeline order, while
/// the low 12 bits (`0xFFF`) encode `subkind` (`Date`/`DateTime`) and timezone offset. Masking
/// with `!0xFFF` / `| 0xFFF` ensures all timezone and `Date`/`DateTime` representations of a
/// boundary instant are included (for `>=`/`<=`) or excluded (for `>`/`<`) cleanly.
fn build_datetime_value_ranges(
    min: Option<&PropertyBound>,
    max: Option<&PropertyBound>,
) -> Vec<([u8; 9], [u8; 9])> {
    const LOW_META_MASK: u64 = 0xFFF;

    let lo: Option<u64> = match min {
        None => Some(0u64),
        Some(b) => match &b.value {
            Value::DateTime(dt) => {
                let raw = dt.to_u64();
                if b.inclusive {
                    Some(raw & !LOW_META_MASK)
                } else {
                    (raw | LOW_META_MASK).checked_add(1)
                }
            }
            _ => None,
        },
    };

    let hi: Option<u64> = match max {
        None => Some(u64::MAX),
        Some(b) => match &b.value {
            Value::DateTime(dt) => {
                let raw = dt.to_u64();
                if b.inclusive {
                    Some(raw | LOW_META_MASK)
                } else {
                    (raw & !LOW_META_MASK).checked_sub(1)
                }
            }
            _ => None,
        },
    };

    if let (Some(lo), Some(hi)) = (lo, hi)
        && lo <= hi
    {
        let mut rmin = [0u8; 9];
        let mut rmax = [0u8; 9];
        rmin[0] = ValueDiskType::DateTime as u8;
        rmax[0] = ValueDiskType::DateTime as u8;
        rmin[1..9].copy_from_slice(&lo.to_be_bytes());
        rmax[1..9].copy_from_slice(&hi.to_be_bytes());
        vec![(rmin, rmax)]
    } else {
        Vec::new()
    }
}

#[inline]
fn pad_str_inl_u64(bytes: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    let n = bytes.len().min(8);
    buf[..n].copy_from_slice(&bytes[..n]);
    u64::from_be_bytes(buf)
}

/// Computes inclusive `[min_rec, max_rec]` 9-byte ranges for `Value::String` across:
/// 1. `ValueDiskType::StrInl` (strings `<= 8` bytes not ending in NUL, exact zero-padded
///    big-endian lexicographic range)
/// 2. `ValueDiskType::StrExt` (all other strings, 2-byte zero-padded prefix range
///    `[p0, p1, 0..0]`..`[p0, p1, FF..FF]`, with the residual `Filter` verifying the rest).
fn build_string_value_ranges(
    min: Option<&PropertyBound>,
    max: Option<&PropertyBound>,
) -> Vec<([u8; 9], [u8; 9])> {
    let mut ranges = Vec::with_capacity(2);

    // 1. StrInl (<= 8 bytes)
    let inl_min: Option<u64> = match min {
        None => Some(0u64),
        Some(b) => match &b.value {
            Value::String(s) => {
                let bytes = s.as_bytes();
                let p = pad_str_inl_u64(bytes);
                if bytes.len() > 8 {
                    // Any inline string <= bytes[..8] is strictly less than a >8-byte bound.
                    p.checked_add(1)
                } else if b.inclusive {
                    Some(p)
                } else {
                    p.checked_add(1)
                }
            }
            _ => None,
        },
    };

    let inl_max: Option<u64> = match max {
        None => Some(u64::MAX),
        Some(b) => match &b.value {
            Value::String(s) => {
                let bytes = s.as_bytes();
                let p = pad_str_inl_u64(bytes);
                if bytes.len() > 8 {
                    // Every inline string <= bytes[..8] is strictly less than a >8-byte bound.
                    Some(p)
                } else if b.inclusive || bytes.last() == Some(&0) {
                    // A bound ending in NUL pads like the shorter string, which is below it
                    // (`"a" < "a\0"`): keep that padded value even for `<`.
                    Some(p)
                } else {
                    p.checked_sub(1)
                }
            }
            _ => None,
        },
    };

    if let (Some(lo), Some(hi)) = (inl_min, inl_max)
        && lo <= hi
    {
        let mut rmin = [0u8; 9];
        let mut rmax = [0u8; 9];
        rmin[0] = ValueDiskType::StrInl as u8;
        rmax[0] = ValueDiskType::StrInl as u8;
        rmin[1..9].copy_from_slice(&lo.to_be_bytes());
        rmax[1..9].copy_from_slice(&hi.to_be_bytes());
        ranges.push((rmin, rmax));
    }

    // 2. StrExt (> 8 bytes; bytes[1..3] store the first 2 UTF-8 bytes of the string)
    let ext_min_prefix: Option<u16> = match min {
        None => Some(0u16),
        Some(b) => match &b.value {
            Value::String(s) => {
                let bytes = s.as_bytes();
                let p0 = bytes.first().copied().unwrap_or(0);
                let p1 = bytes.get(1).copied().unwrap_or(0);
                Some(u16::from_be_bytes([p0, p1]))
            }
            _ => None,
        },
    };

    // External strings are non-empty and either longer than 8 bytes or end in NUL. So no
    // external string is <= "", and for a short bound not ending in NUL, an external string
    // sharing the bound's first bytes is longer than the bound and sorts after it. A bound
    // ending in NUL may equal or exceed such a short external string: use its zero-padded
    // prefix (padding is monotone: s <= bound implies prefix(s) <= prefix(bound)).
    let ext_max_prefix: Option<u16> = match max {
        None => Some(u16::MAX),
        Some(b) => match &b.value {
            Value::String(s) => {
                let bytes = s.as_bytes();
                let padded = u16::from_be_bytes([
                    bytes.first().copied().unwrap_or(0),
                    bytes.get(1).copied().unwrap_or(0),
                ]);
                match bytes.len() {
                    0 => None,
                    _ if bytes.last() == Some(&0) => Some(padded),
                    1 => bytes[0]
                        .checked_sub(1)
                        .map(|b0| u16::from_be_bytes([b0, 0xFF])),
                    2 => padded.checked_sub(1),
                    _ => Some(padded),
                }
            }
            _ => None,
        },
    };

    if let (Some(lo_p), Some(hi_p)) = (ext_min_prefix, ext_max_prefix)
        && lo_p <= hi_p
    {
        let lo_b = lo_p.to_be_bytes();
        let hi_b = hi_p.to_be_bytes();
        let rmin = [
            ValueDiskType::StrExt as u8,
            lo_b[0],
            lo_b[1],
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
        ];
        let rmax = [
            ValueDiskType::StrExt as u8,
            hi_b[0],
            hi_b[1],
            0xFF,
            0xFF,
            0xFF,
            0xFF,
            0xFF,
            0xFF,
        ];
        ranges.push((rmin, rmax));
    }

    ranges
}

/// For a bound node or edge: one range from the lowest to the highest of `ranges`. An entity has
/// at most one value per key, so this returns the same entities as scanning each range (plus
/// values in the gaps, which the residual filter rejects) with one seek per input row instead of
/// one per range.
fn covering_range(ranges: Vec<([u8; 9], [u8; 9])>) -> Vec<([u8; 9], [u8; 9])> {
    let lo = ranges.iter().map(|r| r.0).min();
    let hi = ranges.iter().map(|r| r.1).max();
    match (lo, hi) {
        (Some(lo), Some(hi)) => vec![(lo, hi)],
        _ => Vec::new(),
    }
}

/// `EXPLAIN` name of a value range: its disk type, or `First..Last` for a range spanning
/// several whole types (see [`other_type_ranges`]).
fn value_disk_type_label(range: &([u8; 9], [u8; 9])) -> String {
    let (lo, hi) = (range.0[0], range.1[0]);
    if lo == hi {
        disk_tag_name(lo).to_string()
    } else {
        format!("{}..{}", disk_tag_name(lo), disk_tag_name(hi))
    }
}

fn disk_tag_name(tag: u8) -> &'static str {
    match ValueDiskType::try_from(tag) {
        Ok(ValueDiskType::Integer) => "Int",
        Ok(ValueDiskType::Double) => "Double",
        Ok(ValueDiskType::Decimal) => "Decimal",
        Ok(ValueDiskType::DateTime) => "DateTime",
        Ok(ValueDiskType::StrInl) => "StrInl",
        Ok(ValueDiskType::StrExt) => "StrExt",
        Ok(ValueDiskType::HexInl) => "HexInl",
        Ok(ValueDiskType::HexExt) => "HexExt",
        Ok(ValueDiskType::Uuid) => "Uuid",
        Ok(ValueDiskType::Uint64) => "Uint64",
        Ok(ValueDiskType::Bool) => "Bool",
        Ok(ValueDiskType::List) => "List",
        Ok(ValueDiskType::Dict) => "Dict",
        Ok(ValueDiskType::TensorF32) => "TensorF32",
        Ok(ValueDiskType::Node) => "Node",
        Ok(ValueDiskType::Edge) => "Edge",
        Ok(ValueDiskType::Label) => "Label",
        Ok(ValueDiskType::Key) => "Key",
        Ok(ValueDiskType::TensorF64) => "TensorF64",
        Ok(ValueDiskType::Invalid) | Err(_) => "Range",
    }
}

/// Computes inclusive `[min_rec, max_rec]` 9-byte ranges for a numeric property bound
/// across both `ValueDiskType::Integer` and `ValueDiskType::Double` tags (so MQL's
/// cross-type `Int`/`Double` comparison semantics are preserved accurately).
fn build_numeric_value_ranges(
    min: Option<&PropertyBound>,
    max: Option<&PropertyBound>,
) -> Vec<([u8; 9], [u8; 9])> {
    let mut ranges = Vec::with_capacity(2);

    // 1. Integer tag range
    let mut int_min: Option<i64> = Some(i64::MIN);
    if let Some(b) = min {
        int_min = match &b.value {
            Value::Int(v) => {
                if b.inclusive {
                    Some(*v)
                } else {
                    v.checked_add(1)
                }
            }
            Value::Double(d) => {
                if d.is_nan() {
                    None
                } else if *d <= i64::MIN as f64 {
                    Some(i64::MIN)
                } else if *d > i64::MAX as f64 {
                    None
                } else {
                    let c = d.ceil();
                    if !b.inclusive && c == *d {
                        (c as i64).checked_add(1)
                    } else {
                        Some(c as i64)
                    }
                }
            }
            Value::Decimal(d) => {
                // Smallest Int above (or at, if inclusive) the decimal.
                let u = d.units_i128();
                let unit = i128::from(Decimal::UNITS);
                let c = u.div_euclid(unit) + i128::from(u.rem_euclid(unit) != 0);
                let exact = u.rem_euclid(unit) == 0;
                i64::try_from(if !b.inclusive && exact { c + 1 } else { c }).ok()
            }
            _ => None,
        };
    }

    let mut int_max: Option<i64> = Some(i64::MAX);
    if let Some(b) = max {
        int_max = match &b.value {
            Value::Int(v) => {
                if b.inclusive {
                    Some(*v)
                } else {
                    v.checked_sub(1)
                }
            }
            Value::Double(d) => {
                if d.is_nan() {
                    None
                } else if *d >= i64::MAX as f64 {
                    Some(i64::MAX)
                } else if *d < i64::MIN as f64 {
                    None
                } else {
                    let f = d.floor();
                    if !b.inclusive && f == *d {
                        (f as i64).checked_sub(1)
                    } else {
                        Some(f as i64)
                    }
                }
            }
            Value::Decimal(d) => {
                // Largest Int below (or at, if inclusive) the decimal.
                let u = d.units_i128();
                let unit = i128::from(Decimal::UNITS);
                let f = u.div_euclid(unit);
                let exact = u.rem_euclid(unit) == 0;
                i64::try_from(if !b.inclusive && exact { f - 1 } else { f }).ok()
            }
            _ => None,
        };
    }

    if let (Some(lo), Some(hi)) = (int_min, int_max)
        && lo <= hi
    {
        let mut rmin = [0u8; 9];
        let mut rmax = [0u8; 9];
        rmin[0] = ValueDiskType::Integer as u8;
        rmax[0] = ValueDiskType::Integer as u8;
        rmin[1..9].copy_from_slice(&Value::encode_sortable_i64(lo));
        rmax[1..9].copy_from_slice(&Value::encode_sortable_i64(hi));
        ranges.push((rmin, rmax));
    }

    // 2. Double tag range
    let dbl_min: Option<f64> = match min {
        None => Some(f64::NEG_INFINITY),
        Some(b) => {
            let base = match &b.value {
                Value::Int(v) => Some(*v as f64),
                Value::Double(d) if !d.is_nan() => Some(*d),
                // Double vs Decimal compares through `to_f64`, so this bound is exact.
                Value::Decimal(d) => Some(d.to_f64()),
                _ => None,
            };
            base.and_then(|v| {
                if b.inclusive {
                    Some(v)
                } else if v == f64::INFINITY {
                    None
                } else {
                    Some(v.next_up())
                }
            })
        }
    };

    let dbl_max: Option<f64> = match max {
        None => Some(f64::INFINITY),
        Some(b) => {
            let base = match &b.value {
                Value::Int(v) => Some(*v as f64),
                Value::Double(d) if !d.is_nan() => Some(*d),
                Value::Decimal(d) => Some(d.to_f64()),
                _ => None,
            };
            base.and_then(|v| {
                if b.inclusive {
                    Some(v)
                } else if v == f64::NEG_INFINITY {
                    None
                } else {
                    Some(v.next_down())
                }
            })
        }
    };

    if let (Some(lo), Some(hi)) = (dbl_min, dbl_max)
        && lo <= hi
    {
        let mut rmin = [0u8; 9];
        let mut rmax = [0u8; 9];
        rmin[0] = ValueDiskType::Double as u8;
        rmax[0] = ValueDiskType::Double as u8;
        rmin[1..9].copy_from_slice(&Value::encode_sortable_f64(lo));
        rmax[1..9].copy_from_slice(&Value::encode_sortable_f64(hi));
        ranges.push((rmin, rmax));
    }

    // 3. Decimal tag range (Decimals compare numerically with Ints and Doubles).
    let dec_min = match min {
        None => Some(i64::MIN),
        Some(b) => decimal_units_bound(b, true),
    };
    let dec_max = match max {
        None => Some(i64::MAX),
        Some(b) => decimal_units_bound(b, false),
    };
    if let (Some(lo), Some(hi)) = (dec_min, dec_max)
        && lo <= hi
    {
        let mut rmin = [0u8; 9];
        let mut rmax = [0u8; 9];
        rmin[0] = ValueDiskType::Decimal as u8;
        rmax[0] = ValueDiskType::Decimal as u8;
        rmin[1..9].copy_from_slice(&Value::encode_sortable_i64(lo));
        rmax[1..9].copy_from_slice(&Value::encode_sortable_i64(hi));
        ranges.push((rmin, rmax));
    }

    ranges
}

/// The inclusive `Decimal` unit bound for a lower (`is_min`) or upper numeric bound, clamped to
/// the `i64` range; `None` if no Decimal can satisfy it. Exact for Int and Decimal bounds; for a
/// Double bound it is widened to the enclosing units (the residual filter stays exact).
fn decimal_units_bound(b: &PropertyBound, is_min: bool) -> Option<i64> {
    let units: i128 = match &b.value {
        Value::Int(v) => Decimal::int_units_i128(*v),
        Value::Decimal(d) => d.units_i128(),
        Value::Double(d) if d.is_nan() => return None,
        Value::Double(d) => {
            // Stored Decimals compare with a Double through `to_f64`, which rounds; above ~1e11
            // adjacent Decimals share an f64, so widen by a relative margin plus 2 units.
            let scaled = d * Decimal::UNITS as f64;
            let margin = scaled.abs() * 1e-12 + 2.0;
            let edge = if is_min {
                (scaled - margin).floor()
            } else {
                (scaled + margin).ceil()
            };
            return clamp_units(edge.clamp(-1e30, 1e30) as i128, is_min);
        }
        _ => return None,
    };
    let units = match (b.inclusive, is_min) {
        (true, _) => units,
        (false, true) => units + 1,
        (false, false) => units - 1,
    };
    clamp_units(units, is_min)
}

/// Clamps a unit bound into `i64`: a lower bound above the range (or an upper bound below it)
/// matches nothing.
fn clamp_units(units: i128, is_min: bool) -> Option<i64> {
    match i64::try_from(units) {
        Ok(u) => Some(u),
        Err(_) if (units > 0) == is_min => None,
        Err(_) => Some(if is_min { i64::MIN } else { i64::MAX }),
    }
}

fn format_bound(min: Option<&PropertyBound>, max: Option<&PropertyBound>) -> String {
    let lo = match min {
        Some(b) => format!("{}{}", if b.inclusive { "[" } else { "(" }, b.value),
        None => "(-inf".to_string(),
    };
    let hi = match max {
        Some(b) => format!("{}{}", b.value, if b.inclusive { "]" } else { ")" }),
        None => "+inf)".to_string(),
    };
    format!("{}, {}", lo, hi)
}

/// Index range scan plan for node property range predicates (`?n.key >= a AND ?n.key < b`)
/// across Numeric (`Int`/`Double`), `DateTime`, and `String` (`StrInl`/`StrExt`) bounds.
#[derive(Debug, Clone)]
pub struct NodePropertyRangePlan {
    catalog: Arc<GraphCatalog>,
    node: VarOr<NodeId>,
    key: KeyId,
    min: Option<PropertyBound>,
    max: Option<PropertyBound>,
    node_assigned: bool,
}

impl NodePropertyRangePlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        node: VarOr<NodeId>,
        key: KeyId,
        min: Option<PropertyBound>,
        max: Option<PropertyBound>,
    ) -> Self {
        let node_assigned = !node.is_var();
        Self {
            catalog,
            node,
            key,
            min,
            max,
            node_assigned,
        }
    }
}

impl NodePropertyRangePlan {
    fn build_iter(&self, profiled: bool) -> Result<Box<dyn BindingIdIter>> {
        let mut value_ranges = build_property_value_ranges(self.min.as_ref(), self.max.as_ref());
        if self.node_assigned {
            value_ranges = covering_range(value_ranges);
        }
        if value_ranges.is_empty() {
            let empty: Box<dyn BindingIdIter> = Box::new(EmptyBindingIdIter);
            return Ok(if profiled {
                Box::new(ProfiledBindingIdIter::new(empty))
            } else {
                empty
            });
        }

        let node_target = match &self.node {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
        };
        let key_desc = self
            .catalog
            .get_key_name(self.key)
            .unwrap_or_else(|| format!("Key({})", self.key.id));
        let bound_desc = format_bound(self.min.as_ref(), self.max.as_ref());
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));

        let mut scans: Vec<Box<dyn BindingIdIter>> = Vec::with_capacity(value_ranges.len());
        for (rmin, rmax) in value_ranges {
            let tag_name = value_disk_type_label(&(rmin, rmax));
            let scan: Box<dyn BindingIdIter> = if self.node_assigned {
                // node_key_value (19B): Node (6) + Key (4) + Value (9)
                let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                    get_assign_range_var_or::<19, 6>(&node_target, true, 0),
                    Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 6)),
                    Box::new(TermRange::<19, 9>::new(rmin, rmax, 10)),
                ];
                Box::new(IndexScan::with_explain(
                    self.catalog.node_key_value.clone(),
                    ranges,
                    format!(
                        "node_key_value [{}]: key={}, range={}",
                        tag_name, key_desc, bound_desc
                    ),
                    estimate,
                ))
            } else {
                // key_value_node (19B): Key (4) + Value (9) + Node (6)
                let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                    Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 0)),
                    Box::new(TermRange::<19, 9>::new(rmin, rmax, 4)),
                    get_assign_range_var_or::<19, 6>(&node_target, false, 13),
                ];
                Box::new(IndexScan::with_explain(
                    self.catalog.key_value_node.clone(),
                    ranges,
                    format!(
                        "key_value_node [{}]: key={}, range={}",
                        tag_name, key_desc, bound_desc
                    ),
                    estimate,
                ))
            };
            scans.push(if profiled {
                Box::new(ProfiledBindingIdIter::new(scan))
            } else {
                scan
            });
        }

        if scans.len() == 1 {
            Ok(scans.pop().unwrap())
        } else {
            let union: Box<dyn BindingIdIter> = Box::new(UnionBindingIdIter::with_explain(
                scans,
                format!(
                    "node property range: key={}, range={}",
                    key_desc, bound_desc
                ),
                estimate,
            ));
            Ok(if profiled {
                Box::new(ProfiledBindingIdIter::new(union))
            } else {
                union
            })
        }
    }
}

impl Plan for NodePropertyRangePlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        let total_nodes = self.catalog.node_count_estimation() as f64;
        let count = self.catalog.nodes_with_key_count(self.key) as f64;
        let selectivity = match (&self.min, &self.max) {
            (Some(_), Some(_)) => 0.25,
            _ => 0.4,
        };

        if self.node_assigned {
            if total_nodes == 0.0 {
                0.0
            } else {
                (count / total_nodes) * selectivity
            }
        } else {
            count * selectivity
        }
    }

    fn get_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        if let VarOr::Var(v) = &self.node
            && !self.node_assigned
        {
            vars.insert(v.clone());
        }
        vars
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        check_set_input_var(input_vars, &self.node, &mut self.node_assigned);
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        self.build_iter(false)
    }

    fn get_profiled_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        self.build_iter(true)
    }
}

/// Index range scan plan for edge property range predicates (`?e.weight >= a`, `?e.on >= date(...)`).
#[derive(Debug, Clone)]
pub struct EdgePropertyRangePlan {
    catalog: Arc<GraphCatalog>,
    edge: VarOr<EdgeId>,
    key: KeyId,
    min: Option<PropertyBound>,
    max: Option<PropertyBound>,
    edge_assigned: bool,
}

impl EdgePropertyRangePlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        edge: VarOr<EdgeId>,
        key: KeyId,
        min: Option<PropertyBound>,
        max: Option<PropertyBound>,
    ) -> Self {
        let edge_assigned = !edge.is_var();
        Self {
            catalog,
            edge,
            key,
            min,
            max,
            edge_assigned,
        }
    }
    fn build_iter(&self, profiled: bool) -> Result<Box<dyn BindingIdIter>> {
        let mut value_ranges = build_property_value_ranges(self.min.as_ref(), self.max.as_ref());
        if self.edge_assigned {
            value_ranges = covering_range(value_ranges);
        }
        if value_ranges.is_empty() {
            let empty: Box<dyn BindingIdIter> = Box::new(EmptyBindingIdIter);
            return Ok(if profiled {
                Box::new(ProfiledBindingIdIter::new(empty))
            } else {
                empty
            });
        }

        let edge_target = match &self.edge {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(eid) => VarOr::Term(eid.to_6_bytes()),
        };
        let key_desc = self
            .catalog
            .get_key_name(self.key)
            .unwrap_or_else(|| format!("Key({})", self.key.id));
        let bound_desc = format_bound(self.min.as_ref(), self.max.as_ref());
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));

        let mut scans: Vec<Box<dyn BindingIdIter>> = Vec::with_capacity(value_ranges.len());
        for (rmin, rmax) in value_ranges {
            let tag_name = value_disk_type_label(&(rmin, rmax));
            let scan: Box<dyn BindingIdIter> = if self.edge_assigned {
                let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                    get_assign_range_var_or::<19, 6>(&edge_target, true, 0),
                    Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 6)),
                    Box::new(TermRange::<19, 9>::new(rmin, rmax, 10)),
                ];
                Box::new(IndexScan::with_explain(
                    self.catalog.edge_key_value.clone(),
                    ranges,
                    format!(
                        "edge_key_value [{}]: key={}, range={}",
                        tag_name, key_desc, bound_desc
                    ),
                    estimate,
                ))
            } else {
                let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                    Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 0)),
                    Box::new(TermRange::<19, 9>::new(rmin, rmax, 4)),
                    get_assign_range_var_or::<19, 6>(&edge_target, false, 13),
                ];
                Box::new(IndexScan::with_explain(
                    self.catalog.key_value_edge.clone(),
                    ranges,
                    format!(
                        "key_value_edge [{}]: key={}, range={}",
                        tag_name, key_desc, bound_desc
                    ),
                    estimate,
                ))
            };
            scans.push(if profiled {
                Box::new(ProfiledBindingIdIter::new(scan))
            } else {
                scan
            });
        }

        if scans.len() == 1 {
            Ok(scans.pop().unwrap())
        } else {
            let union: Box<dyn BindingIdIter> = Box::new(UnionBindingIdIter::with_explain(
                scans,
                format!(
                    "edge property range: key={}, range={}",
                    key_desc, bound_desc
                ),
                estimate,
            ));
            Ok(if profiled {
                Box::new(ProfiledBindingIdIter::new(union))
            } else {
                union
            })
        }
    }
}

impl Plan for EdgePropertyRangePlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        let total_edges = self.catalog.edge_count_estimation() as f64;
        let count = self.catalog.edges_with_key_count(self.key) as f64;
        let selectivity = match (&self.min, &self.max) {
            (Some(_), Some(_)) => 0.25,
            _ => 0.4,
        };

        if self.edge_assigned {
            if total_edges == 0.0 {
                0.0
            } else {
                (count / total_edges) * selectivity
            }
        } else {
            count * selectivity
        }
    }

    fn get_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        if let VarOr::Var(v) = &self.edge
            && !self.edge_assigned
        {
            vars.insert(v.clone());
        }
        vars
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        check_set_input_var(input_vars, &self.edge, &mut self.edge_assigned);
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        self.build_iter(false)
    }

    fn get_profiled_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        self.build_iter(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::DateTime;
    use std::collections::BTreeMap;

    #[test]
    fn rank_constants_match_value() {
        assert_eq!(Value::Int(0).type_order(), NUMERIC_RANK);
        assert_eq!(
            Value::Decimal(Decimal::from_units(0)).type_order(),
            DECIMAL_RANK
        );
        assert_eq!(Value::Bool(true).type_order(), BOOL_RANK);
        let dt = DateTime::parse_datetime("2000-01-01T00:00:00Z").unwrap();
        assert_eq!(Value::DateTime(dt).type_order(), DATETIME_RANK);
        assert_eq!(Value::string("s").type_order(), STRING_RANK);
        use crate::catalog::ids::{EdgeId, KeyId, LabelId, NodeId};
        assert_eq!(Value::Node(NodeId::new(1, 0)).type_order(), NODE_RANK);
        assert_eq!(Value::Edge(EdgeId::new(1, 0)).type_order(), EDGE_RANK);
        assert_eq!(Value::Label(LabelId::new(1, 0)).type_order(), LABEL_RANK);
        assert_eq!(Value::Key(KeyId::new(1, 0)).type_order(), KEY_RANK);
        assert_eq!(Value::List(Vec::new()).type_order(), LIST_RANK);
        assert_eq!(Value::Dict(BTreeMap::new()).type_order(), DICT_RANK);
        assert_eq!(
            Value::Tensor(crate::catalog::Tensor::F32(Arc::from([1.0f32, 2.0]))).type_order(),
            TENSOR_F32_RANK
        );
        assert_eq!(
            Value::Tensor(crate::catalog::Tensor::F64(Arc::from([1.0f64, 2.0]))).type_order(),
            TENSOR_F64_RANK
        );
    }

    fn tags(ranges: &[([u8; 9], [u8; 9])]) -> Vec<(u8, u8)> {
        ranges.iter().map(|(lo, hi)| (lo[0], hi[0])).collect()
    }

    #[test]
    fn other_type_ranges_cover_types_beyond_the_bound() {
        use ValueDiskType as T;
        let strings_and_ids = (T::StrInl as u8, T::Uuid as u8);
        // `> number`: strings & ids, Bool..Dict, Uint64..TensorF64 (Invalid is skipped; unused
        // values in between are spanned).
        assert_eq!(
            tags(&other_type_ranges(NUMERIC_RANK, true, false)),
            vec![
                strings_and_ids,
                (T::Bool as u8, T::Dict as u8),
                (T::Uint64 as u8, T::TensorF64 as u8)
            ]
        );
        // Decimal / Double bounds count as numeric.
        assert_eq!(
            other_type_ranges(DECIMAL_RANK, true, false),
            other_type_ranges(NUMERIC_RANK, true, false)
        );
        // `< number` and a two-sided numeric range: nothing else.
        assert!(other_type_ranges(NUMERIC_RANK, false, true).is_empty());
        assert!(other_type_ranges(NUMERIC_RANK, true, true).is_empty());
        // `< datetime`: numerics and Bool.
        assert_eq!(
            tags(&other_type_ranges(DATETIME_RANK, false, true)),
            vec![(T::Integer as u8, T::Bool as u8)]
        );
        // Strings: hex/UUID/uint64 strings always; `> string` adds lists, dicts, tensors and the
        // graph references (ranked between strings and lists).
        assert_eq!(
            tags(&other_type_ranges(STRING_RANK, true, true)),
            vec![
                (T::HexInl as u8, T::Uuid as u8),
                (T::Uint64 as u8, T::Uint64 as u8)
            ]
        );
        assert_eq!(
            tags(&other_type_ranges(STRING_RANK, true, false)),
            vec![
                (T::HexInl as u8, T::Uuid as u8),
                (T::List as u8, T::Dict as u8),
                (T::Uint64 as u8, T::TensorF64 as u8)
            ]
        );
        // Every range spans whole tags.
        for (lo, hi) in other_type_ranges(NUMERIC_RANK, true, false) {
            assert_eq!((&lo[1..], &hi[1..]), (&[0u8; 8][..], &[0xFFu8; 8][..]));
        }
    }
}
