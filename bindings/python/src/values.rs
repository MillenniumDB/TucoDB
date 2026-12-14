use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::raw::{c_int, c_void};
use std::sync::Arc;

use pyo3::buffer::PyBuffer;
use pyo3::exceptions::{PyIndexError, PyTypeError, PyValueError};
use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::{PyAny, PyBool, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};

use hupaludb::catalog::node_name::{format_hex_bytes, format_uuid_bytes};
use hupaludb::catalog::tensor::{MAX_TENSOR_DIM, MIN_TENSOR_DIM};
use hupaludb::{DateTime, DateTimeType, Decimal, GraphCatalog, NodeName, Params, Value};

/// Internal storage for a 1D floating-point tensor (`f32` or `f64`).
#[derive(Debug, Clone, PartialEq)]
pub enum TensorData {
    F32(Arc<[f32]>),
    F64(Arc<[f64]>),
}

impl TensorData {
    pub fn len(&self) -> usize {
        match self {
            Self::F32(v) => v.len(),
            Self::F64(v) => v.len(),
        }
    }

    pub fn dtype(&self) -> &'static str {
        match self {
            Self::F32(_) => "f32",
            Self::F64(_) => "f64",
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::F32(v) => Value::TensorF32(Arc::clone(v)),
            Self::F64(v) => Value::TensorF64(Arc::clone(v)),
        }
    }

    pub fn format_compact(&self) -> String {
        const MAX_SHOWN: usize = 6;
        match self {
            Self::F32(v) => format_slice_compact(v, MAX_SHOWN),
            Self::F64(v) => format_slice_compact(v, MAX_SHOWN),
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

fn validate_f32_tensor(vals: &[f32]) -> PyResult<()> {
    if vals.len() < MIN_TENSOR_DIM || vals.len() > MAX_TENSOR_DIM {
        return Err(PyValueError::new_err(format!(
            "Tensor dimension {} out of supported range ({}..={})",
            vals.len(),
            MIN_TENSOR_DIM,
            MAX_TENSOR_DIM
        )));
    }
    if let Some((idx, v)) = vals.iter().enumerate().find(|(_, v)| !v.is_finite()) {
        return Err(PyValueError::new_err(format!(
            "Tensor contains non-finite value {} at index {}",
            v, idx
        )));
    }
    Ok(())
}

fn validate_f64_tensor(vals: &[f64]) -> PyResult<()> {
    if vals.len() < MIN_TENSOR_DIM || vals.len() > MAX_TENSOR_DIM {
        return Err(PyValueError::new_err(format!(
            "Tensor dimension {} out of supported range ({}..={})",
            vals.len(),
            MIN_TENSOR_DIM,
            MAX_TENSOR_DIM
        )));
    }
    if let Some((idx, v)) = vals.iter().enumerate().find(|(_, v)| !v.is_finite()) {
        return Err(PyValueError::new_err(format!(
            "Tensor contains non-finite value {} at index {}",
            v, idx
        )));
    }
    Ok(())
}

/// 1D floating-point embedding tensor (`f32` or `f64`).
///
/// Implements the Python Buffer Protocol (`memoryview(t)`, `np.asarray(t)`) for zero-copy
/// interop with NumPy, PyTorch, and `array.array`, and can be passed directly in query `params`.
#[pyclass(name = "Tensor", frozen)]
#[derive(Debug, Clone)]
pub struct PyTensor {
    pub(crate) data: TensorData,
    // Keep shape/strides pinned on the heap for Python buffer protocol views.
    buf_shape: Box<[ffi::Py_ssize_t; 1]>,
    buf_strides: Box<[ffi::Py_ssize_t; 1]>,
    buf_format: CString,
}

impl PyTensor {
    pub fn from_data(data: TensorData) -> Self {
        let (len, itemsize, fmt) = match &data {
            TensorData::F32(v) => (v.len(), std::mem::size_of::<f32>(), "f"),
            TensorData::F64(v) => (v.len(), std::mem::size_of::<f64>(), "d"),
        };
        Self {
            data,
            buf_shape: Box::new([len as ffi::Py_ssize_t]),
            buf_strides: Box::new([itemsize as ffi::Py_ssize_t]),
            buf_format: CString::new(fmt).expect("static format string has no NUL"),
        }
    }

    pub fn from_f32_vec(vals: Vec<f32>) -> PyResult<Self> {
        validate_f32_tensor(&vals)?;
        Ok(Self::from_data(TensorData::F32(Arc::from(vals))))
    }

    pub fn from_f64_vec(vals: Vec<f64>) -> PyResult<Self> {
        validate_f64_tensor(&vals)?;
        Ok(Self::from_data(TensorData::F64(Arc::from(vals))))
    }
}

#[pymethods]
impl PyTensor {
    /// Constructs a 32-bit float tensor (`tensorFloat`) from a Python sequence of numbers.
    #[classmethod]
    #[pyo3(name = "f32")]
    fn new_f32(_cls: &Bound<'_, pyo3::types::PyType>, values: Vec<f32>) -> PyResult<Self> {
        Self::from_f32_vec(values)
    }

    /// Constructs a 64-bit float tensor (`tensorDouble`) from a Python sequence of numbers.
    #[classmethod]
    #[pyo3(name = "f64")]
    fn new_f64(_cls: &Bound<'_, pyo3::types::PyType>, values: Vec<f64>) -> PyResult<Self> {
        Self::from_f64_vec(values)
    }

    #[getter]
    fn dtype(&self) -> &'static str {
        self.data.dtype()
    }

    #[getter]
    fn dim(&self) -> usize {
        self.data.len()
    }

    /// Copies the tensor elements into a plain Python `list[float]`.
    fn to_list(&self) -> Vec<f64> {
        match &self.data {
            TensorData::F32(v) => v.iter().map(|&x| x as f64).collect(),
            TensorData::F64(v) => v.to_vec(),
        }
    }

    fn __len__(&self) -> usize {
        self.data.len()
    }

    fn __getitem__(&self, idx: isize) -> PyResult<f64> {
        let len = self.data.len() as isize;
        let resolved = if idx < 0 { len + idx } else { idx };
        if resolved < 0 || resolved >= len {
            return Err(PyIndexError::new_err("Tensor index out of range"));
        }
        let i = resolved as usize;
        Ok(match &self.data {
            TensorData::F32(v) => v[i] as f64,
            TensorData::F64(v) => v[i],
        })
    }

    fn __iter__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let list = PyList::new(py, self.to_list())?;
        Ok(list.call_method0("__iter__")?.unbind())
    }

    fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
        if let Ok(other_tensor) = other.extract::<PyRef<'_, PyTensor>>() {
            return self.data == other_tensor.data;
        }
        false
    }

    fn __str__(&self) -> String {
        self.data.format_compact()
    }

    fn __repr__(&self) -> String {
        format!("Tensor.{}{}", self.data.dtype(), self.data.format_compact())
    }

    unsafe fn __getbuffer__(
        slf: PyRef<'_, Self>,
        view: *mut ffi::Py_buffer,
        flags: c_int,
    ) -> PyResult<()> {
        if (flags & ffi::PyBUF_WRITABLE) != 0 {
            return Err(PyValueError::new_err("Tensor buffer is read-only"));
        }
        let (ptr, byte_len, itemsize) = match &slf.data {
            TensorData::F32(v) => (
                v.as_ptr() as *mut c_void,
                std::mem::size_of_val(v.as_ref()) as ffi::Py_ssize_t,
                std::mem::size_of::<f32>() as ffi::Py_ssize_t,
            ),
            TensorData::F64(v) => (
                v.as_ptr() as *mut c_void,
                std::mem::size_of_val(v.as_ref()) as ffi::Py_ssize_t,
                std::mem::size_of::<f64>() as ffi::Py_ssize_t,
            ),
        };

        unsafe {
            (*view).obj = slf.as_ptr();
            ffi::Py_INCREF((*view).obj);
            (*view).buf = ptr;
            (*view).len = byte_len;
            (*view).readonly = 1;
            (*view).itemsize = itemsize;
            (*view).format = if (flags & ffi::PyBUF_FORMAT) != 0 {
                slf.buf_format.as_ptr() as *mut _
            } else {
                std::ptr::null_mut()
            };
            (*view).ndim = 1;
            (*view).shape = if (flags & ffi::PyBUF_ND) != 0 {
                slf.buf_shape.as_ptr() as *mut _
            } else {
                std::ptr::null_mut()
            };
            (*view).strides = if (flags & ffi::PyBUF_STRIDES) != 0 {
                slf.buf_strides.as_ptr() as *mut _
            } else {
                std::ptr::null_mut()
            };
            (*view).suboffsets = std::ptr::null_mut();
            (*view).internal = std::ptr::null_mut();
        }
        Ok(())
    }

    unsafe fn __releasebuffer__(&self, _view: *mut ffi::Py_buffer) {}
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
    Tensor(TensorData),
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
            Value::TensorF32(v) => Self::Tensor(TensorData::F32(v)),
            Value::TensorF64(v) => Self::Tensor(TensorData::F64(v)),
            Value::Path(p) => Self::String(Arc::from(p.format_with_catalog(catalog))),
        })
    }

    /// Converts this resolved value into a native Python object.
    pub fn to_py(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(match self {
            Self::Null => py.None(),
            Self::Int(i) => i.into_pyobject(py)?.into_any().unbind(),
            Self::Double(f) => f.into_pyobject(py)?.into_any().unbind(),
            Self::Decimal(d) => {
                // Exact: built from the decimal string, e.g. Decimal("2.75").
                let decimal_cls = py.import("decimal")?.getattr("Decimal")?;
                decimal_cls.call1((d.to_string(),))?.unbind()
            }
            Self::Bool(b) => (*b).into_pyobject(py)?.to_owned().into_any().unbind(),
            Self::DateTime(dt) => datetime_to_py(py, *dt)?,
            Self::String(s) => PyString::new(py, s.as_ref()).into_any().unbind(),
            Self::HexBytes(bytes) => PyBytes::new(py, bytes).into_any().unbind(),
            Self::Uuid(bytes) => {
                let uuid_cls = py.import("uuid")?.getattr("UUID")?;
                let kwargs = PyDict::new(py);
                kwargs.set_item("bytes", PyBytes::new(py, bytes))?;
                uuid_cls.call((), Some(&kwargs))?.unbind()
            }
            Self::Edge(id) => PyString::new(py, &format!("_e{}", id))
                .into_any()
                .unbind(),
            Self::List(items) => {
                let mut py_items = Vec::with_capacity(items.len());
                for item in items {
                    py_items.push(item.to_py(py)?);
                }
                PyList::new(py, py_items)?.into_any().unbind()
            }
            Self::Dict(map) => {
                let dict = PyDict::new(py);
                for (k, v) in map {
                    dict.set_item(k, v.to_py(py)?)?;
                }
                dict.into_any().unbind()
            }
            Self::Tensor(data) => Py::new(py, PyTensor::from_data(data.clone()))?.into_any(),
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
                let parts: Vec<String> = items.iter().map(|v| v.format_nested()).collect();
                format!("[{}]", parts.join(", "))
            }
            Self::Dict(map) => {
                let parts: Vec<String> = map
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.format_nested()))
                    .collect();
                format!("{{{}}}", parts.join(", "))
            }
            Self::Tensor(t) => t.format_compact(),
        }
    }

    fn format_nested(&self) -> String {
        match self {
            Self::String(s) => format!("\"{}\"", s),
            other => other.format_cell(),
        }
    }
}

