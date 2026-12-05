use std::collections::BTreeMap;
use std::sync::Arc;

use napi::{
    Env, Error, JsBigInt, JsDate, JsObject, JsTypedArray, JsUnknown, Result as NapiResult, Status,
    TypedArrayType, ValueType,
};

use rust_db::catalog::node_name::{format_hex_bytes, format_uuid_bytes};
use rust_db::catalog::tensor::{MAX_TENSOR_DIM, MIN_TENSOR_DIM};
use rust_db::{DateTime, DateTimeType, Decimal, GraphCatalog, NodeName, Params, Value};

const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
const MIN_SAFE_INT: i64 = -9_007_199_254_740_991;

/// Self-contained query result value with graph entity IDs already resolved via `GraphCatalog`.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedValue {
    Null,
    Int(i64),
    Double(f64),
    Decimal(Decimal),
    Bool(bool),
    DateTime(DateTime),
    String(Arc<str>),
    HexBytes(Vec<u8>),
    Uuid([u8; 16]),
    Edge(u64),
    List(Vec<ResolvedValue>),
    Dict(BTreeMap<String, ResolvedValue>),
    TensorF32(Arc<[f32]>),
    TensorF64(Arc<[f64]>),
}

impl ResolvedValue {
    /// Resolves a raw engine [`Value`] using `catalog` (resolving `NodeId` to its typed
    /// [`NodeName`], plus `LabelId`/`KeyId` names recursively through lists and dicts).
    pub fn from_engine_value(value: Value, catalog: &GraphCatalog) -> rust_db::Result<Self> {
        Ok(match value {
            Value::Null => Self::Null,
            Value::Int(i) => Self::Int(i),
            Value::Double(f) => Self::Double(f),
            Value::Decimal(d) => Self::Decimal(d),
            Value::Bool(b) => Self::Bool(b),
            Value::DateTime(dt) => Self::DateTime(dt),
            Value::String(s) => Self::String(s),
            Value::Node(nid) => match catalog.get_node_name_typed(nid)? {
                Some(NodeName::String(s)) => Self::String(Arc::from(s)),
                Some(NodeName::Uint64(n)) => Self::String(Arc::from(format!("_n{}", n))),
                Some(NodeName::Hex(bytes)) => Self::HexBytes(bytes),
                Some(NodeName::Uuid(bytes)) => Self::Uuid(bytes),
                None => Self::String(Arc::from(format!("_n{}", nid.id))),
            },
            Value::Edge(eid) => Self::Edge(eid.id),
            Value::Label(lid) => {
                let name = catalog
                    .get_label_name(lid)
                    .unwrap_or_else(|| format!("Label({})", lid.id));
                Self::String(Arc::from(name))
            }
            Value::Key(kid) => {
                let name = catalog
                    .get_key_name(kid)
                    .unwrap_or_else(|| format!("Key({})", kid.id));
                Self::String(Arc::from(name))
            }
            Value::List(items) => {
                let mut resolved = Vec::with_capacity(items.len());
                for item in items {
                    resolved.push(Self::from_engine_value(item, catalog)?);
                }
                Self::List(resolved)
            }
            Value::Dict(map) => {
                let mut resolved = BTreeMap::new();
                for (k, v) in map {
                    resolved.insert(k, Self::from_engine_value(v, catalog)?);
                }
                Self::Dict(resolved)
            }
            Value::TensorF32(v) => Self::TensorF32(v),
            Value::TensorF64(v) => Self::TensorF64(v),
        })
    }

