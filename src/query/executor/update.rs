use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::catalog::{EdgeId, GraphCatalog, GraphSlot, IndexTarget, NodeId, NodeName, Value};
use crate::error::{DatabaseError, Result};
use crate::query::context::InterruptHook;
use crate::query::executor::binding::Binding;
use crate::query::expr::BindingExpr;
use crate::query::logical::op::Op;
use crate::query::logical::update::{DeleteTarget, InsertNodeTarget, UpdateAction};
use crate::query::optimizer::Optimizer;
use crate::query::params::Params;
use crate::query::var::{Var, VarManager};
use crate::storage::sparse_search::{Bm25Config, StopwordList};
use crate::storage::text_search::{NormalizeType, TextIndexConfig, TokenizeType};
use crate::workspace::GraphContextEntry;

/// Counters summarizing the graph mutations performed by an MQL update statement or transaction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MutationSummary {
    pub nodes_created: u64,
    pub nodes_deleted: u64,
    pub edges_created: u64,
    pub edges_deleted: u64,
    pub labels_added: u64,
    pub labels_removed: u64,
    pub properties_set: u64,
    pub properties_removed: u64,
    pub indexes_created: u64,
    pub indexes_dropped: u64,
    pub indexes_reindexed: u64,
}

impl MutationSummary {
    pub fn merge(&mut self, other: MutationSummary) {
        self.nodes_created += other.nodes_created;
        self.nodes_deleted += other.nodes_deleted;
        self.edges_created += other.edges_created;
        self.edges_deleted += other.edges_deleted;
        self.labels_added += other.labels_added;
        self.labels_removed += other.labels_removed;
        self.properties_set += other.properties_set;
        self.properties_removed += other.properties_removed;
        self.indexes_created += other.indexes_created;
        self.indexes_dropped += other.indexes_dropped;
        self.indexes_reindexed += other.indexes_reindexed;
    }

    pub fn is_empty(&self) -> bool {
        self.nodes_created == 0
            && self.nodes_deleted == 0
            && self.edges_created == 0
            && self.edges_deleted == 0
            && self.labels_added == 0
            && self.labels_removed == 0
            && self.properties_set == 0
            && self.properties_removed == 0
            && self.indexes_created == 0
            && self.indexes_dropped == 0
            && self.indexes_reindexed == 0
    }
}

impl fmt::Display for MutationSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "nodes_created={}, nodes_deleted={}, edges_created={}, edges_deleted={}, labels_added={}, labels_removed={}, properties_set={}, properties_removed={}",
            self.nodes_created,
            self.nodes_deleted,
            self.edges_created,
            self.edges_deleted,
            self.labels_added,
            self.labels_removed,
            self.properties_set,
            self.properties_removed
        )?;
        if self.indexes_created > 0 || self.indexes_dropped > 0 {
            write!(
                f,
                ", indexes_created={}, indexes_dropped={}",
                self.indexes_created, self.indexes_dropped
            )?;
        }
        if self.indexes_reindexed > 0 {
            write!(f, ", indexes_reindexed={}", self.indexes_reindexed)?;
        }
        Ok(())
    }
}

enum LoweredAction {
    InsertNode {
        target: InsertNodeTarget,
        labels: Vec<String>,
        properties: Vec<(String, Box<dyn BindingExpr>)>,
    },
    InsertEdge {
        from: InsertNodeTarget,
        to: InsertNodeTarget,
        label: String,
        edge_var: Option<Var>,
        properties: Vec<(String, Box<dyn BindingExpr>)>,
    },
    SetProperty {
        target: Var,
        key: String,
        value: Box<dyn BindingExpr>,
    },
    SetLabel {
        target: Var,
        label: String,
    },
    RemoveProperty {
        target: Var,
        key: String,
    },
    RemoveLabel {
        target: Var,
        label: String,
    },
    Delete {
        targets: Vec<DeleteTarget>,
        detach: bool,
    },
    CreateTextIndex {
        name: String,
        property: String,
        target: IndexTarget,
        normalization: NormalizeType,
        tokenization: TokenizeType,
    },
    DropTextIndex {
        name: String,
    },
    CreateBm25Index {
        name: String,
        property: String,
        target: IndexTarget,
        normalization: NormalizeType,
        tokenization: TokenizeType,
        stopwords: StopwordList,
        k1: f64,
        b: f64,
        backend: crate::storage::sparse_search::Bm25Backend,
        stemmer: crate::storage::sparse_search::StemmerType,
    },
    DropBm25Index {
        name: String,
    },
    Reindex {
        name: String,
    },
}

