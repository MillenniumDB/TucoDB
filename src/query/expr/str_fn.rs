use std::borrow::Cow;
use std::fmt::{self, Write as _};

use crate::catalog::{GraphCatalog, Value};
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::expr::BindingExpr;

/// Converts a non-null `Value` into its plain string representation for `STR(x)`,
/// resolving node/label/key names from `catalog`. Returns `None` for `Value::Null`.
pub fn value_to_str(val: &Value, catalog: &GraphCatalog) -> Result<Option<String>> {
    let s = match val {
        Value::Null => return Ok(None),
        Value::String(s) => s.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Double(d) => {
            if *d == 0.0 {
                "0".to_string()
            } else {
                d.to_string()
            }
        }
        Value::Decimal(d) => d.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::DateTime(dt) => dt.to_iso_string(),
        Value::Node(nid) => match catalog.get_node_name_typed(*nid)? {
            Some(name) => name.to_plain_string(),
            None => format!("_n{}", nid.id),
        },
        Value::Edge(eid) => format!("_e{}", eid.id),
        Value::Label(lid) => catalog
            .get_label_name(*lid)
            .unwrap_or_else(|| format!("Label({})", lid)),
        Value::Key(kid) => catalog
            .get_key_name(*kid)
            .unwrap_or_else(|| format!("Key({})", kid)),
        Value::List(items) => format_list(items, catalog)?,
        Value::Dict(map) => format_dict(map, catalog)?,
        Value::TensorF32(vals) => format_tensor_f32(vals),
        Value::TensorF64(vals) => format_tensor_f64(vals),
        Value::Path(p) => p.format_with_catalog(catalog),
    };
    Ok(Some(s))
}

fn format_nested(val: &Value, catalog: &GraphCatalog) -> Result<String> {
    match val {
        Value::Node(nid) => Ok(match catalog.get_node_name_typed(*nid)? {
            Some(name) => name.to_string(),
            None => format!("_n{}", nid.id),
        }),
        Value::Edge(eid) => Ok(format!("_e{}", eid.id)),
        Value::Label(lid) => Ok(catalog
            .get_label_name(*lid)
            .unwrap_or_else(|| format!("Label({})", lid))),
        Value::Key(kid) => Ok(catalog
            .get_key_name(*kid)
            .unwrap_or_else(|| format!("Key({})", kid))),
        Value::List(items) => format_list(items, catalog),
        Value::Dict(map) => format_dict(map, catalog),
        Value::Path(p) => Ok(p.format_with_catalog(catalog)),
        Value::Double(d) if *d == 0.0 => Ok("0".to_string()),
        other => Ok(format!("{}", other)),
    }
}

fn format_list(items: &[Value], catalog: &GraphCatalog) -> Result<String> {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&format_nested(item, catalog)?);
    }
    out.push(']');
    Ok(out)
}

fn format_dict(
    map: &std::collections::BTreeMap<String, Value>,
    catalog: &GraphCatalog,
) -> Result<String> {
    let mut out = String::from("{");
    for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('"');
        out.push_str(k);
        out.push_str("\": ");
        out.push_str(&format_nested(v, catalog)?);
    }
    out.push('}');
    Ok(out)
}

fn format_tensor_f32(vals: &[f32]) -> String {
    let mut out = String::from("[");
    for (i, &v) in vals.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let v = if v == 0.0 { 0.0f32 } else { v };
        let _ = write!(out, "{:?}", v);
    }
    out.push(']');
    out
}

fn format_tensor_f64(vals: &[f64]) -> String {
    let mut out = String::from("[");
    for (i, &v) in vals.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let v = if v == 0.0 { 0.0f64 } else { v };
        let _ = write!(out, "{:?}", v);
    }
    out.push(']');
    out
}

/// Evaluates `STR(expr)`, converting any non-null value to `Value::String`
/// and propagating `Value::Null`.
#[derive(Debug)]
pub struct StrExpr {
    pub inner: Box<dyn BindingExpr>,
}

impl StrExpr {
    pub fn new(inner: Box<dyn BindingExpr>) -> Self {
        Self { inner }
    }
}

impl fmt::Display for StrExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "STR({})", self.inner)
    }
}

impl BindingExpr for StrExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let val = self.inner.eval(ctx)?;
        match &*val {
            Value::Null => Ok(Cow::Owned(Value::Null)),
            Value::String(_) => Ok(val),
            other => match value_to_str(other, &ctx.catalog)? {
                Some(s) => Ok(Cow::Owned(Value::string(s))),
                None => Ok(Cow::Owned(Value::Null)),
            },
        }
    }
}