    /// Converts this resolved value into a native JavaScript value.
    pub fn to_js(&self, env: &Env) -> NapiResult<JsUnknown> {
        match self {
            Self::Null => Ok(env.get_null()?.into_unknown()),
            Self::Int(i) => i64_to_js(env, *i),
            Self::Double(f) => Ok(env.create_double(*f)?.into_unknown()),
            Self::Decimal(d) => i64_to_js(env, d.0),
            Self::Bool(b) => Ok(env.get_boolean(*b)?.into_unknown()),
            Self::DateTime(dt) => datetime_to_js(env, *dt),
            Self::String(s) => Ok(env.create_string(s.as_ref())?.into_unknown()),
            Self::HexBytes(bytes) => {
                let len = bytes.len();
                let ab = env.create_arraybuffer_with_data(bytes.clone())?;
                Ok(ab
                    .into_raw()
                    .into_typedarray(TypedArrayType::Uint8, len, 0)?
                    .into_unknown())
            }
            Self::Uuid(bytes) => Ok(env.create_string(&format_uuid_bytes(bytes))?.into_unknown()),
            Self::Edge(id) => Ok(env.create_string(&format!("_e{}", id))?.into_unknown()),
            Self::List(items) => {
                let mut arr = env.create_array_with_length(items.len())?;
                for (i, item) in items.iter().enumerate() {
                    arr.set_element(i as u32, item.to_js(env)?)?;
                }
                Ok(arr.into_unknown())
            }
            Self::Dict(map) => {
                let mut obj = env.create_object()?;
                for (k, v) in map {
                    obj.set_named_property(k, v.to_js(env)?)?;
                }
                Ok(obj.into_unknown())
            }
            Self::TensorF32(vals) => {
                let mut raw = Vec::with_capacity(vals.len() * std::mem::size_of::<f32>());
                for &v in vals.iter() {
                    raw.extend_from_slice(&v.to_ne_bytes());
                }
                let ab = env.create_arraybuffer_with_data(raw)?;
                Ok(ab
                    .into_raw()
                    .into_typedarray(TypedArrayType::Float32, vals.len(), 0)?
                    .into_unknown())
            }
            Self::TensorF64(vals) => {
                let mut raw = Vec::with_capacity(vals.len() * std::mem::size_of::<f64>());
                for &v in vals.iter() {
                    raw.extend_from_slice(&v.to_ne_bytes());
                }
                let ab = env.create_arraybuffer_with_data(raw)?;
                Ok(ab
                    .into_raw()
                    .into_typedarray(TypedArrayType::Float64, vals.len(), 0)?
                    .into_unknown())
            }
        }
    }

    /// Formats this value for display inside an ASCII result table.
    pub fn format_cell(&self) -> String {
        match self {
            Self::Null => "NULL".to_string(),
            Self::Int(i) => i.to_string(),
            Self::Double(f) => f.to_string(),
            Self::Decimal(d) => d.0.to_string(),
            Self::Bool(b) => b.to_string(),
            Self::DateTime(dt) => dt.to_iso_string(),
            Self::String(s) => s.to_string(),
            Self::HexBytes(bytes) => format_hex_bytes(bytes),
            Self::Uuid(bytes) => format_uuid_bytes(bytes),
            Self::Edge(id) => format!("_e{}", id),
            Self::List(items) => {
                let parts: Vec<String> = items.iter().map(Self::format_nested).collect();
                format!("[{}]", parts.join(", "))
            }
            Self::Dict(map) => {
                let parts: Vec<String> = map
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.format_nested()))
                    .collect();
                format!("{{{}}}", parts.join(", "))
            }
            Self::TensorF32(v) => format_slice_compact(v, 6),
            Self::TensorF64(v) => format_slice_compact(v, 6),
        }
    }

    fn format_nested(&self) -> String {
        match self {
            Self::String(s) => format!("\"{}\"", s),
            other => other.format_cell(),
        }
    }
}

fn format_slice_compact<T: std::fmt::Display>(slice: &[T], max_shown: usize) -> String {
    if slice.len() <= max_shown {
        let elems: Vec<String> = slice.iter().map(|x| x.to_string()).collect();
        format!("[{}]", elems.join(", "))
    } else {
        let head: Vec<String> = slice[..3].iter().map(|x| x.to_string()).collect();
        let tail: Vec<String> = slice[slice.len() - 1..]
            .iter()
            .map(|x| x.to_string())
            .collect();
        format!(
            "[{}, ..., {}] ({}d)",
            head.join(", "),
            tail.join(", "),
            slice.len()
        )
    }
}

