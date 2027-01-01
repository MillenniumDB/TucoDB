use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::catalog::{GraphCatalog, KeyId, LabelId};
use crate::error::Result;
use crate::query::executor::binding_id_iter::leapfrog::{
    BptTrieIter, ConcreteTrieIter, LeapfrogFollower, LeapfrogJoin, LeapfrogLevel, PrefixBinding,
    TrieColumn, UnionTrieIter,
};
use crate::query::logical::pattern::{OpBasicGraphPattern, VarOr};
use crate::query::optimizer::plans::property_eq::{
    equality_value_ranges, is_point, retain_present_ranges,
};
use crate::query::var::{Var, VarType};
use crate::storage::bplus_tree::Record;
use crate::storage::page::PageId;

/// Hashable key describing a `PrefixBinding` for identical-prefix trie deduplication.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum PrefixBindingKey {
    Fixed(usize, Vec<u8>),
    InputVar(usize, usize, usize),
}

/// Signature of a built `BptTrieIter` used to detect identical-prefix duplicate participants
/// at any level `d` (e.g., `(a)-[:LINK]->(b)` and `(a)-[:LINK]->(c)` both scanning `(:LINK, ?a)`).
struct TrieSig {
    root_page_id: PageId,
    prefix: Vec<PrefixBindingKey>,
    cols: Vec<(usize, usize, usize)>, // (record_pos, width, var_id)
}

fn make_trie_sig(
    root_page_id: PageId,
    pb: &[PrefixBinding],
    cols: &[TrieColumn],
    vars: &[Var],
) -> TrieSig {
    let prefix = pb
        .iter()
        .map(|b| match b {
            PrefixBinding::Fixed { record_pos, bytes } => {
                PrefixBindingKey::Fixed(*record_pos, bytes.clone())
            }
            PrefixBinding::InputVar {
                record_pos,
                binding_id_pos,
                width,
            } => PrefixBindingKey::InputVar(*record_pos, *binding_id_pos, *width),
        })
        .collect();
    let cols_sig = cols
        .iter()
        .zip(vars.iter())
        .map(|(c, v)| (c.record_pos, c.width, v.id))
        .collect();
    TrieSig {
        root_page_id,
        prefix,
        cols: cols_sig,
    }
}

/// Normalized relation inside a BGP evaluated for Leapfrog Triejoin eligibility.
enum LeapfrogRel {
    NodeLabel {
        node: VarOr<[u8; 6]>,
        label: VarOr<[u8; 4]>,
        label_id: Option<LabelId>,
    },
    Edge {
        from: VarOr<[u8; 6]>,
        to: VarOr<[u8; 6]>,
        label: VarOr<[u8; 4]>,
        label_id: Option<LabelId>,
        edge: VarOr<[u8; 6]>,
    },
    /// `values`: every stored encoding equal to the pattern value that this key actually holds
    /// (usually one; Int/Double/Decimal encodings of one number otherwise).
    NodeProperty {
        node: VarOr<[u8; 6]>,
        key: KeyId,
        values: Vec<[u8; 9]>,
    },
    EdgeProperty {
        edge: VarOr<[u8; 6]>,
        key: KeyId,
        values: Vec<[u8; 9]>,
    },
}