/// Executes an `Op::Update` plan using Halloween-safe eager materialization:
/// 1. Optimizes the optional `MATCH`/`WHERE` input and lowers all update expressions
///    (attaching any referenced lazy properties to the input pipeline).
/// 2. Materializes all matched bindings first so no B+Tree read iterators remain open.
/// 3. Applies all update actions against `catalog` in order.
pub fn execute_update(
    catalog: Arc<GraphCatalog>,
    var_mgr: VarManager,
    input: Option<&Op>,
    actions: &[UpdateAction],
    params: Arc<Params>,
    cancel_token: Arc<AtomicBool>,
) -> Result<MutationSummary> {
    execute_update_with_hook(catalog, var_mgr, input, actions, params, cancel_token, None)
}

/// Executes an update statement with an optional external [`InterruptHook`] polled periodically.
pub fn execute_update_with_hook(
    catalog: Arc<GraphCatalog>,
    var_mgr: VarManager,
    input: Option<&Op>,
    actions: &[UpdateAction],
    params: Arc<Params>,
    cancel_token: Arc<AtomicBool>,
    interrupt_hook: Option<InterruptHook>,
) -> Result<MutationSummary> {
    let optimizer = Optimizer::new(catalog.clone(), var_mgr);
    execute_update_with_optimizer(
        catalog,
        optimizer,
        input,
        actions,
        params,
        cancel_token,
        interrupt_hook,
    )
}

/// Executes a multi-graph ETL update statement (reading from any number of attached graphs in
/// `graphs`, mutating only the single write target `catalog`).
#[allow(clippy::too_many_arguments)]
pub fn execute_update_with_graphs(
    write_catalog: Arc<GraphCatalog>,
    graphs: Arc<Vec<GraphContextEntry>>,
    ref_to_slot: HashMap<String, GraphSlot>,
    default_slot: Option<GraphSlot>,
    var_mgr: VarManager,
    input: Option<&Op>,
    actions: &[UpdateAction],
    params: Arc<Params>,
    cancel_token: Arc<AtomicBool>,
    interrupt_hook: Option<InterruptHook>,
) -> Result<MutationSummary> {
    let optimizer = Optimizer::with_graphs(
        write_catalog.clone(),
        var_mgr,
        graphs,
        ref_to_slot,
        default_slot,
    );
    execute_update_with_optimizer(
        write_catalog,
        optimizer,
        input,
        actions,
        params,
        cancel_token,
        interrupt_hook,
    )
}