fn datetime_to_py(py: Python<'_>, dt: DateTime) -> PyResult<Py<PyAny>> {
    let dt_mod = py.import("datetime")?;
    let tz_obj = match dt.tz_offset_minutes() {
        Some(mins) => {
            let delta = dt_mod.getattr("timedelta")?.call1((0, mins as i32 * 60))?;
            Some(dt_mod.getattr("timezone")?.call1((delta,))?)
        }
        None => None,
    };

    match dt.kind() {
        DateTimeType::Date => {
            let (year, month, day) = dt.date_components().unwrap();
            // Python's datetime.date does not support years outside 1..=9999 or timezone offsets.
            if !(1..=9999).contains(&year) || tz_obj.is_some() {
                return Ok(PyString::new(py, &dt.to_iso_string()).into_any().unbind());
            }
            Ok(dt_mod
                .getattr("date")?
                .call1((year, month, day))?
                .unbind())
        }
        DateTimeType::DateTime => {
            let (year, month, day) = dt.date_components().unwrap();
            if !(1..=9999).contains(&year) {
                return Ok(PyString::new(py, &dt.to_iso_string()).into_any().unbind());
            }
            let (hour, minute, second, ms) = dt.time_components().unwrap();
            let microsecond = (ms as u32) * 1000;
            let obj = match tz_obj {
                Some(tz) => dt_mod
                    .getattr("datetime")?
                    .call1((year, month, day, hour, minute, second, microsecond, tz))?,
                None => dt_mod
                    .getattr("datetime")?
                    .call1((year, month, day, hour, minute, second, microsecond))?,
            };
            Ok(obj.unbind())
        }
        DateTimeType::Time => {
            let (hour, minute, second, ms) = dt.time_components().unwrap();
            let microsecond = (ms as u32) * 1000;
            let obj = match tz_obj {
                Some(tz) => dt_mod
                    .getattr("time")?
                    .call1((hour, minute, second, microsecond, tz))?,
                None => dt_mod
                    .getattr("time")?
                    .call1((hour, minute, second, microsecond))?,
            };
            Ok(obj.unbind())
        }
    }
}

