use std::collections::BTreeMap;
use std::sync::Arc;

use hupaludb::catalog::node_name::{format_hex_bytes, format_uuid_bytes};
use hupaludb::catalog::tensor::validate_tensor;
use hupaludb::{DateTime, DateTimeType, Decimal, GraphCatalog, NodeName, Params, Tensor, Value};
use js_sys::{
    Array, BigInt, Date as JsDate, Float32Array, Float64Array, Object, Reflect, Uint8Array,
};
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::{JsCast, JsValue};

use crate::errors::invalid_arg;

const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
const MIN_SAFE_INT: i64 = -9_007_199_254_740_991;

// The class is written in TypeScript because the main-thread client, which never loads the WASM
// module, uses it too. `pkg/` and `dist/` are published side by side.
#[wasm_bindgen(raw_module = "../dist/types.js")]
extern "C" {
    #[wasm_bindgen(js_name = "Tensor")]
    type JsTensor;

    #[wasm_bindgen(constructor, js_class = "Tensor")]
    fn new(data: &JsValue) -> JsTensor;

    /// The typed array inside, not a copy.
    #[wasm_bindgen(method, getter, js_name = "_data")]
    fn data(this: &JsTensor) -> JsValue;
}

/// How [`ResolvedValue::to_js`] returns tensors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TensorOutput {
    /// As the `Tensor` class.
    Class,
    /// As typed arrays, which can cross a Worker boundary without a copy.
    TypedArray,
}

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
    Tensor(Tensor),
}

impl ResolvedValue {
    /// Resolves a raw engine [`Value`] using `catalog` (resolving `NodeId` to its typed
    /// [`NodeName`], plus `LabelId`/`KeyId` names recursively through lists and dicts).
    pub fn from_engine_value(value: Value, catalog: &GraphCatalog) -> hupaludb::Result<Self> {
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
            Value::Tensor(t) => Self::Tensor(t),
            Value::Path(p) => Self::String(Arc::from(p.format_with_catalog(catalog))),
        })
    }

    /// Converts this resolved value into a native JavaScript value.
    pub fn to_js(&self, tensors: TensorOutput) -> Result<JsValue, JsValue> {
        Ok(match self {
            Self::Null => JsValue::NULL,
            Self::Int(i) => i64_to_js(*i),
            Self::Double(f) => JsValue::from_f64(*f),
            // Exact decimal string ("2.75"); JS has no decimal type and Numbers would round.
            Self::Decimal(d) => JsValue::from_str(&d.to_string()),
            Self::Bool(b) => JsValue::from_bool(*b),
            Self::DateTime(dt) => datetime_to_js(*dt),
            Self::String(s) => JsValue::from_str(s),
            Self::HexBytes(bytes) => Uint8Array::from(bytes.as_slice()).into(),
            Self::Uuid(bytes) => JsValue::from_str(&format_uuid_bytes(bytes)),
            Self::Edge(id) => JsValue::from_str(&format!("_e{}", id)),
            Self::List(items) => {
                let arr = Array::new_with_length(items.len() as u32);
                for (i, item) in items.iter().enumerate() {
                    arr.set(i as u32, item.to_js(tensors)?);
                }
                arr.into()
            }
            Self::Dict(map) => {
                let obj = Object::new();
                for (k, v) in map {
                    Reflect::set(&obj, &JsValue::from_str(k), &v.to_js(tensors)?)?;
                }
                obj.into()
            }
            Self::Tensor(tensor) => {
                let data: JsValue = match tensor {
                    Tensor::F32(v) => Float32Array::from(v.as_ref()).into(),
                    Tensor::F64(v) => Float64Array::from(v.as_ref()).into(),
                };
                match tensors {
                    TensorOutput::Class => JsTensor::new(&data).into(),
                    TensorOutput::TypedArray => data,
                }
            }
        })
    }

    /// Formats this value for display inside an ASCII result table.
    pub fn format_cell(&self) -> String {
        match self {
            Self::Null => "NULL".to_string(),
            Self::Int(i) => i.to_string(),
            Self::Double(f) => f.to_string(),
            Self::Decimal(d) => d.to_string(),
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
            Self::Tensor(tensor) => tensor.summary(),
        }
    }

    fn format_nested(&self) -> String {
        match self {
            Self::String(s) => format!("\"{}\"", s),
            other => other.format_cell(),
        }
    }
}

fn i64_to_js(val: i64) -> JsValue {
    if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&val) {
        JsValue::from_f64(val as f64)
    } else {
        BigInt::from(val).into()
    }
}

