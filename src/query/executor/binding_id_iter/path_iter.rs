use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::catalog::ids::{LabelId, NodeId};
use crate::catalog::{GraphCatalog, Value};
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::{OperatorKind, PlanEstimate, PlanNode};
use crate::query::logical::path::{PathExpr, PathMode};
use crate::query::logical::pattern::VarOr;
use crate::query::var::Var;
use crate::storage::bplus_tree::Record;

/// A single labeled transition in a compiled epsilon-free RPQ NFA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NfaTransition {
    pub label_id: LabelId,
    /// `false` = follow outgoing edge `(u -> v)`; `true` = follow incoming edge `(u <- v)`.
    pub inverse: bool,
    pub target: usize,
}

/// Epsilon-free NFA compiled from a [`PathExpr`].
#[derive(Debug, Clone)]
pub struct RpqNfa {
    pub num_states: usize,
    pub start: usize,
    pub accept: Vec<bool>,
    pub transitions: Vec<Vec<NfaTransition>>,
}

#[derive(Debug, Clone)]
enum RawEdge {
    Epsilon(usize),
    Label {
        label_id: LabelId,
        inverse: bool,
        target: usize,
    },
}

struct ThompsonBuilder {
    adj: Vec<Vec<RawEdge>>,
}

impl ThompsonBuilder {
    fn new() -> Self {
        Self { adj: Vec::new() }
    }

    fn new_state(&mut self) -> usize {
        let id = self.adj.len();
        self.adj.push(Vec::new());
        id
    }

    fn add_eps(&mut self, from: usize, to: usize) {
        self.adj[from].push(RawEdge::Epsilon(to));
    }

    /// Compiles `expr` into a `(start, end)` Thompson fragment.
    /// Returns `None` if a required edge label does not exist in `catalog` (impossible branch).
    fn compile(&mut self, expr: &PathExpr, catalog: &GraphCatalog) -> Option<(usize, usize)> {
        match expr {
            PathExpr::Label { label, inverse } => {
                let lid = catalog.get_label_id(label);
                if !lid.is_valid() {
                    return None;
                }
                let s = self.new_state();
                let e = self.new_state();
                self.adj[s].push(RawEdge::Label {
                    label_id: lid,
                    inverse: *inverse,
                    target: e,
                });
                Some((s, e))
            }
            PathExpr::Seq(parts) => {
                if parts.is_empty() {
                    let s = self.new_state();
                    return Some((s, s));
                }
                let (first_s, mut cur_e) = self.compile(&parts[0], catalog)?;
                for part in &parts[1..] {
                    let (ps, pe) = self.compile(part, catalog)?;
                    self.add_eps(cur_e, ps);
                    cur_e = pe;
                }
                Some((first_s, cur_e))
            }
            PathExpr::Alt(branches) => {
                let s = self.new_state();
                let e = self.new_state();
                let mut any = false;
                for br in branches {
                    if let Some((bs, be)) = self.compile(br, catalog) {
                        self.add_eps(s, bs);
                        self.add_eps(be, e);
                        any = true;
                    }
                }
                if any { Some((s, e)) } else { None }
            }
            PathExpr::Repeat { inner, min, max } => {
                let start = self.new_state();
                let mut cur = start;

                // Required `min` repetitions
                for _ in 0..*min {
                    let (is, ie) = self.compile(inner, catalog)?;
                    self.add_eps(cur, is);
                    cur = ie;
                }

                match max {
                    None => {
                        // Unbounded tail: 0 or more repetitions
                        let end = self.new_state();
                        self.add_eps(cur, end);
                        if let Some((is, ie)) = self.compile(inner, catalog) {
                            self.add_eps(cur, is);
                            self.add_eps(ie, is);
                            self.add_eps(ie, end);
                        }
                        Some((start, end))
                    }
                    Some(max_reps) => {
                        let extra = max_reps.saturating_sub(*min);
                        let end = self.new_state();
                        self.add_eps(cur, end);
                        for _ in 0..extra {
                            if let Some((is, ie)) = self.compile(inner, catalog) {
                                self.add_eps(cur, is);
                                self.add_eps(ie, end);
                                cur = ie;
                            } else {
                                break;
                            }
                        }
                        Some((start, end))
                    }
                }
            }
        }
    }

