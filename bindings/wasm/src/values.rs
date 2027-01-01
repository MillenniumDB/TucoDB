use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use js_sys::{
    Array, BigInt, Date as JsDate, Float32Array, Float64Array, Map, Object, Reflect, Uint8Array,
};
use tucodb::catalog::node_name::{format_hex_bytes, format_uuid_bytes};
use tucodb::catalog::tensor::validate_tensor;
use tucodb::{
    DateTime, DateTimeType, Decimal, EdgeId, GraphCatalog, NodeId, NodeName, Params, Tensor, Value,
};
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::{JsCast, JsValue};

use crate::errors::invalid_arg;

const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
const MIN_SAFE_INT: i64 = -9_007_199_254_740_991;

// The classes are written in TypeScript because the main-thread client, which never loads the WASM
// module, uses them too. `pkg/` and `dist/` are published side by side.
#[wasm_bindgen(raw_module = "../dist/types.js")]
extern "C" {
    #[wasm_bindgen(js_name = "Tensor")]
    type JsTensor;

    #[wasm_bindgen(constructor, js_class = "Tensor")]
    fn new(data: &JsValue) -> JsTensor;

    /// The typed array inside, not a copy.
    #[wasm_bindgen(method, getter, js_name = "_data")]
    fn data(this: &JsTensor) -> JsValue;

    #[wasm_bindgen(js_name = "GraphNode")]
    type JsGraphNode;

    #[wasm_bindgen(constructor, js_class = "GraphNode")]
    fn new(id: f64, name: &JsValue) -> JsGraphNode;

    #[wasm_bindgen(method, getter)]
    fn id(this: &JsGraphNode) -> JsValue;

    #[wasm_bindgen(js_name = "GraphEdge")]
    type JsGraphEdge;

    #[wasm_bindgen(constructor, js_class = "GraphEdge")]
    fn new(id: f64, graph: Option<&str>) -> JsGraphEdge;

    #[wasm_bindgen(method, getter)]
    fn id(this: &JsGraphEdge) -> JsValue;

    #[wasm_bindgen(js_name = "GraphPath")]
    type JsGraphPath;

    #[wasm_bindgen(constructor, js_class = "GraphPath")]
    fn new(nodes: &Array, steps: &Array, graph: Option<&str>) -> JsGraphPath;
}

/// How [`ResolvedValue::to_js`] returns tensors and graph objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsOutput {
    /// As the `Tensor`, `GraphNode`, `GraphEdge` and `GraphPath` classes.
    Class,
    /// In the form that crosses a Worker boundary, where classes would be lost: tensors as typed
    /// arrays, and graph objects as a `Map` with one entry (see `fromWire` in `js/protocol.ts`).
    /// No other value is a `Map`, so they cannot be confused with a dict.
    Wire,
}

/// A node with its name resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedNode {
    id: u64,
    /// A `String`, `HexBytes` or `Uuid`.
    name: ResolvedValue,
}

/// One step of a path: the edge from `nodes[i]` to `nodes[i + 1]`, or back if `inverse`.
#[derive(Debug, Clone, PartialEq)]
struct ResolvedStep {
    edge_id: u64,
    label: String,
    inverse: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPath {
    nodes: Vec<Arc<ResolvedNode>>,
    steps: Vec<ResolvedStep>,
    graph: Option<Arc<str>>,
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
    Node(Arc<ResolvedNode>),
    Edge(u64),
    ScopedEdge { id: u64, graph: Arc<str> },
    Path(Box<ResolvedPath>),
    List(Vec<ResolvedValue>),
    Dict(BTreeMap<String, ResolvedValue>),
    Tensor(Tensor),
}

impl ResolvedValue {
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
            tucodb::ResolvedValue::Node(n) => {
                let name = match &n.name {
                    NodeName::String(s) => Self::String(Arc::from(s.as_str())),
                    NodeName::Uint64(v) => Self::String(Arc::from(format!("_n{v}"))),
                    NodeName::Hex(bytes) => Self::HexBytes(bytes.clone()),
                    NodeName::Uuid(bytes) => Self::Uuid(*bytes),
                };
                Self::Node(Arc::new(ResolvedNode { id: n.id, name }))
            }
            tucodb::ResolvedValue::Edge(id) => Self::Edge(id),
            tucodb::ResolvedValue::ScopedEdge { id, graph } => Self::ScopedEdge { id, graph },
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
                let nodes = p
                    .nodes
                    .into_iter()
                    .map(|n| {
                        let name = match &n.name {
                            NodeName::String(s) => Self::String(Arc::from(s.as_str())),
                            NodeName::Uint64(v) => Self::String(Arc::from(format!("_n{v}"))),
                            NodeName::Hex(bytes) => Self::HexBytes(bytes.clone()),
                            NodeName::Uuid(bytes) => Self::Uuid(*bytes),
                        };
                        Arc::new(ResolvedNode { id: n.id, name })
                    })
                    .collect();
                let steps = p
                    .steps
                    .into_iter()
                    .map(|s| ResolvedStep {
                        edge_id: s.edge_id,
                        label: s.label.to_string(),
                        inverse: s.inverse,
                    })
                    .collect();
                Self::Path(Box::new(ResolvedPath {
                    nodes,
                    steps,
                    graph: p.graph,
                }))
            }
        }
    }
}

