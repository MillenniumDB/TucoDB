use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::catalog::{GraphCatalog, KeyId, ValueDiskType};
use crate::error::Result;
use crate::query::executor::binding_id_iter::leapfrog::{
    BptTrieIter, LeapfrogJoin, LeapfrogLevel, PrefixBinding, TrieColumn, TrieIter,
};
use crate::query::logical::pattern::{OpBasicGraphPattern, VarOr};
use crate::query::var::{Var, VarType};
use crate::storage::bplus_tree::Record;

/// Normalized relation inside a BGP evaluated for Leapfrog Triejoin eligibility.
enum LeapfrogRel {
    NodeLabel {
        node: VarOr<[u8; 6]>,
        label: VarOr<[u8; 4]>,
    },
    Edge {
        from: VarOr<[u8; 6]>,
        to: VarOr<[u8; 6]>,
        label: VarOr<[u8; 4]>,
        edge: VarOr<[u8; 6]>,
    },
    NodeProperty {
        node: VarOr<[u8; 6]>,
        key: KeyId,
        value: Record<9>,
    },
    EdgeProperty {
        edge: VarOr<[u8; 6]>,
        key: KeyId,
        value: Record<9>,
    },
}

/// Builds a Worst-Case Optimal [`LeapfrogJoin`] physical plan over a BGP when all relations
/// can be covered by a consistent variable elimination ordering across the 14 B+Trees.
///
/// Returns `Ok(Some((iter, output_vars)))` when Leapfrog is applicable, `Ok(None)` when the
/// planner should fall back to `GreedyOptimizer` (`IndexNestedLoopJoin`), or an empty indicator
/// via `Ok(Some(...))` only when all labels/keys/values exist.
pub struct LeapfrogOptimizer;