fn datetime_to_js(dt: DateTime) -> JsValue {
    if dt.kind() == DateTimeType::DateTime
        && let Some(epoch_ms) = datetime_to_utc_epoch_ms(dt)
    {
        // JS Date range is ±8.64e15 ms from Unix epoch.
        if (-8_640_000_000_000_000..=8_640_000_000_000_000).contains(&epoch_ms) {
            return JsDate::new(&JsValue::from_f64(epoch_ms as f64)).into();
        }
    }
    JsValue::from_str(&dt.to_iso_string())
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

fn epoch_ms_to_datetime(epoch_ms: f64) -> Result<DateTime, JsValue> {
    if !epoch_ms.is_finite() {
        return Err(invalid_arg("Invalid Date parameter (NaN or infinite)"));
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
        .map_err(|e| invalid_arg(format!("Invalid Date parameter: {}", e)))
}

/// Converts an optional JS plain object (`Record<string, Value>`) into MQL [`Params`].
pub fn js_value_to_params(val: &JsValue) -> Result<Params, JsValue> {
    if val.is_undefined() || val.is_null() {
        return Ok(Params::new());
    }
    if !val.is_object() || Array::is_array(val) || val.is_instance_of::<JsDate>() {
        return Err(invalid_arg("params must be a plain object"));
    }
    let obj = Object::from(val.clone());
    let keys = Object::keys(&obj);
    let mut params = Params::new();
    for i in 0..keys.length() {
        let key_js = keys.get(i);
        let Some(key) = key_js.as_string() else {
            continue;
        };
        let prop = Reflect::get(&obj, &key_js)?;
        params.insert(key, js_to_engine_value(&prop)?);
    }
    Ok(params)
}

/// Converts a JS value into an engine [`Value`] for `$param` bindings.
pub fn js_to_engine_value(val: &JsValue) -> Result<Value, JsValue> {
    if val.is_undefined() || val.is_null() {
        return Ok(Value::Null);
    }
    if let Some(b) = val.as_bool() {
        return Ok(Value::Bool(b));
    }
    if let Some(num) = val.as_f64() {
        if num.is_finite()
            && num.fract() == 0.0
            && num >= (MIN_SAFE_INT as f64)
            && num <= (MAX_SAFE_INT as f64)
        {
            return Ok(Value::Int(num as i64));
        }
        return Ok(Value::Double(num));
    }
    if val.is_bigint() {
        let bi: BigInt = val.clone().unchecked_into();
        let i = i64::try_from(bi)
            .map_err(|_| invalid_arg("BigInt parameter out of signed 64-bit integer range"))?;
        return Ok(Value::Int(i));
    }
    if let Some(s) = val.as_string() {
        return Ok(Value::string(s));
    }
    if val.is_object() {
        if let Some(tensor) = val.dyn_ref::<JsTensor>() {
            return js_to_engine_value(&tensor.data());
        }
        if val.is_instance_of::<Float32Array>() {
            let ta: Float32Array = val.clone().unchecked_into();
            let data = validate_tensor(&ta.to_vec()).map_err(invalid_arg)?;
            return Ok(Value::Tensor(Tensor::F32(data)));
        }
        if val.is_instance_of::<Float64Array>() {
            let ta: Float64Array = val.clone().unchecked_into();
            let data = validate_tensor(&ta.to_vec()).map_err(invalid_arg)?;
            return Ok(Value::Tensor(Tensor::F64(data)));
        }
        if js_sys::ArrayBuffer::is_view(val) {
            return Err(invalid_arg(
                "Unsupported TypedArray: use Float32Array or Float64Array for tensors",
            ));
        }
        if Array::is_array(val) {
            let arr: Array = val.clone().unchecked_into();
            let len = arr.length();
            let mut out = Vec::with_capacity(len as usize);
            for i in 0..len {
                out.push(js_to_engine_value(&arr.get(i))?);
            }
            return Ok(Value::List(out));
        }
        if val.is_instance_of::<JsDate>() {
            let date: JsDate = val.clone().unchecked_into();
            return Ok(Value::DateTime(epoch_ms_to_datetime(date.get_time())?));
        }
        let obj = Object::from(val.clone());
        let keys = Object::keys(&obj);
        let mut out = BTreeMap::new();
        for i in 0..keys.length() {
            let key_js = keys.get(i);
            let Some(key) = key_js.as_string() else {
                continue;
            };
            let prop = Reflect::get(&obj, &key_js)?;
            out.insert(key, js_to_engine_value(&prop)?);
        }
        return Ok(Value::Dict(out));
    }
    Err(invalid_arg(
        "Unsupported parameter type. Supported types: null, boolean, number, bigint, string, Array, plain object, Date, Tensor, Float32Array, Float64Array.",
    ))
}