    fn epsilon_closure(&self, state: usize) -> HashSet<usize> {
        let mut visited = HashSet::new();
        let mut stack = vec![state];
        visited.insert(state);
        while let Some(u) = stack.pop() {
            for edge in &self.adj[u] {
                if let RawEdge::Epsilon(v) = *edge
                    && visited.insert(v)
                {
                    stack.push(v);
                }
            }
        }
        visited
    }
}

impl RpqNfa {
    /// Compiles `expr` into an epsilon-free NFA. Returns `None` if no path can ever match
    /// (e.g. an edge label in a required sequence does not exist in `catalog`).
    pub fn compile(expr: &PathExpr, catalog: &GraphCatalog) -> Option<Self> {
        let mut builder = ThompsonBuilder::new();
        let (start, end) = builder.compile(expr, catalog)?;
        let n = builder.adj.len();

        // Precompute epsilon closures to eliminate epsilon transitions cleanly
        let closures: Vec<HashSet<usize>> = (0..n).map(|s| builder.epsilon_closure(s)).collect();
        let mut accept = vec![false; n];
        let mut transitions: Vec<Vec<NfaTransition>> = vec![Vec::new(); n];

        for s in 0..n {
            if closures[s].contains(&end) {
                accept[s] = true;
            }
            let mut seen_t = HashSet::new();
            for &c in &closures[s] {
                for edge in &builder.adj[c] {
                    if let RawEdge::Label {
                        label_id,
                        inverse,
                        target,
                    } = *edge
                    {
                        let t = NfaTransition {
                            label_id,
                            inverse,
                            target,
                        };
                        if seen_t.insert(t) {
                            transitions[s].push(t);
                        }
                    }
                }
            }
        }

        Some(Self {
            num_states: n,
            start,
            accept,
            transitions,
        })
    }

    /// Reverses the NFA so paths can be traversed backwards starting from `to` towards `from`.
    pub fn reverse(&self) -> Self {
        let new_start = self.num_states;
        let num_states = self.num_states + 1;
        let mut accept = vec![false; num_states];
        accept[self.start] = true;
        if self.accept[self.start] {
            accept[new_start] = true;
        }

        let mut transitions: Vec<Vec<NfaTransition>> = vec![Vec::new(); num_states];
        for (u, edges) in self.transitions.iter().enumerate() {
            for t in edges {
                let rev = NfaTransition {
                    label_id: t.label_id,
                    inverse: !t.inverse,
                    target: u,
                };
                transitions[t.target].push(rev);
                if self.accept[t.target] && !transitions[new_start].contains(&rev) {
                    transitions[new_start].push(rev);
                }
            }
        }

        Self {
            num_states,
            start: new_start,
            accept,
            transitions,
        }
    }
}

/// Single materialized path match `(from_node_id, to_node_id, optional_path_nodes)`.
#[derive(Debug, Clone)]
struct PathMatch {
    from_id: u64,
    to_id: u64,
    path_nodes: Option<Vec<u64>>,
}

/// Physical RPQ path traversal iterator supporting `ANY`, `ANY SHORTEST` (with Bidirectional BFS
/// when both endpoints are bound), and `ALL SHORTEST` over product-graph `(NodeId, NfaState)`.
#[derive(Debug)]
pub struct BfsPathIter {
    catalog: Arc<GraphCatalog>,
    from: VarOr<NodeId>,
    to: VarOr<NodeId>,
    from_assigned: bool,
    to_assigned: bool,
    path_var: Option<Var>,
    mode: PathMode,
    nfa: Option<RpqNfa>,
    rev_nfa: Option<RpqNfa>,
    description: String,
    estimate: Option<PlanEstimate>,
    results: Vec<PathMatch>,
    cursor: usize,
}

