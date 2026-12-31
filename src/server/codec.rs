use std::collections::BTreeMap;

use crate::catalog::node_name::{format_hex_bytes, format_uuid_bytes};
use crate::catalog::tensor::validate_tensor;
use crate::{
    DatabaseStats, DateTime, DateTimeType, Decimal, EdgeId, ExplainReport, ImportSummary,
    MutationSummary, NodeId, NodeName, Params, ResolvedNode, ResolvedPath, ResolvedValue,
    SchemaSummary, Tensor, TensorDType, Value,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value as JsonValue, json};

use super::error::ApiError;

const MAX_JS_SAFE_INT: i64 = 9_007_199_254_740_991;
const MIN_JS_SAFE_INT: i64 = -9_007_199_254_740_991;

/// Output wire encoding selected per query request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    /// Lossless tagged JSON representation preserving every TucoDB type (default for clients).
    #[default]
    Typed,
    /// Human-friendly plain JSON (convenient for `curl` and ad-hoc inspection).
    Plain,
}

/// Encodes a [`ResolvedValue`] into JSON in either `Typed` (lossless) or `Plain` format.
pub fn encode_resolved_value(val: &ResolvedValue, format: OutputFormat) -> JsonValue {
    match format {
        OutputFormat::Typed => encode_typed(val),
        OutputFormat::Plain => encode_plain(val),
    }
}

fn encode_typed(val: &ResolvedValue) -> JsonValue {
    match val {
        ResolvedValue::Null => JsonValue::Null,
        ResolvedValue::Bool(b) => JsonValue::Bool(*b),
        ResolvedValue::String(s) => JsonValue::String(s.to_string()),
        ResolvedValue::Int(i) => {
            if (MIN_JS_SAFE_INT..=MAX_JS_SAFE_INT).contains(i) {
                JsonValue::Number(Number::from(*i))
            } else {
                json!({ "$t": "i64", "v": i.to_string() })
            }
        }
        ResolvedValue::Double(f) => {
            if f.is_finite() {
                Number::from_f64(*f)
                    .map(JsonValue::Number)
                    .unwrap_or_else(|| json!({ "$t": "f64", "v": f.to_string() }))
            } else if f.is_nan() {
                json!({ "$t": "f64", "v": "NaN" })
            } else if f.is_sign_positive() {
                json!({ "$t": "f64", "v": "Infinity" })
            } else {
                json!({ "$t": "f64", "v": "-Infinity" })
            }
        }
        ResolvedValue::Decimal(d) => json!({ "$t": "dec", "v": d.to_string() }),
        ResolvedValue::DateTime(dt) => {
            let kind = match dt.kind() {
                DateTimeType::Date => "date",
                DateTimeType::DateTime => "datetime",
                DateTimeType::Time => "time",
            };
            json!({ "$t": "dt", "kind": kind, "v": dt.to_iso_string() })
        }
        ResolvedValue::Node(n) => encode_typed_node(n),
        ResolvedValue::Edge(id) => json!({ "$t": "edge", "id": id }),
        ResolvedValue::ScopedEdge { id, graph } => {
            json!({ "$t": "edge", "id": id, "graph": graph.as_ref() })
        }
        ResolvedValue::Label(s) => json!({ "$t": "label", "v": s.as_ref() }),
        ResolvedValue::Key(s) => json!({ "$t": "key", "v": s.as_ref() }),
        ResolvedValue::List(items) => JsonValue::Array(items.iter().map(encode_typed).collect()),
        ResolvedValue::Dict(map) => {
            let mut obj = Map::with_capacity(map.len());
            for (k, v) in map {
                obj.insert(k.clone(), encode_typed(v));
            }
            json!({ "$t": "dict", "v": JsonValue::Object(obj) })
        }
        ResolvedValue::Tensor(t) => encode_typed_tensor(t),
        ResolvedValue::Path(p) => encode_typed_path(p),
    }
}

fn encode_typed_node(node: &ResolvedNode) -> JsonValue {
    let (kind, v) = match &node.name {
        NodeName::String(s) => ("string", s.clone()),
        NodeName::Uint64(n) => ("uint64", n.to_string()),
        NodeName::Hex(bytes) => ("hex", format_hex_bytes(bytes)),
        NodeName::Uuid(bytes) => ("uuid", format_uuid_bytes(bytes)),
    };
    json!({
        "$t": "node",
        "id": node.id,
        "kind": kind,
        "v": v,
    })
}

