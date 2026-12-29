use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::catalog::GraphCatalog;
use crate::catalog::ids::LabelId;
use crate::error::{DatabaseError, Result};
use crate::query::logical::path::PathExpr;

/// Largest number of DFA states a path pattern may compile to. Subset construction can grow
/// exponentially (each extra `{n}` repetition of an alternation doubles it), so a larger pattern
/// is rejected with an error instead of exhausting memory. Path search stores the state in 31
/// bits (see `ChainNode`), so this must stay below `1 << 31`.
pub const MAX_DFA_STATES: usize = 1 << 18;

/// A single directed, edge-labeled transition in a compiled [`RpqDfa`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RpqTransition {
    pub from: u32,
    pub to: u32,
    pub label_id: LabelId,
    /// `false` = follow outgoing edge `(u -> v)`; `true` = follow incoming edge `(u <- v)`.
    pub inverse: bool,
}

/// Single-label transitive closure shape recognized on a minimized [`RpqDfa`]:
/// - `nullable == true`: `:L*` or `^:L*` (1 state, 1 self-loop transition).
/// - `nullable == false`: `:L+` or `^:L+` (2 states: `0 -> 1`, `1 -> 1` on the same label/direction).
///
/// Enables the specialized state-free single-label BFS fast paths (zero DFA indirection, 1-bit per
/// node visited bitset, direct register `(label_id, inverse)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SingleLabelClosure {
    pub label_id: LabelId,
    pub inverse: bool,
    pub nullable: bool,
}

/// Deterministic, co-reachable, minimized finite automaton for a Regular Path Query.
///
/// Built via:
/// 1. Classical Thompson NFA construction (`PathExpr` -> epsilon-NFA).
/// 2. Subset (powerset) construction (`epsilon-NFA` -> DFA).
/// 3. Co-reachability pruning (drops dead states that cannot reach any accepting state).
/// 4. Partition-refinement DFA minimization (Moore's algorithm), normalized so `start_state == 0`.
/// 5. Transition ordering by shortest distance to an accepting state + `reverse_connections`
///    for bidirectional search.
#[derive(Debug, Clone)]
pub struct RpqDfa {
    pub start_state: u32,
    pub total_states: u32,
    pub total_final_states: u32,
    pub is_final_state: Vec<bool>,
    /// `from_to_connections[s]` holds all outgoing transitions from DFA state `s`.
    pub from_to_connections: Vec<Vec<RpqTransition>>,
    /// `reverse_connections[s]` holds all incoming transitions to DFA state `s`, inverted
    /// (`from = s`, `to = prev_state`, `inverse = !t.inverse`) for backward / bidirectional traversal.
    pub reverse_connections: Vec<Vec<RpqTransition>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Symbol {
    label_id: LabelId,
    inverse: bool,
}

#[derive(Debug, Clone, Copy)]
enum RawNfaEdge {
    Epsilon(usize),
    Symbol(Symbol, usize),
}

/// Classical Thompson NFA builder with one start and one accept state per fragment.
struct ThompsonNfa {
    adj: Vec<Vec<RawNfaEdge>>,
}

impl ThompsonNfa {
    fn new() -> Self {
        Self { adj: Vec::new() }
    }

    fn new_state(&mut self) -> usize {
        let id = self.adj.len();
        self.adj.push(Vec::new());
        id
    }

    fn add_eps(&mut self, from: usize, to: usize) {
        self.adj[from].push(RawNfaEdge::Epsilon(to));
    }

    fn add_sym(&mut self, from: usize, sym: Symbol, to: usize) {
        self.adj[from].push(RawNfaEdge::Symbol(sym, to));
    }