impl LeapfrogOptimizer {
    /// Attempts to compile `bgp` into a `LeapfrogJoin`.
    /// Returns `Ok(None)` if Leapfrog is not applicable (e.g., < 2 relations, property ranges,
    /// DateTime timeline ranges, self-loop repeated variable in one relation, disjoint vars,
    /// or no compatible B+Tree permutation exists).
    pub fn try_build(
        catalog: &Arc<GraphCatalog>,
        bgp: &OpBasicGraphPattern,
        safe_assigned_vars: &HashSet<Var>,
    ) -> Result<Option<(LeapfrogJoin, Vec<Var>)>> {
        // Defer range scans, RPQ paths, and single-relation scans to GreedyOptimizer
        if !bgp.node_property_ranges.is_empty()
            || !bgp.edge_property_ranges.is_empty()
            || !bgp.paths.is_empty()
        {
            return Ok(None);
        }

        let total_rels = bgp.node_labels.len()
            + bgp.edges.len()
            + bgp.node_properties.len()
            + bgp.edge_properties.len();
        if total_rels < 2 {
            return Ok(None);
        }

        // Convert BGP patterns into resolved LeapfrogRel descriptors
        let mut rels: Vec<LeapfrogRel> = Vec::with_capacity(total_rels);

        for nl in &bgp.node_labels {
            let node = match &nl.node {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
            };
            let label = match &nl.label {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(name) => {
                    let lid = catalog.get_label_id(name);
                    if !lid.is_valid() {
                        return Ok(None);
                    }
                    VarOr::Term(lid.to_4_bytes())
                }
            };
            rels.push(LeapfrogRel::NodeLabel { node, label });
        }

        for e in &bgp.edges {
            // Self-loop or duplicate variable within a single edge relation falls back to EdgePlan
            let edge_vars: Vec<&Var> = [
                e.from.get_var(),
                e.to.get_var(),
                e.label.get_var(),
                e.edge.get_var(),
            ]
            .into_iter()
            .flatten()
            .collect();
            let unique: HashSet<&Var> = edge_vars.iter().copied().collect();
            if unique.len() != edge_vars.len() {
                return Ok(None);
            }

            let from = match &e.from {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
            };
            let to = match &e.to {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
            };
            let label = match &e.label {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(name) => {
                    let lid = catalog.get_label_id(name);
                    if !lid.is_valid() {
                        return Ok(None);
                    }
                    VarOr::Term(lid.to_4_bytes())
                }
            };
            let edge = match &e.edge {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(eid) => VarOr::Term(eid.to_6_bytes()),
            };
            rels.push(LeapfrogRel::Edge {
                from,
                to,
                label,
                edge,
            });
        }

        for np in &bgp.node_properties {
            if np.value.is_tensor() {
                return Ok(None);
            }
            let kid = catalog.get_key_id(&np.key);
            if !kid.is_valid() {
                return Ok(None);
            }
            let Some(val_rec) = np
                .value
                .to_lookup_record(|b| catalog.get_ext_bytes_offset(b))?
            else {
                return Ok(None);
            };
            // DateTime uses timeline range scans handled by NodePropertyPlan
            if val_rec[0] == ValueDiskType::DateTime as u8 {
                return Ok(None);
            }
            let node = match &np.node {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
            };
            rels.push(LeapfrogRel::NodeProperty {
                node,
                key: kid,
                value: val_rec,
            });
        }

        for ep in &bgp.edge_properties {
            if ep.value.is_tensor() {
                return Ok(None);
            }
            let kid = catalog.get_key_id(&ep.key);
            if !kid.is_valid() {
                return Ok(None);
            }
            let Some(val_rec) = ep
                .value
                .to_lookup_record(|b| catalog.get_ext_bytes_offset(b))?
            else {
                return Ok(None);
            };
            if val_rec[0] == ValueDiskType::DateTime as u8 {
                return Ok(None);
            }
            let edge = match &ep.edge {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(eid) => VarOr::Term(eid.to_6_bytes()),
            };
            rels.push(LeapfrogRel::EdgeProperty {
                edge,
                key: kid,
                value: val_rec,
            });
        }

        // Collect all free (unassigned) variables across relations and check disjoint vars
        let mut var_counts: HashMap<Var, usize> = HashMap::new();
        for rel in &rels {
            for v in rel_free_vars(rel, safe_assigned_vars) {
                *var_counts.entry(v).or_insert(0) += 1;
            }
        }
        // If any disjoint var isn't covered by relations, fall back to GreedyOptimizer
        for dv in &bgp.disjoint_vars {
            if !var_counts.contains_key(dv) && !safe_assigned_vars.contains(dv) {
                return Ok(None);
            }
        }

        // Require at least one shared (join) variable so Leapfrog actually performs intersections
        if !var_counts.values().any(|&c| c >= 2) {
            return Ok(None);
        }

        // Order variables:
        // 1. Join variables (appearing in >= 2 relations), ordered by highest occurrence count
        //    (tie-broken by Var::id for determinism).
        // 2. Enumeration variables (appearing in 1 relation), ordered by Var::id.
        let mut join_vars: Vec<Var> = var_counts
            .iter()
            .filter(|(_, c)| **c >= 2)
            .map(|(v, _)| v.clone())
            .collect();
        join_vars.sort_by(|a, b| {
            var_counts[b]
                .cmp(&var_counts[a])
                .then_with(|| a.id.cmp(&b.id))
        });

        let mut enum_vars: Vec<Var> = var_counts
            .iter()
            .filter(|(_, c)| **c == 1)
            .map(|(v, _)| v.clone())
            .collect();
        enum_vars.sort_by_key(|v| v.id);

        // Try building a valid variable ordering (join vars first, then enum vars).
        // If default order doesn't match all edge permutations, try rotating join_vars starts.
        let mut chosen_order: Option<Vec<Var>> = None;
        let mut candidate_orders: Vec<Vec<Var>> = Vec::new();

        let mut base_order = join_vars.clone();
        base_order.extend(enum_vars.clone());
        candidate_orders.push(base_order);

        if join_vars.len() > 1 && join_vars.len() <= 8 {
            for rot in 1..join_vars.len() {
                let mut rotated = join_vars.clone();
                rotated.rotate_left(rot);
                rotated.extend(enum_vars.clone());
                candidate_orders.push(rotated);
            }
        }

        for cand in candidate_orders {
            let pos_map: HashMap<Var, usize> =
                cand.iter().enumerate().map(|(i, v)| (v.clone(), i)).collect();
            if rels
                .iter()
                .all(|r| can_build_trie_iter(catalog, r, safe_assigned_vars, &pos_map))
            {
                chosen_order = Some(cand);
                break;
            }
        }

        let Some(var_order) = chosen_order else {
            return Ok(None);
        };

        let pos_map: HashMap<Var, usize> = var_order
            .iter()
            .enumerate()
            .map(|(i, v)| (v.clone(), i))
            .collect();

        // Build TrieIters and record per-level participants
        let mut trie_iters: Vec<Box<dyn TrieIter>> = Vec::with_capacity(rels.len());
        let mut level_participants: Vec<Vec<(usize, usize)>> = vec![Vec::new(); var_order.len()];

        for (iter_idx, rel) in rels.iter().enumerate() {
            let Some((trie_iter, rel_vars)) =
                build_trie_iter(catalog, rel, safe_assigned_vars, &pos_map)
            else {
                return Ok(None);
            };
            for (rel_lvl, v) in rel_vars.into_iter().enumerate() {
                let global_lvl = pos_map[&v];
                level_participants[global_lvl].push((iter_idx, rel_lvl));
            }
            trie_iters.push(trie_iter);
        }

        // All levels must have at least one participating iterator
        if level_participants.iter().any(|p| p.is_empty()) {
            return Ok(None);
        }

        let levels: Vec<LeapfrogLevel> = var_order
            .iter()
            .enumerate()
            .map(|(d, v)| {
                let width = match v.var_type {
                    VarType::Label | VarType::Key => 4,
                    _ => 6,
                };
                LeapfrogLevel {
                    var: v.clone(),
                    width,
                    participants: std::mem::take(&mut level_participants[d]),
                }
            })
            .collect();

        Ok(Some((LeapfrogJoin::new(trie_iters, levels), var_order)))
    }
}

