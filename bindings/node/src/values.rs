use std::collections::BTreeMap;
use std::sync::Arc;

use napi::bindgen_prelude::{
    Array, BigInt, ClassInstance, Either, Float32Array, Float64Array, FromNapiValue,
    JavaScriptClassExt, JsObjectValue, Null, Object, ToNapiValue, Uint8Array, Unknown,
};
use napi::{Env, Error, JsDate, JsValue, Result as NapiResult, Status, ValueType};
use napi_derive::napi;

use tucodb::catalog::node_name::{format_hex_bytes, format_uuid_bytes};
use tucodb::catalog::tensor::validate_tensor;
use tucodb::{
    DateTime, DateTimeType, Decimal, GraphCatalog, NodeName, Params, Tensor, TensorDType, Value,
};

const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
const MIN_SAFE_INT: i64 = -9_007_199_254_740_991;

/// A tensor (`Tensor` in JS), as a parameter or in a result.
#[napi(js_name = "Tensor")]
#[derive(Debug, Clone)]
pub struct JsTensor {
    data: Tensor,
}

#[napi]
impl JsTensor {
    /// `values` is an array of numbers, stored as `dtype` (`FLOAT32` by default), or a
    /// `Float32Array`, `Float64Array` or `Tensor`, which keeps its own datatype.
    #[napi(constructor)]
    pub fn new(values: Unknown<'_>, dtype: Option<String>) -> napi::Result<Self> {
        let dtype = dtype
            .map(|name| TensorDType::from_name(&name))
            .transpose()
            .map_err(invalid_arg)?;

        if let Some(data) = existing_tensor(values)? {
            let own = data.tensor_type().dtype;
            if let Some(dtype) = dtype.filter(|&d| d != own) {
                return Err(invalid_arg(format!(
                    "The array is already {own}: convert it before instead of passing {dtype}"
                )));
            }
            return Ok(Self { data });
        }
        if !values.is_array()? {
            return Err(invalid_arg(
                "A tensor needs an array of numbers, a Float32Array or a Float64Array",
            ));
        }
        let array = Array::from_unknown(values)?;
        let numbers = (0..array.len())
            .map(|i| {
                array.get::<f64>(i).ok().flatten().ok_or_else(|| {
                    invalid_arg(format!("Tensor element at index {i} is not a number"))
                })
            })
            .collect::<NapiResult<Vec<f64>>>()?;
        Tensor::from_numbers(&numbers, dtype.unwrap_or(TensorDType::F32))
            .map(|data| Self { data })
            .map_err(invalid_arg)
    }

    /// `"FLOAT32"` or `"FLOAT64"`.
    #[napi(getter)]
    pub fn dtype(&self) -> &'static str {
        self.data.tensor_type().dtype.name()
    }

    #[napi(getter)]
    pub fn dim(&self) -> u32 {
        self.data.tensor_type().dim
    }

    /// A copy of the elements, as a `Float32Array` or `Float64Array`.
    #[napi]
    pub fn to_typed_array(&self) -> Either<Float32Array, Float64Array> {
        match &self.data {
            Tensor::F32(v) => Either::A(Float32Array::new(v.to_vec())),
            Tensor::F64(v) => Either::B(Float64Array::new(v.to_vec())),
        }
    }

    /// The MQL literal, such as `tensor([1.0, 0.0], FLOAT32)`.
    #[napi(js_name = "toString")]
    pub fn js_to_string(&self) -> String {
        self.data.to_string()
    }

    /// Text for `console.log`, shortened for long tensors (used by `index.cjs`).
    #[napi(js_name = "_summary")]
    pub fn summary(&self) -> String {
        self.data.summary().replacen("tensor", "Tensor", 1)
    }
}

fn invalid_arg(msg: impl Into<String>) -> Error {
    Error::new(Status::InvalidArg, msg.into())
}