fn execute_update_with_optimizer(
    catalog: Arc<GraphCatalog>,
    mut optimizer: Optimizer,
    input: Option<&Op>,
    actions: &[UpdateAction],
    params: Arc<Params>,
    cancel_token: Arc<AtomicBool>,
    interrupt_hook: Option<InterruptHook>,
) -> Result<MutationSummary> {
    // 1. Optimize input query (if any) before lowering action expressions so property requests attach cleanly
    let base_iter = if let Some(input_op) = input {
        Some(optimizer.optimize(input_op)?)
    } else {
        None
    };

    // 2. Lower all expressions inside update actions (this registers any lazy properties needed!)
    let mut lowered_actions = Vec::with_capacity(actions.len());
    for action in actions {
        match action {
            UpdateAction::InsertNode {
                target,
                labels,
                properties,
            } => {
                let mut lowered_props = Vec::with_capacity(properties.len());
                for (k, expr) in properties {
                    lowered_props.push((k.clone(), optimizer.lower_expr(expr)?));
                }
                lowered_actions.push(LoweredAction::InsertNode {
                    target: target.clone(),
                    labels: labels.clone(),
                    properties: lowered_props,
                });
            }
            UpdateAction::InsertEdge {
                from,
                to,
                label,
                edge_var,
                properties,
            } => {
                let mut lowered_props = Vec::with_capacity(properties.len());
                for (k, expr) in properties {
                    lowered_props.push((k.clone(), optimizer.lower_expr(expr)?));
                }
                lowered_actions.push(LoweredAction::InsertEdge {
                    from: from.clone(),
                    to: to.clone(),
                    label: label.clone(),
                    edge_var: edge_var.clone(),
                    properties: lowered_props,
                });
            }
            UpdateAction::SetProperty { target, key, value } => {
                lowered_actions.push(LoweredAction::SetProperty {
                    target: target.clone(),
                    key: key.clone(),
                    value: optimizer.lower_expr(value)?,
                });
            }
            UpdateAction::SetLabel { target, label } => {
                lowered_actions.push(LoweredAction::SetLabel {
                    target: target.clone(),
                    label: label.clone(),
                });
            }
            UpdateAction::RemoveProperty { target, key } => {
                lowered_actions.push(LoweredAction::RemoveProperty {
                    target: target.clone(),
                    key: key.clone(),
                });
            }
            UpdateAction::RemoveLabel { target, label } => {
                lowered_actions.push(LoweredAction::RemoveLabel {
                    target: target.clone(),
                    label: label.clone(),
                });
            }
            UpdateAction::Delete { targets, detach } => {
                lowered_actions.push(LoweredAction::Delete {
                    targets: targets.clone(),
                    detach: *detach,
                });
            }
            UpdateAction::CreateTextIndex {
                name,
                property,
                target,
                normalization,
                tokenization,
            } => {
                lowered_actions.push(LoweredAction::CreateTextIndex {
                    name: name.clone(),
                    property: property.clone(),
                    target: *target,
                    normalization: *normalization,
                    tokenization: *tokenization,
                });
            }
            UpdateAction::DropTextIndex { name } => {
                lowered_actions.push(LoweredAction::DropTextIndex { name: name.clone() });
            }
            UpdateAction::CreateBm25Index {
                name,
                property,
                target,
                normalization,
                tokenization,
                stopwords,
                k1,
                b,
                backend,
                stemmer,
            } => {
                lowered_actions.push(LoweredAction::CreateBm25Index {
                    name: name.clone(),
                    property: property.clone(),
                    target: *target,
                    normalization: *normalization,
                    tokenization: *tokenization,
                    stopwords: *stopwords,
                    k1: *k1,
                    b: *b,
                    backend: *backend,
                    stemmer: *stemmer,
                });
            }
            UpdateAction::DropBm25Index { name } => {
                lowered_actions.push(LoweredAction::DropBm25Index { name: name.clone() });
            }
            UpdateAction::Reindex { name } => {
                lowered_actions.push(LoweredAction::Reindex { name: name.clone() });
            }
        }
    }

    // 3. Attach any pending properties/labels requested by SET/INSERT expressions and materialize bindings
    let mut ctx = optimizer
        .create_context()
        .with_params(params)
        .with_cancel_token(cancel_token)
        .with_interrupt_hook(interrupt_hook);

    let materialized_bindings: Vec<Binding> = if let Some(base) = base_iter {
        let mut plan = optimizer.apply_pending_properties(base);
        plan.begin(&mut ctx)?;
        let mut rows = Vec::new();
        while plan.next(&mut ctx)? {
            ctx.check_interrupted()?;
            rows.push(ctx.binding.clone());
        }
        // Dropping `plan` here guarantees every B+Tree iterator/pin is released before writes begin.
        rows
    } else {
        // Standalone INSERT executes once with an empty binding
        vec![ctx.binding.clone()]
    };

    // 4. Apply mutations row-by-row
    let mut summary = MutationSummary::default();
    let mut deleted_nodes_in_stmt: HashSet<u64> = HashSet::new();
    let mut deleted_node_names_in_stmt: HashSet<NodeName> = HashSet::new();
    let mut deleted_edges_in_stmt: HashSet<u64> = HashSet::new();

    for binding in materialized_bindings {
        ctx.check_interrupted()?;
        ctx.binding = binding;

        for action in &lowered_actions {
            match action {
                LoweredAction::InsertNode {
                    target,
                    labels,
                    properties,
                } => {
                    let nid = resolve_or_create_insert_node(
                        &catalog,
                        target,
                        &mut ctx.binding,
                        &mut summary,
                        &deleted_nodes_in_stmt,
                        &deleted_node_names_in_stmt,
                    )?;
                    for label in labels {
                        if catalog.add_node_label(nid, label)? {
                            summary.labels_added += 1;
                        }
                    }
                    for (key, expr) in properties {
                        let val = expr.eval(&ctx)?.into_owned();
                        let change = catalog.set_node_property(nid, key, &val)?;
                        if change.removed {
                            summary.properties_removed += 1;
                        } else if change.changed {
                            summary.properties_set += 1;
                        }
                    }
                }
                LoweredAction::InsertEdge {
                    from,
                    to,
                    label,
                    edge_var,
                    properties,
                } => {
                    let from_id = resolve_or_create_insert_node(
                        &catalog,
                        from,
                        &mut ctx.binding,
                        &mut summary,
                        &deleted_nodes_in_stmt,
                        &deleted_node_names_in_stmt,
                    )?;
                    let to_id = resolve_or_create_insert_node(
                        &catalog,
                        to,
                        &mut ctx.binding,
                        &mut summary,
                        &deleted_nodes_in_stmt,
                        &deleted_node_names_in_stmt,
                    )?;
                    let eid = catalog.create_edge(from_id, to_id, label)?;
                    summary.edges_created += 1;
                    if let Some(ev) = edge_var {
                        ctx.binding.set(ev, Value::Edge(eid));
                    }
                    for (key, expr) in properties {
                        let val = expr.eval(&ctx)?.into_owned();
                        let change = catalog.set_edge_property(eid, key, &val)?;
                        if change.removed {
                            summary.properties_removed += 1;
                        } else if change.changed {
                            summary.properties_set += 1;
                        }
                    }
                }
                LoweredAction::SetProperty { target, key, value } => {
                    let val = value.eval(&ctx)?.into_owned();
                    let resolved = match ctx.binding.get(target).clone() {
                        Value::NodeName(name) => match catalog.get_node_by_name(&name)? {
                            Some(nid) => Value::Node(nid),
                            None => Value::Null,
                        },
                        Value::ScopedEdge(_, eid) => Value::Edge(eid),
                        other => other,
                    };
                    match resolved {
                        Value::Node(nid) => {
                            if deleted_nodes_in_stmt.contains(&nid.id) {
                                continue;
                            }
                            let change = catalog.set_node_property(nid, key, &val)?;
                            if change.removed {
                                summary.properties_removed += 1;
                            } else if change.changed {
                                summary.properties_set += 1;
                            }
                        }
                        Value::Edge(eid) => {
                            if deleted_edges_in_stmt.contains(&eid.id) {
                                continue;
                            }
                            let change = catalog.set_edge_property(eid, key, &val)?;
                            if change.removed {
                                summary.properties_removed += 1;
                            } else if change.changed {
                                summary.properties_set += 1;
                            }
                        }
                        Value::Null => {}
                        other => {
                            return Err(DatabaseError::QueryExecution(format!(
                                "SET {}.{} requires a node or edge, found {:?}",
                                target, key, other
                            )));
                        }
                    }
                }
                LoweredAction::SetLabel { target, label } => {
                    let resolved = match ctx.binding.get(target).clone() {
                        Value::NodeName(name) => match catalog.get_node_by_name(&name)? {
                            Some(nid) => Value::Node(nid),
                            None => Value::Null,
                        },
                        other => other,
                    };
                    match resolved {
                        Value::Node(nid) => {
                            if deleted_nodes_in_stmt.contains(&nid.id) {
                                continue;
                            }
                            if catalog.add_node_label(nid, label)? {
                                summary.labels_added += 1;
                            }
                        }
                        Value::Null => {}
                        other => {
                            return Err(DatabaseError::QueryExecution(format!(
                                "SET {} :{} requires a node, found {:?}",
                                target, label, other
                            )));
                        }
                    }
                }
                LoweredAction::RemoveProperty { target, key } => {
                    let resolved = match ctx.binding.get(target).clone() {
                        Value::NodeName(name) => match catalog.get_node_by_name(&name)? {
                            Some(nid) => Value::Node(nid),
                            None => Value::Null,
                        },
                        Value::ScopedEdge(_, eid) => Value::Edge(eid),
                        other => other,
                    };
                    match resolved {
                        Value::Node(nid) => {
                            if deleted_nodes_in_stmt.contains(&nid.id) {
                                continue;
                            }
                            if catalog.remove_node_property(nid, key)?.is_some() {
                                summary.properties_removed += 1;
                            }
                        }
                        Value::Edge(eid) => {
                            if deleted_edges_in_stmt.contains(&eid.id) {
                                continue;
                            }
                            if catalog.remove_edge_property(eid, key)?.is_some() {
                                summary.properties_removed += 1;
                            }
                        }
                        Value::Null => {}
                        other => {
                            return Err(DatabaseError::QueryExecution(format!(
                                "REMOVE {}.{} requires a node or edge, found {:?}",
                                target, key, other
                            )));
                        }
                    }
                }
                LoweredAction::RemoveLabel { target, label } => {
                    let resolved = match ctx.binding.get(target).clone() {
                        Value::NodeName(name) => match catalog.get_node_by_name(&name)? {
                            Some(nid) => Value::Node(nid),
                            None => Value::Null,
                        },
                        other => other,
                    };
                    match resolved {
                        Value::Node(nid) => {
                            if deleted_nodes_in_stmt.contains(&nid.id) {
                                continue;
                            }
                            if catalog.remove_node_label(nid, label)? {
                                summary.labels_removed += 1;
                            }
                        }
                        Value::Null => {}
                        other => {
                            return Err(DatabaseError::QueryExecution(format!(
                                "REMOVE {} :{} requires a node, found {:?}",
                                target, label, other
                            )));
                        }
                    }
                }
                LoweredAction::Delete { targets, detach } => {
                    for target in targets {
                        match target {
                            DeleteTarget::Var(var) => {
                                let (resolved, bound_name) = match ctx.binding.get(var).clone() {
                                    Value::NodeName(name) => {
                                        match catalog.get_node_by_name(&name)? {
                                            Some(nid) => {
                                                (Value::Node(nid), Some(name.as_ref().clone()))
                                            }
                                            None => (Value::Null, None),
                                        }
                                    }
                                    Value::ScopedEdge(_, eid) => (Value::Edge(eid), None),
                                    other => (other, None),
                                };
                                match resolved {
                                    Value::Node(nid) => {
                                        if !deleted_nodes_in_stmt.insert(nid.id) {
                                            continue;
                                        }
                                        if let Some(name) = bound_name {
                                            deleted_node_names_in_stmt.insert(name);
                                        } else if let Some(name) =
                                            catalog.get_node_name_typed(nid)?
                                        {
                                            deleted_node_names_in_stmt.insert(name);
                                        }
                                        let out = catalog.delete_node(nid, *detach)?;
                                        // DETACH also removed incident edges: later actions on them
                                        // in this statement must be skipped like explicit deletes.
                                        deleted_edges_in_stmt.extend(&out.deleted_edge_ids);
                                        if out.deleted {
                                            summary.nodes_deleted += 1;
                                            summary.edges_deleted += out.edges_deleted;
                                            summary.labels_removed += out.labels_removed;
                                            summary.properties_removed += out.properties_removed;
                                        }
                                    }
                                    Value::Edge(eid) => {
                                        if !deleted_edges_in_stmt.insert(eid.id) {
                                            continue;
                                        }
                                        let out = catalog.delete_edge(eid)?;
                                        if out.deleted {
                                            summary.edges_deleted += 1;
                                            summary.properties_removed += out.properties_removed;
                                        }
                                    }
                                    Value::Null => {}
                                    other => {
                                        return Err(DatabaseError::QueryExecution(format!(
                                            "DELETE {} requires a node or edge, found {:?}",
                                            var, other
                                        )));
                                    }
                                }
                            }
                            DeleteTarget::Node(name) => {
                                if let Some(nid) = catalog.get_node_by_name(name)? {
                                    if !deleted_nodes_in_stmt.insert(nid.id) {
                                        continue;
                                    }
                                    deleted_node_names_in_stmt.insert(name.clone());
                                    let out = catalog.delete_node(nid, *detach)?;
                                    // DETACH also removed incident edges: later actions on them
                                    // in this statement must be skipped like explicit deletes.
                                    deleted_edges_in_stmt.extend(&out.deleted_edge_ids);
                                    if out.deleted {
                                        summary.nodes_deleted += 1;
                                        summary.edges_deleted += out.edges_deleted;
                                        summary.labels_removed += out.labels_removed;
                                        summary.properties_removed += out.properties_removed;
                                    }
                                }
                            }
                            DeleteTarget::Edge(raw_id) => {
                                // EdgeId is 48-bit; values beyond 48 bits can never exist in storage.
                                if *raw_id > 0x0000_FFFF_FFFF_FFFF {
                                    continue;
                                }
                                if !deleted_edges_in_stmt.insert(*raw_id) {
                                    continue;
                                }
                                let out = catalog.delete_edge(EdgeId::new(*raw_id))?;
                                if out.deleted {
                                    summary.edges_deleted += 1;
                                    summary.properties_removed += out.properties_removed;
                                }
                            }
                        }
                    }
                }
                LoweredAction::CreateTextIndex {
                    name,
                    property,
                    target,
                    normalization,
                    tokenization,
                } => {
                    let config = TextIndexConfig::new(*normalization, *tokenization);
                    catalog.create_text_index(name, *target, property, config)?;
                    summary.indexes_created += 1;
                }
                LoweredAction::DropTextIndex { name } => {
                    if catalog.drop_text_index(name)? {
                        summary.indexes_dropped += 1;
                    }
                }
                LoweredAction::CreateBm25Index {
                    name,
                    property,
                    target,
                    normalization,
                    tokenization,
                    stopwords,
                    k1,
                    b,
                    backend,
                    stemmer,
                } => {
                    let config =
                        Bm25Config::new(*normalization, *tokenization, *stopwords, *k1, *b)
                            .with_backend(*backend)
                            .with_stemmer(*stemmer);
                    catalog.create_bm25_index(name, *target, property, config)?;
                    summary.indexes_created += 1;
                }
                LoweredAction::DropBm25Index { name } => {
                    if catalog.drop_bm25_index(name)? {
                        summary.indexes_dropped += 1;
                    }
                }
                LoweredAction::Reindex { name } => {
                    catalog.refresh_bm25_stats(name)?;
                    summary.indexes_reindexed += 1;
                }
            }
        }
    }

    Ok(summary)
}

