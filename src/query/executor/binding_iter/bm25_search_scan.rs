use std::cmp::Ordering;
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, LabelId, NodeId};
use crate::catalog::stats::IndexTarget;
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::expr::BindingExpr;
use crate::query::var::Var;
use crate::storage::bplus_tree::Record;
use crate::storage::sparse_search::{Bm25Config, Bm25SearchHit, EntityFilter};

/// Collects all sorted `NodeId.id`s having `label_id` from `label_node`.
pub(crate) fn collect_label_node_ids(
    ctx: &ExecutionContext,
    label_id: LabelId,
) -> Result<Vec<u64>> {
    let lbytes = label_id.to_4_bytes();
    let mut min_rec = [0u8; 10];
    min_rec[0..4].copy_from_slice(&lbytes);
    let mut max_rec = [0xFFu8; 10];
    max_rec[0..4].copy_from_slice(&lbytes);

    let est = ctx.catalog.nodes_with_label_count(label_id) as usize;
    let mut ids = Vec::with_capacity(est);
    for rec_res in ctx
        .catalog
        .label_node
        .get_range(&Record::new(min_rec), &Record::new(max_rec))?
    {
        ctx.check_interrupted()?;
        let rec = rec_res?;
        let nid = NodeId::from_6_bytes(rec[4..10].try_into().unwrap(), ctx.graph_id);
        ids.push(nid.id);
    }
    Ok(ids)
}

/// Collects all sorted unique `EdgeId.id`s having `label_id` from `label_from_to_edge`.
pub(crate) fn collect_label_edge_ids(
    ctx: &ExecutionContext,
    label_id: LabelId,
) -> Result<Vec<u64>> {
    let lbytes = label_id.to_4_bytes();
    let mut min_rec = [0u8; 22];
    min_rec[0..4].copy_from_slice(&lbytes);
    let mut max_rec = [0xFFu8; 22];
    max_rec[0..4].copy_from_slice(&lbytes);

    let mut ids = Vec::new();
    for rec_res in ctx
        .catalog
        .label_from_to_edge
        .get_range(&Record::new(min_rec), &Record::new(max_rec))?
    {
        ctx.check_interrupted()?;
        let rec = rec_res?;
        let eid = EdgeId::from_6_bytes(rec[16..22].try_into().unwrap(), ctx.graph_id);
        ids.push(eid.id);
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

pub(crate) fn intersect_sorted_u64(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut out = Vec::with_capacity(a.len().min(b.len()));
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
            Ordering::Equal => {
                out.push(a[i]);
                i += 1;
                j += 1;
            }
        }
    }
    out
}

/// Evaluates label filter expressions and builds a shared [`EntityFilter`].
///
/// Returns `Ok(None)` if any required label does not exist or the label intersection is empty
/// (callers should short-circuit to 0 results).
pub(crate) fn resolve_entity_filter(
    ctx: &ExecutionContext,
    target: IndexTarget,
    label_exprs: &[Box<dyn BindingExpr>],
) -> Result<Option<EntityFilter>> {
    if label_exprs.is_empty() {
        return Ok(Some(EntityFilter::All));
    }

    let mut label_ids = Vec::with_capacity(label_exprs.len());
    for expr in label_exprs {
        match expr.eval(ctx)?.as_ref() {
            Value::String(s) => {
                let lid = ctx.catalog.get_label_id(s);
                if !lid.is_valid() {
                    return Ok(None);
                }
                label_ids.push(lid);
            }
            Value::List(items) => {
                for item in items {
                    let Value::String(s) = item else {
                        return Err(DatabaseError::QueryExecution(format!(
                            "Label filter list must contain strings, got {:?}",
                            item
                        )));
                    };
                    let lid = ctx.catalog.get_label_id(s);
                    if !lid.is_valid() {
                        return Ok(None);
                    }
                    label_ids.push(lid);
                }
            }
            Value::Null => {}
            other => {
                return Err(DatabaseError::QueryExecution(format!(
                    "Label filter must be a string or list of strings, got {:?}",
                    other
                )));
            }
        }
    }

    if label_ids.is_empty() {
        return Ok(Some(EntityFilter::All));
    }

    let mut candidates = match target {
        IndexTarget::NodeProperty => {
            label_ids.sort_by_key(|&lid| ctx.catalog.nodes_with_label_count(lid));
            let mut ids = collect_label_node_ids(ctx, label_ids[0])?;
            for &lid in &label_ids[1..] {
                if ids.is_empty() {
                    return Ok(None);
                }
                let next_ids = collect_label_node_ids(ctx, lid)?;
                ids = intersect_sorted_u64(&ids, &next_ids);
            }
            ids
        }
        IndexTarget::EdgeProperty => {
            let mut ids = collect_label_edge_ids(ctx, label_ids[0])?;
            for &lid in &label_ids[1..] {
                if ids.is_empty() {
                    return Ok(None);
                }
                let next_ids = collect_label_edge_ids(ctx, lid)?;
                ids = intersect_sorted_u64(&ids, &next_ids);
            }
            ids
        }
        _ => return Ok(Some(EntityFilter::All)),
    };

    if candidates.is_empty() {
        return Ok(None);
    }
    candidates.shrink_to_fit();
    Ok(Some(EntityFilter::from_sorted_ids(candidates)))
}

