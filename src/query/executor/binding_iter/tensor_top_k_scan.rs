use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::catalog::ids::{LabelId, NodeId};
use crate::catalog::tensor::{DistanceMetric, QueryTensor};
use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::expr::{BindingExpr, TensorQueryArg};
use crate::query::var::Var;
use crate::storage::bplus_tree::Record;

#[derive(Debug, Clone, Copy)]
struct LocalHeapItem {
    score: f64,
    entity_id: u64,
    ascending: bool,
}

impl PartialEq for LocalHeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.score.to_bits() == other.score.to_bits() && self.entity_id == other.entity_id
    }
}

impl Eq for LocalHeapItem {}

impl PartialOrd for LocalHeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LocalHeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        let ord = self
            .score
            .total_cmp(&other.score)
            .then_with(|| self.entity_id.cmp(&other.entity_id));
        if self.ascending { ord } else { ord.reverse() }
    }
}

/// Fast physical operator for single-node tensor similarity TopK queries such as:
/// `LET ?q = art101811 MATCH (?a :AcademicArticle) LET ?d = COSINE_DISTANCE(?q.emb, ?a.emb) ORDER BY ?d LIMIT 100`.
///
/// Automatically chooses between:
/// - Parallel multi-core contiguous `.vec` scan with an L1-cache label bitset (for broad scans), or
/// - Selective `LabelNode -> NodeKeyValue -> distance_to_slot` lookup (for highly selective labels).
///
/// In both paths, zero full-vector `Vec<f32>`/`Vec<f64>` heap allocations are made per candidate.
#[derive(Debug)]
pub struct TensorTopKScan {
    pre_lets: Vec<(Var, Box<dyn BindingExpr>)>,
    target_var: Var,
    dist_var: Option<Var>,
    key_name: String,
    required_label_names: Vec<String>,
    metric: DistanceMetric,
    query_arg: TensorQueryArg,
    ascending: bool,
    offset: usize,
    limit: usize,

    results: Vec<(f64, u64)>,
    pos: usize,
}

impl TensorTopKScan {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pre_lets: Vec<(Var, Box<dyn BindingExpr>)>,
        target_var: Var,
        dist_var: Option<Var>,
        key_name: impl Into<String>,
        required_label_names: Vec<String>,
        metric: DistanceMetric,
        query_arg: TensorQueryArg,
        ascending: bool,
        offset: usize,
        limit: usize,
    ) -> Self {
        Self {
            pre_lets,
            target_var,
            dist_var,
            key_name: key_name.into(),
            required_label_names,
            metric,
            query_arg,
            ascending,
            offset,
            limit,
            results: Vec::new(),
            pos: 0,
        }
    }

    fn resolve_query_tensor(&self, ctx: &ExecutionContext) -> Result<Option<QueryTensor>> {
        match &self.query_arg {
            TensorQueryArg::Expr(expr) => {
                let val = expr.eval(ctx)?;
                Ok(QueryTensor::from_value(&val))
            }
            TensorQueryArg::Property {
                entity_var,
                key_name,
            } => {
                let (eid, is_edge) = match ctx.binding.get(entity_var) {
                    Value::Node(nid) => (nid.id, false),
                    Value::Edge(eid) => (eid.id, true),
                    _ => return Ok(None),
                };
                let kid = ctx.catalog.get_key_id(key_name);
                if !kid.is_valid() {
                    return Ok(None);
                }
                let Some(store) = ctx.catalog.get_tensor_store(kid, is_edge)? else {
                    return Ok(None);
                };
                let Some(slot) = ctx.catalog.get_tensor_slot(eid, kid, is_edge)? else {
                    return Ok(None);
                };
                let val = store.read_value(slot)?;
                Ok(QueryTensor::from_value(&val))
            }
        }
    }

    fn collect_label_node_ids(ctx: &ExecutionContext, label_id: LabelId) -> Result<Vec<u64>> {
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
            let rec = rec_res?;
            let nid = NodeId::from_6_bytes(rec[4..10].try_into().unwrap(), ctx.graph_id);
            ids.push(nid.id);
        }
        Ok(ids)
    }
}

