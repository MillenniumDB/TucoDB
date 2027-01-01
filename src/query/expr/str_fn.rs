use std::borrow::Cow;
use std::fmt::{self, Write as _};
use std::sync::Mutex;

use crate::catalog::tensor::TensorElement;
use crate::catalog::{GraphCatalog, NameCache, Tensor, Value};
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::expr::BindingExpr;
use crate::workspace::format_scoped_edge;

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
    value_to_str_cached_options(val, catalog, names, false)
}

/// Like [`value_to_str_cached`], optionally formatting [`Value::Path`] hops with edge IDs
/// (`-[_e0 :Label]->`).
pub fn value_to_str_cached_options(
    val: &Value,
    catalog: &GraphCatalog,
    names: &mut NameCache,
    include_edges: bool,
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
        Value::NodeName(name) => name.to_plain_string(),
        Value::Edge(eid) => format!("_e{}", eid.id),
        Value::ScopedEdge(slot, eid) => format!("_e{}@{}", eid.id, slot),
        Value::Label(lid) => catalog
            .get_label_name(*lid)
            .unwrap_or_else(|| format!("Label({})", lid)),
        Value::Key(kid) => catalog
            .get_key_name(*kid)
            .unwrap_or_else(|| format!("Key({})", kid)),
        Value::List(items) => format_list(items, catalog, names, include_edges)?,
        Value::Dict(map) => format_dict(map, catalog, names, include_edges)?,
        Value::Tensor(Tensor::F32(vals)) => format_tensor(vals),
        Value::Tensor(Tensor::F64(vals)) => format_tensor(vals),
        Value::Path(p) | Value::ScopedPath(_, p) => {
            p.format_with_cache_options(catalog, names, include_edges)
        }
    };
    Ok(Some(s))
}

fn format_nested(
    val: &Value,
    catalog: &GraphCatalog,
    names: &mut NameCache,
    include_edges: bool,
) -> Result<String> {
    match val {
        Value::Node(nid) => Ok(match catalog.get_node_name_typed(*nid)? {
            Some(name) => name.to_string(),
            None => format!("_n{}", nid.id),
        }),
        Value::NodeName(name) => Ok(name.to_string()),
        Value::Edge(eid) => Ok(format!("_e{}", eid.id)),
        Value::ScopedEdge(slot, eid) => Ok(format!("_e{}@{}", eid.id, slot)),
        Value::Label(lid) => Ok(catalog
            .get_label_name(*lid)
            .unwrap_or_else(|| format!("Label({})", lid))),
        Value::Key(kid) => Ok(catalog
            .get_key_name(*kid)
            .unwrap_or_else(|| format!("Key({})", kid))),
        Value::List(items) => format_list(items, catalog, names, include_edges),
        Value::Dict(map) => format_dict(map, catalog, names, include_edges),
        Value::Path(p) | Value::ScopedPath(_, p) => {
            Ok(p.format_with_cache_options(catalog, names, include_edges))
        }
        Value::Double(d) if *d == 0.0 => Ok("0".to_string()),
        other => Ok(format!("{}", other)),
    }
}

fn format_list(
    items: &[Value],
    catalog: &GraphCatalog,
    names: &mut NameCache,
    include_edges: bool,
) -> Result<String> {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&format_nested(item, catalog, names, include_edges)?);
    }
    out.push(']');
    Ok(out)
}

fn format_dict(
    map: &std::collections::BTreeMap<String, Value>,
    catalog: &GraphCatalog,
    names: &mut NameCache,
    include_edges: bool,
) -> Result<String> {
    let mut out = String::from("{");
    for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('"');
        out.push_str(k);
        out.push_str("\": ");
        out.push_str(&format_nested(v, catalog, names, include_edges)?);
    }
    out.push('}');
    Ok(out)
}

fn format_tensor<T: TensorElement>(vals: &[T]) -> String {
    let mut out = String::from("[");
    for (i, v) in vals.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{:?}", v.canonical());
    }
    out.push(']');
    out
}

/// Evaluates `STR(expr [, include_edges])`, converting any non-null value to `Value::String`
/// and propagating `Value::Null`.
///
/// Keeps a per-statement [`NameCache`] so formatting paths over many rows resolves each distinct
/// node name once (the expression tree is built per statement, so names cannot go stale).
#[derive(Debug)]
pub struct StrExpr {
    pub inner: Box<dyn BindingExpr>,
    pub include_edges: Option<Box<dyn BindingExpr>>,
    names: Mutex<NameCache>,
}

impl StrExpr {
    pub fn new(inner: Box<dyn BindingExpr>) -> Self {
        Self {
            inner,
            include_edges: None,
            names: Mutex::new(NameCache::default()),
        }
    }