    /// Compiles `expr` into a classical Thompson fragment `(start, accept)`.
    /// Returns `None` if the fragment recognizes the empty language (e.g., an edge label in a
    /// required position does not exist in `catalog`).
    fn compile_with<F>(
        &mut self,
        expr: &PathExpr,
        resolve_label: &F,
        wildcard_labels: &[LabelId],
    ) -> Option<(usize, usize)>
    where
        F: Fn(&str) -> Option<LabelId>,
    {
        match expr {
            PathExpr::Label { label, inverse } => {
                let lid = resolve_label(label)?;
                let s = self.new_state();
                let e = self.new_state();
                self.add_sym(
                    s,
                    Symbol {
                        label_id: lid,
                        inverse: *inverse,
                    },
                    e,
                );
                Some((s, e))
            }
            PathExpr::Wildcard { inverse } => {
                if wildcard_labels.is_empty() {
                    return None;
                }
                let s = self.new_state();
                let e = self.new_state();
                for &lid in wildcard_labels {
                    self.add_sym(
                        s,
                        Symbol {
                            label_id: lid,
                            inverse: *inverse,
                        },
                        e,
                    );
                }
                Some((s, e))
            }
            PathExpr::Seq(parts) => {
                if parts.is_empty() {
                    let s = self.new_state();
                    let e = self.new_state();
                    self.add_eps(s, e);
                    return Some((s, e));
                }
                let (first_s, mut cur_e) =
                    self.compile_with(&parts[0], resolve_label, wildcard_labels)?;
                for part in &parts[1..] {
                    let (ps, pe) = self.compile_with(part, resolve_label, wildcard_labels)?;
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
                    if let Some((bs, be)) = self.compile_with(br, resolve_label, wildcard_labels) {
                        self.add_eps(s, bs);
                        self.add_eps(be, e);
                        any = true;
                    }
                }
                if any { Some((s, e)) } else { None }
            }
            PathExpr::Repeat { inner, min, max } => {
                if let Some(max_reps) = max
                    && max_reps < min
                {
                    return None;
                }

                let start = self.new_state();
                let mut cur = start;

                // Unroll `min` required copies
                for _ in 0..*min {
                    let (is, ie) = self.compile_with(inner, resolve_label, wildcard_labels)?;
                    self.add_eps(cur, is);
                    cur = ie;
                }

                match max {
                    None => {
                        // Classical Thompson Kleene star tail (0 or more repetitions)
                        let end = self.new_state();
                        self.add_eps(cur, end);
                        if let Some((is, ie)) =
                            self.compile_with(inner, resolve_label, wildcard_labels)
                        {
                            self.add_eps(cur, is);
                            self.add_eps(ie, is);
                            self.add_eps(ie, end);
                        }
                        Some((start, end))
                    }
                    Some(max_reps) => {
                        let extra = max_reps - *min;
                        let end = self.new_state();
                        self.add_eps(cur, end);
                        for _ in 0..extra {
                            if let Some((is, ie)) =
                                self.compile_with(inner, resolve_label, wildcard_labels)
                            {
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

    fn epsilon_closure(&self, seeds: &[usize]) -> Vec<usize> {
        let mut visited = vec![false; self.adj.len()];
        let mut stack: Vec<usize> = Vec::with_capacity(seeds.len());
        let mut out = Vec::with_capacity(seeds.len());
        for &s in seeds {
            if !visited[s] {
                visited[s] = true;
                stack.push(s);
                out.push(s);
            }
        }
        while let Some(u) = stack.pop() {
            for &edge in &self.adj[u] {
                if let RawNfaEdge::Epsilon(v) = edge
                    && !visited[v]
                {
                    visited[v] = true;
                    stack.push(v);
                    out.push(v);
                }
            }
        }
        out.sort_unstable();
        out
    }
}

impl RpqDfa {
    /// Compiles `expr` into a minimized, co-reachable [`RpqDfa`] against `catalog`.
    /// Returns `Ok(None)` if no path can ever match (empty language), and an error if the
    /// pattern needs more than [`MAX_DFA_STATES`] states.
    pub fn try_compile(expr: &PathExpr, catalog: &GraphCatalog) -> Result<Option<Self>> {
        let wildcard_labels = if expr.contains_wildcard() {
            catalog.edge_label_ids()
        } else {
            Vec::new()
        };
        Self::try_compile_with_wildcard(
            expr,
            |label| {
                let lid = catalog.get_label_id(label);
                lid.is_valid().then_some(lid)
            },
            &wildcard_labels,
        )
    }

    /// Like [`RpqDfa::try_compile`], returning `None` for an empty language.
    ///
    /// # Panics
    /// If the pattern needs more than [`MAX_DFA_STATES`] states.
    pub fn compile(expr: &PathExpr, catalog: &GraphCatalog) -> Option<Self> {
        Self::try_compile(expr, catalog).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Like [`RpqDfa::try_compile_with`], returning `None` for an empty language.
    ///
    /// # Panics
    /// If the pattern needs more than [`MAX_DFA_STATES`] states.
    pub fn compile_with<F>(expr: &PathExpr, resolve_label: F) -> Option<Self>
    where
        F: Fn(&str) -> Option<LabelId>,
    {
        Self::try_compile_with(expr, resolve_label).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Compiles `expr` using a custom label resolver (useful for unit tests without a catalog).
    pub fn try_compile_with<F>(expr: &PathExpr, resolve_label: F) -> Result<Option<Self>>
    where
        F: Fn(&str) -> Option<LabelId>,
    {
        Self::try_compile_with_wildcard(expr, resolve_label, &[])
    }

    /// Compiles `expr` using a custom label resolver and explicit wildcard label set.
    pub fn try_compile_with_wildcard<F>(
        expr: &PathExpr,
        resolve_label: F,
        wildcard_labels: &[LabelId],
    ) -> Result<Option<Self>>
    where
        F: Fn(&str) -> Option<LabelId>,
    {
        // 1. Classical Thompson NFA construction
        let mut nfa = ThompsonNfa::new();
        let Some((nfa_start, nfa_accept)) = nfa.compile_with(expr, &resolve_label, wildcard_labels)
        else {
            return Ok(None);
        };

        // Collect sorted unique alphabet of symbols occurring in the NFA
        let mut alphabet_set: BTreeSet<Symbol> = BTreeSet::new();
        for edges in &nfa.adj {
            for &e in edges {
                if let RawNfaEdge::Symbol(sym, _) = e {
                    alphabet_set.insert(sym);
                }
            }
        }
        let alphabet: Vec<Symbol> = alphabet_set.into_iter().collect();

        // 2. Classical subset construction (NFA -> DFA)
        let start_set = nfa.epsilon_closure(&[nfa_start]);
        let mut set_to_id: HashMap<Vec<usize>, usize> = HashMap::new();
        let mut dfa_sets: Vec<Vec<usize>> = Vec::new();
        let mut dfa_final: Vec<bool> = Vec::new();
        let mut dfa_trans: Vec<Vec<(Symbol, usize)>> = Vec::new();
        let mut queue: VecDeque<usize> = VecDeque::new();

        set_to_id.insert(start_set.clone(), 0);
        dfa_final.push(start_set.binary_search(&nfa_accept).is_ok());
        dfa_sets.push(start_set);
        dfa_trans.push(Vec::new());
        queue.push_back(0);

        let mut move_buf: Vec<usize> = Vec::new();
        while let Some(d_id) = queue.pop_front() {
            for &sym in &alphabet {
                move_buf.clear();
                for &s in &dfa_sets[d_id] {
                    for &edge in &nfa.adj[s] {
                        if let RawNfaEdge::Symbol(esym, target) = edge
                            && esym == sym
                        {
                            move_buf.push(target);
                        }
                    }
                }
                if move_buf.is_empty() {
                    continue;
                }
                let next_set = nfa.epsilon_closure(&move_buf);
                let next_id = if let Some(&existing) = set_to_id.get(&next_set) {
                    existing
                } else {
                    let id = dfa_sets.len();
                    if id >= MAX_DFA_STATES {
                        return Err(DatabaseError::QueryExecution(format!(
                            "path pattern is too complex: it needs more than {MAX_DFA_STATES} \
                             automaton states (simplify repetitions such as {{n}} over alternations)"
                        )));
                    }
                    dfa_final.push(next_set.binary_search(&nfa_accept).is_ok());
                    set_to_id.insert(next_set.clone(), id);
                    dfa_sets.push(next_set);
                    dfa_trans.push(Vec::new());
                    queue.push_back(id);
                    id
                };
                dfa_trans[d_id].push((sym, next_id));
            }
        }

        // 3. Prune states that cannot reach any accepting state (co-reachability)
        let n_raw = dfa_sets.len();
        let mut rev_adj: Vec<Vec<usize>> = vec![Vec::new(); n_raw];
        for (u, edges) in dfa_trans.iter().enumerate() {
            for &(_, v) in edges {
                rev_adj[v].push(u);
            }
        }
        let mut alive = vec![false; n_raw];
        let mut rev_q: VecDeque<usize> = VecDeque::new();
        for (s, &is_f) in dfa_final.iter().enumerate() {
            if is_f {
                alive[s] = true;
                rev_q.push_back(s);
            }
        }
        while let Some(v) = rev_q.pop_front() {
            for &u in &rev_adj[v] {
                if !alive[u] {
                    alive[u] = true;
                    rev_q.push_back(u);
                }
            }
        }
        if !alive[0] {
            return Ok(None);
        }

        let mut old_to_live: Vec<Option<usize>> = vec![None; n_raw];
        let mut live_count = 0usize;
        for s in 0..n_raw {
            if alive[s] {
                old_to_live[s] = Some(live_count);
                live_count += 1;
            }
        }
        let mut live_final = vec![false; live_count];
        let mut live_trans: Vec<Vec<(Symbol, usize)>> = vec![Vec::new(); live_count];
        for s in 0..n_raw {
            if let Some(u) = old_to_live[s] {
                live_final[u] = dfa_final[s];
                for &(sym, v_old) in &dfa_trans[s] {
                    if let Some(v) = old_to_live[v_old] {
                        live_trans[u].push((sym, v));
                    }
                }
            }
        }

        // 4. Partition-refinement DFA minimization (Moore's algorithm)
        let all_final = live_final.iter().all(|&f| f);
        let mut part: Vec<usize> = if all_final {
            vec![0; live_count]
        } else {
            live_final.iter().map(|&f| usize::from(f)).collect()
        };
        let mut num_parts = if all_final { 1 } else { 2 };

        loop {
            let mut sig_to_part: HashMap<(usize, Vec<(Symbol, usize)>), usize> = HashMap::new();
            let mut next_part = vec![0usize; live_count];
            let mut next_num_parts = 0usize;

            for s in 0..live_count {
                let mut trans_sig: Vec<(Symbol, usize)> = live_trans[s]
                    .iter()
                    .map(|&(sym, v)| (sym, part[v]))
                    .collect();
                trans_sig.sort_unstable();
                let key = (part[s], trans_sig);
                let pid = *sig_to_part.entry(key).or_insert_with(|| {
                    let id = next_num_parts;
                    next_num_parts += 1;
                    id
                });
                next_part[s] = pid;
            }

            part = next_part;
            if next_num_parts == num_parts {
                break;
            }
            num_parts = next_num_parts;
        }

        // Normalize state IDs so `start_state` is always 0
        let start_part = part[0];
        let mut remap: Vec<u32> = (0..num_parts as u32).collect();
        if start_part != 0 {
            remap.swap(0, start_part);
        }
        // Build inverse lookup: partition id -> final state id
        let mut part_to_state = vec![0u32; num_parts];
        for (state_id, &orig_part) in remap.iter().enumerate() {
            part_to_state[orig_part as usize] = state_id as u32;
        }

        let mut is_final_state = vec![false; num_parts];
        let mut from_to_connections: Vec<Vec<RpqTransition>> = vec![Vec::new(); num_parts];
        let mut seen_trans: Vec<HashSet<RpqTransition>> = vec![HashSet::new(); num_parts];

        for s in 0..live_count {
            let u = part_to_state[part[s]];
            if live_final[s] {
                is_final_state[u as usize] = true;
            }
            for &(sym, v_live) in &live_trans[s] {
                let v = part_to_state[part[v_live]];
                let t = RpqTransition {
                    from: u,
                    to: v,
                    label_id: sym.label_id,
                    inverse: sym.inverse,
                };
                if seen_trans[u as usize].insert(t) {
                    from_to_connections[u as usize].push(t);
                }
            }
        }

        let total_final_states = is_final_state.iter().filter(|&&f| f).count() as u32;

        // 5. Sort transitions per state by shortest distance from `t.to` to any accepting state
        //    (ties broken deterministically by `(label_id, inverse, to)`).
        let dist_to_final =
            Self::compute_dist_to_final(num_parts, &is_final_state, &from_to_connections);
        for conns in &mut from_to_connections {
            conns.sort_by_key(|t| (dist_to_final[t.to as usize], t.label_id, t.inverse, t.to));
        }

        // Build reverse_connections for bidirectional search
        let mut reverse_connections: Vec<Vec<RpqTransition>> = vec![Vec::new(); num_parts];
        for conns in &from_to_connections {
            for t in conns {
                reverse_connections[t.to as usize].push(RpqTransition {
                    from: t.to,
                    to: t.from,
                    label_id: t.label_id,
                    inverse: !t.inverse,
                });
            }
        }

        Ok(Some(Self {
            start_state: 0,
            total_states: num_parts as u32,
            total_final_states,
            is_final_state,
            from_to_connections,
            reverse_connections,
        }))
    }

    /// Detects if this minimized DFA is a pure single-label transitive closure (`:L+`, `:L*`,
    /// `^:L+`, or `^:L*`), enabling state-free single-label BFS specialization.
    pub fn single_label_closure(&self) -> Option<SingleLabelClosure> {
        if self.total_states == 1
            && self.start_state == 0
            && self.is_final_state[0]
            && self.from_to_connections[0].len() == 1
        {
            let t = self.from_to_connections[0][0];
            if t.to == 0 {
                return Some(SingleLabelClosure {
                    label_id: t.label_id,
                    inverse: t.inverse,
                    nullable: true,
                });
            }
        }
        if self.total_states == 2
            && self.start_state == 0
            && !self.is_final_state[0]
            && self.is_final_state[1]
            && self.from_to_connections[0].len() == 1
            && self.from_to_connections[1].len() == 1
        {
            let t0 = self.from_to_connections[0][0];
            let t1 = self.from_to_connections[1][0];
            if t0.to == 1 && t1.to == 1 && t0.label_id == t1.label_id && t0.inverse == t1.inverse {
                return Some(SingleLabelClosure {
                    label_id: t0.label_id,
                    inverse: t0.inverse,
                    nullable: false,
                });
            }
        }
        None
    }

    /// Returns all distinct edge [`LabelId`]s referenced by transitions in this DFA.
    pub fn distinct_labels(&self) -> Vec<LabelId> {
        let mut labels = Vec::new();
        for conns in &self.from_to_connections {
            for t in conns {
                if !labels.contains(&t.label_id) {
                    labels.push(t.label_id);
                }
            }
        }
        labels
    }

    /// Returns `Some(max_hops)` if the DFA is acyclic (finite-length RPQ such as `:A / :B` or
    /// `:E{1,3}`), or `None` if the DFA contains a cycle (unbounded Kleene `*` / `+`).
    pub fn max_finite_hops(&self) -> Option<u32> {
        let n = self.total_states as usize;
        let adj = &self.from_to_connections;
        // 0 = unvisited, 1 = visiting (on stack), 2 = done
        let mut color = vec![0u8; n];
        let mut memo = vec![0u32; n];

        // Iterative DFS: a long acyclic pattern (`:A / :B / ...` with thousands of steps) is as
        // deep as it is long, which would overflow the call stack (1 MiB on Windows).
        // Each frame is (state, index of the next transition to visit).
        let start = self.start_state as usize;
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        color[start] = 1;
        while let Some(&mut (u, ref mut next)) = stack.last_mut() {
            if let Some(t) = adj[u].get(*next) {
                *next += 1;
                let v = t.to as usize;
                match color[v] {
                    1 => return None, // back-edge => cycle
                    2 => memo[u] = memo[u].max(memo[v].saturating_add(1)),
                    _ => {
                        color[v] = 1;
                        stack.push((v, 0));
                    }
                }
            } else {
                color[u] = 2;
                stack.pop();
                if let Some(&(parent, _)) = stack.last() {
                    memo[parent] = memo[parent].max(memo[u].saturating_add(1));
                }
            }
        }
        Some(memo[start])
    }

    fn compute_dist_to_final(
        num_states: usize,
        is_final: &[bool],
        from_to: &[Vec<RpqTransition>],
    ) -> Vec<u32> {
        let mut rev: Vec<Vec<usize>> = vec![Vec::new(); num_states];
        for (u, conns) in from_to.iter().enumerate() {
            for t in conns {
                rev[t.to as usize].push(u);
            }
        }
        let mut dist = vec![u32::MAX; num_states];
        let mut q = VecDeque::new();
        for (s, &f) in is_final.iter().enumerate() {
            if f {
                dist[s] = 0;
                q.push_back(s);
            }
        }
        while let Some(v) = q.pop_front() {
            let next_d = dist[v] + 1;
            for &u in &rev[v] {
                if dist[u] == u32::MAX {
                    dist[u] = next_d;
                    q.push_back(u);
                }
            }
        }
        dist
    }

    /// Evaluates whether the DFA accepts a sequence of `(label_id, inverse)` steps.
    #[cfg(test)]
    pub fn accepts(&self, word: &[(LabelId, bool)]) -> bool {
        let mut state = self.start_state;
        for &(lid, inv) in word {
            let Some(t) = self.from_to_connections[state as usize]
                .iter()
                .find(|t| t.label_id == lid && t.inverse == inv)
            else {
                return false;
            };
            state = t.to;
        }
        self.is_final_state[state as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_resolver(label: &str) -> Option<LabelId> {
        match label {
            "A" => Some(LabelId::new(1, 0)),
            "B" => Some(LabelId::new(2, 0)),
            "C" => Some(LabelId::new(3, 0)),
            _ => None,
        }
    }

    fn lbl(s: &str) -> PathExpr {
        PathExpr::Label {
            label: s.to_string(),
            inverse: false,
        }
    }

    fn inv_lbl(s: &str) -> PathExpr {
        PathExpr::Label {
            label: s.to_string(),
            inverse: true,
        }
    }

    /// `(A|B)* / A / (A|B){n}`: "the (n+1)-th symbol from the end is A". Its minimal DFA has
    /// `2^(n+1)` states, so it exercises large state counts.
    fn nth_from_end_is_a(n: u32) -> PathExpr {
        let ab = || PathExpr::Alt(vec![lbl("A"), lbl("B")]);
        PathExpr::Seq(vec![
            PathExpr::Repeat {
                inner: Box::new(ab()),
                min: 0,
                max: None,
            },
            lbl("A"),
            PathExpr::Repeat {
                inner: Box::new(ab()),
                min: n,
                max: Some(n),
            },
        ])
    }

    #[test]
    fn test_more_than_u16_states_compiles() {
        let dfa = RpqDfa::try_compile_with(&nth_from_end_is_a(15), test_resolver)
            .unwrap()
            .unwrap();
        assert!(
            dfa.total_states > u16::MAX as u32,
            "{} states",
            dfa.total_states
        );
    }

    #[test]
    fn test_too_many_states_is_an_error() {
        let err = RpqDfa::try_compile_with(&nth_from_end_is_a(20), test_resolver).unwrap_err();
        assert!(
            err.to_string().contains("path pattern is too complex"),
            "{err}"
        );
    }

    #[test]
    fn test_kleene_star_minimizes_to_single_state() {
        let expr = PathExpr::Repeat {
            inner: Box::new(lbl("A")),
            min: 0,
            max: None,
        };
        let dfa = RpqDfa::compile_with(&expr, test_resolver).unwrap();
        assert_eq!(dfa.total_states, 1);
        assert_eq!(dfa.total_final_states, 1);
        assert!(dfa.is_final_state[0]);
        assert!(dfa.accepts(&[]));
        assert!(dfa.accepts(&[(LabelId::new(1, 0), false)]));
        assert!(dfa.accepts(&[(LabelId::new(1, 0), false), (LabelId::new(1, 0), false)]));
        assert!(!dfa.accepts(&[(LabelId::new(2, 0), false)]));
    }

    #[test]
    fn test_kleene_plus_minimizes_to_two_states() {
        let expr = PathExpr::Repeat {
            inner: Box::new(lbl("A")),
            min: 1,
            max: None,
        };
        let dfa = RpqDfa::compile_with(&expr, test_resolver).unwrap();
        assert_eq!(dfa.total_states, 2);
        assert_eq!(dfa.total_final_states, 1);
        assert!(!dfa.is_final_state[0]);
        assert!(!dfa.accepts(&[]));
        assert!(dfa.accepts(&[(LabelId::new(1, 0), false)]));
        assert!(dfa.accepts(&[(LabelId::new(1, 0), false), (LabelId::new(1, 0), false)]));
    }

    #[test]
    fn test_determinism_on_ambiguous_alternation() {
        // `(A / B) | (A / C)` is non-deterministic in NFA but deterministic after subset construction
        let expr = PathExpr::Alt(vec![
            PathExpr::Seq(vec![lbl("A"), lbl("B")]),
            PathExpr::Seq(vec![lbl("A"), lbl("C")]),
        ]);
        let dfa = RpqDfa::compile_with(&expr, test_resolver).unwrap();
        // Start --A--> mid --B|C--> accept (3 minimized states)
        assert_eq!(dfa.total_states, 3);
        assert_eq!(dfa.total_final_states, 1);
        assert!(dfa.accepts(&[(LabelId::new(1, 0), false), (LabelId::new(2, 0), false)]));
        assert!(dfa.accepts(&[(LabelId::new(1, 0), false), (LabelId::new(3, 0), false)]));
        assert!(!dfa.accepts(&[(LabelId::new(1, 0), false)]));
    }

    #[test]
    fn test_bounded_quantifier_and_missing_label() {
        // `:A{2,3}`
        let expr = PathExpr::Repeat {
            inner: Box::new(lbl("A")),
            min: 2,
            max: Some(3),
        };
        let dfa = RpqDfa::compile_with(&expr, test_resolver).unwrap();
        assert_eq!(dfa.total_states, 4);
        assert_eq!(dfa.total_final_states, 2);
        let a = (LabelId::new(1, 0), false);
        assert!(!dfa.accepts(&[]));
        assert!(!dfa.accepts(&[a]));
        assert!(dfa.accepts(&[a, a]));
        assert!(dfa.accepts(&[a, a, a]));
        assert!(!dfa.accepts(&[a, a, a, a]));

        // Required missing label -> None (empty language)
        let missing = PathExpr::Seq(vec![lbl("A"), lbl("DOES_NOT_EXIST")]);
        assert!(RpqDfa::compile_with(&missing, test_resolver).is_none());

        // Optional missing label -> accepts only empty string (1 state, 0 transitions)
        let opt_missing = PathExpr::Repeat {
            inner: Box::new(lbl("DOES_NOT_EXIST")),
            min: 0,
            max: None,
        };
        let dfa_opt = RpqDfa::compile_with(&opt_missing, test_resolver).unwrap();
        assert_eq!(dfa_opt.total_states, 1);
        assert!(dfa_opt.accepts(&[]));
        assert!(dfa_opt.from_to_connections[0].is_empty());
    }

    #[test]
    fn test_invert_matches_exact_reversed_words() {
        // `(:A+ / ^:B) | :C`
        let expr = PathExpr::Alt(vec![
            PathExpr::Seq(vec![
                PathExpr::Repeat {
                    inner: Box::new(lbl("A")),
                    min: 1,
                    max: None,
                },
                inv_lbl("B"),
            ]),
            lbl("C"),
        ]);
        let dfa = RpqDfa::compile_with(&expr, test_resolver).unwrap();
        let inv_dfa = RpqDfa::compile_with(&expr.invert(), test_resolver).unwrap();

        let syms = [
            (LabelId::new(1, 0), false),
            (LabelId::new(1, 0), true),
            (LabelId::new(2, 0), false),
            (LabelId::new(2, 0), true),
            (LabelId::new(3, 0), false),
            (LabelId::new(3, 0), true),
        ];

        // Exhaustively verify for all words of length 0..=4 that `dfa.accepts(w) == inv_dfa.accepts(w^-1)`
        fn check_all(
            dfa: &RpqDfa,
            inv_dfa: &RpqDfa,
            syms: &[(LabelId, bool)],
            word: &mut Vec<(LabelId, bool)>,
            max_len: usize,
        ) {
            let rev: Vec<(LabelId, bool)> = word.iter().rev().map(|&(l, inv)| (l, !inv)).collect();
            assert_eq!(
                dfa.accepts(word),
                inv_dfa.accepts(&rev),
                "Mismatch for word {:?} vs rev {:?}",
                word,
                rev
            );
            if word.len() < max_len {
                for &s in syms {
                    word.push(s);
                    check_all(dfa, inv_dfa, syms, word, max_len);
                    word.pop();
                }
            }
        }
        check_all(&dfa, &inv_dfa, &syms, &mut Vec::new(), 4);
    }
}