fn i64_to_js(env: &Env, val: i64) -> NapiResult<JsUnknown> {
    if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&val) {
        Ok(env.create_int64(val)?.into_unknown())
    } else {
        env.create_bigint_from_i64(val)?.into_unknown()
    }
}

fn datetime_to_js(env: &Env, dt: DateTime) -> NapiResult<JsUnknown> {
    if dt.kind() == DateTimeType::DateTime
        && let Some(epoch_ms) = datetime_to_utc_epoch_ms(dt)
    {
        // JS Date range is ±8.64e15 ms from Unix epoch.
        if (-8_640_000_000_000_000..=8_640_000_000_000_000).contains(&epoch_ms) {
            return Ok(env.create_date(epoch_ms as f64)?.into_unknown());
        }
    }
    Ok(env.create_string(&dt.to_iso_string())?.into_unknown())
}

fn datetime_to_utc_epoch_ms(dt: DateTime) -> Option<i64> {
    let (year, month, day) = dt.date_components()?;
    let (hour, minute, second, ms) = dt.time_components()?;
    let days = days_from_civil(year, month, day);
    let local_ms = days
        .checked_mul(86_400_000)?
        .checked_add((hour as i64) * 3_600_000)?
        .checked_add((minute as i64) * 60_000)?
        .checked_add((second as i64) * 1_000)?
        .checked_add(ms as i64)?;
    let tz_min = dt.tz_offset_minutes().unwrap_or(0) as i64;
    local_ms.checked_sub(tz_min * 60_000)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = (year as i64) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Howard Hinnant's days-to-civil algorithm (days since 1970-01-01 -> `(year, month, day)`).
fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year as i32, m as u8, d as u8)
}

fn epoch_ms_to_datetime(epoch_ms: f64) -> NapiResult<DateTime> {
    if !epoch_ms.is_finite() {
        return Err(Error::new(
            Status::InvalidArg,
            "Invalid Date parameter (NaN or infinite)",
        ));
    }
    let total_ms = epoch_ms.trunc() as i64;
    let days = total_ms.div_euclid(86_400_000);
    let tod = total_ms.rem_euclid(86_400_000) as u32;
    let (year, month, day) = civil_from_days(days);
    let hour = (tod / 3_600_000) as u8;
    let minute = ((tod % 3_600_000) / 60_000) as u8;
    let second = ((tod % 60_000) / 1_000) as u8;
    let millisecond = (tod % 1_000) as u16;
    DateTime::new_datetime(year, month, day, hour, minute, second, millisecond, Some(0))
        .map_err(|e| Error::new(Status::InvalidArg, format!("Invalid Date parameter: {}", e)))
}

fn validate_f32_tensor(vals: &[f32]) -> NapiResult<()> {
    if vals.len() < MIN_TENSOR_DIM || vals.len() > MAX_TENSOR_DIM {
        return Err(Error::new(
            Status::InvalidArg,
            format!(
                "Tensor dimension {} out of supported range ({}..={})",
                vals.len(),
                MIN_TENSOR_DIM,
                MAX_TENSOR_DIM
            ),
        ));
    }
    if let Some((idx, v)) = vals.iter().enumerate().find(|(_, v)| !v.is_finite()) {
        return Err(Error::new(
            Status::InvalidArg,
            format!("Tensor contains non-finite value {} at index {}", v, idx),
        ));
    }
    Ok(())
}

fn validate_f64_tensor(vals: &[f64]) -> NapiResult<()> {
    if vals.len() < MIN_TENSOR_DIM || vals.len() > MAX_TENSOR_DIM {
        return Err(Error::new(
            Status::InvalidArg,
            format!(
                "Tensor dimension {} out of supported range ({}..={})",
                vals.len(),
                MIN_TENSOR_DIM,
                MAX_TENSOR_DIM
            ),
        ));
    }
    if let Some((idx, v)) = vals.iter().enumerate().find(|(_, v)| !v.is_finite()) {
        return Err(Error::new(
            Status::InvalidArg,
            format!("Tensor contains non-finite value {} at index {}", v, idx),
        ));
    }
    Ok(())
}