fn intersect_sorted(a: &[u64], b: &[u64]) -> Vec<u64> {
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

impl BindingIter for TensorTopKScan {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.results.clear();
        self.pos = 0;

        // 1. Evaluate pre-MATCH LET bindings (e.g., `LET ?fixedArticle = art101811`)
        for (var, expr) in &self.pre_lets {
            let val = expr.eval(ctx)?;
            ctx.binding.set(var, val.into_owned());
        }

        let top_n = self.offset.saturating_add(self.limit);
        if top_n == 0 {
            return Ok(());
        }

        // 2. Resolve key & sidecar tensor store
        let key_id = ctx.catalog.get_key_id(&self.key_name);
        if !key_id.is_valid() {
            return Ok(());
        }
        let Some(store) = ctx.catalog.get_tensor_store(key_id, false)? else {
            return Ok(());
        };

        // 3. Resolve query tensor once
        let Some(query_tensor) = self.resolve_query_tensor(ctx)? else {
            return Ok(());
        };
        if query_tensor.dtype() != store.dtype || query_tensor.dim() != store.dim as usize {
            return Ok(());
        }
        if self.metric == DistanceMetric::Cosine && query_tensor.norm() == 0.0 {
            return Ok(());
        }

        // 4. Resolve required node labels (if any)
        let mut label_ids = Vec::with_capacity(self.required_label_names.len());
        for lname in &self.required_label_names {
            let lid = ctx.catalog.get_label_id(lname);
            if !lid.is_valid() {
                return Ok(());
            }
            label_ids.push(lid);
        }

        let raw_hits = if label_ids.is_empty() {
            store.parallel_top_k_scan(self.metric, &query_tensor, top_n, self.ascending, |_| true)?
        } else {
            // Sort by estimated label cardinality so intersection starts with the smallest set
            label_ids.sort_by_key(|&lid| ctx.catalog.nodes_with_label_count(lid));
            let mut candidates = Self::collect_label_node_ids(ctx, label_ids[0])?;
            for &lid in &label_ids[1..] {
                if candidates.is_empty() {
                    return Ok(());
                }
                let next_ids = Self::collect_label_node_ids(ctx, lid)?;
                candidates = intersect_sorted(&candidates, &next_ids);
            }
            if candidates.is_empty() {
                return Ok(());
            }

            let total_slots = store.slot_count() as usize;
            // Cost-based split: selective label -> direct slot probes; broad label -> parallel sequential scan
            if candidates.len().saturating_mul(16) < total_slots {
                let mut heap: BinaryHeap<LocalHeapItem> =
                    BinaryHeap::with_capacity(top_n.min(1024) + 1);
                for &nid in &candidates {
                    ctx.check_interrupted()?;
                    if let Some(slot_id) = ctx.catalog.get_tensor_slot(nid, key_id, false)?
                        && let Some(score) =
                            store.distance_to_slot(slot_id, self.metric, &query_tensor)?
                    {
                        let item = LocalHeapItem {
                            score,
                            entity_id: nid,
                            ascending: self.ascending,
                        };
                        if heap.len() < top_n {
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
                items
                    .into_iter()
                    .map(|it| (it.score, it.entity_id))
                    .collect()
            } else {
                // Build compact bitset when node IDs fit in <= 2 MB (<= 16M node IDs), else binary search
                let max_id = *candidates.last().unwrap_or(&0);
                if max_id < 16_777_216 {
                    let words = (max_id as usize / 64) + 1;
                    let mut bitset = vec![0u64; words];
                    for &id in &candidates {
                        bitset[(id as usize) >> 6] |= 1u64 << (id & 63);
                    }
                    store.parallel_top_k_scan(
                        self.metric,
                        &query_tensor,
                        top_n,
                        self.ascending,
                        |eid| {
                            let idx = (eid as usize) >> 6;
                            idx < bitset.len() && ((bitset[idx] >> (eid & 63)) & 1) != 0
                        },
                    )?
                } else {
                    store.parallel_top_k_scan(
                        self.metric,
                        &query_tensor,
                        top_n,
                        self.ascending,
                        |eid| candidates.binary_search(&eid).is_ok(),
                    )?
                }
            }
        };

        if self.offset < raw_hits.len() {
            self.results = raw_hits.into_iter().skip(self.offset).collect();
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.pos >= self.results.len() {
            return Ok(false);
        }
        let (score, nid) = self.results[self.pos];
        self.pos += 1;

        ctx.binding
            .set(&self.target_var, Value::Node(NodeId::new(nid, ctx.graph_id)));
        if let Some(dv) = &self.dist_var {
            ctx.binding.set(dv, Value::Double(score));
        }
        Ok(true)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        ctx.binding.set(&self.target_var, Value::Null);
        if let Some(dv) = &self.dist_var {
            ctx.binding.set(dv, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let labels_str = if self.required_label_names.is_empty() {
            String::new()
        } else {
            format!(
                " :{}",
                self.required_label_names.join(" :")
            )
        };
        let dir = if self.ascending { "ASC" } else { "DESC" };
        let details = format!(
            "{}({}, {}.{}{} {}) LIMIT {} OFFSET {}",
            self.metric,
            self.query_arg,
            self.target_var,
            self.key_name,
            labels_str,
            dir,
            self.limit,
            self.offset
        );
        PlanNode::new("TensorTopKScan").with_details(details)
    }
}
