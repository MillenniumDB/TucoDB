use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, GraphSlot, LabelId, NodeId};
use crate::catalog::{NodeName, Value};
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::logical::op::{DescribeFlag, DescribeFlagKind, DescribeTarget};
use crate::query::var::Var;
use crate::storage::bplus_tree::Record;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum DescribedEntity {
    Node(NodeId),
    Edge(EdgeId),
}

/// Physical Volcano iterator for `DESCRIBE [flag ...] <fixedObj>` and
/// `MATCH ... DESCRIBE [flag ...] ?var [LIMIT n] [OFFSET m]`.
///
/// - Standalone mode (`child == None`): emits 1 row with one structured column per requested
///   section (`?labels`, `?properties`, `?outgoing`, `?incoming`), or 0 rows if the target does
///   not exist.
/// - Pipeline mode (`child == Some(_)`): streams rows from `child`, skips `NULL` / non-entity
///   values, deduplicates entities by `(NodeId | EdgeId)`, applies optional `OFFSET`/`LIMIT`
///   without describing skipped rows, and emits `[target_entity, section_0, ...]`.
#[derive(Debug)]
pub struct DescribeIter {
    child: Option<Box<dyn BindingIter>>,
    target: DescribeTarget,
    flags: Vec<DescribeFlag>,
    out_vars: Vec<Var>,
    limit: Option<u64>,
    offset: u64,
    graph_slot: Option<GraphSlot>,
    // Standalone fixed-target state
    row: Option<Vec<Value>>,
    emitted: bool,
    // Pipeline streaming state
    seen: HashSet<DescribedEntity>,
    skipped_count: u64,
    emitted_count: u64,
}

impl DescribeIter {
    pub fn new(
        child: Option<Box<dyn BindingIter>>,
        target: DescribeTarget,
        flags: Vec<DescribeFlag>,
        out_vars: Vec<Var>,
        limit: Option<u64>,
        offset: Option<u64>,
    ) -> Self {
        Self {
            child,
            target,
            flags,
            out_vars,
            limit,
            offset: offset.unwrap_or(0),
            graph_slot: None,
            row: None,
            emitted: false,
            seen: HashSet::new(),
            skipped_count: 0,
            emitted_count: 0,
        }
    }

    pub fn with_graph_slot(mut self, slot: GraphSlot) -> Self {
        self.graph_slot = Some(slot);
        self
    }

    fn describe_fixed_target(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        let unwrapped = match &self.target {
            DescribeTarget::Qualified { target, .. } => target.as_ref(),
            other => other,
        };
        match unwrapped {
            DescribeTarget::NamedNode(name) => {
                if let Some(nid) = ctx.catalog.get_node(name)? {
                    self.row = Some(Self::describe_node(&self.flags, ctx, nid, self.graph_slot)?);
                }
            }
            DescribeTarget::UintNode(id) => {
                if let Some(nid) = ctx.catalog.get_node_by_uint64(*id)? {
                    self.row = Some(Self::describe_node(&self.flags, ctx, nid, self.graph_slot)?);
                }
            }
            DescribeTarget::HexNode(hex) => {
                if let Some(nid) = ctx.catalog.get_node_by_hex(hex)? {
                    self.row = Some(Self::describe_node(&self.flags, ctx, nid, self.graph_slot)?);
                }
            }
            DescribeTarget::UuidNode(uuid) => {
                if let Some(nid) = ctx.catalog.get_node_by_uuid(uuid)? {
                    self.row = Some(Self::describe_node(&self.flags, ctx, nid, self.graph_slot)?);
                }
            }
            DescribeTarget::Edge(id) => {
                let eid = EdgeId::new(*id, ctx.graph_id);
                if let Some(label) = ctx.catalog.get_edge_label(eid)? {
                    self.row = Some(Self::describe_edge(&self.flags, ctx, eid, &label)?);
                }
            }
            DescribeTarget::Var(_) | DescribeTarget::Qualified { .. } => {}
        }
        Ok(())
    }