fn encode_typed_tensor(t: &Tensor) -> JsonValue {
    let (dtype, dim, b64) = match t {
        Tensor::F32(vals) => {
            let mut bytes = Vec::with_capacity(vals.len() * 4);
            for &x in vals.iter() {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
            ("FLOAT32", vals.len(), BASE64.encode(&bytes))
        }
        Tensor::F64(vals) => {
            let mut bytes = Vec::with_capacity(vals.len() * 8);
            for &x in vals.iter() {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
            ("FLOAT64", vals.len(), BASE64.encode(&bytes))
        }
    };
    json!({
        "$t": "tensor",
        "dtype": dtype,
        "dim": dim,
        "b64": b64,
    })
}

fn encode_typed_path(path: &ResolvedPath) -> JsonValue {
    let nodes: Vec<JsonValue> = path.nodes.iter().map(|n| encode_typed_node(n)).collect();
    let steps: Vec<JsonValue> = path
        .steps
        .iter()
        .map(|s| {
            json!({
                "edge_id": s.edge_id,
                "label": s.label.as_ref(),
                "inverse": s.inverse,
            })
        })
        .collect();
    match &path.graph {
        Some(g) => json!({
            "$t": "path",
            "graph": g.as_ref(),
            "nodes": nodes,
            "steps": steps,
        }),
        None => json!({
            "$t": "path",
            "nodes": nodes,
            "steps": steps,
        }),
    }
}

fn encode_plain(val: &ResolvedValue) -> JsonValue {
    match val {
        ResolvedValue::Null => JsonValue::Null,
        ResolvedValue::Bool(b) => JsonValue::Bool(*b),
        ResolvedValue::String(s) | ResolvedValue::Label(s) | ResolvedValue::Key(s) => {
            JsonValue::String(s.to_string())
        }
        ResolvedValue::Int(i) => JsonValue::Number(Number::from(*i)),
        ResolvedValue::Double(f) => Number::from_f64(*f)
            .map(JsonValue::Number)
            .unwrap_or_else(|| JsonValue::String(f.to_string())),
        ResolvedValue::Decimal(d) => JsonValue::String(d.to_string()),
        ResolvedValue::DateTime(dt) => JsonValue::String(dt.to_iso_string()),
        ResolvedValue::Node(n) => JsonValue::String(n.name.to_string()),
        ResolvedValue::Edge(id) => JsonValue::String(format!("_e{id}")),
        ResolvedValue::ScopedEdge { id, graph } => {
            JsonValue::String(crate::workspace::format_scoped_edge(*id, Some(graph)))
        }
        ResolvedValue::List(items) => JsonValue::Array(items.iter().map(encode_plain).collect()),
        ResolvedValue::Dict(map) => {
            let mut obj = Map::with_capacity(map.len());
            for (k, v) in map {
                obj.insert(k.clone(), encode_plain(v));
            }
            JsonValue::Object(obj)
        }
        ResolvedValue::Tensor(t) => match t {
            Tensor::F32(vals) => JsonValue::Array(
                vals.iter()
                    .map(|&x| {
                        Number::from_f64(f64::from(x))
                            .map(JsonValue::Number)
                            .unwrap_or(JsonValue::Null)
                    })
                    .collect(),
            ),
            Tensor::F64(vals) => JsonValue::Array(
                vals.iter()
                    .map(|&x| {
                        Number::from_f64(x)
                            .map(JsonValue::Number)
                            .unwrap_or(JsonValue::Null)
                    })
                    .collect(),
            ),
        },
        ResolvedValue::Path(p) => {
            let nodes: Vec<JsonValue> = p
                .nodes
                .iter()
                .map(|n| JsonValue::String(n.name.to_string()))
                .collect();
            let steps: Vec<JsonValue> = p
                .steps
                .iter()
                .map(|s| {
                    json!({
                        "edge_id": s.edge_id,
                        "label": s.label.as_ref(),
                        "inverse": s.inverse,
                    })
                })
                .collect();
            match &p.graph {
                Some(g) => json!({ "graph": g.as_ref(), "nodes": nodes, "steps": steps }),
                None => json!({ "nodes": nodes, "steps": steps }),
            }
        }
    }
}

/// Formats a [`ResolvedValue`] as a single CSV cell string (prior to RFC 4180 quoting).
pub fn format_csv_cell(val: &ResolvedValue) -> String {
    match val {
        ResolvedValue::Null => String::new(),
        ResolvedValue::Bool(b) => b.to_string(),
        ResolvedValue::String(s) | ResolvedValue::Label(s) | ResolvedValue::Key(s) => s.to_string(),
        ResolvedValue::Int(i) => i.to_string(),
        ResolvedValue::Double(f) => f.to_string(),
        ResolvedValue::Decimal(d) => d.to_string(),
        ResolvedValue::DateTime(dt) => dt.to_iso_string(),
        ResolvedValue::Node(n) => n.name.to_string(),
        ResolvedValue::Edge(id) => format!("_e{id}"),
        ResolvedValue::ScopedEdge { id, graph } => {
            crate::workspace::format_scoped_edge(*id, Some(graph))
        }
        ResolvedValue::Path(p) => {
            if p.nodes.is_empty() {
                return "()".to_string();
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
            out
        }
        ResolvedValue::List(_) | ResolvedValue::Dict(_) | ResolvedValue::Tensor(_) => {
            encode_plain(val).to_string()
        }
    }
}

/// Appends one RFC 4180 CSV row followed by `\n` to `out`.
pub fn write_csv_row<I, S>(out: &mut String, cells: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    for (idx, cell) in cells.into_iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let s = cell.as_ref();
        if s.contains([',', '"', '\n', '\r']) {
            out.push('"');
            for ch in s.chars() {
                if ch == '"' {
                    out.push_str("\"\"");
                } else {
                    out.push(ch);
                }
            }
            out.push('"');
        } else {
            out.push_str(s);
        }
    }
    out.push('\n');
}

/// Decodes an optional JSON params map into TucoDB [`Params`].
pub fn decode_params(params: Option<&Map<String, JsonValue>>) -> Result<Params, ApiError> {
    let mut out = Params::new();
    let Some(map) = params else {
        return Ok(out);
    };
    for (name, val) in map {
        let key = name.strip_prefix('$').unwrap_or(name);
        let decoded = decode_param_value(key, val)?;
        out.insert(key, decoded);
    }
    Ok(out)
}

fn decode_param_value(param_name: &str, val: &JsonValue) -> Result<Value, ApiError> {
    match val {
        JsonValue::Null => Ok(Value::Null),
        JsonValue::Bool(b) => Ok(Value::Bool(*b)),
        JsonValue::String(s) => Ok(Value::string(s)),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::Int(i))
            } else if let Some(f) = n.as_f64() {
                Ok(Value::Double(f))
            } else {
                Err(ApiError::bad_request(
                    "INVALID_PARAMETER",
                    format!("Parameter '${param_name}' has out-of-range numeric value"),
                ))
            }
        }
        JsonValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(decode_param_value(param_name, item)?);
            }
            Ok(Value::List(out))
        }
        JsonValue::Object(obj) => {
            if let Some(tag) = obj.get("$t").and_then(JsonValue::as_str)
                && is_known_tag(tag)
            {
                return decode_tagged_param(param_name, tag, obj);
            }
            let mut out = BTreeMap::new();
            for (k, v) in obj {
                out.insert(k.clone(), decode_param_value(param_name, v)?);
            }
            Ok(Value::Dict(out))
        }
    }
}