/// Converts a Python `dict[str, Any]` into MQL [`Params`].
pub fn py_dict_to_params(dict: &Bound<'_, PyDict>) -> PyResult<Params> {
    let mut params = Params::new();
    for (k, v) in dict.iter() {
        let key: String = k.extract().map_err(|_| {
            PyTypeError::new_err("Query parameter keys must be strings")
        })?;
        let val = py_to_engine_value(&v)?;
        params.insert(key, val);
    }
    Ok(params)
}

/// Converts a Python object into an engine [`Value`] for `$param` bindings.
pub fn py_to_engine_value(obj: &Bound<'_, PyAny>) -> PyResult<Value> {
    let py = obj.py();

    if obj.is_none() {
        return Ok(Value::Null);
    }
    // Check bool before int because `bool` subclasses `int` in Python.
    if obj.is_instance_of::<PyBool>() {
        return Ok(Value::Bool(obj.extract::<bool>()?));
    }
    if obj.is_instance_of::<PyInt>() {
        return Ok(Value::Int(obj.extract::<i64>()?));
    }
    if obj.is_instance_of::<PyFloat>() {
        return Ok(Value::Double(obj.extract::<f64>()?));
    }
    if obj.is_instance_of::<PyString>() {
        let s: String = obj.extract()?;
        return Ok(Value::string(s));
    }
    if let Ok(tensor) = obj.extract::<PyRef<'_, PyTensor>>() {
        return Ok(tensor.data.to_value());
    }

    // Check 1D float32 / float64 buffers (numpy.ndarray, array.array('f'/'d'), memoryview)
    // before general sequences so embeddings become Value::TensorF32 / Value::TensorF64.
    if let Some(tensor_val) = try_extract_buffer_tensor(py, obj)? {
        return Ok(tensor_val);
    }

    if let Ok(list) = obj.downcast::<PyList>() {
        let mut out = Vec::with_capacity(list.len());
        for item in list.iter() {
            out.push(py_to_engine_value(&item)?);
        }
        return Ok(Value::List(out));
    }
    if let Ok(tuple) = obj.downcast::<PyTuple>() {
        let mut out = Vec::with_capacity(tuple.len());
        for item in tuple.iter() {
            out.push(py_to_engine_value(&item)?);
        }
        return Ok(Value::List(out));
    }
    if let Ok(dict) = obj.downcast::<PyDict>() {
        let mut out = BTreeMap::new();
        for (k, v) in dict.iter() {
            let key: String = k
                .extract()
                .map_err(|_| PyTypeError::new_err("Dict parameter keys must be strings"))?;
            out.insert(key, py_to_engine_value(&v)?);
        }
        return Ok(Value::Dict(out));
    }

    // Standard library temporal types (`datetime.datetime` subclasses `datetime.date`).
    let dt_mod = py.import("datetime")?;
    let datetime_cls = dt_mod.getattr("datetime")?;
    if obj.is_instance(&datetime_cls)? {
        let year: i32 = obj.getattr("year")?.extract()?;
        let month: u8 = obj.getattr("month")?.extract()?;
        let day: u8 = obj.getattr("day")?.extract()?;
        let hour: u8 = obj.getattr("hour")?.extract()?;
        let minute: u8 = obj.getattr("minute")?.extract()?;
        let second: u8 = obj.getattr("second")?.extract()?;
        let microsecond: u32 = obj.getattr("microsecond")?.extract()?;
        let tz_min = extract_tz_minutes(obj)?;
        let dt = DateTime::new_datetime(
            year,
            month,
            day,
            hour,
            minute,
            second,
            (microsecond / 1000) as u16,
            tz_min,
        )
        .map_err(PyValueError::new_err)?;
        return Ok(Value::DateTime(dt));
    }

    let date_cls = dt_mod.getattr("date")?;
    if obj.is_instance(&date_cls)? {
        let year: i32 = obj.getattr("year")?.extract()?;
        let month: u8 = obj.getattr("month")?.extract()?;
        let day: u8 = obj.getattr("day")?.extract()?;
        let dt = DateTime::new_date(year, month, day, None).map_err(PyValueError::new_err)?;
        return Ok(Value::DateTime(dt));
    }

    let time_cls = dt_mod.getattr("time")?;
    if obj.is_instance(&time_cls)? {
        let hour: u8 = obj.getattr("hour")?.extract()?;
        let minute: u8 = obj.getattr("minute")?.extract()?;
        let second: u8 = obj.getattr("second")?.extract()?;
        let microsecond: u32 = obj.getattr("microsecond")?.extract()?;
        let tz_min = extract_tz_minutes(obj)?;
        let dt = DateTime::new_time(
            hour,
            minute,
            second,
            (microsecond / 1000) as u16,
            tz_min,
        )
        .map_err(PyValueError::new_err)?;
        return Ok(Value::DateTime(dt));
    }

    let decimal_cls = py.import("decimal")?.getattr("Decimal")?;
    if obj.is_instance(&decimal_cls)? {
        // Decimals hold 4 fractional digits: scale to units and round half-to-even, exactly.
        let decimal_mod = py.import("decimal")?;
        if !obj.call_method0("is_finite")?.extract::<bool>()? {
            return Err(PyValueError::new_err(format!(
                "Decimal parameter must be finite, got {}",
                obj.str()?
            )));
        }
        let scaled = obj.call_method1("scaleb", (Decimal::SCALE,))?;
        let kwargs = pyo3::types::PyDict::new(py);
        kwargs.set_item("rounding", decimal_mod.getattr("ROUND_HALF_EVEN")?)?;
        let units = scaled
            .call_method("to_integral_value", (), Some(&kwargs))?
            .call_method0("__int__")?;
        let units: i64 = units.extract().map_err(|_| {
            PyValueError::new_err(format!(
                "Decimal parameter {} is out of range (about ±922 trillion, 4 decimal places)",
                obj.str().map(|s| s.to_string()).unwrap_or_default()
            ))
        })?;
        return Ok(Value::Decimal(Decimal::from_units(units)));
    }

    let type_name = obj
        .get_type()
        .name()
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());
    Err(PyTypeError::new_err(format!(
        "Unsupported parameter type '{}'. Supported types: None, bool, int, float, str, list, dict, datetime/date/time, Decimal, Tensor, or 1D float32/float64 buffers (numpy.ndarray, array.array).",
        type_name
    )))
}