    fn collect_node_outgoing(
        ctx: &ExecutionContext,
        nid: NodeId,
        limit: Option<u64>,
        graph_slot: Option<GraphSlot>,
    ) -> Result<Value> {
        if limit == Some(0) {
            return Ok(Value::List(Vec::new()));
        }
        let max_items = limit.unwrap_or(u64::MAX);

        // from_to_label_edge (22B): From (6) + To (6) + Label (4) + Edge (6)
        let node_bytes = nid.to_6_bytes();
        let mut min_rec = [0u8; 22];
        min_rec[0..6].copy_from_slice(&node_bytes);
        let mut max_rec = [0u8; 22];
        max_rec[0..6].copy_from_slice(&node_bytes);
        max_rec[6..22].fill(0xFF);

        let mut out = Vec::new();
        let mut iter = ctx
            .catalog
            .from_to_label_edge
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
        for (scanned, record_res) in (&mut iter).enumerate() {
            if (scanned & 1023) == 0 {
                ctx.check_interrupted()?;
            }
            if (out.len() as u64) >= max_items {
                break;
            }
            let record = record_res?;
            let mut to_bytes = [0u8; 6];
            to_bytes.copy_from_slice(&record[6..12]);
            let mut l_bytes = [0u8; 4];
            l_bytes.copy_from_slice(&record[12..16]);
            let mut e_bytes = [0u8; 6];
            e_bytes.copy_from_slice(&record[16..22]);

            let to_id = NodeId::from_6_bytes(&to_bytes, ctx.graph_id);
            let label_id = LabelId::from_4_bytes(&l_bytes, ctx.graph_id);
            let edge_id = EdgeId::from_6_bytes(&e_bytes, ctx.graph_id);
            let label_name = ctx.catalog.get_label_name(label_id).unwrap_or_default();

            let mut entry = BTreeMap::new();
            let edge_val = match graph_slot {
                Some(slot) => Value::ScopedEdge(slot, edge_id),
                None => Value::Edge(edge_id),
            };
            let to_val = match graph_slot {
                Some(_) => {
                    let name = ctx
                        .catalog
                        .get_node_name_typed(to_id)?
                        .unwrap_or(NodeName::Uint64(to_id.id));
                    Value::NodeName(Arc::new(name))
                }
                None => Value::Node(to_id),
            };
            entry.insert("edge".to_string(), edge_val);
            entry.insert("label".to_string(), Value::string(label_name));
            entry.insert("to".to_string(), to_val);
            out.push(Value::Dict(entry));
        }
        Ok(Value::List(out))
    }

    fn collect_node_incoming(
        ctx: &ExecutionContext,
        nid: NodeId,
        limit: Option<u64>,
        graph_slot: Option<GraphSlot>,
    ) -> Result<Value> {
        if limit == Some(0) {
            return Ok(Value::List(Vec::new()));
        }
        let max_items = limit.unwrap_or(u64::MAX);

        // to_label_from_edge (22B): To (6) + Label (4) + From (6) + Edge (6)
        let node_bytes = nid.to_6_bytes();
        let mut min_rec = [0u8; 22];
        min_rec[0..6].copy_from_slice(&node_bytes);
        let mut max_rec = [0u8; 22];
        max_rec[0..6].copy_from_slice(&node_bytes);
        max_rec[6..22].fill(0xFF);

        let mut out = Vec::new();
        let mut iter = ctx
            .catalog
            .to_label_from_edge
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
        for (scanned, record_res) in (&mut iter).enumerate() {
            if (scanned & 1023) == 0 {
                ctx.check_interrupted()?;
            }
            if (out.len() as u64) >= max_items {
                break;
            }
            let record = record_res?;
            let mut l_bytes = [0u8; 4];
            l_bytes.copy_from_slice(&record[6..10]);
            let mut from_bytes = [0u8; 6];
            from_bytes.copy_from_slice(&record[10..16]);
            let mut e_bytes = [0u8; 6];
            e_bytes.copy_from_slice(&record[16..22]);

            let label_id = LabelId::from_4_bytes(&l_bytes, ctx.graph_id);
            let from_id = NodeId::from_6_bytes(&from_bytes, ctx.graph_id);
            let edge_id = EdgeId::from_6_bytes(&e_bytes, ctx.graph_id);
            let label_name = ctx.catalog.get_label_name(label_id).unwrap_or_default();

            let mut entry = BTreeMap::new();
            let edge_val = match graph_slot {
                Some(slot) => Value::ScopedEdge(slot, edge_id),
                None => Value::Edge(edge_id),
            };
            let from_val = match graph_slot {
                Some(_) => {
                    let name = ctx
                        .catalog
                        .get_node_name_typed(from_id)?
                        .unwrap_or(NodeName::Uint64(from_id.id));
                    Value::NodeName(Arc::new(name))
                }
                None => Value::Node(from_id),
            };
            entry.insert("edge".to_string(), edge_val);
            entry.insert("from".to_string(), from_val);
            entry.insert("label".to_string(), Value::string(label_name));
            out.push(Value::Dict(entry));
        }
        Ok(Value::List(out))
    }