/// Resolves engine [`Value`]s: names of nodes, labels and keys.
///
/// Remembers the nodes it has seen, so it must not outlive the statement or batch it is used for.
pub struct ValueResolver<'a> {
    catalog: &'a GraphCatalog,
    nodes: HashMap<u64, Arc<ResolvedNode>>,
}

impl<'a> ValueResolver<'a> {
    pub fn new(catalog: &'a GraphCatalog) -> Self {
        Self {
            catalog,
            nodes: HashMap::new(),
        }
    }

    pub fn resolve(&mut self, value: Value) -> tucodb::Result<ResolvedValue> {
        Ok(match value {
            Value::Null => ResolvedValue::Null,
            Value::Int(i) => ResolvedValue::Int(i),
            Value::Double(f) => ResolvedValue::Double(f),
            Value::Decimal(d) => ResolvedValue::Decimal(d),
            Value::Bool(b) => ResolvedValue::Bool(b),
            Value::DateTime(dt) => ResolvedValue::DateTime(dt),
            Value::String(s) => ResolvedValue::String(s),
            Value::Node(nid) => ResolvedValue::Node(self.node(nid)?),
            Value::NodeName(name) => {
                let name_val = match name.as_ref() {
                    NodeName::String(s) => ResolvedValue::String(Arc::from(s.as_str())),
                    NodeName::Uint64(n) => ResolvedValue::String(Arc::from(format!("_n{}", n))),
                    NodeName::Hex(bytes) => ResolvedValue::HexBytes(bytes.clone()),
                    NodeName::Uuid(bytes) => ResolvedValue::Uuid(*bytes),
                };
                ResolvedValue::Node(Arc::new(ResolvedNode {
                    id: 0,
                    name: name_val,
                }))
            }
            Value::Edge(eid) | Value::ScopedEdge(_, eid) => ResolvedValue::Edge(eid.id),
            Value::Label(lid) => ResolvedValue::String(Arc::from(self.label(lid))),
            Value::Key(kid) => {
                let name = self
                    .catalog
                    .get_key_name(kid)
                    .unwrap_or_else(|| format!("Key({})", kid.id));
                ResolvedValue::String(Arc::from(name))
            }
            Value::List(items) => ResolvedValue::List(
                Arc::unwrap_or_clone(items)
                    .into_iter()
                    .map(|item| self.resolve(item))
                    .collect::<tucodb::Result<_>>()?,
            ),
            Value::Dict(map) => ResolvedValue::Dict(
                Arc::unwrap_or_clone(map)
                    .into_iter()
                    .map(|(k, v)| Ok((k, self.resolve(v)?)))
                    .collect::<tucodb::Result<_>>()?,
            ),
            Value::Tensor(t) => ResolvedValue::Tensor(t),
            Value::Path(p) | Value::ScopedPath(_, p) => {
                let nodes = p
                    .nodes()
                    .map(|n| self.node(n))
                    .collect::<tucodb::Result<_>>()?;
                let steps = p
                    .steps
                    .iter()
                    .map(|step| ResolvedStep {
                        edge_id: step.edge_id.id,
                        label: self.label(step.label_id),
                        inverse: step.inverse,
                    })
                    .collect();
                ResolvedValue::Path(Box::new(ResolvedPath {
                    nodes,
                    steps,
                    graph: None,
                }))
            }
        })
    }

