use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, KeyId, NodeId};
use crate::catalog::stats::IndexTarget;
use crate::catalog::tensor::{DistanceMetric, QueryTensor};
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::executor::binding_iter::bm25_search_scan::resolve_entity_filter;
use crate::query::explain::PlanNode;
use crate::query::expr::BindingExpr;
use crate::query::procedures::CallArgs;
use crate::query::var::Var;
use crate::storage::sparse_search::{
    EntityFilter, FusionMethod, HybridSearchHit, MIN_HYBRID_CANDIDATES, fuse_hybrid_results,
    parse_distance_metric,
};
use crate::storage::tensor_store::{TensorFileStore, top_k_scan};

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

/// Physical Volcano iterator for `CALL HYBRID_SEARCH(...) YIELD ...`.
#[derive(Debug)]
pub struct HybridSearchScan {
    args: CallArgs<Box<dyn BindingExpr>>,
    /// Pairs of `(canonical_slot_name, target_var)`: `"object"`, `"score"`, `"sparse_score"`, `"dense_score"`, `"match"`.
    yield_vars: Vec<(String, Var)>,
    results: Vec<ResolvedHybridHit>,
    cursor: usize,
}

impl HybridSearchScan {
    pub fn new(args: CallArgs<Box<dyn BindingExpr>>, yield_vars: Vec<(String, Var)>) -> Self {
        Self {
            args,
            yield_vars,
            results: Vec::new(),
            cursor: 0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_dense_top_k(
    ctx: &ExecutionContext,
    stores: &[Arc<TensorFileStore>],
    key_id: KeyId,
    is_edge: bool,
    metric: DistanceMetric,
    query: &QueryTensor,
    candidate_k: usize,
    filter: &EntityFilter,
) -> Result<Vec<(f64, u64)>> {
    let ascending = metric.is_distance();
    let total_slots: usize = stores.iter().map(|s| s.slot_count() as usize).sum();

    // Selective candidate list fast path: direct slot probes instead of scanning `.vec`
    if let Some(ids) = filter.selective_ids()
        && ids.len().saturating_mul(16) < total_slots
    {
        let mut heap: BinaryHeap<DenseHeapItem> =
            BinaryHeap::with_capacity(candidate_k.min(1024) + 1);
        for &eid in ids {
            ctx.check_interrupted()?;
            if let Some((store, slot_id)) = ctx.catalog.get_tensor_slot(eid, key_id, is_edge)?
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

    top_k_scan(stores, metric, query, candidate_k, ascending, |eid| {
        filter.contains(eid)
    })
}

impl BindingIter for HybridSearchScan {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.results.clear();
        self.cursor = 0;

        let args = self.args.evaluate(ctx)?;
        let sparse_index_name = args.string("sparse_index");
        let sparse_query = args.string("sparse_query");
        let dense_property = args.string("dense_property");
        let query_tensor = QueryTensor::new(args.tensor("dense_query").clone());

        let metric_name = args.string("dense_metric");
        let metric = parse_distance_metric(metric_name).ok_or_else(|| {
            DatabaseError::QueryExecution(format!(
                "Invalid HYBRID_SEARCH dense_metric \"{}\". Expected one of: cosine, cosine_similarity, euclidean, manhattan, dot_product",
                metric_name
            ))
        })?;

        let fusion_name = args.string("fusion");
        let fusion_method = FusionMethod::from_option_str(fusion_name).ok_or_else(|| {
            DatabaseError::QueryExecution(format!(
                "Invalid HYBRID_SEARCH fusion \"{}\". Expected one of: rrf, linear, dbsf",
                fusion_name
            ))
        })?;

        let alpha = args.number("alpha");
        if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
            return Err(DatabaseError::QueryExecution(format!(
                "HYBRID_SEARCH alpha must be in [0.0, 1.0], got {}",
                alpha
            )));
        }

        let rrf_k = args.number("rrf_k");
        if !rrf_k.is_finite() || rrf_k <= 0.0 {
            return Err(DatabaseError::QueryExecution(format!(
                "HYBRID_SEARCH rrf_k must be > 0.0, got {}",
                rrf_k
            )));
        }

        let limit = args.uint("limit");
        if limit == 0 {
            return Ok(());
        }

        let oversample = args.uint("oversample").max(1);
        let candidate_k = limit
            .saturating_mul(oversample)
            .max(MIN_HYBRID_CANDIDATES);

        let sparse_k1 = args.opt_number("sparse_k1");
        let sparse_b = args.opt_number("sparse_b");

        // Resolve BM25 index & target side (node vs edge)
        let Some((bm25_meta, bm25_idx)) = ctx.catalog.get_bm25_index(sparse_index_name) else {
            return Err(DatabaseError::QueryExecution(format!(
                "BM25 index \"{}\" does not exist",
                sparse_index_name
            )));
        };
        let is_edge = bm25_meta.target == IndexTarget::EdgeProperty;

        // Resolve the stores with tensors of the query's dimension on the matching target side.
        // Entities whose tensor has another dimension have no dense score.
        let dense_key_id = ctx.catalog.get_key_id(dense_property);
        let tensor_stores =
            ctx.catalog
                .tensor_stores_of_dim(dense_key_id, query_tensor.dim(), is_edge)?;
        if tensor_stores.is_empty() {
            let stored: Vec<String> = ctx
                .catalog
                .tensor_types(dense_key_id)
                .iter()
                .filter(|m| m.slots(is_edge).0 > 0)
                .map(|m| m.ty.to_string())
                .collect();
            if !stored.is_empty() {
                return Err(DatabaseError::QueryExecution(format!(
                    "HYBRID_SEARCH dense_query tensor {} does not match the dimension of any tensor of property \"{}\" ({})",
                    query_tensor.tensor_type(),
                    dense_property,
                    stored.join(", ")
                )));
            }
        }

        // Resolve shared label filter once for both branches
        let labels = args.strings("labels");
        let Some(filter) = resolve_entity_filter(ctx, bm25_meta.target, &labels)? else {
            return Ok(());
        };

        let cancel = ctx.interruption_requested.as_ref();
        let search_sparse = || -> Result<Vec<(f64, u64)>> {
            let hits = bm25_idx.search_top_k_with_cancel(
                sparse_query,
                candidate_k,
                sparse_k1,
                sparse_b,
                &filter,
                Some(cancel),
            )?;
            Ok(hits.into_iter().map(|h| (h.score, h.entity_id)).collect())
        };
        let search_dense = || {
            run_dense_top_k(
                ctx,
                &tensor_stores,
                dense_key_id,
                is_edge,
                metric,
                &query_tensor,
                candidate_k,
                &filter,
            )
        };

        // In parallel on native targets, one after the other on single-threaded wasm32, where
        // spawning OS threads panics.
        #[cfg(not(target_arch = "wasm32"))]
        let (sparse_hits_res, dense_hits_res) = std::thread::scope(|scope| {
            let sparse = scope.spawn(search_sparse);
            let dense_res = search_dense();
            (sparse.join().expect("hybrid search sparse worker panicked"), dense_res)
        });
        #[cfg(target_arch = "wasm32")]
        let (sparse_hits_res, dense_hits_res) = (search_sparse(), search_dense());

        let sparse_hits = sparse_hits_res?;
        let dense_hits = dense_hits_res?;

        // Exact dense score backfill for score-based fusion (Linear / DBSF) so BM25-only hits
        // receive their true dense similarity rather than 0.0.
        let mut dense_backfill: HashMap<u64, f64> = HashMap::new();
        if matches!(fusion_method, FusionMethod::Linear | FusionMethod::Dbsf) {
            let dense_present: HashSet<u64> = dense_hits.iter().map(|&(_, eid)| eid).collect();
            for &(_, eid) in &sparse_hits {
                if !dense_present.contains(&eid)
                    && let Some((store, slot_id)) =
                        ctx.catalog.get_tensor_slot(eid, dense_key_id, is_edge)?
                    && let Some(score) = store.distance_to_slot(slot_id, metric, &query_tensor)?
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
                bm25_idx.score_entities(sparse_query, &dense_only, sparse_k1, sparse_b)?;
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