/// Tagged-envelope type names recognized in request params. An object whose `$t` value is not one
/// of these (or whose `$t` is not a string) decodes as a plain dict, so user dicts may carry a
/// literal `$t` key. A dict that itself looks exactly like an envelope must be wrapped in
/// `{"$t":"dict","v":{...}}` to disambiguate.
fn is_known_tag(tag: &str) -> bool {
    matches!(
        tag,
        "i64" | "f64" | "dec" | "dt" | "dict" | "node" | "edge" | "tensor"
    )
}

fn decode_tagged_param(
    param_name: &str,
    tag: &str,
    obj: &Map<String, JsonValue>,
) -> Result<Value, ApiError> {
    let invalid = |msg: String| {
        ApiError::bad_request(
            "INVALID_PARAMETER",
            format!("Invalid parameter '${param_name}': {msg}"),
        )
    };
    match tag {
        "i64" => {
            let s = obj
                .get("v")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| invalid("i64 envelope requires string field 'v'".into()))?;
            let i = s
                .parse::<i64>()
                .map_err(|e| invalid(format!("invalid i64 '{s}': {e}")))?;
            Ok(Value::Int(i))
        }
        "f64" => {
            let s = obj
                .get("v")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| invalid("f64 envelope requires string field 'v'".into()))?;
            let f = match s {
                "NaN" => f64::NAN,
                "Infinity" | "+Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                other => other
                    .parse::<f64>()
                    .map_err(|e| invalid(format!("invalid f64 '{other}': {e}")))?,
            };
            Ok(Value::Double(f))
        }
        "dec" => {
            let s = obj
                .get("v")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| invalid("dec envelope requires string field 'v'".into()))?;
            let d = Decimal::parse(s).map_err(invalid)?;
            Ok(Value::Decimal(d))
        }
        "dt" => {
            let kind = obj
                .get("kind")
                .and_then(JsonValue::as_str)
                .unwrap_or("datetime");
            let s = obj
                .get("v")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| invalid("dt envelope requires string field 'v'".into()))?;
            let dt = match kind {
                "date" => DateTime::parse_date(s),
                "time" => DateTime::parse_time(s),
                "datetime" => DateTime::parse_datetime(s),
                "datetimestamp" => DateTime::parse_datetime_stamp(s),
                other => return Err(invalid(format!("unknown datetime kind '{other}'"))),
            }
            .map_err(invalid)?;
            Ok(Value::DateTime(dt))
        }
        "dict" => {
            let inner = obj
                .get("v")
                .and_then(JsonValue::as_object)
                .ok_or_else(|| invalid("dict envelope requires object field 'v'".into()))?;
            let mut out = BTreeMap::new();
            for (k, v) in inner {
                out.insert(k.clone(), decode_param_value(param_name, v)?);
            }
            Ok(Value::Dict(out))
        }
        "node" => {
            let id = obj
                .get("id")
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| invalid("node envelope requires integer field 'id'".into()))?;
            if id > NodeId::MAX_ID {
                return Err(invalid(format!("node id {id} exceeds 48-bit maximum")));
            }
            Ok(Value::Node(NodeId::new(id, 0)))
        }
        "edge" => {
            let id = obj
                .get("id")
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| invalid("edge envelope requires integer field 'id'".into()))?;
            Ok(Value::Edge(EdgeId::new(id, 0)))
        }
        "tensor" => decode_tensor_param(param_name, obj),
        other => Err(invalid(format!("unsupported tagged type '{other}'"))),
    }
}

