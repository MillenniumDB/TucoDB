use std::sync::Arc;

use crate::catalog::ids::{KeyId, LabelId, NodeId};
use crate::catalog::{GraphCatalog, Value, ValueDiskType};
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::{OperatorKind, PlanNode};
use crate::query::var::Var;
use crate::storage::bplus_tree::{BptIter, BptRevIter, Record};

enum OrderedCursor {
    Asc(BptIter<19>),
    Desc(BptRevIter<19>),
    /// Fallback when `DESC` scan exhausts non-null entries before reaching `offset + limit`
    /// on a sparse property (emits remaining matching nodes with `Value::Null`).
    DescNullTail(BptIter<10>),
    /// Fallback when `DESC` has no labels and needs to emit `Null` nodes from `node_name`.
    DescNullAllNodes(BptIter<15>),
    Fallback,
    Done,
}

/// Which path the last `begin()` took, for `EXPLAIN ANALYZE` (E4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanPath {
    NotStarted,
    Index,
    /// The index order could not be used; the reason, for the plan.
    Fallback(&'static str),
}

/// Index-ordered scan over `key_value_node` (`KeyId + Value + NodeId`) that eliminates
/// full-table materialization and sorting for single-node `ORDER BY ?n.prop [ASC|DESC] [LIMIT K]`.
///
/// Automatically verifies at `begin()` time that:
/// 1. All records under `key_id` share a single order-preserving disk tag
///    (`Integer`, `Double` finite, `DateTime`, or `StrInl`), and
/// 2. `Null` ordering semantics are preserved (`ASC` requires all nodes to have `key_id`;
///    `DESC` emits non-null values first and streams any missing `Null` nodes only if needed).
///
/// Whenever preconditions do not hold (e.g., `StrExt`, mixed `Int`+`Double`, or `ASC` with
/// missing properties), it delegates seamlessly to its `fallback` (`TopK` / `OrderBy`) child.
pub struct OrderedPropertyScan {
    catalog: Arc<GraphCatalog>,
    node_var: Var,
    prop_var: Var,
    key_id: KeyId,
    key_name: String,
    required_labels: Vec<LabelId>,
    check_labels: Vec<LabelId>,
    ascending: bool,
    offset: usize,
    limit: usize,
    fallback: Box<dyn BindingIter>,
    cursor: OrderedCursor,
    skipped: usize,
    emitted: usize,
    sparse_desc: bool,
    path: ScanPath,
}

impl std::fmt::Debug for OrderedPropertyScan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrderedPropertyScan")
            .field("node_var", &self.node_var)
            .field("prop_var", &self.prop_var)
            .field("key_id", &self.key_id)
            .field("ascending", &self.ascending)
            .field("offset", &self.offset)
            .field("limit", &self.limit)
            .finish()
    }
}

