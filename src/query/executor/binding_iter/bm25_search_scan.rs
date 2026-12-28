use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, LabelId, NodeId};
use crate::catalog::stats::IndexTarget;
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::expr::BindingExpr;
use crate::query::procedures::CallArgs;
use crate::query::var::Var;
use crate::storage::bplus_tree::Record;
use crate::storage::sparse_search::{Bm25Config, Bm25Index, EntityFilter};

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

/// Builds a shared [`EntityFilter`] for entities that have all of `labels`.
///
/// Returns `Ok(None)` if any required label does not exist or the label intersection is empty
/// (callers should short-circuit to 0 results).
pub(crate) fn resolve_entity_filter(
    ctx: &ExecutionContext,
    target: IndexTarget,
    labels: &[&str],
) -> Result<Option<EntityFilter>> {
    let mut label_ids = Vec::with_capacity(labels.len());
    for label in labels {
        let lid = ctx.catalog.get_label_id(label);
        if !lid.is_valid() {
            return Ok(None);
        }
        label_ids.push(lid);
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
    entity_id: u64,
    /// `Some(score)` for positive matches and indexed zero-score backfills; `None` for
    /// unindexed entities backfilled by an unfiltered `ORDER BY BM25_SCORE DESC LIMIT k`.
    score: Option<f64>,
}

/// Collects up to `need` non-matching candidate node IDs (in ascending entity-id order)
/// partitioned into indexed (`0.0`) and unindexed (`NULL`) entities for unfiltered
/// `ORDER BY BM25_SCORE DESC LIMIT k` backfill when fewer than `k + offset` positive hits exist.
/// Stops scanning as soon as `need` indexed (`0.0`) entities are found since `0.0` always
/// sorts ahead of `NULL` under `ORDER BY DESC`.
fn collect_zero_and_null_backfill(
    ctx: &ExecutionContext,
    target: IndexTarget,
    property_key: &str,
    idx: &Bm25Index,
    filter: &EntityFilter,
    seen: &HashSet<u64>,
    need: usize,
) -> Result<(Vec<u64>, Vec<u64>)> {
    let cap = need.min(1024);
    let mut zeros = Vec::with_capacity(cap);
    let mut nulls = Vec::with_capacity(cap);

    let mut classify = |eid: u64| -> Result<bool> {
        if seen.contains(&eid) {
            return Ok(false);
        }
        let val = ctx.catalog.get_entity_property(target, eid, property_key)?;
        if matches!(val, Some(ref v) if idx.has_indexable_content(v)) {
            zeros.push(eid);
            if zeros.len() >= need {
                return Ok(true);
            }
        } else if nulls.len() < need {
            nulls.push(eid);
        }
        Ok(false)
    };

    match filter {
        EntityFilter::SortedIds(ids) => {
            for &eid in ids.iter() {
                ctx.check_interrupted()?;
                if classify(eid)? {
                    break;
                }
            }
        }
        EntityFilter::Bitset { words } => {
            'outer: for (word_idx, &word) in words.iter().enumerate() {
                let mut w = word;
                while w != 0 {
                    ctx.check_interrupted()?;
                    let tz = w.trailing_zeros() as u64;
                    let eid = (word_idx as u64) * 64 + tz;
                    w &= w - 1;
                    if classify(eid)? {
                        break 'outer;
                    }
                }
            }
        }
        EntityFilter::All => {
            for rec_res in ctx
                .catalog
                .node_name
                .get_range(&Record::zero(), &Record::max_value())?
            {
                ctx.check_interrupted()?;
                let rec = rec_res?;
                let eid = NodeId::from_6_bytes(rec[0..6].try_into().unwrap(), ctx.graph_id).id;
                if classify(eid)? {
                    break;
                }
            }
        }
    }

    Ok((zeros, nulls))
}

/// Physical Volcano iterator for `CALL BM25_SEARCH(...) YIELD ...`, and for the optimizer
/// rewrite of `MATCH (?x :Label) ... ORDER BY BM25_SCORE(...) DESC LIMIT k [OFFSET o]`
/// (see `Optimizer::try_build_bm25_top_k_scan`).
#[derive(Debug)]
pub struct Bm25SearchScan {
    args: CallArgs<Box<dyn BindingExpr>>,
    /// Pairs of `(canonical_slot_name, target_var)`: `"object"`, `"score"`, `"match"`.
    yield_vars: Vec<(String, Var)>,
    /// Pre-MATCH `LET` bindings consumed by the rewrite, evaluated in `begin` before the args.
    pre_lets: Vec<(Var, Box<dyn BindingExpr>)>,
    /// Rows to skip from the front of the ranked hits (the rewrite passes the query's OFFSET;
    /// the `limit` arg already holds `offset + limit`).
    offset: usize,
    /// Fixed-floor mode from the `WHERE BM25_SCORE(...) > t` rewrite: `(threshold, inclusive)`.
    /// Retrieval collects every hit above the floor; the `limit` arg then truncates.
    threshold: Option<(f64, bool)>,
    /// Whether this scan was produced by an ORDER BY / WHERE BM25_SCORE rewrite (EXPLAIN).
    rewritten: bool,
    results: Vec<ResolvedBm25Hit>,
    cursor: usize,
}

impl Bm25SearchScan {
    pub fn new(args: CallArgs<Box<dyn BindingExpr>>, yield_vars: Vec<(String, Var)>) -> Self {
        Self {
            args,
            yield_vars,
            pre_lets: Vec::new(),
            offset: 0,
            threshold: None,
            rewritten: false,
            results: Vec::new(),
            cursor: 0,
        }
    }