fn decode_tensor_param(param_name: &str, obj: &Map<String, JsonValue>) -> Result<Value, ApiError> {
    let invalid = |msg: String| {
        ApiError::bad_request(
            "INVALID_PARAMETER",
            format!("Invalid tensor parameter '${param_name}': {msg}"),
        )
    };
    let dtype_str = obj
        .get("dtype")
        .and_then(JsonValue::as_str)
        .unwrap_or("FLOAT32");
    let dtype = TensorDType::from_name(dtype_str).map_err(invalid)?;

    if let Some(b64) = obj.get("b64").and_then(JsonValue::as_str) {
        let bytes = BASE64
            .decode(b64)
            .map_err(|e| invalid(format!("invalid base64 payload: {e}")))?;
        let tensor = match dtype {
            TensorDType::F32 => {
                if bytes.len() % 4 != 0 {
                    return Err(invalid(format!(
                        "FLOAT32 byte length {} is not a multiple of 4",
                        bytes.len()
                    )));
                }
                let (chunks, _) = bytes.as_chunks::<4>();
                let vals: Vec<f32> = chunks.iter().map(|c| f32::from_le_bytes(*c)).collect();
                validate_tensor::<f32>(&vals)
                    .map(Tensor::F32)
                    .map_err(invalid)?
            }
            TensorDType::F64 => {
                if bytes.len() % 8 != 0 {
                    return Err(invalid(format!(
                        "FLOAT64 byte length {} is not a multiple of 8",
                        bytes.len()
                    )));
                }
                let (chunks, _) = bytes.as_chunks::<8>();
                let vals: Vec<f64> = chunks.iter().map(|c| f64::from_le_bytes(*c)).collect();
                validate_tensor::<f64>(&vals)
                    .map(Tensor::F64)
                    .map_err(invalid)?
            }
        };
        return Ok(Value::Tensor(tensor));
    }

    if let Some(arr) = obj.get("values").and_then(JsonValue::as_array) {
        let mut nums = Vec::with_capacity(arr.len());
        for item in arr {
            let x = item
                .as_f64()
                .ok_or_else(|| invalid("tensor 'values' array must contain numbers".into()))?;
            nums.push(x);
        }
        let tensor = Tensor::from_numbers(&nums, dtype).map_err(invalid)?;
        return Ok(Value::Tensor(tensor));
    }

    Err(invalid(
        "tensor envelope must include either 'b64' or 'values'".into(),
    ))
}

