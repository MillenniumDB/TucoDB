use std::fmt::{self, Write as _};

use crate::catalog::GraphCatalog;
use crate::catalog::ids::{EdgeId, LabelId, NodeId};

/// A single directed edge hop along a [`GraphPath`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PathStep {
    pub edge_id: EdgeId,
    pub label_id: LabelId,
    /// `false`: outgoing edge `u -[:Label]-> v`; `true`: incoming edge `u <-[:Label]- v`.
    pub inverse: bool,
    pub node_id: NodeId,
}

/// First-class materialized graph path storing start node and every traversed `(edge, label,
/// direction, target_node)` hop.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GraphPath {
    pub start: NodeId,
    pub steps: Vec<PathStep>,
}

impl GraphPath {
    pub fn new(start: NodeId, steps: Vec<PathStep>) -> Self {
        Self { start, steps }
    }

    /// Number of edges (hops) in the path.
    #[inline]
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// Returns `true` if this is a 0-length path (`(n)`).
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Total number of nodes along the path (`steps.len() + 1`).
    #[inline]
    pub fn node_count(&self) -> usize {
        self.steps.len() + 1
    }

    /// Final node of the path (`start` for 0-length paths).
    #[inline]
    pub fn end(&self) -> NodeId {
        self.steps.last().map_or(self.start, |s| s.node_id)
    }

    /// Iterates over every node ID along the path from start to end.
    pub fn nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::once(self.start).chain(self.steps.iter().map(|s| s.node_id))
    }

    /// Iterates over every edge ID along the path in traversal order.
    pub fn edges(&self) -> impl Iterator<Item = EdgeId> + '_ {
        self.steps.iter().map(|s| s.edge_id)
    }

    /// Returns the reversed path (swapping start/end, reversing step order, and flipping each
    /// edge's `inverse` flag).
    pub fn reverse(&self) -> Self {
        if self.steps.is_empty() {
            return self.clone();
        }
        let new_start = self.end();
        let mut new_steps = Vec::with_capacity(self.steps.len());
        for i in (0..self.steps.len()).rev() {
            let step = self.steps[i];
            let prev_node = if i == 0 {
                self.start
            } else {
                self.steps[i - 1].node_id
            };
            new_steps.push(PathStep {
                edge_id: step.edge_id,
                label_id: step.label_id,
                inverse: !step.inverse,
                node_id: prev_node,
            });
        }
        Self {
            start: new_start,
            steps: new_steps,
        }
    }

    /// Formats the path using human-readable node and label names from `catalog`, e.g.:
    /// `(P1)-[:Knows]->(P2)<-[:Follows]-(P3)`.
    pub fn format_with_catalog(&self, catalog: &GraphCatalog) -> String {
        self.format_with_cache(catalog, &mut NameCache::default())
    }

    /// Formats the path including edge IDs on every hop, e.g.:
    /// `(P1)-[_e0 :Knows]->(P2)<-[_e1 :Follows]-(P3)`.
    pub fn format_with_catalog_edges(&self, catalog: &GraphCatalog) -> String {
        self.format_with_cache_edges(catalog, &mut NameCache::default())
    }

    /// Same as [`Self::format_with_catalog`], resolving node and label names through `cache` so
    /// callers formatting many paths (`STR(?p)` over millions of rows, CLI output) pay one catalog
    /// lookup per distinct node instead of one B+Tree descent per node occurrence.
    pub fn format_with_cache(&self, catalog: &GraphCatalog, cache: &mut NameCache) -> String {
        self.format_with_cache_options(catalog, cache, false)
    }

    /// Same as [`Self::format_with_catalog_edges`], resolving names through `cache`.
    pub fn format_with_cache_edges(&self, catalog: &GraphCatalog, cache: &mut NameCache) -> String {
        self.format_with_cache_options(catalog, cache, true)
    }

    /// Formats the path through `cache`, optionally including edge IDs (`_e<id>`).
    pub fn format_with_cache_options(
        &self,
        catalog: &GraphCatalog,
        cache: &mut NameCache,
        include_edges: bool,
    ) -> String {
        // Typical rendered hop: `-[:Label]->(Name)` or `-[_e0 :Label]->(Name)`.
        let per_step = if include_edges { 32 } else { 24 };
        let mut out = String::with_capacity(16 + self.steps.len() * per_step);
        self.write_with_cache_options(&mut out, catalog, cache, include_edges);
        out
    }

    /// Appends the formatted path to `out` (see [`Self::format_with_cache`]).
    pub fn write_with_cache(
        &self,
        out: &mut String,
        catalog: &GraphCatalog,
        cache: &mut NameCache,
    ) {
        self.write_with_cache_options(out, catalog, cache, false);
    }

    /// Appends the edge-inclusive formatted path to `out` (see [`Self::format_with_cache_edges`]).
    pub fn write_with_cache_edges(
        &self,
        out: &mut String,
        catalog: &GraphCatalog,
        cache: &mut NameCache,
    ) {
        self.write_with_cache_options(out, catalog, cache, true);
    }

    /// Appends the formatted path to `out`, optionally including edge IDs (`_e<id>`).
    pub fn write_with_cache_options(
        &self,
        out: &mut String,
        catalog: &GraphCatalog,
        cache: &mut NameCache,
        include_edges: bool,
    ) {
        out.push('(');
        out.push_str(cache.node_name(self.start, catalog));
        out.push(')');
        for step in &self.steps {
            let label = cache.label_name(step.label_id, catalog);
            if step.inverse {
                out.push_str("<-[");
                if include_edges {
                    let _ = write!(out, "_e{} ", step.edge_id.id);
                }
                out.push(':');
                out.push_str(label);
                out.push_str("]-");
            } else {
                out.push_str("-[");
                if include_edges {
                    let _ = write!(out, "_e{} ", step.edge_id.id);
                }
                out.push(':');
                out.push_str(label);
                out.push_str("]->");
            }
            out.push('(');
            out.push_str(cache.node_name(step.node_id, catalog));
            out.push(')');
        }
    }
}

