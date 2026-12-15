use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::catalog::ids::{EdgeId, KeyId, NodeId};
use crate::catalog::stats::IndexTarget;
use crate::catalog::tensor::{DistanceMetric, QueryTensor};
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::executor::binding_iter::bm25_search_scan::{
    eval_optional_f64, eval_optional_usize, resolve_entity_filter,
};
use crate::query::explain::PlanNode;
use crate::query::expr::BindingExpr;
use crate::query::var::Var;
use crate::storage::sparse_search::{
    DEFAULT_HYBRID_ALPHA, DEFAULT_HYBRID_LIMIT, DEFAULT_HYBRID_OVERSAMPLE, DEFAULT_HYBRID_RRF_K,
    EntityFilter, FusionMethod, HybridSearchHit, MIN_HYBRID_CANDIDATES, fuse_hybrid_results,
    parse_distance_metric,
};
use crate::storage::tensor_store::TensorFileStore;

#[derive(Debug, Clone, Copy)]
struct DenseHeapItem {
    score: f64,
    entity_id: u64,
    ascending: bool,
}

impl PartialEq for DenseHeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.score.to_bits() == other.score.to_bits() && self.entity_id == other.entity_id
    }
}

impl Eq for DenseHeapItem {}

impl PartialOrd for DenseHeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DenseHeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        let ord = self
            .score
            .total_cmp(&other.score)
            .then_with(|| self.entity_id.cmp(&other.entity_id));
        if self.ascending { ord } else { ord.reverse() }
    }
}

#[derive(Debug, Clone)]
struct ResolvedHybridHit {
    target: IndexTarget,
    sparse_property_key: String,
    hit: HybridSearchHit,
}

/// Physical Volcano iterator for `CALL HYBRID_SEARCH({ sparse: {...}, dense: {...}, ... }) YIELD ...`.
#[derive(Debug)]
pub struct HybridSearchScan {
    sparse_index: Box<dyn BindingExpr>,
    sparse_query: Box<dyn BindingExpr>,
    sparse_k1: Option<Box<dyn BindingExpr>>,
    sparse_b: Option<Box<dyn BindingExpr>>,
    dense_property: Box<dyn BindingExpr>,
    dense_query: Box<dyn BindingExpr>,
    dense_metric: Option<Box<dyn BindingExpr>>,
    fusion: Option<Box<dyn BindingExpr>>,
    alpha: Option<Box<dyn BindingExpr>>,
    rrf_k: Option<Box<dyn BindingExpr>>,
    oversample: Option<Box<dyn BindingExpr>>,
    limit: Option<Box<dyn BindingExpr>>,
    labels: Vec<Box<dyn BindingExpr>>,
    /// Pairs of `(canonical_slot_name, target_var)`: `"object"`, `"score"`, `"sparse_score"`, `"dense_score"`, `"match"`.
    yield_vars: Vec<(String, Var)>,
    results: Vec<ResolvedHybridHit>,
    cursor: usize,
}