impl BfsPathIter {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        catalog: Arc<GraphCatalog>,
        from: VarOr<NodeId>,
        to: VarOr<NodeId>,
        from_assigned: bool,
        to_assigned: bool,
        path_var: Option<Var>,
        mode: PathMode,
        nfa: Option<RpqNfa>,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        let rev_nfa = nfa.as_ref().map(|a| a.reverse());
        Self {
            catalog,
            from,
            to,
            from_assigned,
            to_assigned,
            path_var,
            mode,
            nfa,
            rev_nfa,
            description,
            estimate,
            results: Vec::new(),
            cursor: 0,
        }
    }

    fn resolve_endpoint(
        target: &VarOr<NodeId>,
        assigned: bool,
        ctx: &ExecutionContext,
    ) -> Option<u64> {
        match target {
            VarOr::Term(nid) => Some(nid.id),
            VarOr::Var(v) if assigned => Some(ctx.binding_id.read6(v.binding_id_pos)),
            _ => None,
        }
    }

    fn neighbors(
        catalog: &GraphCatalog,
        node_id: u64,
        label_id: LabelId,
        inverse: bool,
    ) -> Result<Vec<u64>> {
        let mut out = Vec::new();
        let node_b = NodeId::new(node_id, catalog.graph_id).to_6_bytes();
        let label_b = label_id.to_4_bytes();

        if !inverse {
            // label_from_to_edge (22B): Label(4) + From(6) + To(6) + Edge(6)
            let mut min = [0u8; 22];
            min[0..4].copy_from_slice(&label_b);
            min[4..10].copy_from_slice(&node_b);
            let mut max = [0xFFu8; 22];
            max[0..4].copy_from_slice(&label_b);
            max[4..10].copy_from_slice(&node_b);

            for rec_res in catalog
                .label_from_to_edge
                .get_range(&Record::new(min), &Record::new(max))?
            {
                let rec = rec_res?;
                let mut to_b = [0u8; 6];
                to_b.copy_from_slice(&rec[10..16]);
                out.push(NodeId::from_6_bytes(&to_b, catalog.graph_id).id);
            }
        } else {
            // label_to_from_edge (22B): Label(4) + To(6) + From(6) + Edge(6)
            let mut min = [0u8; 22];
            min[0..4].copy_from_slice(&label_b);
            min[4..10].copy_from_slice(&node_b);
            let mut max = [0xFFu8; 22];
            max[0..4].copy_from_slice(&label_b);
            max[4..10].copy_from_slice(&node_b);

            for rec_res in catalog
                .label_to_from_edge
                .get_range(&Record::new(min), &Record::new(max))?
            {
                let rec = rec_res?;
                let mut from_b = [0u8; 6];
                from_b.copy_from_slice(&rec[10..16]);
                out.push(NodeId::from_6_bytes(&from_b, catalog.graph_id).id);
            }
        }
        Ok(out)
    }

    fn all_node_ids(&self, ctx: &ExecutionContext) -> Result<Vec<u64>> {
        let mut nodes = Vec::new();
        for rec_res in self
            .catalog
            .node_name
            .get_range(&Record::zero(), &Record::max_value())?
        {
            ctx.check_interrupted()?;
            let rec = rec_res?;
            let mut nb = [0u8; 6];
            nb.copy_from_slice(&rec[0..6]);
            nodes.push(NodeId::from_6_bytes(&nb, self.catalog.graph_id).id);
        }
        Ok(nodes)
    }

    /// Runs Bidirectional BFS over the product graph when both `from_id` and `to_id` are bound
    /// and mode is `Any` or `AnyShortest`.
    fn run_bidirectional_shortest(
        &self,
        nfa: &RpqNfa,
        rev_nfa: &RpqNfa,
        from_id: u64,
        to_id: u64,
        want_path: bool,
        ctx: &ExecutionContext,
    ) -> Result<Option<PathMatch>> {
        // 0-length path check
        if from_id == to_id && nfa.accept[nfa.start] {
            return Ok(Some(PathMatch {
                from_id,
                to_id,
                path_nodes: if want_path { Some(vec![from_id]) } else { None },
            }));
        }

        // Forward tree: (node, nfa_state) -> parent Option<(node, nfa_state)>
        let mut fwd_parent: HashMap<(u64, usize), Option<(u64, usize)>> = HashMap::new();
        let mut fwd_frontier: Vec<(u64, usize)> = vec![(from_id, nfa.start)];
        fwd_parent.insert((from_id, nfa.start), None);

        // Backward tree: states are original NFA states (0..nfa.num_states) reached from `to_id`
        let mut bwd_parent: HashMap<(u64, usize), Option<(u64, usize)>> = HashMap::new();
        let mut bwd_frontier: Vec<(u64, usize)> = Vec::new();
        for (s, &is_acc) in nfa.accept.iter().enumerate() {
            if is_acc {
                bwd_parent.insert((to_id, s), None);
                bwd_frontier.push((to_id, s));
            }
        }

        let reconstruct = |meet: (u64, usize),
                           fp: &HashMap<(u64, usize), Option<(u64, usize)>>,
                           bp: &HashMap<(u64, usize), Option<(u64, usize)>>|
         -> Option<Vec<u64>> {
            if !want_path {
                return None;
            }
            let mut left = Vec::new();
            let mut cur = Some(meet);
            while let Some(st) = cur {
                left.push(st.0);
                cur = fp.get(&st).copied().flatten();
            }
            left.reverse();

            let mut cur_b = bp.get(&meet).copied().flatten();
            while let Some(st) = cur_b {
                left.push(st.0);
                cur_b = bp.get(&st).copied().flatten();
            }
            Some(left)
        };

        while !fwd_frontier.is_empty() && !bwd_frontier.is_empty() {
            ctx.check_interrupted()?;

            if fwd_frontier.len() <= bwd_frontier.len() {
                let mut next_fwd = Vec::new();
                for (u, s) in fwd_frontier {
                    for t in &nfa.transitions[s] {
                        for v in Self::neighbors(&self.catalog, u, t.label_id, t.inverse)? {
                            let next_st = (v, t.target);
                            if fwd_parent.contains_key(&next_st) {
                                continue;
                            }
                            fwd_parent.insert(next_st, Some((u, s)));
                            if bwd_parent.contains_key(&next_st) {
                                return Ok(Some(PathMatch {
                                    from_id,
                                    to_id,
                                    path_nodes: reconstruct(next_st, &fwd_parent, &bwd_parent),
                                }));
                            }
                            next_fwd.push(next_st);
                        }
                    }
                }
                fwd_frontier = next_fwd;
            } else {
                let mut next_bwd = Vec::new();
                for (u, s) in bwd_frontier {
                    for t in &rev_nfa.transitions[s] {
                        if t.target >= nfa.num_states {
                            continue;
                        }
                        for v in Self::neighbors(&self.catalog, u, t.label_id, t.inverse)? {
                            let next_st = (v, t.target);
                            if bwd_parent.contains_key(&next_st) {
                                continue;
                            }
                            bwd_parent.insert(next_st, Some((u, s)));
                            if fwd_parent.contains_key(&next_st) {
                                return Ok(Some(PathMatch {
                                    from_id,
                                    to_id,
                                    path_nodes: reconstruct(next_st, &fwd_parent, &bwd_parent),
                                }));
                            }
                            next_bwd.push(next_st);
                        }
                    }
                }
                bwd_frontier = next_bwd;
            }
        }

        Ok(None)
    }

    /// Single-source product-graph BFS starting at `start_id` using `nfa`.
    /// If `reversed == true`, emitted matches swap `(from_id, to_id)` and reverse `path_nodes`.
    #[allow(clippy::too_many_arguments)]
    fn run_bfs_from(
        &self,
        nfa: &RpqNfa,
        start_id: u64,
        filter_target: Option<u64>,
        reversed: bool,
        want_path: bool,
        ctx: &ExecutionContext,
        out: &mut Vec<PathMatch>,
    ) -> Result<()> {
        match self.mode {
            PathMode::Any | PathMode::AnyShortest => {
                // Node record arena for zero-copy parent pointers
                struct Entry {
                    node: u64,
                    state: usize,
                    parent: Option<usize>,
                }

                let mut arena: Vec<Entry> = Vec::new();
                let mut queue: VecDeque<usize> = VecDeque::new();
                let mut visited: HashSet<(u64, usize)> = HashSet::new();
                let mut emitted_targets: HashSet<u64> = HashSet::new();

                arena.push(Entry {
                    node: start_id,
                    state: nfa.start,
                    parent: None,
                });
                visited.insert((start_id, nfa.start));
                queue.push_back(0);

                while let Some(idx) = queue.pop_front() {
                    ctx.check_interrupted()?;
                    let u = arena[idx].node;
                    let s = arena[idx].state;

                    if nfa.accept[s]
                        && filter_target.is_none_or(|t| t == u)
                        && emitted_targets.insert(u)
                    {
                        let path_nodes = if want_path {
                            let mut p = Vec::new();
                            let mut cur = Some(idx);
                            while let Some(ci) = cur {
                                p.push(arena[ci].node);
                                cur = arena[ci].parent;
                            }
                            if !reversed {
                                p.reverse();
                            }
                            Some(p)
                        } else {
                            None
                        };

                        let (fid, tid) = if reversed { (u, start_id) } else { (start_id, u) };
                        out.push(PathMatch {
                            from_id: fid,
                            to_id: tid,
                            path_nodes,
                        });
                        if filter_target.is_some() {
                            return Ok(());
                        }
                    }

                    for t in &nfa.transitions[s] {
                        for v in Self::neighbors(&self.catalog, u, t.label_id, t.inverse)? {
                            if visited.insert((v, t.target)) {
                                let next_idx = arena.len();
                                arena.push(Entry {
                                    node: v,
                                    state: t.target,
                                    parent: Some(idx),
                                });
                                queue.push_back(next_idx);
                            }
                        }
                    }
                }
            }
            PathMode::AllShortest => {
                struct Entry {
                    node: u64,
                    state: usize,
                    dist: usize,
                    parent: Option<usize>,
                }

                let mut arena: Vec<Entry> = Vec::new();
                let mut queue: VecDeque<usize> = VecDeque::new();
                // Minimum distance seen per `(node, state)` allows multiple shortest predecessors
                let mut state_best_dist: HashMap<(u64, usize), usize> = HashMap::new();
                // Minimum distance per accepting target node
                let mut target_best_dist: HashMap<u64, usize> = HashMap::new();
                let mut seen_paths: HashSet<(u64, Option<Vec<u64>>)> = HashSet::new();

                arena.push(Entry {
                    node: start_id,
                    state: nfa.start,
                    dist: 0,
                    parent: None,
                });
                state_best_dist.insert((start_id, nfa.start), 0);
                queue.push_back(0);

                while let Some(idx) = queue.pop_front() {
                    ctx.check_interrupted()?;
                    let u = arena[idx].node;
                    let s = arena[idx].state;
                    let dist = arena[idx].dist;

                    if let Some(ft) = filter_target
                        && let Some(&best) = target_best_dist.get(&ft)
                        && dist > best
                    {
                        break;
                    }

                    if nfa.accept[s] && filter_target.is_none_or(|t| t == u) {
                        let best = *target_best_dist.entry(u).or_insert(dist);
                        if dist == best {
                            let mut p = Vec::new();
                            let mut cur = Some(idx);
                            while let Some(ci) = cur {
                                p.push(arena[ci].node);
                                cur = arena[ci].parent;
                            }
                            if !reversed {
                                p.reverse();
                            }
                            let key = (u, Some(p.clone()));
                            if seen_paths.insert(key) {
                                let (fid, tid) =
                                    if reversed { (u, start_id) } else { (start_id, u) };
                                out.push(PathMatch {
                                    from_id: fid,
                                    to_id: tid,
                                    path_nodes: if want_path { Some(p) } else { None },
                                });
                            }
                        }
                    }

                    let next_dist = dist + 1;
                    for t in &nfa.transitions[s] {
                        for v in Self::neighbors(&self.catalog, u, t.label_id, t.inverse)? {
                            let st = (v, t.target);
                            let allow = match state_best_dist.get(&st) {
                                None => {
                                    state_best_dist.insert(st, next_dist);
                                    true
                                }
                                Some(&prev) => next_dist <= prev,
                            };
                            if allow {
                                let next_idx = arena.len();
                                arena.push(Entry {
                                    node: v,
                                    state: t.target,
                                    dist: next_dist,
                                    parent: Some(idx),
                                });
                                queue.push_back(next_idx);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl BindingIdIter for BfsPathIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.results.clear();
        self.cursor = 0;

        let Some(nfa) = &self.nfa else {
            return Ok(());
        };
        let want_path = self.path_var.is_some();
        let from_id = Self::resolve_endpoint(&self.from, self.from_assigned, ctx);
        let to_id = Self::resolve_endpoint(&self.to, self.to_assigned, ctx);

        let mut results = Vec::new();
        match (from_id, to_id) {
            (Some(fid), Some(tid)) => match self.mode {
                PathMode::Any | PathMode::AnyShortest => {
                    if let Some(rev) = &self.rev_nfa
                        && let Some(m) = self.run_bidirectional_shortest(
                            nfa, rev, fid, tid, want_path, ctx,
                        )?
                    {
                        results.push(m);
                    }
                }
                PathMode::AllShortest => {
                    self.run_bfs_from(nfa, fid, Some(tid), false, want_path, ctx, &mut results)?;
                }
            },
            (Some(fid), None) => {
                self.run_bfs_from(nfa, fid, None, false, want_path, ctx, &mut results)?;
            }
            (None, Some(tid)) => {
                if let Some(rev) = &self.rev_nfa {
                    self.run_bfs_from(rev, tid, None, true, want_path, ctx, &mut results)?;
                }
            }
            (None, None) => {
                let is_self_loop = self.from == self.to;
                for start_id in self.all_node_ids(ctx)? {
                    let filter_target = if is_self_loop { Some(start_id) } else { None };
                    self.run_bfs_from(
                        nfa,
                        start_id,
                        filter_target,
                        false,
                        want_path,
                        ctx,
                        &mut results,
                    )?;
                }
            }
        }

        self.results = results;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.cursor >= self.results.len() {
            return Ok(false);
        }
        let m = &self.results[self.cursor];
        self.cursor += 1;

        let gid = ctx.graph_id;
        if !self.from_assigned
            && let VarOr::Var(v) = &self.from
        {
            let b6 = NodeId::new(m.from_id, gid).to_6_bytes();
            ctx.binding_id.write_bytes::<6>(v.binding_id_pos, &b6);
        }
        if !self.to_assigned
            && let VarOr::Var(v) = &self.to
        {
            let b6 = NodeId::new(m.to_id, gid).to_6_bytes();
            ctx.binding_id.write_bytes::<6>(v.binding_id_pos, &b6);
        }
        if let Some(pv) = &self.path_var {
            let list: Vec<Value> = m
                .path_nodes
                .as_ref()
                .map(|ns| ns.iter().map(|&id| Value::Node(NodeId::new(id, gid))).collect())
                .unwrap_or_default();
            ctx.binding.set(pv, Value::List(list));
        }

        Ok(true)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        if !self.from_assigned
            && let VarOr::Var(v) = &self.from
        {
            ctx.binding_id.fill_zeros(v.binding_id_pos, 6);
        }
        if !self.to_assigned
            && let VarOr::Var(v) = &self.to
        {
            ctx.binding_id.fill_zeros(v.binding_id_pos, 6);
        }
        if let Some(pv) = &self.path_var {
            ctx.binding.set(pv, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let dir = match (self.from_assigned, self.to_assigned) {
            (true, true) => "bidirectional",
            (true, false) => "forward",
            (false, true) => "reverse",
            (false, false) => "all-nodes",
        };
        PlanNode::new("BfsPathIter")
            .with_details(format!("{} [{}]", self.description, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