    /// Marks this scan as the rewrite of an `ORDER BY BM25_SCORE ... DESC LIMIT ... OFFSET ...`
    /// query, with the pre-MATCH LET bindings it must evaluate first.
    pub fn with_order_by_rewrite(
        mut self,
        pre_lets: Vec<(Var, Box<dyn BindingExpr>)>,
        offset: usize,
    ) -> Self {
        self.pre_lets = pre_lets;
        self.offset = offset;
        self.rewritten = true;
        self
    }

    /// Fixed-floor mode: collect all hits with `score > threshold` (or `>=` when inclusive).
    pub fn with_threshold(mut self, threshold: f64, inclusive: bool) -> Self {
        self.threshold = Some((threshold, inclusive));
        self.rewritten = true;
        self
    }
}

impl BindingIter for Bm25SearchScan {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.results.clear();
        self.cursor = 0;

        for (var, expr) in &self.pre_lets {
            let val = expr.eval(ctx)?;
            ctx.binding.set(var, val.into_owned());
        }

        let args = self.args.evaluate(ctx).map_err(|e| {
            if self.rewritten
                && let DatabaseError::QueryExecution(ref msg) = e
                && let Some(rest) = msg.strip_prefix("BM25_SEARCH ")
            {
                DatabaseError::QueryExecution(format!("BM25_SCORE() {rest}"))
            } else {
                e
            }
        })?;
        let index_name = args.string("index_name");
        let top_k = args.opt_uint("limit").unwrap_or(usize::MAX);
        if top_k == 0 {
            return Ok(());
        }

        let Some((meta, idx)) = ctx.catalog.get_bm25_index(index_name) else {
            return Err(DatabaseError::QueryExecution(format!(
                "BM25 index \"{}\" does not exist",
                index_name
            )));
        };

        let Some(filter) = resolve_entity_filter(ctx, meta.target, &args.strings("labels"))? else {
            return Ok(());
        };

        let cancel = Some(ctx.interruption_requested.as_ref());
        let hits = match self.threshold {
            Some((threshold, inclusive)) if top_k < usize::MAX => idx
                .search_top_k_above_threshold_with_cancel(
                    args.string("query"),
                    top_k,
                    threshold,
                    inclusive,
                    args.opt_number("k1"),
                    args.opt_number("b"),
                    &filter,
                    cancel,
                )?,
            Some((threshold, inclusive)) => idx.search_above_threshold_with_cancel(
                args.string("query"),
                threshold,
                inclusive,
                args.opt_number("k1"),
                args.opt_number("b"),
                &filter,
                cancel,
            )?,
            None => idx.search_top_k_with_cancel(
                args.string("query"),
                top_k,
                args.opt_number("k1"),
                args.opt_number("b"),
                &filter,
                cancel,
            )?,
        };
        self.results = hits
            .into_iter()
            .map(|hit| ResolvedBm25Hit {
                target: meta.target,
                property_key: meta.key_or_label.clone(),
                entity_id: hit.entity_id,
                score: Some(hit.score),
            })
            .collect();

        // Unfiltered `ORDER BY BM25_SCORE(...) DESC LIMIT k [OFFSET o]` must still emit
        // indexed `0.0` and then unindexed `NULL` rows when fewer than `k + offset` entities
        // have positive scores, matching the per-row expression contract. Zero overhead when
        // positive hits already fill the requested window.
        if self.rewritten && self.threshold.is_none() && self.results.len() < top_k {
            let need = top_k - self.results.len();
            let seen: HashSet<u64> = self.results.iter().map(|r| r.entity_id).collect();
            let (zeros, nulls) = collect_zero_and_null_backfill(
                ctx,
                meta.target,
                &meta.key_or_label,
                &idx,
                &filter,
                &seen,
                need,
            )?;
            for eid in zeros.into_iter().take(need) {
                self.results.push(ResolvedBm25Hit {
                    target: meta.target,
                    property_key: meta.key_or_label.clone(),
                    entity_id: eid,
                    score: Some(0.0),
                });
            }
            let remaining = top_k.saturating_sub(self.results.len());
            for eid in nulls.into_iter().take(remaining) {
                self.results.push(ResolvedBm25Hit {
                    target: meta.target,
                    property_key: meta.key_or_label.clone(),
                    entity_id: eid,
                    score: None,
                });
            }
        }

        self.cursor = self.offset.min(self.results.len());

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
                        IndexTarget::NodeProperty => Value::Node(NodeId::new(item.entity_id, gid)),
                        IndexTarget::EdgeProperty => Value::Edge(EdgeId::new(item.entity_id, gid)),
                        _ => Value::Null,
                    };
                    ctx.binding.set(var, val);
                }
                "score" => {
                    let val = match item.score {
                        Some(s) => Value::Double(s),
                        None => Value::Null,
                    };
                    ctx.binding.set(var, val);
                }
                "match" => {
                    let prop_val = ctx
                        .catalog
                        .get_entity_property(item.target, item.entity_id, &item.property_key)?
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
        let origin = match (self.rewritten, self.threshold) {
            (true, Some(_)) => " [rewritten from WHERE BM25_SCORE]",
            (true, None) => " [rewritten from ORDER BY BM25_SCORE]",
            (false, _) => "",
        };
        let threshold = match self.threshold {
            Some((t, true)) => format!(" threshold>={}", t),
            Some((t, false)) => format!(" threshold>{}", t),
            None => String::new(),
        };
        PlanNode::new("Bm25SearchScan").with_details(format!(
            "{}{} offset={} yield=[{}]{}",
            self.args,
            threshold,
            self.offset,
            yields.join(", "),
            origin
        ))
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