    fn describe_node(
        flags: &[DescribeFlag],
        ctx: &ExecutionContext,
        nid: NodeId,
        graph_slot: Option<GraphSlot>,
    ) -> Result<Vec<Value>> {
        let mut values = Vec::with_capacity(flags.len());
        for flag in flags {
            ctx.check_interrupted()?;
            let val = match flag.kind {
                DescribeFlagKind::Labels => {
                    if flag.limit == Some(0) {
                        Value::List(Vec::new())
                    } else {
                        let mut labels = ctx.catalog.get_node_labels(nid)?;
                        if let Some(lim) = flag.limit {
                            labels.truncate(lim.min(usize::MAX as u64) as usize);
                        }
                        Value::List(labels.into_iter().map(Value::string).collect())
                    }
                }
                DescribeFlagKind::Properties => {
                    if flag.limit == Some(0) {
                        Value::Dict(BTreeMap::new())
                    } else {
                        let props = ctx.catalog.get_node_properties(nid)?;
                        let props = match flag.limit {
                            Some(lim) => props
                                .into_iter()
                                .take(lim.min(usize::MAX as u64) as usize)
                                .collect(),
                            None => props,
                        };
                        Value::Dict(props)
                    }
                }
                DescribeFlagKind::Outgoing => {
                    Self::collect_node_outgoing(ctx, nid, flag.limit, graph_slot)?
                }
                DescribeFlagKind::Incoming => {
                    Self::collect_node_incoming(ctx, nid, flag.limit, graph_slot)?
                }
            };
            values.push(val);
        }
        Ok(values)
    }

    fn describe_edge(
        flags: &[DescribeFlag],
        ctx: &ExecutionContext,
        eid: EdgeId,
        label: &str,
    ) -> Result<Vec<Value>> {
        let mut values = Vec::with_capacity(flags.len());
        for flag in flags {
            ctx.check_interrupted()?;
            let val = match flag.kind {
                DescribeFlagKind::Labels => {
                    if flag.limit == Some(0) {
                        Value::List(Vec::new())
                    } else {
                        Value::List(vec![Value::string(label)])
                    }
                }
                DescribeFlagKind::Properties => {
                    if flag.limit == Some(0) {
                        Value::Dict(BTreeMap::new())
                    } else {
                        let props = ctx.catalog.get_edge_properties(eid)?;
                        let props = match flag.limit {
                            Some(lim) => props
                                .into_iter()
                                .take(lim.min(usize::MAX as u64) as usize)
                                .collect(),
                            None => props,
                        };
                        Value::Dict(props)
                    }
                }
                DescribeFlagKind::Outgoing | DescribeFlagKind::Incoming => Value::List(Vec::new()),
            };
            values.push(val);
        }
        Ok(values)
    }
}