fn rel_free_vars(rel: &LeapfrogRel, safe: &HashSet<Var>) -> Vec<Var> {
    let mut out = Vec::new();
    let mut push_if_free = |v: Option<&Var>| {
        if let Some(var) = v
            && !safe.contains(var)
        {
            out.push(var.clone());
        }
    };
    match rel {
        LeapfrogRel::NodeLabel { node, label } => {
            push_if_free(node.get_var());
            push_if_free(label.get_var());
        }
        LeapfrogRel::Edge {
            from,
            to,
            label,
            edge,
        } => {
            push_if_free(from.get_var());
            push_if_free(to.get_var());
            push_if_free(label.get_var());
            push_if_free(edge.get_var());
        }
        LeapfrogRel::NodeProperty { node, .. } => push_if_free(node.get_var()),
        LeapfrogRel::EdgeProperty { edge, .. } => push_if_free(edge.get_var()),
    }
    out
}

fn is_bound<T>(target: &VarOr<T>, safe: &HashSet<Var>) -> bool {
    match target {
        VarOr::Term(_) => true,
        VarOr::Var(v) => safe.contains(v),
    }
}

fn can_build_trie_iter(
    catalog: &Arc<GraphCatalog>,
    rel: &LeapfrogRel,
    safe: &HashSet<Var>,
    pos_map: &HashMap<Var, usize>,
) -> bool {
    build_trie_iter(catalog, rel, safe, pos_map).is_some()
}

