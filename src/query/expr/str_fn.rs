use std::borrow::Cow;
use std::fmt::{self, Write as _};

use std::sync::Mutex;

use crate::catalog::{GraphCatalog, NameCache, Value};
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::expr::BindingExpr;

/// Converts a non-null `Value` into its plain string representation for `STR(x)`,
/// resolving node/label/key names from `catalog`. Returns `None` for `Value::Null`.
pub fn value_to_str(val: &Value, catalog: &GraphCatalog) -> Result<Option<String>> {
    value_to_str_cached(val, catalog, &mut NameCache::default())
}

/// [`value_to_str`] resolving path node/label names through `names` (see [`NameCache`]).
pub fn value_to_str_cached(
    val: &Value,
    catalog: &GraphCatalog,
    names: &mut NameCache,
) -> Result<Option<String>> {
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
        Value::List(items) => format_list(items, catalog, names)?,
        Value::Dict(map) => format_dict(map, catalog, names)?,
        Value::TensorF32(vals) => format_tensor_f32(vals),
        Value::TensorF64(vals) => format_tensor_f64(vals),
        Value::Path(p) => p.format_with_cache(catalog, names),
    };
    Ok(Some(s))
}

fn format_nested(val: &Value, catalog: &GraphCatalog, names: &mut NameCache) -> Result<String> {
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
        Value::List(items) => format_list(items, catalog, names),
        Value::Dict(map) => format_dict(map, catalog, names),
        Value::Path(p) => Ok(p.format_with_cache(catalog, names)),
        Value::Double(d) if *d == 0.0 => Ok("0".to_string()),
        other => Ok(format!("{}", other)),
    }
}

fn format_list(items: &[Value], catalog: &GraphCatalog, names: &mut NameCache) -> Result<String> {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&format_nested(item, catalog, names)?);
    }
    out.push(']');
    Ok(out)
}

fn format_dict(
    map: &std::collections::BTreeMap<String, Value>,
    catalog: &GraphCatalog,
    names: &mut NameCache,
) -> Result<String> {
    let mut out = String::from("{");
    for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('"');
        out.push_str(k);
        out.push_str("\": ");
        out.push_str(&format_nested(v, catalog, names)?);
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
        let _ = write!(out, "{}", v);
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
        let _ = write!(out, "{}", v);
    }
    out.push(']');
    out
}

/// Evaluates `STR(expr)`, converting any non-null value to `Value::String`
/// and propagating `Value::Null`.
///
/// Keeps a per-statement [`NameCache`] so formatting paths over many rows resolves each distinct
/// node name once (the expression tree is built per statement, so names cannot go stale).
#[derive(Debug)]
pub struct StrExpr {
    pub inner: Box<dyn BindingExpr>,
    names: Mutex<NameCache>,
}

impl StrExpr {
    pub fn new(inner: Box<dyn BindingExpr>) -> Self {
        Self {
            inner,
            names: Mutex::new(NameCache::default()),
        }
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
            other => {
                let s = {
                    let mut names = self.names.lock().unwrap_or_else(|e| e.into_inner());
                    value_to_str_cached(other, &ctx.catalog, &mut names)?
                };
                match s {
                    Some(s) => Ok(Cow::Owned(Value::string(s))),
                    None => Ok(Cow::Owned(Value::Null)),
                }
            }
        }
    }
}