/// The tensor in a `Tensor`, `Float32Array` or `Float64Array`. `None` for any other value, and
/// an error for typed arrays of other types.
fn existing_tensor(val: Unknown<'_>) -> NapiResult<Option<Tensor>> {
    if val.get_type()? != ValueType::Object {
        return Ok(None);
    }
    if val.is_typedarray()? {
        let tensor = if let Ok(array) = Float32Array::from_unknown(val) {
            validate_tensor::<f32>(array.as_ref()).map(Tensor::F32)
        } else if let Ok(array) = Float64Array::from_unknown(val) {
            validate_tensor::<f64>(array.as_ref()).map(Tensor::F64)
        } else {
            Err("Unsupported TypedArray: use Float32Array or Float64Array for tensors".to_string())
        };
        return tensor.map(Some).map_err(invalid_arg);
    }
    // Fails unless the object was created by the `Tensor` class.
    Ok(ClassInstance::<JsTensor>::from_unknown(val)
        .ok()
        .map(|t| t.data.clone()))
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
    pub fn from_engine_value(value: Value, catalog: &GraphCatalog) -> tucodb::Result<Self> {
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
            Value::NodeName(name) => match name.as_ref() {
                NodeName::String(s) => Self::String(Arc::from(s.as_str())),
                NodeName::Uint64(n) => Self::String(Arc::from(format!("_n{}", n))),
                NodeName::Hex(bytes) => Self::HexBytes(bytes.clone()),
                NodeName::Uuid(bytes) => Self::Uuid(*bytes),
            },
            Value::Edge(eid) | Value::ScopedEdge(_, eid) => Self::Edge(eid.id),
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
                let items = Arc::unwrap_or_clone(items);
                let mut resolved = Vec::with_capacity(items.len());
                for item in items {
                    resolved.push(Self::from_engine_value(item, catalog)?);
                }
                Self::List(resolved)
            }
            Value::Dict(map) => {
                let map = Arc::unwrap_or_clone(map);
                let mut resolved = BTreeMap::new();
                for (k, v) in map {
                    resolved.insert(k, Self::from_engine_value(v, catalog)?);
                }
                Self::Dict(resolved)
            }
            Value::Tensor(t) => Self::Tensor(t),
            Value::Path(p) | Value::ScopedPath(_, p) => {
                Self::String(Arc::from(p.format_with_catalog(catalog)))
            }
        })
    }

    /// Converts a self-contained core [`tucodb::ResolvedValue`] (from [`tucodb::GraphWorkspace`])
    /// into this binding's `ResolvedValue`.
    pub fn from_core(value: tucodb::ResolvedValue) -> Self {
        match value {
            tucodb::ResolvedValue::Null => Self::Null,
            tucodb::ResolvedValue::Int(i) => Self::Int(i),
            tucodb::ResolvedValue::Double(f) => Self::Double(f),
            tucodb::ResolvedValue::Decimal(d) => Self::Decimal(d),
            tucodb::ResolvedValue::Bool(b) => Self::Bool(b),
            tucodb::ResolvedValue::DateTime(dt) => Self::DateTime(dt),
            tucodb::ResolvedValue::String(s)
            | tucodb::ResolvedValue::Label(s)
            | tucodb::ResolvedValue::Key(s) => Self::String(s),
            tucodb::ResolvedValue::Node(n) => match &n.name {
                NodeName::String(s) => Self::String(Arc::from(s.as_str())),
                NodeName::Uint64(v) => Self::String(Arc::from(format!("_n{v}"))),
                NodeName::Hex(bytes) => Self::HexBytes(bytes.clone()),
                NodeName::Uuid(bytes) => Self::Uuid(*bytes),
            },
            tucodb::ResolvedValue::Edge(id) => Self::Edge(id),
            tucodb::ResolvedValue::ScopedEdge { id, graph } => {
                Self::String(Arc::from(tucodb::format_scoped_edge(id, Some(&graph))))
            }
            tucodb::ResolvedValue::List(items) => {
                Self::List(items.into_iter().map(Self::from_core).collect())
            }
            tucodb::ResolvedValue::Dict(map) => Self::Dict(
                map.into_iter()
                    .map(|(k, v)| (k, Self::from_core(v)))
                    .collect(),
            ),
            tucodb::ResolvedValue::Tensor(t) => Self::Tensor(t),
            tucodb::ResolvedValue::Path(p) => {
                if p.nodes.is_empty() {
                    return Self::String(Arc::from("()"));
                }
                let mut out = format!("({})", p.nodes[0].name);
                for (i, step) in p.steps.iter().enumerate() {
                    if step.inverse {
                        out.push_str(&format!("<-[:{}]-", step.label));
                    } else {
                        out.push_str(&format!("-[:{}]->", step.label));
                    }
                    if let Some(next_node) = p.nodes.get(i + 1) {
                        out.push_str(&format!("({})", next_node.name));
                    }
                }
                Self::String(Arc::from(out))
            }
        }
    }

    /// Converts this resolved value into a native JavaScript value.
    pub fn to_js<'env>(&self, env: &'env Env) -> NapiResult<Unknown<'env>> {
        match self {
            Self::Null => Null.into_unknown(env),
            Self::Int(i) => i64_to_js(env, *i),
            Self::Double(f) => f.into_unknown(env),
            // Exact decimal string ("2.75"); JS has no decimal type and Numbers would round.
            Self::Decimal(d) => d.to_string().into_unknown(env),
            Self::Bool(b) => b.into_unknown(env),
            Self::DateTime(dt) => datetime_to_js(env, *dt),
            Self::String(s) => s.as_ref().into_unknown(env),
            Self::HexBytes(bytes) => Uint8Array::new(bytes.clone()).into_unknown(env),
            Self::Uuid(bytes) => format_uuid_bytes(bytes).into_unknown(env),
            Self::Edge(id) => format!("_e{}", id).into_unknown(env),
            Self::List(items) => {
                let mut arr = env.create_array(items.len() as u32)?;
                for (i, item) in items.iter().enumerate() {
                    arr.set(i as u32, item.to_js(env)?)?;
                }
                arr.into_unknown(env)
            }
            Self::Dict(map) => {
                let mut obj = Object::new(env)?;
                for (k, v) in map {
                    obj.set_named_property(k, v.to_js(env)?)?;
                }
                obj.into_unknown(env)
            }
            Self::Tensor(t) => JsTensor { data: t.clone() }
                .into_instance(env)?
                .into_unknown(env),
        }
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
            Self::Tensor(t) => t.summary(),
        }
    }

    fn format_nested(&self) -> String {
        match self {
            Self::String(s) => format!("\"{}\"", s),
            other => other.format_cell(),
        }
    }
}