/// Checks if a given key column layout `(slot_target, record_pos, width)` has all bound slots
/// as a contiguous prefix followed by free variables in strictly ascending `pos_map` order.
fn try_layout<const N: usize>(
    slots: &[(&SlotTarget, usize, usize)],
    safe: &HashSet<Var>,
    pos_map: &HashMap<Var, usize>,
) -> Option<(Vec<PrefixBinding>, Vec<TrieColumn>, Vec<Var>)> {
    let mut prefix_bindings = Vec::new();
    let mut columns = Vec::new();
    let mut vars = Vec::new();
    let mut seen_free = false;
    let mut prev_pos: Option<usize> = None;

    for &(target, record_pos, width) in slots {
        match target {
            SlotTarget::Fixed(bytes) => {
                if seen_free {
                    return None;
                }
                prefix_bindings.push(PrefixBinding::Fixed {
                    record_pos,
                    bytes: bytes.clone(),
                });
            }
            SlotTarget::Var(v) if safe.contains(v) => {
                if seen_free {
                    return None;
                }
                prefix_bindings.push(PrefixBinding::InputVar {
                    record_pos,
                    binding_id_pos: v.binding_id_pos,
                    width,
                });
            }
            SlotTarget::Var(v) => {
                seen_free = true;
                let p = *pos_map.get(v)?;
                if let Some(prev) = prev_pos
                    && p <= prev
                {
                    return None;
                }
                prev_pos = Some(p);
                columns.push(TrieColumn { record_pos, width });
                vars.push(v.clone());
            }
        }
    }

    if vars.is_empty() {
        // Relation has 0 free vars (pure existence check) — handled better by GreedyOptimizer
        return None;
    }

    Some((prefix_bindings, columns, vars))
}

enum SlotTarget {
    Fixed(Vec<u8>),
    Var(Var),
}

fn to_slot<const M: usize>(v: &VarOr<[u8; M]>) -> SlotTarget {
    match v {
        VarOr::Term(b) => SlotTarget::Fixed(b.to_vec()),
        VarOr::Var(var) => SlotTarget::Var(var.clone()),
    }
}