#[derive(Debug, Clone)]
struct ResolvedBm25Hit {
    target: IndexTarget,
    property_key: String,
    hit: Bm25SearchHit,
}

/// Physical Volcano iterator for `CALL BM25_SEARCH(...) YIELD ...`.
#[derive(Debug)]
pub struct Bm25SearchScan {
    index_name: Box<dyn BindingExpr>,
    query: Box<dyn BindingExpr>,
    limit: Option<Box<dyn BindingExpr>>,
    k1: Option<Box<dyn BindingExpr>>,
    b: Option<Box<dyn BindingExpr>>,
    labels: Vec<Box<dyn BindingExpr>>,
    /// Pairs of `(canonical_slot_name, target_var)`: `"object"`, `"score"`, `"match"`.
    yield_vars: Vec<(String, Var)>,
    results: Vec<ResolvedBm25Hit>,
    cursor: usize,
}

impl Bm25SearchScan {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        index_name: Box<dyn BindingExpr>,
        query: Box<dyn BindingExpr>,
        limit: Option<Box<dyn BindingExpr>>,
        k1: Option<Box<dyn BindingExpr>>,
        b: Option<Box<dyn BindingExpr>>,
        labels: Vec<Box<dyn BindingExpr>>,
        yield_vars: Vec<(String, Var)>,
    ) -> Self {
        Self {
            index_name,
            query,
            limit,
            k1,
            b,
            labels,
            yield_vars,
            results: Vec::new(),
            cursor: 0,
        }
    }
}

pub(crate) fn eval_optional_f64(
    expr: &Option<Box<dyn BindingExpr>>,
    ctx: &ExecutionContext,
    name: &str,
) -> Result<Option<f64>> {
    let Some(e) = expr else {
        return Ok(None);
    };
    match e.eval(ctx)?.as_ref() {
        Value::Double(v) => Ok(Some(*v)),
        Value::Int(v) => Ok(Some(*v as f64)),
        Value::Null => Ok(None),
        other => Err(DatabaseError::QueryExecution(format!(
            "Option \"{}\" must be a number, got {:?}",
            name, other
        ))),
    }
}

pub(crate) fn eval_optional_usize(
    expr: &Option<Box<dyn BindingExpr>>,
    ctx: &ExecutionContext,
    name: &str,
) -> Result<Option<usize>> {
    let Some(e) = expr else {
        return Ok(None);
    };
    match e.eval(ctx)?.as_ref() {
        Value::Int(v) if *v >= 0 => Ok(Some(*v as usize)),
        Value::Null => Ok(None),
        other => Err(DatabaseError::QueryExecution(format!(
            "Option \"{}\" must be a non-negative integer, got {:?}",
            name, other
        ))),
    }
}

impl BindingIter for Bm25SearchScan {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.results.clear();
        self.cursor = 0;

        let index_name = match self.index_name.eval(ctx)?.as_ref() {
            Value::String(s) => s.to_string(),
            Value::Null => return Ok(()),
            other => {
                return Err(DatabaseError::QueryExecution(format!(
                    "BM25_SEARCH index_name must be a string, got {:?}",
                    other
                )));
            }
        };

        let query = match self.query.eval(ctx)?.as_ref() {
            Value::String(s) => s.to_string(),
            Value::Null => return Ok(()),
            other => {
                return Err(DatabaseError::QueryExecution(format!(
                    "BM25_SEARCH query must be a string, got {:?}",
                    other
                )));
            }
        };