    fn node(&mut self, nid: NodeId) -> tucodb::Result<Arc<ResolvedNode>> {
        if let Some(node) = self.nodes.get(&nid.id) {
            return Ok(Arc::clone(node));
        }
        let name = match self.catalog.get_node_name_typed(nid)? {
            Some(NodeName::String(s)) => ResolvedValue::String(Arc::from(s)),
            Some(NodeName::Uint64(n)) => ResolvedValue::String(Arc::from(format!("_n{}", n))),
            Some(NodeName::Hex(bytes)) => ResolvedValue::HexBytes(bytes),
            Some(NodeName::Uuid(bytes)) => ResolvedValue::Uuid(bytes),
            None => ResolvedValue::String(Arc::from(format!("_n{}", nid.id))),
        };
        let node = Arc::new(ResolvedNode { id: nid.id, name });
        self.nodes.insert(nid.id, Arc::clone(&node));
        Ok(node)
    }

    fn label(&self, label: tucodb::LabelId) -> String {
        self.catalog
            .get_label_name(label)
            .unwrap_or_else(|| format!("Label({})", label.id))
    }
}

/// A graph object in [`JsOutput::Wire`] form: `Map { tag => fields }`.
fn wire_object(tag: &str, fields: &[JsValue]) -> JsValue {
    let map = Map::new();
    map.set(&JsValue::from_str(tag), &fields.iter().collect::<Array>());
    map.into()
}

impl ResolvedNode {
    fn to_js(&self, output: JsOutput) -> Result<JsValue, JsValue> {
        // Ids have 48 bits, so they are exact as a number.
        let name = self.name.to_js(output)?;
        Ok(match output {
            JsOutput::Class => JsGraphNode::new(self.id as f64, &name).into(),
            JsOutput::Wire => wire_object("node", &[JsValue::from_f64(self.id as f64), name]),
        })
    }
}

fn edge_to_js(id: u64, graph: Option<&str>, output: JsOutput) -> JsValue {
    match output {
        JsOutput::Class => JsGraphEdge::new(id as f64, graph).into(),
        JsOutput::Wire => match graph {
            Some(g) => wire_object(
                "edge",
                &[JsValue::from_f64(id as f64), JsValue::from_str(g)],
            ),
            None => wire_object("edge", &[JsValue::from_f64(id as f64)]),
        },
    }
}

impl ResolvedPath {
    fn to_js(&self, output: JsOutput) -> Result<JsValue, JsValue> {
        let nodes = Array::new();
        for node in &self.nodes {
            nodes.push(&node.to_js(output)?);
        }
        let steps = Array::new();
        for (i, step) in self.steps.iter().enumerate() {
            let label = JsValue::from_str(&step.label);
            let js_step: JsValue = match output {
                JsOutput::Class => {
                    let (here, next) = (nodes.get(i as u32), nodes.get(i as u32 + 1));
                    let (from, to) = if step.inverse {
                        (next, here)
                    } else {
                        (here, next)
                    };
                    let obj = Object::new();
                    Reflect::set(
                        &obj,
                        &"edge".into(),
                        &edge_to_js(step.edge_id, self.graph.as_deref(), output),
                    )?;
                    Reflect::set(&obj, &"label".into(), &label)?;
                    Reflect::set(&obj, &"from".into(), &from)?;
                    Reflect::set(&obj, &"to".into(), &to)?;
                    obj.into()
                }
                JsOutput::Wire => {
                    let edge_id = JsValue::from_f64(step.edge_id as f64);
                    Array::of3(&edge_id, &label, &JsValue::from_bool(step.inverse)).into()
                }
            };
            steps.push(&js_step);
        }
        Ok(match output {
            JsOutput::Class => JsGraphPath::new(&nodes, &steps, self.graph.as_deref()).into(),
            JsOutput::Wire => match &self.graph {
                Some(g) => wire_object("path", &[nodes.into(), steps.into(), JsValue::from_str(g)]),
                None => wire_object("path", &[nodes.into(), steps.into()]),
            },
        })
    }

    /// Text such as `(a)-[:KNOWS]->(b)<-[:LIKES]-(c)`, the same as `GraphPath.toString()` in JS.
    fn format(&self) -> String {
        let mut out = format!("({})", self.nodes[0].name.format_cell());
        for (step, ends) in self.steps.iter().zip(self.nodes.windows(2)) {
            let next = ends[1].name.format_cell();
            // A loop has no direction to show.
            if step.inverse && ends[0].id != ends[1].id {
                out.push_str(&format!("<-[:{}]-({})", step.label, next));
            } else {
                out.push_str(&format!("-[:{}]->({})", step.label, next));
            }
        }
        out
    }
}