// --- JSON DTOs for engine metadata structs ---

#[derive(Debug, Clone, Serialize)]
pub struct DatabaseStatsDto {
    pub node_count: u64,
    pub edge_count: u64,
    pub node_label_count: u64,
    pub node_key_count: u64,
    pub edge_key_count: u64,
    pub label_count: usize,
    pub key_count: usize,
    pub secondary_index_count: usize,
    pub page_count: u32,
}

impl From<DatabaseStats> for DatabaseStatsDto {
    fn from(s: DatabaseStats) -> Self {
        Self {
            node_count: s.node_count,
            edge_count: s.edge_count,
            node_label_count: s.node_label_count,
            node_key_count: s.node_key_count,
            edge_key_count: s.edge_key_count,
            label_count: s.label_count,
            key_count: s.key_count,
            secondary_index_count: s.secondary_index_count,
            page_count: s.page_count,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LabelSchemaDto {
    pub id: u32,
    pub name: String,
    pub node_count: u64,
    pub edge_count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PropertyKeySchemaDto {
    pub id: u32,
    pub name: String,
    pub node_count: u64,
    pub edge_count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TensorPropertySchemaDto {
    pub key_id: u32,
    pub key_name: String,
    pub dtype: &'static str,
    pub dim: u32,
    pub node_count: u32,
    pub edge_count: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SecondaryIndexDto {
    pub id: u32,
    pub name: String,
    pub kind: String,
    pub target: String,
    pub key_or_label: String,
    pub root_page: u32,
    pub aux_page: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SchemaSummaryDto {
    pub format_version: String,
    pub stats: DatabaseStatsDto,
    pub labels: Vec<LabelSchemaDto>,
    pub property_keys: Vec<PropertyKeySchemaDto>,
    pub tensors: Vec<TensorPropertySchemaDto>,
    pub secondary_indexes: Vec<SecondaryIndexDto>,
}

impl From<SchemaSummary> for SchemaSummaryDto {
    fn from(s: SchemaSummary) -> Self {
        Self {
            format_version: s.format_version.to_string(),
            stats: s.stats.into(),
            labels: s
                .labels
                .into_iter()
                .map(|l| LabelSchemaDto {
                    id: l.id,
                    name: l.name,
                    node_count: l.node_count,
                    edge_count: l.edge_count,
                })
                .collect(),
            property_keys: s
                .property_keys
                .into_iter()
                .map(|k| PropertyKeySchemaDto {
                    id: k.id,
                    name: k.name,
                    node_count: k.node_count,
                    edge_count: k.edge_count,
                })
                .collect(),
            tensors: s
                .tensors
                .into_iter()
                .map(|t| TensorPropertySchemaDto {
                    key_id: t.key_id,
                    key_name: t.key_name,
                    dtype: t.dtype.name(),
                    dim: t.dim,
                    node_count: t.node_count,
                    edge_count: t.edge_count,
                })
                .collect(),
            secondary_indexes: s
                .secondary_indexes
                .into_iter()
                .map(|m| SecondaryIndexDto {
                    id: m.id,
                    name: m.name,
                    kind: m.kind.to_string(),
                    target: m.target.to_string(),
                    key_or_label: m.key_or_label,
                    root_page: m.root_page,
                    aux_page: m.aux_page,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MutationSummaryDto {
    pub nodes_created: u64,
    pub nodes_deleted: u64,
    pub edges_created: u64,
    pub edges_deleted: u64,
    pub labels_added: u64,
    pub labels_removed: u64,
    pub properties_set: u64,
    pub properties_removed: u64,
    pub indexes_created: u64,
    pub indexes_dropped: u64,
}

impl From<MutationSummary> for MutationSummaryDto {
    fn from(m: MutationSummary) -> Self {
        Self {
            nodes_created: m.nodes_created,
            nodes_deleted: m.nodes_deleted,
            edges_created: m.edges_created,
            edges_deleted: m.edges_deleted,
            labels_added: m.labels_added,
            labels_removed: m.labels_removed,
            properties_set: m.properties_set,
            properties_removed: m.properties_removed,
            indexes_created: m.indexes_created,
            indexes_dropped: m.indexes_dropped,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ExplainReportDto {
    pub analyze: bool,
    pub parse_time_ms: f64,
    pub optimize_time_ms: f64,
    pub execution_time_ms: Option<f64>,
    pub total_time_ms: f64,
    pub result_rows: Option<u64>,
    pub total_vars: usize,
    pub named_vars: usize,
    pub anonymous_vars: usize,
    pub text: String,
}

impl From<ExplainReport> for ExplainReportDto {
    fn from(r: ExplainReport) -> Self {
        let total_time_ms = r.total_time().as_secs_f64() * 1000.0;
        let text = r.to_string();
        Self {
            analyze: r.analyze,
            parse_time_ms: r.parse_time.as_secs_f64() * 1000.0,
            optimize_time_ms: r.optimize_time.as_secs_f64() * 1000.0,
            execution_time_ms: r.execution_time.map(|d| d.as_secs_f64() * 1000.0),
            total_time_ms,
            result_rows: r.result_rows,
            total_vars: r.total_vars,
            named_vars: r.named_vars,
            anonymous_vars: r.anonymous_vars,
            text,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportSummaryDto {
    pub node_count: u64,
    pub edge_count: u64,
    pub node_label_count: u64,
    pub node_key_count: u64,
    pub edge_key_count: u64,
    pub total_pages: u32,
    pub parsing_errors: u64,
    pub error_messages: Vec<String>,
    pub bytes_read: u64,
}

impl From<ImportSummary> for ImportSummaryDto {
    fn from(s: ImportSummary) -> Self {
        Self {
            node_count: s.node_count,
            edge_count: s.edge_count,
            node_label_count: s.node_label_count,
            node_key_count: s.node_key_count,
            edge_key_count: s.edge_key_count,
            total_pages: s.total_pages,
            parsing_errors: s.parsing_errors,
            error_messages: s.error_messages,
            bytes_read: s.timings.bytes_read,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_one(json: JsonValue) -> Result<Value, ApiError> {
        let mut params = Map::new();
        params.insert("p".to_string(), json);
        let decoded = decode_params(Some(&params))?;
        Ok(decoded.get("p").cloned().unwrap())
    }

    #[test]
    fn unwrapped_dict_with_unrecognized_t_tag_decodes_as_plain_dict() {
        let val = decode_one(json!({ "$t": "not_a_tag", "ok": true })).unwrap();
        let Value::Dict(map) = val else {
            panic!("expected dict, got {val:?}");
        };
        assert_eq!(map.get("$t"), Some(&Value::string("not_a_tag")));
        assert_eq!(map.get("ok"), Some(&Value::Bool(true)));
    }

    #[test]
    fn unwrapped_dict_with_non_string_t_decodes_as_plain_dict() {
        let val = decode_one(json!({ "$t": 42, "x": "y" })).unwrap();
        let Value::Dict(map) = val else {
            panic!("expected dict, got {val:?}");
        };
        assert_eq!(map.get("$t"), Some(&Value::Int(42)));
        assert_eq!(map.get("x"), Some(&Value::string("y")));
    }

    #[test]
    fn nested_dict_with_literal_t_inside_dict_envelope_is_preserved() {
        let val = decode_one(json!({
            "$t": "dict",
            "v": { "inner": { "$t": "hello", "n": 1 } }
        }))
        .unwrap();
        let Value::Dict(map) = val else {
            panic!("expected dict, got {val:?}");
        };
        let Some(Value::Dict(inner)) = map.get("inner") else {
            panic!("expected nested dict");
        };
        assert_eq!(inner.get("$t"), Some(&Value::string("hello")));
        assert_eq!(inner.get("n"), Some(&Value::Int(1)));
    }

    #[test]
    fn recognized_envelope_still_decodes() {
        let val = decode_one(json!({ "$t": "i64", "v": "9007199254740999" })).unwrap();
        assert_eq!(val, Value::Int(9_007_199_254_740_999));
    }

    #[test]
    fn malformed_recognized_envelope_still_errors() {
        let err = decode_one(json!({ "$t": "i64" })).unwrap_err();
        assert_eq!(err.code, "INVALID_PARAMETER");
    }

    #[test]
    fn typed_dict_output_always_wraps_in_dict_envelope() {
        let mut inner = BTreeMap::new();
        inner.insert("$t".to_string(), ResolvedValue::String("literal".into()));
        let encoded = encode_resolved_value(&ResolvedValue::Dict(inner), OutputFormat::Typed);
        assert_eq!(encoded["$t"], "dict");
        assert_eq!(encoded["v"]["$t"], "literal");
        // Round-trips back to the same dict through the param decoder.
        let decoded = decode_one(encoded).unwrap();
        let Value::Dict(map) = decoded else {
            panic!("expected dict");
        };
        assert_eq!(map.get("$t"), Some(&Value::string("literal")));
    }
}