impl BindingIter for DescribeIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.row = None;
        self.emitted = false;
        self.seen.clear();
        self.skipped_count = 0;
        self.emitted_count = 0;

        if let Some(child) = self.child.as_mut() {
            return child.begin(ctx);
        }

        if let Some(slot) = self.graph_slot {
            let target_cat = ctx.catalog_for(slot).cloned().ok_or_else(|| {
                DatabaseError::QueryExecution(format!(
                    "Graph slot {} is not attached to ExecutionContext",
                    slot.0
                ))
            })?;
            let prev_gid = std::mem::replace(&mut ctx.graph_id, target_cat.graph_id);
            let prev_cat = std::mem::replace(&mut ctx.catalog, target_cat);
            let res = self.describe_fixed_target(ctx);
            ctx.catalog = prev_cat;
            ctx.graph_id = prev_gid;
            res?;
        } else {
            self.describe_fixed_target(ctx)?;
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if let Some(child) = self.child.as_mut() {
            let target_var = match &self.target {
                DescribeTarget::Var(v) => v.clone(),
                DescribeTarget::Qualified { target, .. } => match target.as_ref() {
                    DescribeTarget::Var(v) => v.clone(),
                    _ => return Ok(false),
                },
                _ => return Ok(false),
            };

            loop {
                if let Some(lim) = self.limit
                    && self.emitted_count >= lim
                {
                    return Ok(false);
                }
                if !child.next(ctx)? {
                    return Ok(false);
                }
                ctx.check_interrupted()?;

                let target_val = ctx.binding.get(&target_var).clone();
                let swapped = if let Some(slot) = self.graph_slot {
                    let target_cat = ctx.catalog_for(slot).cloned().ok_or_else(|| {
                        DatabaseError::QueryExecution(format!(
                            "Graph slot {} is not attached to ExecutionContext",
                            slot.0
                        ))
                    })?;
                    let prev_gid = std::mem::replace(&mut ctx.graph_id, target_cat.graph_id);
                    let prev_cat = std::mem::replace(&mut ctx.catalog, target_cat);
                    Some((prev_cat, prev_gid))
                } else {
                    None
                };

                let resolved_entity = match &target_val {
                    Value::Node(nid) => Some(DescribedEntity::Node(*nid)),
                    Value::NodeName(name) => ctx
                        .catalog
                        .get_node_by_name(name)?
                        .map(DescribedEntity::Node),
                    Value::Edge(eid) => Some(DescribedEntity::Edge(*eid)),
                    Value::ScopedEdge(eslot, eid)
                        if self.graph_slot.is_none_or(|s| s == *eslot) =>
                    {
                        Some(DescribedEntity::Edge(*eid))
                    }
                    _ => None,
                };

                let section_result = match resolved_entity {
                    Some(DescribedEntity::Node(nid)) => {
                        if !self.seen.insert(DescribedEntity::Node(nid)) {
                            None
                        } else if self.skipped_count < self.offset {
                            self.skipped_count += 1;
                            None
                        } else {
                            Some(Self::describe_node(&self.flags, ctx, nid, self.graph_slot))
                        }
                    }
                    Some(DescribedEntity::Edge(eid)) => {
                        if !self.seen.insert(DescribedEntity::Edge(eid)) {
                            None
                        } else {
                            match ctx.catalog.get_edge_label(eid) {
                                Ok(Some(label)) => {
                                    if self.skipped_count < self.offset {
                                        self.skipped_count += 1;
                                        None
                                    } else {
                                        Some(Self::describe_edge(&self.flags, ctx, eid, &label))
                                    }
                                }
                                Ok(None) => None,
                                Err(e) => Some(Err(e)),
                            }
                        }
                    }
                    None => None,
                };

                if let Some((prev_cat, prev_gid)) = swapped {
                    ctx.catalog = prev_cat;
                    ctx.graph_id = prev_gid;
                }

                if let Some(res) = section_result {
                    let section_vals = res?;
                    let emit_target = match target_val {
                        Value::NodeName(_) | Value::ScopedEdge(_, _) => target_val,
                        _ => match resolved_entity.unwrap() {
                            DescribedEntity::Node(nid) => Value::Node(nid),
                            DescribedEntity::Edge(eid) => Value::Edge(eid),
                        },
                    };
                    ctx.binding.set(&self.out_vars[0], emit_target);
                    for (var, val) in self.out_vars[1..].iter().zip(section_vals) {
                        ctx.binding.set(var, val);
                    }
                    self.emitted_count += 1;
                    return Ok(true);
                }
            }
        }

        if self.emitted {
            return Ok(false);
        }
        let Some(ref values) = self.row else {
            return Ok(false);
        };
        self.emitted = true;
        for (var, val) in self.out_vars.iter().zip(values.iter()) {
            ctx.binding.set(var, val.clone());
        }
        Ok(true)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        if let Some(child) = self.child.as_mut() {
            child.assign_nulls(ctx);
        }
        for var in &self.out_vars {
            ctx.binding.set(var, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let flags: Vec<String> = self.flags.iter().map(ToString::to_string).collect();
        let mut details = format!("target={}, flags=[{}]", self.target, flags.join(", "));
        if let Some(lim) = self.limit {
            details.push_str(&format!(", limit={}", lim));
        }
        if self.offset > 0 {
            details.push_str(&format!(", offset={}", self.offset));
        }
        let mut node = PlanNode::new("Describe").with_details(details);
        if let Some(child) = &self.child {
            node = node.with_child(child.explain());
        }
        node
    }
}