/// Converts a JS plain object (`Record<string, Value>`) into MQL [`Params`].
pub fn js_object_to_params(obj: &JsObject) -> NapiResult<Params> {
    let mut params = Params::new();
    let keys = JsObject::keys(obj)?;
    for key in keys {
        let js_val: JsUnknown = obj.get_named_property(&key)?;
        let val = js_to_engine_value(js_val)?;
        params.insert(key, val);
    }
    Ok(params)
}

/// Converts a JS value into an engine [`Value`] for `$param` bindings.
pub fn js_to_engine_value(val: JsUnknown) -> NapiResult<Value> {
    match val.get_type()? {
        ValueType::Undefined | ValueType::Null => Ok(Value::Null),
        ValueType::Boolean => Ok(Value::Bool(val.coerce_to_bool()?.get_value()?)),
        ValueType::Number => {
            let num = val.coerce_to_number()?.get_double()?;
            if num.is_finite()
                && num.fract() == 0.0
                && num >= (MIN_SAFE_INT as f64)
                && num <= (MAX_SAFE_INT as f64)
            {
                Ok(Value::Int(num as i64))
            } else {
                Ok(Value::Double(num))
            }
        }
        ValueType::BigInt => {
            let bi: JsBigInt = unsafe { val.cast() };
            let (i, lossless) = bi.get_i64()?;
            if !lossless {
                return Err(Error::new(
                    Status::InvalidArg,
                    "BigInt parameter out of signed 64-bit integer range",
                ));
            }
            Ok(Value::Int(i))
        }
        ValueType::String => {
            let s = val.coerce_to_string()?.into_utf8()?.into_owned()?;
            Ok(Value::string(s))
        }
        ValueType::Object => {
            if val.is_typedarray()? {
                let ta: JsTypedArray = unsafe { val.cast() };
                let ta_val = ta.into_value()?;
                match ta_val.typedarray_type {
                    TypedArrayType::Float32 => {
                        let slice: &[f32] = ta_val.as_ref();
                        validate_f32_tensor(slice)?;
                        return Ok(Value::TensorF32(Arc::from(slice)));
                    }
                    TypedArrayType::Float64 => {
                        let slice: &[f64] = ta_val.as_ref();
                        validate_f64_tensor(slice)?;
                        return Ok(Value::TensorF64(Arc::from(slice)));
                    }
                    other => {
                        return Err(Error::new(
                            Status::InvalidArg,
                            format!(
                                "Unsupported TypedArray {:?} for parameter. Use Float32Array or Float64Array for tensor parameters.",
                                other
                            ),
                        ));
                    }
                }
            }

            if val.is_array()? {
                let obj: JsObject = unsafe { val.cast() };
                let len = obj.get_array_length()?;
                let mut out = Vec::with_capacity(len as usize);
                for i in 0..len {
                    let elem: JsUnknown = obj.get_element(i)?;
                    out.push(js_to_engine_value(elem)?);
                }
                return Ok(Value::List(out));
            }

            if val.is_date()? {
                let date: JsDate = unsafe { val.cast() };
                let ms = date.value_of()?;
                return Ok(Value::DateTime(epoch_ms_to_datetime(ms)?));
            }

            let obj: JsObject = unsafe { val.cast() };
            let keys = JsObject::keys(&obj)?;
            let mut out = BTreeMap::new();
            for key in keys {
                let prop: JsUnknown = obj.get_named_property(&key)?;
                out.insert(key, js_to_engine_value(prop)?);
            }
            Ok(Value::Dict(out))
        }
        other => Err(Error::new(
            Status::InvalidArg,
            format!(
                "Unsupported parameter type '{:?}'. Supported types: null, boolean, number, bigint, string, Array, plain object, Date, Float32Array, Float64Array.",
                other
            ),
        )),
    }
}