impl ResolvedValue {
    /// Converts this resolved value into a native JavaScript value.
    pub fn to_js(&self, output: JsOutput) -> Result<JsValue, JsValue> {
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
            Self::Node(node) => node.to_js(output)?,
            Self::Edge(id) => edge_to_js(*id, None, output),
            Self::ScopedEdge { id, graph } => edge_to_js(*id, Some(graph), output),
            Self::Path(path) => path.to_js(output)?,
            Self::List(items) => {
                let arr = Array::new_with_length(items.len() as u32);
                for (i, item) in items.iter().enumerate() {
                    arr.set(i as u32, item.to_js(output)?);
                }
                arr.into()
            }
            Self::Dict(map) => {
                let obj = Object::new();
                for (k, v) in map {
                    Reflect::set(&obj, &JsValue::from_str(k), &v.to_js(output)?)?;
                }
                obj.into()
            }
            Self::Tensor(tensor) => {
                let data: JsValue = match tensor {
                    Tensor::F32(v) => Float32Array::from(v.as_ref()).into(),
                    Tensor::F64(v) => Float64Array::from(v.as_ref()).into(),
                };
                match output {
                    JsOutput::Class => JsTensor::new(&data).into(),
                    JsOutput::Wire => data,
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
            Self::Node(node) => node.name.format_cell(),
            Self::Edge(id) => format!("_e{}", id),
            Self::ScopedEdge { id, graph } => tucodb::format_scoped_edge(*id, Some(graph)),
            Self::Path(path) => path.format(),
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
/// `graph_id` is the graph that nodes and edges refer to.
pub fn js_value_to_params(val: &JsValue, graph_id: u32) -> Result<Params, JsValue> {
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
        params.insert(key, js_to_engine_value(&prop, graph_id)?);
    }
    Ok(params)
}

/// Checks the id of a node or edge parameter.
fn js_to_entity_id(id: &JsValue) -> Result<u64, JsValue> {
    id.as_f64()
        .filter(|n| n.fract() == 0.0 && *n >= 0.0 && *n <= NodeId::MAX_ID as f64)
        .map(|n| n as u64)
        .ok_or_else(|| invalid_arg("Invalid node or edge id: expected a non-negative integer"))
}

/// Converts a node or edge in [`JsOutput::Wire`] form. Only the id, its first field, is used.
fn wire_object_to_engine_value(map: &Map, _graph_id: u32) -> Result<Value, JsValue> {
    let id = |tag: &str| -> Option<JsValue> {
        let fields = map.get(&JsValue::from_str(tag));
        Array::is_array(&fields).then(|| Array::from(&fields).get(0))
    };
    if let Some(id) = id("node") {
        Ok(Value::Node(NodeId::new(js_to_entity_id(&id)?)))
    } else if let Some(id) = id("edge") {
        Ok(Value::Edge(EdgeId::new(js_to_entity_id(&id)?)))
    } else {
        Err(invalid_arg(
            "A Map cannot be a parameter: use a plain object",
        ))
    }
}

/// Converts a JS value into an engine [`Value`] for `$param` bindings.
pub fn js_to_engine_value(val: &JsValue, graph_id: u32) -> Result<Value, JsValue> {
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
            return js_to_engine_value(&tensor.data(), graph_id);
        }
        if let Some(node) = val.dyn_ref::<JsGraphNode>() {
            let id = js_to_entity_id(&node.id())?;
            return Ok(Value::Node(NodeId::new(id)));
        }
        if let Some(edge) = val.dyn_ref::<JsGraphEdge>() {
            let id = js_to_entity_id(&edge.id())?;
            return Ok(Value::Edge(EdgeId::new(id)));
        }
        if val.is_instance_of::<JsGraphPath>() {
            return Err(invalid_arg(
                "A GraphPath cannot be a parameter: use its nodes or edges",
            ));
        }
        if let Some(map) = val.dyn_ref::<Map>() {
            return wire_object_to_engine_value(map, graph_id);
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
                out.push(js_to_engine_value(&arr.get(i), graph_id)?);
            }
            return Ok(Value::list(out));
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
            out.insert(key, js_to_engine_value(&prop, graph_id)?);
        }
        return Ok(Value::dict(out));
    }
    Err(invalid_arg(
        "Unsupported parameter type. Supported types: null, boolean, number, bigint, string, Array, plain object, Date, Tensor, Float32Array, Float64Array, GraphNode, GraphEdge.",
    ))
}