fn resolve_or_create_insert_node(
    catalog: &GraphCatalog,
    target: &InsertNodeTarget,
    binding: &mut Binding,
    summary: &mut MutationSummary,
    deleted_nodes_in_stmt: &HashSet<u64>,
    deleted_node_names_in_stmt: &HashSet<NodeName>,
) -> Result<NodeId> {
    match target {
        InsertNodeTarget::Named(name) => {
            let (nid, created) = catalog.get_or_create_node(name)?;
            if created {
                summary.nodes_created += 1;
            }
            Ok(nid)
        }
        InsertNodeTarget::Var(var) => match binding.get(var).clone() {
            Value::Node(nid) if deleted_nodes_in_stmt.contains(&nid.id) => {
                Err(DatabaseError::QueryExecution(format!(
                    "INSERT target {} refers to node {} deleted earlier in this statement",
                    var, nid
                )))
            }
            Value::Node(nid) => Ok(nid),
            Value::NodeName(name) if deleted_node_names_in_stmt.contains(name.as_ref()) => {
                Err(DatabaseError::QueryExecution(format!(
                    "INSERT target {} refers to node {} deleted earlier in this statement",
                    var, name
                )))
            }
            Value::NodeName(name) => {
                let (nid, created) = catalog.get_or_create_node(&name)?;
                if created {
                    summary.nodes_created += 1;
                }
                Ok(nid)
            }
            Value::Null => {
                let nid = catalog.create_anonymous_node()?;
                summary.nodes_created += 1;
                binding.set(var, Value::Node(nid));
                Ok(nid)
            }
            other => Err(DatabaseError::QueryExecution(format!(
                "INSERT node variable {} is bound to non-node value {:?}",
                var, other
            ))),
        },
        InsertNodeTarget::Anonymous => {
            let nid = catalog.create_anonymous_node()?;
            summary.nodes_created += 1;
            Ok(nid)
        }
    }
}