impl HybridSearchScan {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sparse_index: Box<dyn BindingExpr>,
        sparse_query: Box<dyn BindingExpr>,
        sparse_k1: Option<Box<dyn BindingExpr>>,
        sparse_b: Option<Box<dyn BindingExpr>>,
        dense_property: Box<dyn BindingExpr>,
        dense_query: Box<dyn BindingExpr>,
        dense_metric: Option<Box<dyn BindingExpr>>,
        fusion: Option<Box<dyn BindingExpr>>,
        alpha: Option<Box<dyn BindingExpr>>,
        rrf_k: Option<Box<dyn BindingExpr>>,
        oversample: Option<Box<dyn BindingExpr>>,
        limit: Option<Box<dyn BindingExpr>>,
        labels: Vec<Box<dyn BindingExpr>>,
        yield_vars: Vec<(String, Var)>,
    ) -> Self {
        Self {
            sparse_index,
            sparse_query,
            sparse_k1,
            sparse_b,
            dense_property,
            dense_query,
            dense_metric,
            fusion,
            alpha,
            rrf_k,
            oversample,
            limit,
            labels,
            yield_vars,
            results: Vec::new(),
            cursor: 0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_dense_top_k(
    ctx: &ExecutionContext,
    store: &TensorFileStore,
    key_id: KeyId,
    is_edge: bool,
    metric: DistanceMetric,
    query: &QueryTensor,
    candidate_k: usize,
    filter: &EntityFilter,
) -> Result<Vec<(f64, u64)>> {
    let ascending = metric.is_distance();
    let total_slots = store.slot_count() as usize;

    // Selective candidate list fast path: direct slot probes instead of scanning `.vec`
    if let Some(ids) = filter.selective_ids()
        && ids.len().saturating_mul(16) < total_slots
    {
        let mut heap: BinaryHeap<DenseHeapItem> =
            BinaryHeap::with_capacity(candidate_k.min(1024) + 1);
        for &eid in ids {
            ctx.check_interrupted()?;
            if let Some(slot_id) = ctx.catalog.get_tensor_slot(eid, key_id, is_edge)?
                && let Some(score) = store.distance_to_slot(slot_id, metric, query)?
            {
                let item = DenseHeapItem {
                    score,
                    entity_id: eid,
                    ascending,
                };
                if heap.len() < candidate_k {
                    heap.push(item);
                } else if let Some(&worst) = heap.peek()
                    && item < worst
                {
                    heap.pop();
                    heap.push(item);
                }
            }
        }
        let mut items = heap.into_vec();
        items.sort();
        return Ok(items
            .into_iter()
            .map(|it| (it.score, it.entity_id))
            .collect());
    }

    store.parallel_top_k_scan(metric, query, candidate_k, ascending, |eid| {
        filter.contains(eid)
    })
}

impl BindingIter for HybridSearchScan {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.results.clear();
        self.cursor = 0;

        let sparse_index_name = match self.sparse_index.eval(ctx)?.as_ref() {
            Value::String(s) => s.to_string(),
            Value::Null => return Ok(()),
            other => {
                return Err(DatabaseError::QueryExecution(format!(
                    "HYBRID_SEARCH sparse.index must be a string, got {:?}",
                    other
                )));
            }
        };

        let sparse_query = match self.sparse_query.eval(ctx)?.as_ref() {
            Value::String(s) => s.to_string(),
            Value::Null => return Ok(()),
            other => {
                return Err(DatabaseError::QueryExecution(format!(
                    "HYBRID_SEARCH sparse.query must be a string, got {:?}",
                    other
                )));
            }
        };

        let dense_property = match self.dense_property.eval(ctx)?.as_ref() {
            Value::String(s) => s.to_string(),
            Value::Null => return Ok(()),
            other => {
                return Err(DatabaseError::QueryExecution(format!(
                    "HYBRID_SEARCH dense.property must be a string, got {:?}",
                    other
                )));
            }
        };

        let dense_query_val = self.dense_query.eval(ctx)?;
        let query_tensor = match dense_query_val.as_ref() {
            Value::Null => None,
            v => Some(QueryTensor::from_value(v).ok_or_else(|| {
                DatabaseError::QueryExecution(format!(
                    "HYBRID_SEARCH dense.query must be a tensor (TensorF32/TensorF64), got {:?}",
                    v
                ))
            })?),
        };

        let metric = if let Some(m_expr) = &self.dense_metric {
            match m_expr.eval(ctx)?.as_ref() {
                Value::String(s) => parse_distance_metric(s).ok_or_else(|| {
                    DatabaseError::QueryExecution(format!(
                        "Invalid HYBRID_SEARCH dense.metric \"{}\". Expected one of: cosine, cosine_similarity, euclidean, manhattan, dot_product",
                        s
                    ))
                })?,
                Value::Null => DistanceMetric::Cosine,
                other => {
                    return Err(DatabaseError::QueryExecution(format!(
                        "HYBRID_SEARCH dense.metric must be a string, got {:?}",
                        other
                    )));
                }
            }
        } else {
            DistanceMetric::Cosine
        };

        let fusion_method = if let Some(f_expr) = &self.fusion {
            match f_expr.eval(ctx)?.as_ref() {
                Value::String(s) => FusionMethod::from_option_str(s).ok_or_else(|| {
                    DatabaseError::QueryExecution(format!(
                        "Invalid HYBRID_SEARCH fusion \"{}\". Expected one of: rrf, linear, dbsf",
                        s
                    ))
                })?,
                Value::Null => FusionMethod::Rrf,
                other => {
                    return Err(DatabaseError::QueryExecution(format!(
                        "HYBRID_SEARCH fusion must be a string, got {:?}",
                        other
                    )));
                }
            }
        } else {
            FusionMethod::Rrf
        };

        let alpha = eval_optional_f64(&self.alpha, ctx, "alpha")?.unwrap_or(DEFAULT_HYBRID_ALPHA);
        if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
            return Err(DatabaseError::QueryExecution(format!(
                "HYBRID_SEARCH alpha must be in [0.0, 1.0], got {}",
                alpha
            )));
        }

        let rrf_k = eval_optional_f64(&self.rrf_k, ctx, "rrf_k")?.unwrap_or(DEFAULT_HYBRID_RRF_K);
        if !rrf_k.is_finite() || rrf_k <= 0.0 {
            return Err(DatabaseError::QueryExecution(format!(
                "HYBRID_SEARCH rrf_k must be > 0.0, got {}",
                rrf_k
            )));
        }

        let limit = eval_optional_usize(&self.limit, ctx, "limit")?.unwrap_or(DEFAULT_HYBRID_LIMIT);
        if limit == 0 {
            return Ok(());
        }

        let oversample = eval_optional_usize(&self.oversample, ctx, "oversample")?
            .unwrap_or(DEFAULT_HYBRID_OVERSAMPLE)
            .max(1);
        let candidate_k = limit
            .saturating_mul(oversample)
            .max(MIN_HYBRID_CANDIDATES);

        let sparse_k1 = eval_optional_f64(&self.sparse_k1, ctx, "sparse.k1")?;
        let sparse_b = eval_optional_f64(&self.sparse_b, ctx, "sparse.b")?;

        // Resolve BM25 index & target side (node vs edge)
        let Some((bm25_meta, bm25_idx)) = ctx.catalog.get_bm25_index(&sparse_index_name) else {
            return Err(DatabaseError::QueryExecution(format!(
                "BM25 index \"{}\" does not exist",
                sparse_index_name
            )));
        };
        let is_edge = bm25_meta.target == IndexTarget::EdgeProperty;

        // Resolve tensor store on the matching target side
        let dense_key_id = ctx.catalog.get_key_id(&dense_property);
        let tensor_store = if dense_key_id.is_valid() {
            ctx.catalog.get_tensor_store(dense_key_id, is_edge)?
        } else {
            None
        };

        if let (Some(store), Some(qt)) = (&tensor_store, &query_tensor)
            && (qt.dtype() != store.dtype || qt.dim() != store.dim as usize)
        {
            return Err(DatabaseError::QueryExecution(format!(
                "HYBRID_SEARCH dense.query tensor {}[{}] does not match property \"{}\" schema {}[{}]",
                qt.dtype(),
                qt.dim(),
                dense_property,
                store.dtype,
                store.dim
            )));
        }

        // Resolve shared label filter once for both branches
        let Some(filter) = resolve_entity_filter(ctx, bm25_meta.target, &self.labels)? else {
            return Ok(());
        };

        // Run sparse BM25 branch and dense tensor branch in parallel on native targets,
        // or sequentially on single-threaded wasm32 where spawning OS threads panics.
        let cancel = ctx.interruption_requested.as_ref();
        #[cfg(not(target_arch = "wasm32"))]
        let (sparse_hits_res, dense_hits_res) = std::thread::scope(|scope| {
            let sparse_handle = scope.spawn(|| {
                let hits = bm25_idx.search_top_k_with_cancel(
                    &sparse_query,
                    candidate_k,
                    sparse_k1,
                    sparse_b,
                    &filter,
                    Some(cancel),
                )?;
                Ok::<Vec<(f64, u64)>, DatabaseError>(
                    hits.into_iter().map(|h| (h.score, h.entity_id)).collect(),
                )
            });

            let dense_res = match (&tensor_store, &query_tensor) {
                (Some(store), Some(qt)) => run_dense_top_k(
                    ctx,
                    store,
                    dense_key_id,
                    is_edge,
                    metric,
                    qt,
                    candidate_k,
                    &filter,
                ),
                _ => Ok(Vec::new()),
            };

            let sparse_res = sparse_handle
                .join()
                .expect("hybrid search sparse worker panicked");
            (sparse_res, dense_res)
        });
        #[cfg(target_arch = "wasm32")]
        let (sparse_hits_res, dense_hits_res) = {
            let sparse_res = bm25_idx
                .search_top_k_with_cancel(
                    &sparse_query,
                    candidate_k,
                    sparse_k1,
                    sparse_b,
                    &filter,
                    Some(cancel),
                )
                .map(|hits| hits.into_iter().map(|h| (h.score, h.entity_id)).collect::<Vec<_>>());
            let dense_res = match (&tensor_store, &query_tensor) {
                (Some(store), Some(qt)) => run_dense_top_k(
                    ctx,
                    store,
                    dense_key_id,
                    is_edge,
                    metric,
                    qt,
                    candidate_k,
                    &filter,
                ),
                _ => Ok(Vec::new()),
            };
            (sparse_res, dense_res)
        };

        let sparse_hits = sparse_hits_res?;
        let dense_hits = dense_hits_res?;

        // Exact dense score backfill for score-based fusion (Linear / DBSF) so BM25-only hits
        // receive their true dense similarity rather than 0.0.
        let mut dense_backfill: HashMap<u64, f64> = HashMap::new();
        if matches!(fusion_method, FusionMethod::Linear | FusionMethod::Dbsf)
            && let (Some(store), Some(qt)) = (&tensor_store, &query_tensor)
        {
            let dense_present: HashSet<u64> = dense_hits.iter().map(|&(_, eid)| eid).collect();
            for &(_, eid) in &sparse_hits {
                if !dense_present.contains(&eid)
                    && let Some(slot_id) = ctx.catalog.get_tensor_slot(eid, dense_key_id, is_edge)?
                    && let Some(score) = store.distance_to_slot(slot_id, metric, qt)?
                {
                    dense_backfill.insert(eid, score);
                }
            }
        }

        // And the other way (T6): dense-only hits get their exact BM25 score, so a hit that
        // also matches the text is not scored as if it did not.
        let mut sparse_backfill: HashMap<u64, f64> = HashMap::new();
        if matches!(fusion_method, FusionMethod::Linear | FusionMethod::Dbsf) {
            let sparse_present: HashSet<u64> = sparse_hits.iter().map(|&(_, eid)| eid).collect();
            let dense_only: Vec<u64> = dense_hits
                .iter()
                .map(|&(_, eid)| eid)
                .filter(|eid| !sparse_present.contains(eid))
                .collect();
            ctx.check_interrupted()?;
            sparse_backfill =
                bm25_idx.score_entities(&sparse_query, &dense_only, sparse_k1, sparse_b)?;
        }

        let fused = fuse_hybrid_results(
            &sparse_hits,
            &dense_hits,
            &sparse_backfill,
            &dense_backfill,
            metric,
            fusion_method,
            alpha,
            rrf_k,
            limit,
        );

        self.results = fused
            .into_iter()
            .map(|hit| ResolvedHybridHit {
                target: bm25_meta.target,
                sparse_property_key: bm25_meta.key_or_label.clone(),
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
                "sparse_score" => {
                    let val = item
                        .hit
                        .sparse_score
                        .map_or(Value::Null, Value::Double);
                    ctx.binding.set(var, val);
                }
                "dense_score" => {
                    let val = item
                        .hit
                        .dense_score
                        .map_or(Value::Null, Value::Double);
                    ctx.binding.set(var, val);
                }
                "match" => {
                    let prop_val = ctx
                        .catalog
                        .get_entity_property(
                            item.target,
                            item.hit.entity_id,
                            &item.sparse_property_key,
                        )?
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
        PlanNode::new("HybridSearchScan").with_details(format!("yield=[{}]", yields.join(", ")))
    }
}