    pub fn with_include_edges(
        inner: Box<dyn BindingExpr>,
        include_edges: Option<Box<dyn BindingExpr>>,
    ) -> Self {
        Self {
            inner,
            include_edges,
            names: Mutex::new(NameCache::default()),
        }
    }
}

impl fmt::Display for StrExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.include_edges {
            Some(inc) => write!(f, "STR({}, {})", self.inner, inc),
            None => write!(f, "STR({})", self.inner),
        }
    }
}

impl BindingExpr for StrExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let include_edges = match &self.include_edges {
            None => false,
            Some(flag_expr) => match &*flag_expr.eval(ctx)? {
                Value::Bool(b) => *b,
                other => {
                    return Err(DatabaseError::QueryExecution(format!(
                        "STR() second argument (include_edges) must be a boolean, got {:?}",
                        other
                    )));
                }
            },
        };
        let val = self.inner.eval(ctx)?;
        match &*val {
            Value::Null => Ok(Cow::Owned(Value::Null)),
            Value::String(_) => Ok(val),
            other if ctx.is_multi_graph() => {
                let s = value_to_str_in_ctx(other, ctx, include_edges)?;
                match s {
                    Some(s) => Ok(Cow::Owned(Value::string(s))),
                    None => Ok(Cow::Owned(Value::Null)),
                }
            }
            other => {
                let s = {
                    let mut names = self.names.lock().unwrap_or_else(|e| e.into_inner());
                    value_to_str_cached_options(other, &ctx.catalog, &mut names, include_edges)?
                };
                match s {
                    Some(s) => Ok(Cow::Owned(Value::string(s))),
                    None => Ok(Cow::Owned(Value::Null)),
                }
            }
        }
    }
}

fn format_scoped_path_in_ctx(
    slot: crate::catalog::GraphSlot,
    p: &crate::catalog::GraphPath,
    ctx: &ExecutionContext,
    include_edges: bool,
) -> String {
    let cat = ctx.catalog_for(slot).unwrap_or(&ctx.catalog);
    let mut local_names = NameCache::default();
    if include_edges && ctx.is_multi_graph() {
        let gname = ctx.graph_name(slot).map(|s| s.as_ref());
        let mut out = format!("({})", local_names.node_name(p.start, cat));
        for step in &p.steps {
            let lbl = local_names.label_name(step.label_id, cat);
            let eid = format_scoped_edge(step.edge_id.id, gname);
            if step.inverse {
                let _ = write!(out, "<-[{eid} :{lbl}]-");
            } else {
                let _ = write!(out, "-[{eid} :{lbl}]->");
            }
            let _ = write!(out, "({})", local_names.node_name(step.node_id, cat));
        }
        out
    } else {
        p.format_with_cache_options(cat, &mut local_names, include_edges)
    }
}

fn value_to_str_in_ctx(
    val: &Value,
    ctx: &ExecutionContext,
    include_edges: bool,
) -> Result<Option<String>> {
    match val {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.to_string())),
        Value::ScopedEdge(slot, eid) => {
            let gname = ctx.graph_name(*slot).map(|s| s.as_ref());
            Ok(Some(format_scoped_edge(eid.id, gname)))
        }
        Value::ScopedPath(slot, p) => Ok(Some(format_scoped_path_in_ctx(
            *slot,
            p,
            ctx,
            include_edges,
        ))),
        Value::List(items) => {
            let mut out = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&format_nested_in_ctx(item, ctx, include_edges)?);
            }
            out.push(']');
            Ok(Some(out))
        }
        Value::Dict(map) => {
            let mut out = String::from("{");
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(k);
                out.push_str(": ");
                out.push_str(&format_nested_in_ctx(v, ctx, include_edges)?);
            }
            out.push('}');
            Ok(Some(out))
        }
        other => value_to_str_cached_options(
            other,
            &ctx.catalog,
            &mut NameCache::default(),
            include_edges,
        ),
    }
}

fn format_nested_in_ctx(
    val: &Value,
    ctx: &ExecutionContext,
    include_edges: bool,
) -> Result<String> {
    match val {
        Value::ScopedEdge(slot, eid) => {
            let gname = ctx.graph_name(*slot).map(|s| s.as_ref());
            Ok(format_scoped_edge(eid.id, gname))
        }
        Value::ScopedPath(slot, p) => Ok(format_scoped_path_in_ctx(*slot, p, ctx, include_edges)),
        Value::List(_) | Value::Dict(_) => {
            Ok(value_to_str_in_ctx(val, ctx, include_edges)?.unwrap_or_else(|| "null".to_string()))
        }
        other => format_nested(
            other,
            &ctx.catalog,
            &mut NameCache::default(),
            include_edges,
        ),
    }
}