/// Result of extracting a Leapfrog-eligible multi-way core from a mixed BGP.
pub struct MixedBgpPartition {
    /// Sub-BGP containing only the connected multi-way relations covered by `LeapfrogJoin`.
    pub core_bgp: OpBasicGraphPattern,
    /// Remaining clauses (ranges, RPQs, self-loops, 0-free-var checks, tensor/DateTime
    /// properties, disjoint vars, single-relation islands, or permutation-incompatible edges).
    pub remainder_bgp: OpBasicGraphPattern,
    /// All variables bound/touched by `core_bgp`.
    pub core_vars: HashSet<Var>,
    /// Estimated output cardinality of the Leapfrog core (for `GreedyOptimizer` costing).
    pub estimated_core_output: f64,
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
            let (label, label_id) = match &nl.label {
                VarOr::Var(v) => (VarOr::Var(v.clone()), None),
                VarOr::Term(name) => {
                    let lid = catalog.get_label_id(name);
                    if !lid.is_valid() {
                        return Ok(None);
                    }
                    (VarOr::Term(lid.to_4_bytes()), Some(lid))
                }
            };
            rels.push(LeapfrogRel::NodeLabel {
                node,
                label,
                label_id,
            });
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
            let (label, label_id) = match &e.label {
                VarOr::Var(v) => (VarOr::Var(v.clone()), None),
                VarOr::Term(name) => {
                    let lid = catalog.get_label_id(name);
                    if !lid.is_valid() {
                        return Ok(None);
                    }
                    (VarOr::Term(lid.to_4_bytes()), Some(lid))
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
                label_id,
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
            let Some(values) = point_values(catalog, &catalog.key_value_node, kid, &np.value)?
            else {
                return Ok(None);
            };
            let node = match &np.node {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
            };
            rels.push(LeapfrogRel::NodeProperty {
                node,
                key: kid,
                values,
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
            let Some(values) = point_values(catalog, &catalog.key_value_edge, kid, &ep.value)?
            else {
                return Ok(None);
            };
            let edge = match &ep.edge {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(eid) => VarOr::Term(eid.to_6_bytes()),
            };
            rels.push(LeapfrogRel::EdgeProperty {
                edge,
                key: kid,
                values,
            });
        }

        // Collect per-relation free variables and variable occurrence counts
        let rel_vars_list: Vec<Vec<Var>> = rels
            .iter()
            .map(|r| rel_free_vars(r, safe_assigned_vars))
            .collect();

        // Any relation with 0 free vars (pure existence check) falls back to GreedyOptimizer
        if rel_vars_list.iter().any(|vs| vs.is_empty()) {
            return Ok(None);
        }

        let mut var_counts: HashMap<Var, usize> = HashMap::new();
        for vs in &rel_vars_list {
            for v in vs {
                *var_counts.entry(v.clone()).or_insert(0) += 1;
            }
        }
        // If any disjoint var isn't covered by relations, fall back to mixed/GreedyOptimizer so
        // `DisjointNodePlan` verifies node existence (required for nullable OPTIONAL and cross-graph inputs).
        for dv in &bgp.disjoint_vars {
            if !var_counts.contains_key(dv) {
                return Ok(None);
            }
        }

        // Require at least one shared (join) variable so Leapfrog actually performs intersections
        if !var_counts.values().any(|&c| c >= 2) {
            return Ok(None);
        }

        // Estimate base cardinality for each relation using catalog stats & B+Tree range probes
        let total_nodes = (catalog.node_count_estimation().max(1)) as f64;
        let rel_cards: Vec<f64> = rels
            .iter()
            .map(|r| estimate_rel_cardinality(catalog, r, safe_assigned_vars))
            .collect::<Result<Vec<f64>>>()?;

        let mut join_vars: Vec<Var> = var_counts
            .iter()
            .filter(|(_, c)| **c >= 2)
            .map(|(v, _)| v.clone())
            .collect();
        join_vars.sort_by_key(|v| v.id);

        let mut enum_vars: Vec<Var> = var_counts
            .iter()
            .filter(|(_, c)| **c == 1)
            .map(|(v, _)| v.clone())
            .collect();
        enum_vars.sort_by_key(|v| v.id);

        // Build candidate variable orderings:
        // 1. Connected, cardinality-aware greedy order starting from each distinct start var
        //    (ranked by minimum relation cardinality so selective properties/labels/rare edges go first).
        // 2. Fallback: degree-sorted order and cyclic rotations (in case a free-label edge
        //    requires a specific permutation not chosen by greedy).
        let mut candidate_orders: Vec<Vec<Var>> = Vec::new();

        // Rank start variables by their minimum participating relation cardinality
        let mut start_vars = join_vars.clone();
        start_vars.sort_by(|a, b| {
            let ca = var_min_base_card(a, &rel_vars_list, &rel_cards);
            let cb = var_min_base_card(b, &rel_vars_list, &rel_cards);
            ca.total_cmp(&cb)
                .then_with(|| var_counts[b].cmp(&var_counts[a]))
                .then_with(|| a.id.cmp(&b.id))
        });

        let max_starts = start_vars.len().min(8);
        for start_v in start_vars.iter().take(max_starts) {
            let mut order = build_connected_greedy_order(
                start_v,
                &join_vars,
                &rel_vars_list,
                &rel_cards,
                &var_counts,
                total_nodes,
            );
            order.extend(enum_vars.iter().cloned());
            if !candidate_orders.contains(&order) {
                candidate_orders.push(order);
            }
        }

        // Fallback candidates: legacy degree order + rotations
        let mut deg_vars = join_vars.clone();
        deg_vars.sort_by(|a, b| {
            var_counts[b]
                .cmp(&var_counts[a])
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut deg_order = deg_vars.clone();
        deg_order.extend(enum_vars.iter().cloned());
        if !candidate_orders.contains(&deg_order) {
            candidate_orders.push(deg_order);
        }
        if deg_vars.len() > 1 && deg_vars.len() <= 8 {
            for rot in 1..deg_vars.len() {
                let mut rotated = deg_vars.clone();
                rotated.rotate_left(rot);
                rotated.extend(enum_vars.iter().cloned());
                if !candidate_orders.contains(&rotated) {
                    candidate_orders.push(rotated);
                }
            }
        }

        let mut chosen_order: Option<Vec<Var>> = None;
        for cand in candidate_orders {
            let pos_map: HashMap<Var, usize> = cand
                .iter()
                .enumerate()
                .map(|(i, v)| (v.clone(), i))
                .collect();
            if rels
                .iter()
                .all(|r| can_build_trie_iter(r, safe_assigned_vars, &pos_map))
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

        // Build devirtualized ConcreteTrieIters and record per-level participants + signatures
        let mut trie_iters: Vec<ConcreteTrieIter> = Vec::with_capacity(rels.len());
        let mut trie_sigs: Vec<TrieSig> = Vec::with_capacity(rels.len());
        let mut level_participants: Vec<Vec<(usize, usize)>> = vec![Vec::new(); var_order.len()];

        for (iter_idx, rel) in rels.iter().enumerate() {
            let Some((trie_iter, rel_vars, sig)) =
                build_trie_iter(catalog, rel, safe_assigned_vars, &pos_map)
            else {
                return Ok(None);
            };
            for (rel_lvl, v) in rel_vars.into_iter().enumerate() {
                let global_lvl = pos_map[&v];
                level_participants[global_lvl].push((iter_idx, rel_lvl));
            }
            trie_iters.push(trie_iter);
            trie_sigs.push(sig);
        }

        // All levels must have at least one participating iterator
        if level_participants.iter().any(|p| p.is_empty()) {
            return Ok(None);
        }

        // Sort each level's participants by ascending effective cardinality, then deduplicate
        // identical-prefix participants into leader + followers so redundant `S ∩ S` seeks are skipped.
        let mut level_followers: Vec<Vec<LeapfrogFollower>> = vec![Vec::new(); var_order.len()];
        for (d, parts) in level_participants.iter_mut().enumerate() {
            parts.sort_by(|&(ia, la), &(ib, lb)| {
                let ea = participant_est_card(rel_cards[ia], la, total_nodes);
                let eb = participant_est_card(rel_cards[ib], lb, total_nodes);
                ea.total_cmp(&eb).then_with(|| ia.cmp(&ib))
            });

            if parts.len() >= 2 {
                type LevelKey = (
                    PageId,
                    Vec<PrefixBindingKey>,
                    Vec<(usize, usize, usize)>,
                    usize,
                    usize,
                );
                let mut seen: HashMap<LevelKey, usize> = HashMap::with_capacity(parts.len());
                let mut active = Vec::with_capacity(parts.len());

                for &(iter_idx, iter_lvl) in parts.iter() {
                    let sig = &trie_sigs[iter_idx];
                    let (col_pos, col_width, _) = sig.cols[iter_lvl];
                    let key: LevelKey = (
                        sig.root_page_id,
                        sig.prefix.clone(),
                        sig.cols[..iter_lvl].to_vec(),
                        col_pos,
                        col_width,
                    );
                    if let Some(&leader_iter_idx) = seen.get(&key) {
                        level_followers[d].push(LeapfrogFollower {
                            follower_iter_idx: iter_idx,
                            leader_iter_idx,
                            iter_lvl,
                        });
                    } else {
                        seen.insert(key, iter_idx);
                        active.push((iter_idx, iter_lvl));
                    }
                }
                *parts = active;
            }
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
                    followers: std::mem::take(&mut level_followers[d]),
                }
            })
            .collect();

        Ok(Some((
            LeapfrogJoin::new_concrete(trie_iters, levels),
            var_order,
        )))
    }

    /// Extracts a Leapfrog-eligible connected multi-way core from a mixed BGP containing
    /// non-Leapfrog predicates (property ranges, RPQs, self-loops, 0-free-var existence checks,
    /// tensor/DateTime equalities, disjoint vars, or permutation-incompatible edges).
    ///
    /// Returns `Ok(None)` if no connected subset of at least 2 eligible relations with a shared
    /// join variable can be compiled into a `LeapfrogJoin`.
    pub fn try_partition_mixed(
        catalog: &Arc<GraphCatalog>,
        bgp: &OpBasicGraphPattern,
        safe_assigned_vars: &HashSet<Var>,
    ) -> Result<Option<MixedBgpPartition>> {
        #[derive(Clone, Copy)]
        enum CandKind {
            NodeLabel(usize),
            Edge(usize),
            NodeProperty(usize),
            EdgeProperty(usize),
        }

        let mut remainder = OpBasicGraphPattern::new();
        remainder.node_property_ranges = bgp.node_property_ranges.clone();
        remainder.edge_property_ranges = bgp.edge_property_ranges.clone();
        remainder.paths = bgp.paths.clone();

        let mut cand_kinds: Vec<CandKind> = Vec::new();
        let mut cand_rels: Vec<LeapfrogRel> = Vec::new();

        for (i, nl) in bgp.node_labels.iter().enumerate() {
            let (label, label_id) = match &nl.label {
                VarOr::Var(v) => (VarOr::Var(v.clone()), None),
                VarOr::Term(name) => {
                    let lid = catalog.get_label_id(name);
                    if !lid.is_valid() {
                        return Ok(None);
                    }
                    (VarOr::Term(lid.to_4_bytes()), Some(lid))
                }
            };
            let node = match &nl.node {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
            };
            let rel = LeapfrogRel::NodeLabel {
                node,
                label,
                label_id,
            };
            if rel_free_vars(&rel, safe_assigned_vars).is_empty() {
                remainder.node_labels.push(nl.clone());
            } else {
                cand_kinds.push(CandKind::NodeLabel(i));
                cand_rels.push(rel);
            }
        }

        for (i, e) in bgp.edges.iter().enumerate() {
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
                remainder.edges.push(e.clone());
                continue;
            }
            let (label, label_id) = match &e.label {
                VarOr::Var(v) => (VarOr::Var(v.clone()), None),
                VarOr::Term(name) => {
                    let lid = catalog.get_label_id(name);
                    if !lid.is_valid() {
                        return Ok(None);
                    }
                    (VarOr::Term(lid.to_4_bytes()), Some(lid))
                }
            };
            let from = match &e.from {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
            };
            let to = match &e.to {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
            };
            let edge = match &e.edge {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(eid) => VarOr::Term(eid.to_6_bytes()),
            };
            let rel = LeapfrogRel::Edge {
                from,
                to,
                label,
                label_id,
                edge,
            };
            if rel_free_vars(&rel, safe_assigned_vars).is_empty() {
                remainder.edges.push(e.clone());
            } else {
                cand_kinds.push(CandKind::Edge(i));
                cand_rels.push(rel);
            }
        }

        for (i, np) in bgp.node_properties.iter().enumerate() {
            if np.value.is_tensor() {
                remainder.node_properties.push(np.clone());
                continue;
            }
            let kid = catalog.get_key_id(&np.key);
            if !kid.is_valid() {
                return Ok(None);
            }
            let Some(values) = point_values(catalog, &catalog.key_value_node, kid, &np.value)?
            else {
                remainder.node_properties.push(np.clone());
                continue;
            };
            let node = match &np.node {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
            };
            let rel = LeapfrogRel::NodeProperty {
                node,
                key: kid,
                values,
            };
            if rel_free_vars(&rel, safe_assigned_vars).is_empty() {
                remainder.node_properties.push(np.clone());
            } else {
                cand_kinds.push(CandKind::NodeProperty(i));
                cand_rels.push(rel);
            }
        }

        for (i, ep) in bgp.edge_properties.iter().enumerate() {
            if ep.value.is_tensor() {
                remainder.edge_properties.push(ep.clone());
                continue;
            }
            let kid = catalog.get_key_id(&ep.key);
            if !kid.is_valid() {
                return Ok(None);
            }
            let Some(values) = point_values(catalog, &catalog.key_value_edge, kid, &ep.value)?
            else {
                remainder.edge_properties.push(ep.clone());
                continue;
            };
            let edge = match &ep.edge {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(eid) => VarOr::Term(eid.to_6_bytes()),
            };
            let rel = LeapfrogRel::EdgeProperty {
                edge,
                key: kid,
                values,
            };
            if rel_free_vars(&rel, safe_assigned_vars).is_empty() {
                remainder.edge_properties.push(ep.clone());
            } else {
                cand_kinds.push(CandKind::EdgeProperty(i));
                cand_rels.push(rel);
            }
        }

        if cand_rels.len() < 2 {
            return Ok(None);
        }

        // Partition `cand_rels` into connected components on free variables so isolated
        // single-relation islands (e.g. `(?d :Target)` linked only via an RPQ in `remainder`)
        // stay in `remainder` instead of forcing a Cartesian product inside Leapfrog.
        let cand_vars: Vec<Vec<Var>> = cand_rels
            .iter()
            .map(|r| rel_free_vars(r, safe_assigned_vars))
            .collect();
        let n = cand_rels.len();
        let mut visited = vec![false; n];
        let mut best_comp: Vec<usize> = Vec::new();
        for start in 0..n {
            if visited[start] {
                continue;
            }
            let mut comp = vec![start];
            visited[start] = true;
            let mut head = 0;
            while head < comp.len() {
                let u = comp[head];
                head += 1;
                for v in 0..n {
                    if !visited[v] && cand_vars[u].iter().any(|var| cand_vars[v].contains(var)) {
                        visited[v] = true;
                        comp.push(v);
                    }
                }
            }
            if comp.len() > best_comp.len() {
                best_comp = comp;
            }
        }

        if best_comp.len() < 2 {
            return Ok(None);
        }

        let in_best: HashSet<usize> = best_comp.iter().copied().collect();

        // Check variable ordering & B+Tree permutation coverage on `best_comp`.
        // If all relations in `best_comp` fit some candidate order, use all of them; otherwise
        // pick the largest connected subset (>= 2 rels with a shared join var) that fits.
        let total_nodes = (catalog.node_count_estimation().max(1)) as f64;
        let sub_rels: Vec<&LeapfrogRel> = best_comp.iter().map(|&i| &cand_rels[i]).collect();
        let sub_vars: Vec<Vec<Var>> = best_comp.iter().map(|&i| cand_vars[i].clone()).collect();
        let sub_cards: Vec<f64> = sub_rels
            .iter()
            .map(|r| estimate_rel_cardinality(catalog, r, safe_assigned_vars))
            .collect::<Result<Vec<f64>>>()?;

        let mut var_counts: HashMap<Var, usize> = HashMap::new();
        for vs in &sub_vars {
            for v in vs {
                *var_counts.entry(v.clone()).or_insert(0) += 1;
            }
        }
        if !var_counts.values().any(|&c| c >= 2) {
            return Ok(None);
        }

        let mut join_vars: Vec<Var> = var_counts
            .iter()
            .filter(|(_, c)| **c >= 2)
            .map(|(v, _)| v.clone())
            .collect();
        join_vars.sort_by_key(|v| v.id);
        let mut enum_vars: Vec<Var> = var_counts
            .iter()
            .filter(|(_, c)| **c == 1)
            .map(|(v, _)| v.clone())
            .collect();
        enum_vars.sort_by_key(|v| v.id);

        let mut candidate_orders: Vec<Vec<Var>> = Vec::new();
        let mut start_vars = join_vars.clone();
        start_vars.sort_by(|a, b| {
            let ca = var_min_base_card(a, &sub_vars, &sub_cards);
            let cb = var_min_base_card(b, &sub_vars, &sub_cards);
            ca.total_cmp(&cb)
                .then_with(|| var_counts[b].cmp(&var_counts[a]))
                .then_with(|| a.id.cmp(&b.id))
        });
        for start_v in start_vars.iter().take(start_vars.len().min(8)) {
            let mut order = build_connected_greedy_order(
                start_v,
                &join_vars,
                &sub_vars,
                &sub_cards,
                &var_counts,
                total_nodes,
            );
            order.extend(enum_vars.iter().cloned());
            if !candidate_orders.contains(&order) {
                candidate_orders.push(order);
            }
        }
        let mut deg_vars = join_vars.clone();
        deg_vars.sort_by(|a, b| {
            var_counts[b]
                .cmp(&var_counts[a])
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut deg_order = deg_vars.clone();
        deg_order.extend(enum_vars.iter().cloned());
        if !candidate_orders.contains(&deg_order) {
            candidate_orders.push(deg_order);
        }
        if deg_vars.len() > 1 && deg_vars.len() <= 8 {
            for rot in 1..deg_vars.len() {
                let mut rotated = deg_vars.clone();
                rotated.rotate_left(rot);
                rotated.extend(enum_vars.iter().cloned());
                if !candidate_orders.contains(&rotated) {
                    candidate_orders.push(rotated);
                }
            }
        }

        let mut chosen_local_idxs: Vec<usize> = Vec::new();
        for cand in &candidate_orders {
            let pos_map: HashMap<Var, usize> = cand
                .iter()
                .enumerate()
                .map(|(i, v)| (v.clone(), i))
                .collect();
            let compat: Vec<usize> = (0..sub_rels.len())
                .filter(|&k| can_build_trie_iter(sub_rels[k], safe_assigned_vars, &pos_map))
                .collect();
            if compat.len() == sub_rels.len() {
                chosen_local_idxs = compat;
                break;
            }
            if compat.len() > chosen_local_idxs.len() {
                // Keep only if the compatible subset has at least one shared join variable
                let mut c_counts: HashMap<&Var, usize> = HashMap::new();
                for &k in &compat {
                    for v in &sub_vars[k] {
                        *c_counts.entry(v).or_insert(0) += 1;
                    }
                }
                if c_counts.values().any(|&c| c >= 2) {
                    chosen_local_idxs = compat;
                }
            }
        }

        if chosen_local_idxs.len() < 2 {
            return Ok(None);
        }

        let selected_global: HashSet<usize> = chosen_local_idxs
            .iter()
            .map(|&local_i| best_comp[local_i])
            .collect();

        // Build `core_bgp` and push unselected candidates into `remainder`
        let mut core_bgp = OpBasicGraphPattern::new();
        let mut core_vars: HashSet<Var> = HashSet::new();

        for (cand_idx, kind) in cand_kinds.iter().enumerate() {
            let in_core = in_best.contains(&cand_idx) && selected_global.contains(&cand_idx);
            let target = if in_core {
                &mut core_bgp
            } else {
                &mut remainder
            };
            match *kind {
                CandKind::NodeLabel(i) => {
                    let nl = bgp.node_labels[i].clone();
                    if in_core {
                        if let Some(v) = nl.node.get_var() {
                            core_vars.insert(v.clone());
                        }
                        if let Some(v) = nl.label.get_var() {
                            core_vars.insert(v.clone());
                        }
                    }
                    target.node_labels.push(nl);
                }
                CandKind::Edge(i) => {
                    let e = bgp.edges[i].clone();
                    if in_core {
                        for v in [
                            e.from.get_var(),
                            e.to.get_var(),
                            e.label.get_var(),
                            e.edge.get_var(),
                        ]
                        .into_iter()
                        .flatten()
                        {
                            core_vars.insert(v.clone());
                        }
                    }
                    target.edges.push(e);
                }
                CandKind::NodeProperty(i) => {
                    let np = bgp.node_properties[i].clone();
                    if in_core && let Some(v) = np.node.get_var() {
                        core_vars.insert(v.clone());
                    }
                    target.node_properties.push(np);
                }
                CandKind::EdgeProperty(i) => {
                    let ep = bgp.edge_properties[i].clone();
                    if in_core && let Some(v) = ep.edge.get_var() {
                        core_vars.insert(v.clone());
                    }
                    target.edge_properties.push(ep);
                }
            }
        }

        // Preserve disjoint vars not covered by `core_bgp`
        for dv in &bgp.disjoint_vars {
            if !core_vars.contains(dv) {
                remainder.disjoint_vars.push(dv.clone());
            }
        }

        // Must actually have a non-empty remainder; if nothing is left over, `try_build` handles it
        let has_remainder = !remainder.node_labels.is_empty()
            || !remainder.edges.is_empty()
            || !remainder.node_properties.is_empty()
            || !remainder.edge_properties.is_empty()
            || !remainder.node_property_ranges.is_empty()
            || !remainder.edge_property_ranges.is_empty()
            || !remainder.paths.is_empty()
            || !remainder.disjoint_vars.is_empty();
        if !has_remainder {
            return Ok(None);
        }

        // Estimate core output cardinality for GreedyOptimizer costing:
        // Start from minimum relation cardinality and damp additional relations by bound vars.
        let mut core_card_list: Vec<(f64, usize)> = chosen_local_idxs
            .iter()
            .map(|&k| (sub_cards[k], k))
            .collect();
        core_card_list.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut covered: HashSet<Var> = HashSet::new();
        let mut est_output = 1.0f64;
        for (idx_pos, (card, k)) in core_card_list.into_iter().enumerate() {
            let bound_count = sub_vars[k].iter().filter(|v| covered.contains(*v)).count();
            if idx_pos == 0 {
                est_output = card.max(1.0);
            } else if bound_count > 0 {
                est_output = (est_output * (card / total_nodes.powi(bound_count as i32))).max(1.0);
            } else {
                est_output = (est_output * card).max(1.0);
            }
            for v in &sub_vars[k] {
                covered.insert(v.clone());
            }
        }

        Ok(Some(MixedBgpPartition {
            core_bgp,
            remainder_bgp: remainder,
            core_vars,
            estimated_core_output: est_output,
        }))
    }
}

/// Point value records for an equality relation, keeping only encodings `key` holds in
/// `kv_tree`. `None` when Leapfrog cannot use them: nothing matches (the greedy planner returns
/// an empty result) or some match is a range (e.g. a DateTime instant across types).
fn point_values(
    catalog: &GraphCatalog,
    kv_tree: &crate::storage::bplus_tree::BPlusTree<19>,
    key: KeyId,
    value: &crate::catalog::Value,
) -> Result<Option<Vec<[u8; 9]>>> {
    let mut ranges = equality_value_ranges(catalog, value)?;
    if ranges.is_empty() || !ranges.iter().all(is_point) {
        return Ok(None);
    }
    retain_present_ranges(kv_tree, key, &mut ranges)?;
    if ranges.is_empty() {
        return Ok(None);
    }
    Ok(Some(ranges.into_iter().map(|(v, _)| v).collect()))
}

#[inline]
fn participant_est_card(base_card: f64, iter_lvl: usize, total_nodes: f64) -> f64 {
    if iter_lvl == 0 {
        base_card
    } else {
        (base_card / total_nodes.powi(iter_lvl as i32)).max(1.0)
    }
}

fn var_min_base_card(var: &Var, rel_vars_list: &[Vec<Var>], rel_cards: &[f64]) -> f64 {
    let mut best = f64::INFINITY;
    for (vs, &card) in rel_vars_list.iter().zip(rel_cards.iter()) {
        if vs.contains(var) && card < best {
            best = card;
        }
    }
    best
}

/// Constructs a connected, cardinality-aware ordering of `join_vars` starting from `start_var`.
/// Always prefers variables connected to already-placed variables to avoid spurious Cartesian products.
fn build_connected_greedy_order(
    start_var: &Var,
    join_vars: &[Var],
    rel_vars_list: &[Vec<Var>],
    rel_cards: &[f64],
    var_counts: &HashMap<Var, usize>,
    total_nodes: f64,
) -> Vec<Var> {
    let mut order = Vec::with_capacity(join_vars.len());
    let mut placed: HashSet<Var> = HashSet::with_capacity(join_vars.len());
    order.push(start_var.clone());
    placed.insert(start_var.clone());

    while order.len() < join_vars.len() {
        let mut best_var: Option<&Var> = None;
        let mut best_key: (bool, f64, usize, usize) = (false, f64::INFINITY, 0, usize::MAX);
        // Key: (not_connected, effective_min_card, neg_bound_rels, var_id)
        // Lower is better -> connected (false) < disconnected (true)

        for cand in join_vars {
            if placed.contains(cand) {
                continue;
            }

            let mut connected = false;
            let mut bound_rels = 0usize;
            let mut min_eff_card = f64::INFINITY;

            for (vs, &base_card) in rel_vars_list.iter().zip(rel_cards.iter()) {
                if !vs.contains(cand) {
                    continue;
                }
                let bound_in_rel = vs.iter().filter(|v| placed.contains(*v)).count();
                let eff_card = if bound_in_rel > 0 {
                    connected = true;
                    bound_rels += 1;
                    (base_card / total_nodes.powi(bound_in_rel as i32)).max(1.0)
                } else {
                    base_card
                };
                if eff_card < min_eff_card {
                    min_eff_card = eff_card;
                }
            }

            // Tie-break: prefer variables closing more bound relations, then higher total degree, then var.id
            let score_key = (
                !connected,
                min_eff_card,
                usize::MAX - bound_rels,
                usize::MAX - var_counts[cand],
            );
            let better = match best_var {
                None => true,
                Some(prev) => score_key
                    .0
                    .cmp(&best_key.0)
                    .then_with(|| score_key.1.total_cmp(&best_key.1))
                    .then_with(|| score_key.2.cmp(&best_key.2))
                    .then_with(|| score_key.3.cmp(&best_key.3))
                    .then_with(|| cand.id.cmp(&prev.id))
                    .is_lt(),
            };
            if better {
                best_var = Some(cand);
                best_key = score_key;
            }
        }

        let next = best_var.unwrap().clone();
        placed.insert(next.clone());
        order.push(next);
    }

    order
}

fn estimate_rel_cardinality(
    catalog: &Arc<GraphCatalog>,
    rel: &LeapfrogRel,
    safe: &HashSet<Var>,
) -> Result<f64> {
    let total_nodes = (catalog.node_count_estimation().max(1)) as f64;
    let total_edges = (catalog.edge_count_estimation().max(1)) as f64;

    match rel {
        LeapfrogRel::NodeLabel {
            node,
            label,
            label_id,
        } => {
            if let Some(lid) = *label_id {
                if is_bound(node, safe) {
                    Ok(1.0)
                } else {
                    Ok((catalog.nodes_with_label_count(lid).max(1)) as f64)
                }
            } else if let VarOr::Term(nid_bytes) = node {
                let mut min = [0u8; 10];
                let mut max = [0xFFu8; 10];
                min[0..6].copy_from_slice(nid_bytes);
                max[0..6].copy_from_slice(nid_bytes);
                Ok(catalog
                    .node_label
                    .estimate_records(&Record::new(min), &Record::new(max))?
                    .max(1.0))
            } else if is_bound(node, safe) {
                let total_nl = (catalog.node_labels_count_estimation().max(1)) as f64;
                Ok((total_nl / total_nodes).max(1.0))
            } else if is_bound(label, safe) {
                let total_nl = (catalog.node_labels_count_estimation().max(1)) as f64;
                Ok((total_nl / 10.0).max(1.0))
            } else {
                Ok((catalog.node_labels_count_estimation().max(1)) as f64)
            }
        }
        LeapfrogRel::NodeProperty { key, values, .. } => {
            let mut total = 0.0;
            for value in values {
                let mut min = [0u8; 19];
                let mut max = [0xFFu8; 19];
                min[0..4].copy_from_slice(&key.to_4_bytes());
                min[4..13].copy_from_slice(value);
                max[0..4].copy_from_slice(&key.to_4_bytes());
                max[4..13].copy_from_slice(value);
                total += catalog
                    .key_value_node
                    .estimate_records(&Record::new(min), &Record::new(max))?;
            }
            Ok(total.max(1.0))
        }
        LeapfrogRel::EdgeProperty { key, values, .. } => {
            let mut total = 0.0;
            for value in values {
                let mut min = [0u8; 19];
                let mut max = [0xFFu8; 19];
                min[0..4].copy_from_slice(&key.to_4_bytes());
                min[4..13].copy_from_slice(value);
                max[0..4].copy_from_slice(&key.to_4_bytes());
                max[4..13].copy_from_slice(value);
                total += catalog
                    .key_value_edge
                    .estimate_records(&Record::new(min), &Record::new(max))?;
            }
            Ok(total.max(1.0))
        }
        LeapfrogRel::Edge {
            from,
            to,
            label,
            label_id,
            edge,
        } => {
            if is_bound(edge, safe) {
                return Ok(1.0);
            }
            if let Some(lid) = *label_id {
                let l_bytes = lid.to_4_bytes();
                if let VarOr::Term(from_bytes) = from {
                    let mut min = [0u8; 22];
                    let mut max = [0xFFu8; 22];
                    min[0..4].copy_from_slice(&l_bytes);
                    min[4..10].copy_from_slice(from_bytes);
                    max[0..4].copy_from_slice(&l_bytes);
                    max[4..10].copy_from_slice(from_bytes);
                    return Ok(catalog
                        .label_from_to_edge
                        .estimate_records(&Record::new(min), &Record::new(max))?
                        .max(1.0));
                }
                if let VarOr::Term(to_bytes) = to {
                    let mut min = [0u8; 22];
                    let mut max = [0xFFu8; 22];
                    min[0..4].copy_from_slice(&l_bytes);
                    min[4..10].copy_from_slice(to_bytes);
                    max[0..4].copy_from_slice(&l_bytes);
                    max[4..10].copy_from_slice(to_bytes);
                    return Ok(catalog
                        .label_to_from_edge
                        .estimate_records(&Record::new(min), &Record::new(max))?
                        .max(1.0));
                }
                let l_count = (catalog.edges_with_label_count(lid).max(1)) as f64;
                if is_bound(from, safe) || is_bound(to, safe) {
                    return Ok((l_count / total_nodes).max(1.0));
                }
                return Ok(l_count);
            }
            if let VarOr::Term(from_bytes) = from {
                let mut min = [0u8; 22];
                let mut max = [0xFFu8; 22];
                min[0..6].copy_from_slice(from_bytes);
                max[0..6].copy_from_slice(from_bytes);
                return Ok(catalog
                    .from_to_label_edge
                    .estimate_records(&Record::new(min), &Record::new(max))?
                    .max(1.0));
            }
            if let VarOr::Term(to_bytes) = to {
                let mut min = [0u8; 22];
                let mut max = [0xFFu8; 22];
                min[0..6].copy_from_slice(to_bytes);
                max[0..6].copy_from_slice(to_bytes);
                return Ok(catalog
                    .to_label_from_edge
                    .estimate_records(&Record::new(min), &Record::new(max))?
                    .max(1.0));
            }
            let mut est = total_edges;
            if is_bound(from, safe) {
                est = (est / total_nodes).max(1.0);
            }
            if is_bound(to, safe) {
                est = (est / total_nodes).max(1.0);
            }
            if is_bound(label, safe) {
                est = (est / 10.0).max(1.0);
            }
            Ok(est)
        }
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
        LeapfrogRel::NodeLabel { node, label, .. } => {
            push_if_free(node.get_var());
            push_if_free(label.get_var());
        }
        LeapfrogRel::Edge {
            from,
            to,
            label,
            edge,
            ..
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

#[derive(Clone, Copy)]
enum SlotCheck<'a> {
    Bound,
    Free(&'a Var),
}

fn slot_check<'a, T>(v: &'a VarOr<T>, safe: &HashSet<Var>) -> SlotCheck<'a> {
    match v {
        VarOr::Term(_) => SlotCheck::Bound,
        VarOr::Var(var) if safe.contains(var) => SlotCheck::Bound,
        VarOr::Var(var) => SlotCheck::Free(var),
    }
}

/// Pure, zero-allocation layout check matching `try_layout` semantics.
fn layout_matches(slots: &[SlotCheck<'_>], pos_map: &HashMap<Var, usize>) -> bool {
    let mut seen_free = false;
    let mut prev_pos: Option<usize> = None;

    for &slot in slots {
        match slot {
            SlotCheck::Bound => {
                if seen_free {
                    return false;
                }
            }
            SlotCheck::Free(v) => {
                seen_free = true;
                let Some(&p) = pos_map.get(v) else {
                    return false;
                };
                if let Some(prev) = prev_pos
                    && p <= prev
                {
                    return false;
                }
                prev_pos = Some(p);
            }
        }
    }
    seen_free
}

fn can_build_trie_iter(
    rel: &LeapfrogRel,
    safe: &HashSet<Var>,
    pos_map: &HashMap<Var, usize>,
) -> bool {
    match rel {
        LeapfrogRel::NodeLabel { node, label, .. } => {
            let s_node = slot_check(node, safe);
            let s_label = slot_check(label, safe);
            layout_matches(&[s_label, s_node], pos_map)
                || layout_matches(&[s_node, s_label], pos_map)
        }
        LeapfrogRel::NodeProperty { node, .. } => {
            let s_node = slot_check(node, safe);
            layout_matches(&[SlotCheck::Bound, SlotCheck::Bound, s_node], pos_map)
        }
        LeapfrogRel::EdgeProperty { edge, .. } => {
            let s_edge = slot_check(edge, safe);
            layout_matches(&[SlotCheck::Bound, SlotCheck::Bound, s_edge], pos_map)
        }
        LeapfrogRel::Edge {
            from,
            to,
            label,
            edge,
            ..
        } => {
            let s_from = slot_check(from, safe);
            let s_to = slot_check(to, safe);
            let s_label = slot_check(label, safe);
            let s_edge = slot_check(edge, safe);
            layout_matches(&[s_label, s_from, s_to, s_edge], pos_map)
                || layout_matches(&[s_label, s_to, s_from, s_edge], pos_map)
                || layout_matches(&[s_from, s_to, s_label, s_edge], pos_map)
                || layout_matches(&[s_to, s_label, s_from, s_edge], pos_map)
                || layout_matches(&[s_edge, s_from, s_to, s_label], pos_map)
        }
    }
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
) -> Option<(ConcreteTrieIter, Vec<Var>, TrieSig)> {
    match rel {
        LeapfrogRel::NodeLabel { node, label, .. } => {
            let s_node = to_slot(node);
            let s_label = to_slot(label);

            // Try LabelNode (Label 0..4, Node 4..10) first if label is bound or precedes node
            if let Some((pb, cols, vars)) =
                try_layout::<10>(&[(&s_label, 0, 4), (&s_node, 4, 6)], safe, pos_map)
            {
                let sig = make_trie_sig(catalog.label_node.root_page_id, &pb, &cols, &vars);
                let it = BptTrieIter::new(catalog.label_node.clone(), "label_node", pb, cols);
                return Some((ConcreteTrieIter::W10(it), vars, sig));
            }
            if let Some((pb, cols, vars)) =
                try_layout::<10>(&[(&s_node, 0, 6), (&s_label, 6, 4)], safe, pos_map)
            {
                let sig = make_trie_sig(catalog.node_label.root_page_id, &pb, &cols, &vars);
                let it = BptTrieIter::new(catalog.node_label.clone(), "node_label", pb, cols);
                return Some((ConcreteTrieIter::W10(it), vars, sig));
            }
            None
        }
        LeapfrogRel::NodeProperty { node, key, values } => {
            if is_bound(node, safe) {
                return None;
            }
            let s_node = to_slot(node);
            let s_key = SlotTarget::Fixed(key.to_4_bytes().to_vec());
            let mut children = Vec::with_capacity(values.len());
            let mut sig: Option<TrieSig> = None;
            let mut out_vars = Vec::new();
            for value in values {
                let s_val = SlotTarget::Fixed(value.to_vec());
                let (pb, cols, vars) = try_layout::<19>(
                    &[(&s_key, 0, 4), (&s_val, 4, 9), (&s_node, 13, 6)],
                    safe,
                    pos_map,
                )?;
                let child_sig =
                    make_trie_sig(catalog.key_value_node.root_page_id, &pb, &cols, &vars);
                // A union's signature lists every child's prefix, so it only matches an
                // identical union when deduplicating identical-prefix participants.
                match &mut sig {
                    None => sig = Some(child_sig),
                    Some(s) => s.prefix.extend(child_sig.prefix),
                }
                children.push(BptTrieIter::new(
                    catalog.key_value_node.clone(),
                    "key_value_node",
                    pb,
                    cols,
                ));
                out_vars = vars;
            }
            let iter = if children.len() == 1 {
                ConcreteTrieIter::W19(children.pop().unwrap())
            } else {
                ConcreteTrieIter::Dynamic(Box::new(UnionTrieIter::new(children)))
            };
            Some((iter, out_vars, sig?))
        }
        LeapfrogRel::EdgeProperty { edge, key, values } => {
            if is_bound(edge, safe) {
                return None;
            }
            let s_edge = to_slot(edge);
            let s_key = SlotTarget::Fixed(key.to_4_bytes().to_vec());
            let mut children = Vec::with_capacity(values.len());
            let mut sig: Option<TrieSig> = None;
            let mut out_vars = Vec::new();
            for value in values {
                let s_val = SlotTarget::Fixed(value.to_vec());
                let (pb, cols, vars) = try_layout::<19>(
                    &[(&s_key, 0, 4), (&s_val, 4, 9), (&s_edge, 13, 6)],
                    safe,
                    pos_map,
                )?;
                let child_sig =
                    make_trie_sig(catalog.key_value_edge.root_page_id, &pb, &cols, &vars);
                // A union's signature lists every child's prefix, so it only matches an
                // identical union when deduplicating identical-prefix participants.
                match &mut sig {
                    None => sig = Some(child_sig),
                    Some(s) => s.prefix.extend(child_sig.prefix),
                }
                children.push(BptTrieIter::new(
                    catalog.key_value_edge.clone(),
                    "key_value_edge",
                    pb,
                    cols,
                ));
                out_vars = vars;
            }
            let iter = if children.len() == 1 {
                ConcreteTrieIter::W19(children.pop().unwrap())
            } else {
                ConcreteTrieIter::Dynamic(Box::new(UnionTrieIter::new(children)))
            };
            Some((iter, out_vars, sig?))
        }
        LeapfrogRel::Edge {
            from,
            to,
            label,
            edge,
            ..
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
                let sig = make_trie_sig(catalog.label_from_to_edge.root_page_id, &pb, &cols, &vars);
                let it = BptTrieIter::new(
                    catalog.label_from_to_edge.clone(),
                    "label_from_to_edge",
                    pb,
                    cols,
                );
                return Some((ConcreteTrieIter::W22(it), vars, sig));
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
                let sig = make_trie_sig(catalog.label_to_from_edge.root_page_id, &pb, &cols, &vars);
                let it = BptTrieIter::new(
                    catalog.label_to_from_edge.clone(),
                    "label_to_from_edge",
                    pb,
                    cols,
                );
                return Some((ConcreteTrieIter::W22(it), vars, sig));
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
                let sig = make_trie_sig(catalog.from_to_label_edge.root_page_id, &pb, &cols, &vars);
                let it = BptTrieIter::new(
                    catalog.from_to_label_edge.clone(),
                    "from_to_label_edge",
                    pb,
                    cols,
                );
                return Some((ConcreteTrieIter::W22(it), vars, sig));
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
                let sig = make_trie_sig(catalog.to_label_from_edge.root_page_id, &pb, &cols, &vars);
                let it = BptTrieIter::new(
                    catalog.to_label_from_edge.clone(),
                    "to_label_from_edge",
                    pb,
                    cols,
                );
                return Some((ConcreteTrieIter::W22(it), vars, sig));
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
                let sig = make_trie_sig(catalog.edge_from_to_label.root_page_id, &pb, &cols, &vars);
                let it = BptTrieIter::new(
                    catalog.edge_from_to_label.clone(),
                    "edge_from_to_label",
                    pb,
                    cols,
                );
                return Some((ConcreteTrieIter::W22(it), vars, sig));
            }
            None
        }
    }
}