/// Multiplicative hasher for dense integer node IDs (avoids SipHash in the hot formatting loop).
#[derive(Default)]
struct IdHasher(u64);

impl std::hash::Hasher for IdHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ b as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

/// Memo of rendered node and label names used when formatting many [`GraphPath`]s.
///
/// Holds the exact text [`GraphPath::format_with_catalog`] would print for each node (`Display`
/// of its name, or `_n{id}` when it has none) and label (`Label({id})` when unnamed). Lookup
/// errors are not memoized. Bounded: clears itself once it holds [`NameCache::MAX_NODES`] nodes.
///
/// Only valid while node names and labels do not change, i.e. within a single statement.
#[derive(Debug, Default)]
pub struct NameCache {
    nodes: std::collections::HashMap<u64, Box<str>, std::hash::BuildHasherDefault<IdHasher>>,
    labels: Vec<Option<Box<str>>>,
    scratch: String,
}

impl fmt::Debug for IdHasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IdHasher")
    }
}

impl NameCache {
    /// Upper bound on memoized node names before the cache is cleared.
    pub const MAX_NODES: usize = 1 << 20;

    /// Returns the rendered name of `nid` (without parentheses).
    pub fn node_name(&mut self, nid: NodeId, catalog: &GraphCatalog) -> &str {
        if self.nodes.contains_key(&nid.id) {
            return &self.nodes[&nid.id];
        }
        let rendered = match catalog.get_node_name_typed(nid) {
            Ok(Some(name)) => name.to_string(),
            Ok(None) => format!("_n{}", nid.id),
            Err(_) => {
                // Not memoized: a transient lookup failure must not stick.
                self.scratch.clear();
                let _ = write!(self.scratch, "_n{}", nid.id);
                return &self.scratch;
            }
        };
        if self.nodes.len() >= Self::MAX_NODES {
            self.nodes.clear();
        }
        self.nodes
            .entry(nid.id)
            .or_insert(rendered.into_boxed_str())
    }

    /// Returns the rendered name of `label_id`.
    pub fn label_name(&mut self, label_id: LabelId, catalog: &GraphCatalog) -> &str {
        let idx = label_id.id as usize;
        // Label IDs are small and dense; guard against pathological IDs anyway.
        if idx >= 1 << 16 {
            self.scratch = catalog
                .get_label_name(label_id)
                .unwrap_or_else(|| format!("Label({})", label_id.id));
            return &self.scratch;
        }
        if idx >= self.labels.len() {
            self.labels.resize(idx + 1, None);
        }
        self.labels[idx].get_or_insert_with(|| {
            catalog
                .get_label_name(label_id)
                .unwrap_or_else(|| format!("Label({})", label_id.id))
                .into_boxed_str()
        })
    }
}

impl fmt::Display for GraphPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "(_n{})", self.start.id)?;
        for step in &self.steps {
            if step.inverse {
                write!(
                    f,
                    "<-[:Label({})]-(_n{})",
                    step.label_id.id, step.node_id.id
                )?;
            } else {
                write!(
                    f,
                    "-[:Label({})]->(_n{})",
                    step.label_id.id, step.node_id.id
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_graph_path_reverse_and_helpers() {
        let n1 = NodeId::new(1, 0);
        let n2 = NodeId::new(2, 0);
        let n3 = NodeId::new(3, 0);
        let e1 = EdgeId::new(10, 0);
        let e2 = EdgeId::new(20, 0);
        let l1 = LabelId::new(1, 0);
        let l2 = LabelId::new(2, 0);

        let p = GraphPath::new(
            n1,
            vec![
                PathStep {
                    edge_id: e1,
                    label_id: l1,
                    inverse: false,
                    node_id: n2,
                },
                PathStep {
                    edge_id: e2,
                    label_id: l2,
                    inverse: true,
                    node_id: n3,
                },
            ],
        );

        assert_eq!(p.len(), 2);
        assert_eq!(p.node_count(), 3);
        assert_eq!(p.end(), n3);
        assert_eq!(p.nodes().collect::<Vec<_>>(), vec![n1, n2, n3]);
        assert_eq!(p.edges().collect::<Vec<_>>(), vec![e1, e2]);

        let rev = p.reverse();
        assert_eq!(rev.start, n3);
        assert_eq!(rev.end(), n1);
        assert_eq!(rev.steps[0].edge_id, e2);
        assert!(!rev.steps[0].inverse);
        assert_eq!(rev.steps[0].node_id, n2);
        assert_eq!(rev.steps[1].edge_id, e1);
        assert!(rev.steps[1].inverse);
        assert_eq!(rev.steps[1].node_id, n1);
        assert_eq!(rev.reverse(), p);
    }
}