        let top_k = eval_optional_usize(&self.limit, ctx, "limit")?.unwrap_or(usize::MAX);
        if top_k == 0 {
            return Ok(());
        }

        let k1 = eval_optional_f64(&self.k1, ctx, "k1")?;
        let b = eval_optional_f64(&self.b, ctx, "b")?;

        let Some((meta, idx)) = ctx.catalog.get_bm25_index(&index_name) else {
            return Err(DatabaseError::QueryExecution(format!(
                "BM25 index \"{}\" does not exist",
                index_name
            )));
        };

        let Some(filter) = resolve_entity_filter(ctx, meta.target, &self.labels)? else {
            return Ok(());
        };

        let hits = idx.search_top_k_with_cancel(
            &query,
            top_k,
            k1,
            b,
            &filter,
            Some(ctx.interruption_requested.as_ref()),
        )?;
        self.results = hits
            .into_iter()
            .map(|hit| ResolvedBm25Hit {
                target: meta.target,
                property_key: meta.key_or_label.clone(),
                hit,
            })
            .collect();

        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        ctx.check_interrupted()?;
        if self.cursor >= self.results.len() {
            return Ok(false);
        }

        let item = &self.results[self.cursor];
        self.cursor += 1;

        let gid = ctx.graph_id;
        for (slot, var) in &self.yield_vars {
            match slot.as_str() {
                "object" => {
                    let val = match item.target {
                        IndexTarget::NodeProperty => {
                            Value::Node(NodeId::new(item.hit.entity_id, gid))
                        }
                        IndexTarget::EdgeProperty => {
                            Value::Edge(EdgeId::new(item.hit.entity_id, gid))
                        }
                        _ => Value::Null,
                    };
                    ctx.binding.set(var, val);
                }
                "score" => {
                    ctx.binding.set(var, Value::Double(item.hit.score));
                }
                "match" => {
                    let prop_val = ctx
                        .catalog
                        .get_entity_property(item.target, item.hit.entity_id, &item.property_key)?
                        .unwrap_or(Value::Null);
                    ctx.binding.set(var, prop_val);
                }
                _ => {
                    ctx.binding.set(var, Value::Null);
                }
            }
        }

        Ok(true)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for (_, var) in &self.yield_vars {
            ctx.binding.set(var, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let yields: Vec<String> = self
            .yield_vars
            .iter()
            .map(|(slot, v)| format!("{} AS {}", slot, v))
            .collect();
        PlanNode::new("Bm25SearchScan").with_details(format!("yield=[{}]", yields.join(", ")))
    }
}

/// Physical Volcano iterator for `SHOW BM25 INDEX` (alias `SHOW BM25 INDEXES`).
#[derive(Debug)]
pub struct ShowBm25IndexesIter {
    out_vars: Vec<Var>,
    rows: Vec<[Value; 8]>,
    cursor: usize,
}

impl ShowBm25IndexesIter {
    pub fn new(out_vars: Vec<Var>) -> Self {
        Self {
            out_vars,
            rows: Vec::new(),
            cursor: 0,
        }
    }
}

impl BindingIter for ShowBm25IndexesIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.rows.clear();
        self.cursor = 0;

        for (meta, _) in ctx.catalog.list_bm25_indexes() {
            let cfg = Bm25Config::decode(&meta.config).unwrap_or_default();
            let target_str = match meta.target {
                IndexTarget::NodeProperty => "node",
                IndexTarget::EdgeProperty => "edge",
                _ => "other",
            };
            self.rows.push([
                Value::String(Arc::from(meta.name)),
                Value::String(Arc::from(target_str)),
                Value::String(Arc::from(meta.key_or_label)),
                Value::String(Arc::from(cfg.normalize.as_str())),
                Value::String(Arc::from(cfg.tokenize.as_str())),
                Value::String(Arc::from(cfg.stopwords.as_str())),
                Value::Double(cfg.k1),
                Value::Double(cfg.b),
            ]);
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.cursor >= self.rows.len() {
            return Ok(false);
        }
        let row = &self.rows[self.cursor];
        self.cursor += 1;
        for (var, val) in self.out_vars.iter().zip(row.iter()) {
            ctx.binding.set(var, val.clone());
        }
        Ok(true)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for var in &self.out_vars {
            ctx.binding.set(var, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        PlanNode::new("ShowBm25Indexes")
    }
}