fn i64_to_js<'env>(env: &'env Env, val: i64) -> NapiResult<Unknown<'env>> {
    if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&val) {
        val.into_unknown(env)
    } else {
        BigInt::from(val).into_unknown(env)
    }
}

fn datetime_to_js<'env>(env: &'env Env, dt: DateTime) -> NapiResult<Unknown<'env>> {
    if dt.kind() == DateTimeType::DateTime
        && let Some(epoch_ms) = datetime_to_utc_epoch_ms(dt)
    {
        // JS Date range is ±8.64e15 ms from Unix epoch.
        if (-8_640_000_000_000_000..=8_640_000_000_000_000).contains(&epoch_ms) {
            return Ok(env.create_date(epoch_ms as f64)?.to_unknown());
        }
    }
    dt.to_iso_string().into_unknown(env)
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

/// Converts a JS plain object (`Record<string, Value>`) into MQL [`Params`].
pub fn js_object_to_params(obj: &Object<'_>) -> NapiResult<Params> {
    let mut params = Params::new();
    let keys = Object::keys(obj)?;
    for key in keys {
        let js_val: Unknown = obj.get_named_property(&key)?;
        let val = js_to_engine_value(js_val)?;
        params.insert(key, val);
    }
    Ok(params)
}

/// Converts a JS value into an engine [`Value`] for `$param` bindings.
pub fn js_to_engine_value(val: Unknown<'_>) -> NapiResult<Value> {
    match val.get_type()? {
        ValueType::Undefined | ValueType::Null => Ok(Value::Null),
        ValueType::Boolean => Ok(Value::Bool(bool::from_unknown(val)?)),
        ValueType::Number => {
            let num = f64::from_unknown(val)?;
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
            let bi = BigInt::from_unknown(val)?;
            let (i, lossless) = bi.get_i64();
            if !lossless {
                return Err(Error::new(
                    Status::InvalidArg,
                    "BigInt parameter out of signed 64-bit integer range",
                ));
            }
            Ok(Value::Int(i))
        }
        ValueType::String => Ok(Value::string(String::from_unknown(val)?)),
        ValueType::Object => {
            if let Some(tensor) = existing_tensor(val)? {
                return Ok(Value::Tensor(tensor));
            }

            if val.is_array()? {
                let arr = Array::from_unknown(val)?;
                let len = arr.len();
                let mut out = Vec::with_capacity(len as usize);
                for i in 0..len {
                    let elem: Unknown = arr.get(i)?.ok_or_else(|| {
                        Error::new(Status::GenericFailure, "Array element missing")
                    })?;
                    out.push(js_to_engine_value(elem)?);
                }
                return Ok(Value::list(out));
            }

            if val.is_date()? {
                let date = JsDate::from_unknown(val)?;
                let ms = date.value_of()?;
                return Ok(Value::DateTime(epoch_ms_to_datetime(ms)?));
            }

            let obj = Object::from_unknown(val)?;
            let keys = Object::keys(&obj)?;
            let mut out = BTreeMap::new();
            for key in keys {
                let prop: Unknown = obj.get_named_property(&key)?;
                out.insert(key, js_to_engine_value(prop)?);
            }
            Ok(Value::dict(out))
        }
        other => Err(Error::new(
            Status::InvalidArg,
            format!(
                "Unsupported parameter type '{:?}'. Supported types: null, boolean, number, bigint, string, Array, plain object, Date, Tensor, Float32Array, Float64Array.",
                other
            ),
        )),
    }
}