impl OrderedPropertyScan {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        catalog: Arc<GraphCatalog>,
        node_var: Var,
        prop_var: Var,
        key_id: KeyId,
        key_name: String,
        required_labels: Vec<LabelId>,
        ascending: bool,
        offset: usize,
        limit: usize,
        fallback: Box<dyn BindingIter>,
    ) -> Self {
        Self {
            catalog,
            node_var,
            prop_var,
            key_id,
            key_name,
            required_labels,
            check_labels: Vec::new(),
            ascending,
            offset,
            limit,
            fallback,
            cursor: OrderedCursor::Done,
            skipped: 0,
            emitted: 0,
            sparse_desc: false,
            path: ScanPath::NotStarted,
        }
    }

    /// Switches to the fallback child for `reason`.
    fn fall_back(&mut self, ctx: &mut ExecutionContext, reason: &'static str) -> Result<()> {
        self.cursor = OrderedCursor::Fallback;
        self.path = ScanPath::Fallback(reason);
        self.fallback.begin(ctx)
    }

    fn key_bounds(&self) -> (Record<19>, Record<19>) {
        let kb = self.key_id.to_4_bytes();
        let mut min_b = [0x00u8; 19];
        let mut max_b = [0xFFu8; 19];
        min_b[0..4].copy_from_slice(&kb);
        max_b[0..4].copy_from_slice(&kb);
        (Record::new(min_b), Record::new(max_b))
    }

    fn node_matches_labels(&self, node_id: NodeId) -> Result<bool> {
        if self.check_labels.is_empty() {
            return Ok(true);
        }
        let nb = node_id.to_6_bytes();
        for &lid in &self.check_labels {
            let mut rec = [0u8; 10];
            rec[0..6].copy_from_slice(&nb);
            rec[6..10].copy_from_slice(&lid.to_4_bytes());
            let r = Record::new(rec);
            if self.catalog.node_label.get_range(&r, &r)?.peek()?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn node_has_key(&self, node_id: NodeId) -> Result<bool> {
        let nb = node_id.to_6_bytes();
        let kb = self.key_id.to_4_bytes();
        let mut min_b = [0x00u8; 19];
        let mut max_b = [0xFFu8; 19];
        min_b[0..6].copy_from_slice(&nb);
        min_b[6..10].copy_from_slice(&kb);
        max_b[0..6].copy_from_slice(&nb);
        max_b[6..10].copy_from_slice(&kb);
        Ok(self
            .catalog
            .node_key_value
            .get_range(&Record::new(min_b), &Record::new(max_b))?
            .peek()?
            .is_some())
    }

    fn start_desc_null_tail(&mut self) -> Result<()> {
        if let Some(&first_lbl) = self.required_labels.first() {
            let lb = first_lbl.to_4_bytes();
            let mut min_b = [0x00u8; 10];
            let mut max_b = [0xFFu8; 10];
            min_b[0..4].copy_from_slice(&lb);
            max_b[0..4].copy_from_slice(&lb);
            let it = self
                .catalog
                .label_node
                .get_range(&Record::new(min_b), &Record::new(max_b))?;
            self.cursor = OrderedCursor::DescNullTail(it);
        } else {
            let it = self
                .catalog
                .node_name
                .get_range(&Record::zero(), &Record::max_value())?;
            self.cursor = OrderedCursor::DescNullAllNodes(it);
        }
        Ok(())
    }
}

impl BindingIter for OrderedPropertyScan {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.skipped = 0;
        self.emitted = 0;
        self.sparse_desc = false;

        if self.limit == 0 {
            self.cursor = OrderedCursor::Done;
            self.path = ScanPath::Index;
            return Ok(());
        }

        let total_nodes = self.catalog.node_count_estimation();
        let nodes_with_key = self.catalog.nodes_with_key_count(self.key_id);

        // In MQL's Value::partial_cmp, `Null < everything`. For ASC, Null sorts first, so
        // only use the index scan when every node in the database has `key_id`.
        if self.ascending && nodes_with_key < total_nodes {
            return self.fall_back(ctx, "ASC with nodes missing the key");
        }

        // Skip checking any label that covers every node in the database
        self.check_labels.clear();
        for &lid in &self.required_labels {
            if self.catalog.nodes_with_label_count(lid) < total_nodes {
                self.check_labels.push(lid);
            }
        }

        // For unbounded ORDER BY (`limit == usize::MAX`), avoid N random `node_label` point
        // probes when selective labels must be checked per row.
        if self.limit == usize::MAX && !self.check_labels.is_empty() {
            return self.fall_back(ctx, "no LIMIT with selective labels");
        }

        // Probe first and last record in `key_value_node` for `key_id` (2 O(log N) probes)
        // to verify a single order-preserving ValueDiskType tag.
        let (kmin, kmax) = self.key_bounds();
        let first_rec = self.catalog.key_value_node.get_range(&kmin, &kmax)?.peek()?;
        let last_rec = self
            .catalog
            .key_value_node
            .get_range_rev(&kmin, &kmax)?
            .next_record()?;

        let (Some(first), Some(last)) = (first_rec, last_rec) else {
            return self.fall_back(ctx, "no values for the key");
        };

        let tag0 = first[4];
        let tag1 = last[4];
        let supported_tag = tag0 == tag1
            && matches!(
                ValueDiskType::try_from(tag0),
                Ok(ValueDiskType::Integer
                    | ValueDiskType::Double
                    | ValueDiskType::DateTime
                    | ValueDiskType::StrInl)
            );

        if !supported_tag {
            return self.fall_back(ctx, "values of mixed or unordered types");
        }

        // Reject NaN doubles (would sort at end in raw bytes, whereas partial_cmp treats NaN specially)
        if tag0 == ValueDiskType::Double as u8 {
            let mut v0 = [0u8; 8];
            let mut v1 = [0u8; 8];
            v0.copy_from_slice(&first[5..13]);
            v1.copy_from_slice(&last[5..13]);
            if Value::decode_sortable_f64(v0).is_nan() || Value::decode_sortable_f64(v1).is_nan() {
                return self.fall_back(ctx, "NaN values");
            }
        }

        self.sparse_desc = !self.ascending && nodes_with_key < total_nodes;
        self.path = ScanPath::Index;
        self.cursor = if self.ascending {
            OrderedCursor::Asc(self.catalog.key_value_node.get_range(&kmin, &kmax)?)
        } else {
            OrderedCursor::Desc(self.catalog.key_value_node.get_range_rev(&kmin, &kmax)?)
        };
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if matches!(self.cursor, OrderedCursor::Fallback) {
            return self.fallback.next(ctx);
        }

        while self.emitted < self.limit {
            ctx.check_interrupted()?;

            enum Step {
                ValueRow(Record<19>),
                NullRow(NodeId),
                SwitchToNullTail,
                Done,
            }

            let step = match &mut self.cursor {
                OrderedCursor::Asc(it) => match it.next() {
                    Some(Ok(rec)) => Step::ValueRow(rec),
                    Some(Err(e)) => return Err(e),
                    None => Step::Done,
                },
                OrderedCursor::Desc(it) => match it.next_record()? {
                    Some(rec) => Step::ValueRow(rec),
                    None => {
                        if self.sparse_desc {
                            Step::SwitchToNullTail
                        } else {
                            Step::Done
                        }
                    }
                },
                OrderedCursor::DescNullTail(it) => match it.next() {
                    Some(Ok(rec)) => {
                        let mut nb = [0u8; 6];
                        nb.copy_from_slice(&rec[4..10]);
                        Step::NullRow(NodeId::from_6_bytes(&nb, self.catalog.graph_id))
                    }
                    Some(Err(e)) => return Err(e),
                    None => Step::Done,
                },
                OrderedCursor::DescNullAllNodes(it) => match it.next() {
                    Some(Ok(rec)) => {
                        let mut nb = [0u8; 6];
                        nb.copy_from_slice(&rec[0..6]);
                        Step::NullRow(NodeId::from_6_bytes(&nb, self.catalog.graph_id))
                    }
                    Some(Err(e)) => return Err(e),
                    None => Step::Done,
                },
                OrderedCursor::Done | OrderedCursor::Fallback => Step::Done,
            };

            match step {
                Step::ValueRow(rec) => {
                    let mut nb = [0u8; 6];
                    nb.copy_from_slice(&rec[13..19]);
                    let node_id = NodeId::from_6_bytes(&nb, self.catalog.graph_id);
                    if !self.node_matches_labels(node_id)? {
                        continue;
                    }
                    if self.skipped < self.offset {
                        self.skipped += 1;
                        continue;
                    }
                    let mut vb = [0u8; 9];
                    vb.copy_from_slice(&rec[4..13]);
                    let val =
                        self.catalog
                            .decode_property_value(self.key_id, false, &Record::new(vb))?;
                    ctx.binding.set(&self.node_var, Value::Node(node_id));
                    ctx.binding.set(&self.prop_var, val);
                    self.emitted += 1;
                    return Ok(true);
                }
                Step::NullRow(node_id) => {
                    if !self.node_matches_labels(node_id)? || self.node_has_key(node_id)? {
                        continue;
                    }
                    if self.skipped < self.offset {
                        self.skipped += 1;
                        continue;
                    }
                    ctx.binding.set(&self.node_var, Value::Node(node_id));
                    ctx.binding.set(&self.prop_var, Value::Null);
                    self.emitted += 1;
                    return Ok(true);
                }
                Step::SwitchToNullTail => {
                    self.sparse_desc = false;
                    self.start_desc_null_tail()?;
                }
                Step::Done => {
                    self.cursor = OrderedCursor::Done;
                    return Ok(false);
                }
            }
        }

        self.cursor = OrderedCursor::Done;
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        ctx.binding.set(&self.node_var, Value::Null);
        ctx.binding.set(&self.prop_var, Value::Null);
    }

    fn explain(&self) -> PlanNode {
        let dir = if self.ascending { "ASC" } else { "DESC" };
        let limit_str = if self.limit == usize::MAX {
            "unbounded".to_string()
        } else {
            format!("limit={}, offset={}", self.limit, self.offset)
        };
        // The fallback is always part of the plan: whether it runs is only known at `begin()`
        // (E4). After execution the scan says which path ran; the fallback child carries its
        // own statistics, so its time is not counted as the scan's.
        let path = match self.path {
            ScanPath::NotStarted => " | fallback if the index order cannot be used".to_string(),
            ScanPath::Index => " | used: index order".to_string(),
            ScanPath::Fallback(reason) => format!(" | used: fallback ({reason})"),
        };
        PlanNode::new("OrderedPropertyScan")
            .with_details(format!(
                "key_value_node: {}.{} {} | {}{}",
                self.node_var, self.key_name, dir, limit_str, path
            ))
            .with_kind(OperatorKind::IndexScan)
            .with_child(self.fallback.explain())
    }
}