fn build_trie_iter(
    catalog: &Arc<GraphCatalog>,
    rel: &LeapfrogRel,
    safe: &HashSet<Var>,
    pos_map: &HashMap<Var, usize>,
) -> Option<(Box<dyn TrieIter>, Vec<Var>)> {
    match rel {
        LeapfrogRel::NodeLabel { node, label } => {
            let s_node = to_slot(node);
            let s_label = to_slot(label);

            // Try LabelNode (Label 0..4, Node 4..10) first if label is bound or precedes node
            if let Some((pb, cols, vars)) =
                try_layout::<10>(&[(&s_label, 0, 4), (&s_node, 4, 6)], safe, pos_map)
            {
                let it = BptTrieIter::new(catalog.label_node.clone(), "label_node", pb, cols);
                return Some((Box::new(it), vars));
            }
            if let Some((pb, cols, vars)) =
                try_layout::<10>(&[(&s_node, 0, 6), (&s_label, 6, 4)], safe, pos_map)
            {
                let it = BptTrieIter::new(catalog.node_label.clone(), "node_label", pb, cols);
                return Some((Box::new(it), vars));
            }
            None
        }
        LeapfrogRel::NodeProperty { node, key, value } => {
            let s_node = to_slot(node);
            let s_key = SlotTarget::Fixed(key.to_4_bytes().to_vec());
            let s_val = SlotTarget::Fixed(value.as_bytes().to_vec());

            if !is_bound(node, safe)
                && let Some((pb, cols, vars)) = try_layout::<19>(
                    &[(&s_key, 0, 4), (&s_val, 4, 9), (&s_node, 13, 6)],
                    safe,
                    pos_map,
                )
            {
                let it =
                    BptTrieIter::new(catalog.key_value_node.clone(), "key_value_node", pb, cols);
                return Some((Box::new(it), vars));
            }
            None
        }
        LeapfrogRel::EdgeProperty { edge, key, value } => {
            let s_edge = to_slot(edge);
            let s_key = SlotTarget::Fixed(key.to_4_bytes().to_vec());
            let s_val = SlotTarget::Fixed(value.as_bytes().to_vec());

            if !is_bound(edge, safe)
                && let Some((pb, cols, vars)) = try_layout::<19>(
                    &[(&s_key, 0, 4), (&s_val, 4, 9), (&s_edge, 13, 6)],
                    safe,
                    pos_map,
                )
            {
                let it =
                    BptTrieIter::new(catalog.key_value_edge.clone(), "key_value_edge", pb, cols);
                return Some((Box::new(it), vars));
            }
            None
        }
        LeapfrogRel::Edge {
            from,
            to,
            label,
            edge,
        } => {
            let s_from = to_slot(from);
            let s_to = to_slot(to);
            let s_label = to_slot(label);
            let s_edge = to_slot(edge);

            // Check all 5 directional edge B+Tree permutations:
            // 1. label_from_to_edge: Label(0..4), From(4..10), To(10..16), Edge(16..22)
            if let Some((pb, cols, vars)) = try_layout::<22>(
                &[
                    (&s_label, 0, 4),
                    (&s_from, 4, 6),
                    (&s_to, 10, 6),
                    (&s_edge, 16, 6),
                ],
                safe,
                pos_map,
            ) {
                let it = BptTrieIter::new(
                    catalog.label_from_to_edge.clone(),
                    "label_from_to_edge",
                    pb,
                    cols,
                );
                return Some((Box::new(it), vars));
            }
            // 2. label_to_from_edge: Label(0..4), To(4..10), From(10..16), Edge(16..22)
            if let Some((pb, cols, vars)) = try_layout::<22>(
                &[
                    (&s_label, 0, 4),
                    (&s_to, 4, 6),
                    (&s_from, 10, 6),
                    (&s_edge, 16, 6),
                ],
                safe,
                pos_map,
            ) {
                let it = BptTrieIter::new(
                    catalog.label_to_from_edge.clone(),
                    "label_to_from_edge",
                    pb,
                    cols,
                );
                return Some((Box::new(it), vars));
            }
            // 3. from_to_label_edge: From(0..6), To(6..12), Label(12..16), Edge(16..22)
            if let Some((pb, cols, vars)) = try_layout::<22>(
                &[
                    (&s_from, 0, 6),
                    (&s_to, 6, 6),
                    (&s_label, 12, 4),
                    (&s_edge, 16, 6),
                ],
                safe,
                pos_map,
            ) {
                let it = BptTrieIter::new(
                    catalog.from_to_label_edge.clone(),
                    "from_to_label_edge",
                    pb,
                    cols,
                );
                return Some((Box::new(it), vars));
            }
            // 4. to_label_from_edge: To(0..6), Label(6..10), From(10..16), Edge(16..22)
            if let Some((pb, cols, vars)) = try_layout::<22>(
                &[
                    (&s_to, 0, 6),
                    (&s_label, 6, 4),
                    (&s_from, 10, 6),
                    (&s_edge, 16, 6),
                ],
                safe,
                pos_map,
            ) {
                let it = BptTrieIter::new(
                    catalog.to_label_from_edge.clone(),
                    "to_label_from_edge",
                    pb,
                    cols,
                );
                return Some((Box::new(it), vars));
            }
            // 5. edge_from_to_label: Edge(0..6), From(6..12), To(12..18), Label(18..22)
            if let Some((pb, cols, vars)) = try_layout::<22>(
                &[
                    (&s_edge, 0, 6),
                    (&s_from, 6, 6),
                    (&s_to, 12, 6),
                    (&s_label, 18, 4),
                ],
                safe,
                pos_map,
            ) {
                let it = BptTrieIter::new(
                    catalog.edge_from_to_label.clone(),
                    "edge_from_to_label",
                    pb,
                    cols,
                );
                return Some((Box::new(it), vars));
            }
            None
        }
    }
}