fn try_extract_buffer_tensor(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<Option<Value>> {
    if let Ok(buf) = PyBuffer::<f32>::get(obj) {
        if buf.dimensions() != 1 {
            return Err(PyValueError::new_err(format!(
                "Expected a 1D float32 buffer for tensor parameter, got {}D",
                buf.dimensions()
            )));
        }
        let vals = buf.to_vec(py)?;
        validate_f32_tensor(&vals)?;
        return Ok(Some(Value::TensorF32(Arc::from(vals))));
    }

    if let Ok(buf) = PyBuffer::<f64>::get(obj) {
        if buf.dimensions() != 1 {
            return Err(PyValueError::new_err(format!(
                "Expected a 1D float64 buffer for tensor parameter, got {}D",
                buf.dimensions()
            )));
        }
        let vals = buf.to_vec(py)?;
        validate_f64_tensor(&vals)?;
        return Ok(Some(Value::TensorF64(Arc::from(vals))));
    }

    Ok(None)
}

fn extract_tz_minutes(obj: &Bound<'_, PyAny>) -> PyResult<Option<i16>> {
    let offset = obj.call_method0("utcoffset")?;
    if offset.is_none() {
        return Ok(None);
    }
    let total_secs: f64 = offset.call_method0("total_seconds")?.extract()?;
    if total_secs.rem_euclid(60.0) != 0.0 {
        return Err(PyValueError::new_err(
            "Timezone offset must be a whole number of minutes",
        ));
    }
    let mins = (total_secs / 60.0) as i64;
    i16::try_from(mins)
        .map(Some)
        .map_err(|_| PyValueError::new_err("Timezone offset out of range"))
}
