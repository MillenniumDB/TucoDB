use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::catalog::ids::NodeId;
use crate::error::Result;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::{
    AllShortestWalksCheck, AllShortestWalksEnum, AnyWalksBfsCheck, AnyWalksBfsEnum, EmptyPathIter,
    MsBfsJoinId, PathIndexProvider, RESTRICT_ACYCLIC, RESTRICT_SIMPLE, RESTRICT_TRAILS,
    RestrictedBfsCheck, RestrictedBfsEnum, RpqDfa, ShortestKGroupsWalksCheck,
    ShortestKGroupsWalksEnum, ShortestKWalksCheck, ShortestKWalksEnum, SingleLabelAnyWalksEnum,
    UnfixedComposite, UnfixedMsBfs,
};
use crate::query::explain::PlanEstimate;
use crate::query::logical::path::{PathExpr, PathMode, PathRestrictor, PathSelector};
use crate::query::logical::pattern::VarOr;
use crate::query::optimizer::plan::{Plan, check_set_input_var};
use crate::query::var::Var;

/// Cost-based plan node for a variable-length Regular Path Query (`(?a)=[MODE ?p RPQ]=>(?b)`).
///
/// Compiles minimized DFAs for both the forward expression (`expr`) and its structural inverse
/// (`expr.invert()`), chooses the cheaper start direction using catalog edge-label counts, and
/// dispatches across the full GQL path semantics matrix:
/// `{ANY, ALL, ANY SHORTEST, ALL SHORTEST, SHORTEST k, SHORTEST k GROUPS} x {WALKS, TRAILS, SIMPLE, ACYCLIC}`.
#[derive(Debug, Clone)]
pub struct PathPlan {
    catalog: Arc<GraphCatalog>,
    from: VarOr<NodeId>,
    to: VarOr<NodeId>,
    path_var: Option<Var>,
    mode: PathMode,
    expr: PathExpr,
    from_assigned: bool,
    to_assigned: bool,
    dfa: Option<RpqDfa>,
    dfa_inv: Option<RpqDfa>,
    /// Precomputed sum of catalog edge counts across distinct labels in the DFA.
    dfa_edge_count: f64,
    /// `Some(max_hops)` for finite/acyclic DFAs, `None` for cyclic Kleene `*` / `+` DFAs.
    max_finite_hops: Option<u32>,
    /// When `false`, path content is never read downstream (unused or nullness-only like
    /// `COUNT(?p)` / `IS NOT NULL`), so the path iterator can skip arena/parent tracking while
    /// `PathPlan::get_vars()` still exposes `path_var` for `BGPIter::assign_nulls()`.
    materialize_path: bool,
}

impl PathPlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        from: VarOr<NodeId>,
        to: VarOr<NodeId>,
        path_var: Option<Var>,
        mode: PathMode,
        expr: PathExpr,
    ) -> Result<Self> {
        let from_assigned = !from.is_var();
        let to_assigned = !to.is_var();
        let mode = mode.canonicalize();
        let dfa = RpqDfa::try_compile(&expr, &catalog)?;
        let dfa_inv = if dfa.is_some() {
            RpqDfa::try_compile(&expr.invert(), &catalog)?
        } else {
            None
        };
        let (dfa_edge_count, max_finite_hops) = match dfa.as_ref() {
            Some(d) => {
                let edges: u64 = d
                    .distinct_labels()
                    .into_iter()
                    .map(|lid| catalog.edges_with_label_count(lid))
                    .sum();
                ((edges as f64).max(1.0), d.max_finite_hops())
            }
            None => (0.0, Some(0)),
        };
        Ok(Self {
            catalog,
            from,
            to,
            path_var,
            mode,
            expr,
            from_assigned,
            to_assigned,
            dfa,
            dfa_inv,
            dfa_edge_count,
            max_finite_hops,
            materialize_path: true,
        })
    }

    /// Configures whether the physical path iterator must record/populate path steps in
    /// `PathStore`. Setting `false` lets `ANY`/`ANY SHORTEST` operators run in endpoint-only /
    /// reachability-only mode when downstream consumers only inspect nullness or ignore `path_var`.
    pub fn with_materialize_path(mut self, materialize_path: bool) -> Self {
        self.materialize_path = materialize_path;
        self
    }

    #[inline]
    fn iter_path_var(&self) -> Option<Var> {
        if self.materialize_path {
            self.path_var.clone()
        } else {
            None
        }
    }

    /// Returns `true` when this RPQ is an endpoint-only / existence-only cyclic `ANY` or
    /// `ANY SHORTEST WALKS` traversal eligible for 64-wide bit-parallel MS-BFS.
    ///
    /// Restricted to cyclic (Kleene `*`/`+`) DFAs (`max_finite_hops.is_none()`), where multiple
    /// sources traverse overlapping connected components; short finite-hop DFAs (`:A / :B`,
    /// `:Knows{1,4}`) touch small disjoint neighborhoods where single-source BFS is faster.
    #[inline]
    fn supports_ms_bfs(&self) -> bool {
        self.dfa.is_some()
            && self.dfa_inv.is_some()
            && self.max_finite_hops.is_none()
            && self.mode.restrictor == PathRestrictor::Walks
            && matches!(
                self.mode.selector,
                PathSelector::Any | PathSelector::AnyShortest
            )
            && !self.materialize_path
    }

    /// Compares total catalog edge counts of the start-state transitions in `dfa` vs `dfa_inv`
    /// to pick the lower-fanout starting direction when both endpoints are bound or both unbound.
    fn prefer_forward_direction(&self, dfa: &RpqDfa, dfa_inv: &RpqDfa) -> bool {
        if dfa.total_states == 1 || dfa.is_final_state[dfa.start_state as usize] {
            return true;
        }
        let cost_fwd: u64 = dfa.from_to_connections[dfa.start_state as usize]
            .iter()
            .map(|t| self.catalog.edges_with_label_count(t.label_id))
            .sum();
        let cost_inv: u64 = dfa_inv.from_to_connections[dfa_inv.start_state as usize]
            .iter()
            .map(|t| self.catalog.edges_with_label_count(t.label_id))
            .sum();
        cost_fwd <= cost_inv
    }

    fn build_check(
        &self,
        dfa: RpqDfa,
        start: VarOr<NodeId>,
        end: VarOr<NodeId>,
        reversed: bool,
        desc: String,
        estimate: Option<PlanEstimate>,
    ) -> Result<Box<dyn BindingIdIter>> {
        let provider = PathIndexProvider::new(self.catalog.clone());
        let path_var = self.iter_path_var();
        match self.mode.restrictor {
            PathRestrictor::Walks => match self.mode.selector {
                PathSelector::Any | PathSelector::AnyShortest => Ok(Box::new(AnyWalksBfsCheck::new(
                    provider,
                    dfa,
                    start,
                    end,
                    path_var,
                    reversed,
                    desc,
                    estimate,
                ))),
                PathSelector::AllShortest => Ok(Box::new(AllShortestWalksCheck::new(
                    provider,
                    dfa,
                    start,
                    end,
                    path_var,
                    reversed,
                    desc,
                    estimate,
                ))),
                PathSelector::ShortestK(k) => Ok(Box::new(ShortestKWalksCheck::new(
                    provider,
                    dfa,
                    start,
                    end,
                    path_var,
                    reversed,
                    k,
                    desc,
                    estimate,
                ))),
                PathSelector::ShortestKGroups(k) => Ok(Box::new(ShortestKGroupsWalksCheck::new(
                    provider,
                    dfa,
                    start,
                    end,
                    path_var,
                    reversed,
                    k,
                    desc,
                    estimate,
                ))),
                PathSelector::All => Err(crate::error::DatabaseError::QueryExecution(
                    "ALL WALKS path semantic is not allowed".into(),
                )),
            },
            PathRestrictor::Trails => {
                let mut check = RestrictedBfsCheck::<RESTRICT_TRAILS>::new(
                    provider,
                    dfa,
                    start,
                    end,
                    path_var,
                    reversed,
                    self.mode.selector,
                    desc,
                    estimate,
                );
                if let Some(alt_dfa) = if reversed { &self.dfa } else { &self.dfa_inv } {
                    check = check.with_inv_dfa(alt_dfa.clone());
                }
                Ok(Box::new(check))
            }
            PathRestrictor::Simple => {
                let mut check = RestrictedBfsCheck::<RESTRICT_SIMPLE>::new(
                    provider,
                    dfa,
                    start,
                    end,
                    path_var,
                    reversed,
                    self.mode.selector,
                    desc,
                    estimate,
                );
                if let Some(alt_dfa) = if reversed { &self.dfa } else { &self.dfa_inv } {
                    check = check.with_inv_dfa(alt_dfa.clone());
                }
                Ok(Box::new(check))
            }
            PathRestrictor::Acyclic => {
                let mut check = RestrictedBfsCheck::<RESTRICT_ACYCLIC>::new(
                    provider,
                    dfa,
                    start,
                    end,
                    path_var,
                    reversed,
                    self.mode.selector,
                    desc,
                    estimate,
                );
                if let Some(alt_dfa) = if reversed { &self.dfa } else { &self.dfa_inv } {
                    check = check.with_inv_dfa(alt_dfa.clone());
                }
                Ok(Box::new(check))
            }
        }
    }

    fn build_enum(
        &self,
        dfa: RpqDfa,
        start: VarOr<NodeId>,
        end: Var,
        reversed: bool,
        desc: String,
        estimate: Option<PlanEstimate>,
    ) -> Result<Box<dyn BindingIdIter>> {
        let provider = PathIndexProvider::new(self.catalog.clone());
        let multiple_final = dfa.total_final_states > 1;
        let path_var = self.iter_path_var();
        let want_path = path_var.is_some();

        match self.mode.restrictor {
            PathRestrictor::Walks => match self.mode.selector {
                PathSelector::Any | PathSelector::AnyShortest => {
                    if let Some(slc) = dfa.single_label_closure() {
                        return Ok(if want_path {
                            Box::new(SingleLabelAnyWalksEnum::<true>::new(
                                provider,
                                slc,
                                start,
                                end,
                                path_var,
                                reversed,
                                desc,
                                estimate,
                            ))
                        } else {
                            Box::new(SingleLabelAnyWalksEnum::<false>::new(
                                provider, slc, start, end, None, reversed, desc, estimate,
                            ))
                        });
                    }
                    Ok(match (multiple_final, want_path) {
                        (true, true) => Box::new(AnyWalksBfsEnum::<true, true>::new(
                            provider,
                            dfa,
                            start,
                            end,
                            path_var,
                            reversed,
                            desc,
                            estimate,
                        )),
                        (false, true) => Box::new(AnyWalksBfsEnum::<false, true>::new(
                            provider,
                            dfa,
                            start,
                            end,
                            path_var,
                            reversed,
                            desc,
                            estimate,
                        )),
                        (true, false) => Box::new(AnyWalksBfsEnum::<true, false>::new(
                            provider, dfa, start, end, None, reversed, desc, estimate,
                        )),
                        (false, false) => Box::new(AnyWalksBfsEnum::<false, false>::new(
                            provider, dfa, start, end, None, reversed, desc, estimate,
                        )),
                    })
                }
                PathSelector::AllShortest => Ok(if multiple_final {
                    Box::new(AllShortestWalksEnum::<true>::new(
                        provider,
                        dfa,
                        start,
                        end,
                        path_var,
                        reversed,
                        desc,
                        estimate,
                    ))
                } else {
                    Box::new(AllShortestWalksEnum::<false>::new(
                        provider,
                        dfa,
                        start,
                        end,
                        path_var,
                        reversed,
                        desc,
                        estimate,
                    ))
                }),
                PathSelector::ShortestK(k) => Ok(Box::new(ShortestKWalksEnum::new(
                    provider,
                    dfa,
                    start,
                    end,
                    path_var,
                    reversed,
                    k,
                    desc,
                    estimate,
                ))),
                PathSelector::ShortestKGroups(k) => Ok(Box::new(ShortestKGroupsWalksEnum::new(
                    provider,
                    dfa,
                    start,
                    end,
                    path_var,
                    reversed,
                    k,
                    desc,
                    estimate,
                ))),
                PathSelector::All => Err(crate::error::DatabaseError::QueryExecution(
                    "ALL WALKS path semantic is not allowed".into(),
                )),
            },
            PathRestrictor::Trails => Ok(Box::new(RestrictedBfsEnum::<RESTRICT_TRAILS>::new(
                provider,
                dfa,
                start,
                end,
                path_var,
                reversed,
                self.mode.selector,
                desc,
                estimate,
            ))),
            PathRestrictor::Simple => Ok(Box::new(RestrictedBfsEnum::<RESTRICT_SIMPLE>::new(
                provider,
                dfa,
                start,
                end,
                path_var,
                reversed,
                self.mode.selector,
                desc,
                estimate,
            ))),
            PathRestrictor::Acyclic => Ok(Box::new(RestrictedBfsEnum::<RESTRICT_ACYCLIC>::new(
                provider,
                dfa,
                start,
                end,
                path_var,
                reversed,
                self.mode.selector,
                desc,
                estimate,
            ))),
        }
    }
}

impl Plan for PathPlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        if self.dfa.is_none() {
            return 0.0;
        }
        let n = (self.catalog.node_count_estimation() as f64).max(1.0);
        let edges = self.dfa_edge_count.max(1.0);
        let enum_rows = match self.max_finite_hops {
            Some(max_h) => {
                let avg_deg = (edges / n).max(1.0);
                avg_deg.powf(max_h as f64).min(n).max(1.0)
            }
            None => (n.min(edges) * 0.25).max(5.0),
        };
        let check_rows = match self.mode.selector {
            PathSelector::Any | PathSelector::AnyShortest => 1.0,
            PathSelector::ShortestK(k) => (k as f64).min(4.0),
            PathSelector::All | PathSelector::AllShortest | PathSelector::ShortestKGroups(_) => 2.0,
        };
        match (self.from_assigned, self.to_assigned) {
            (true, true) => check_rows,
            (true, false) | (false, true) => enum_rows,
            (false, false) => n * enum_rows,
        }
    }

    fn estimate_cost(&self) -> f64 {
        if self.dfa.is_none() {
            return 0.0;
        }
        let n = (self.catalog.node_count_estimation() as f64).max(1.0);
        let edges = self.dfa_edge_count.max(1.0);
        let is_bidir_any_walks = self.mode.restrictor == PathRestrictor::Walks
            && matches!(
                self.mode.selector,
                PathSelector::Any | PathSelector::AnyShortest
            );
        let is_bidir_all_shortest_walks = self.mode.restrictor == PathRestrictor::Walks
            && self.mode.selector == PathSelector::AllShortest;
        let mode_factor = if is_bidir_any_walks { 1.0 } else { 2.0 };

        let enum_cost = match self.max_finite_hops {
            Some(max_h) => {
                let avg_deg = (edges / n).max(1.0);
                (avg_deg.powf(max_h as f64).min(edges) * 4.0 * mode_factor).max(10.0)
            }
            None => (edges * 0.5 * mode_factor).max(50.0),
        };
        let check_cost = if is_bidir_any_walks {
            // Bidirectional BFS explores O(sqrt(|E|)) edges in expectation.
            (edges.sqrt() * 2.0).min(enum_cost).max(5.0)
        } else if is_bidir_all_shortest_walks {
            // Bidirectional shortest-path DAG explores O(sqrt(|E|)) edges, with modest
            // overhead for predecessor edges and multi-path enumeration.
            (edges.sqrt() * 3.0).min(enum_cost).max(6.0)
        } else {
            (edges.sqrt() * 8.0 * mode_factor).min(enum_cost).max(10.0)
        };

        match (self.from_assigned, self.to_assigned) {
            (true, true) => check_cost,
            (true, false) | (false, true) => enum_cost,
            (false, false) => (n * enum_cost).max(enum_cost * 10.0),
        }
    }

    fn path_other_unbound_endpoint(&self, bound_vars: &HashSet<Var>) -> Option<Var> {
        let from_bound = self.from_assigned
            || matches!(&self.from, VarOr::Var(v) if bound_vars.contains(v));
        let to_bound = self.to_assigned
            || matches!(&self.to, VarOr::Var(v) if bound_vars.contains(v));
        match (from_bound, to_bound) {
            (true, false) => match &self.to {
                VarOr::Var(v) => Some(v.clone()),
                VarOr::Term(_) => None,
            },
            (false, true) => match &self.from {
                VarOr::Var(v) => Some(v.clone()),
                VarOr::Term(_) => None,
            },
            _ => None,
        }
    }

    fn can_use_ms_bfs_join(&self, lhs_vars: &HashSet<Var>) -> bool {
        if !self.supports_ms_bfs() {
            return false;
        }
        match (self.from_assigned, self.to_assigned) {
            (true, false) => {
                matches!(&self.from, VarOr::Var(s) if lhs_vars.contains(s))
                    && matches!(&self.to, VarOr::Var(_))
            }
            (false, true) => {
                matches!(&self.to, VarOr::Var(s) if lhs_vars.contains(s))
                    && matches!(&self.from, VarOr::Var(_))
            }
            _ => false,
        }
    }

    fn build_ms_bfs_join(
        &self,
        lhs_iter: Box<dyn BindingIdIter>,
        _lhs_vars: &HashSet<Var>,
        estimate: PlanEstimate,
    ) -> Result<Box<dyn BindingIdIter>> {
        let desc = format!("({})=[{} {}]=>({})", self.from, self.mode, self.expr, self.to);
        let provider = PathIndexProvider::new(self.catalog.clone());
        let (dfa, start_var, end_var, reversed) = match (self.from_assigned, self.to_assigned) {
            (true, false) => {
                let (VarOr::Var(s), VarOr::Var(e)) = (&self.from, &self.to) else {
                    unreachable!()
                };
                (self.dfa.clone().unwrap(), s.clone(), e.clone(), false)
            }
            (false, true) => {
                let (VarOr::Var(e), VarOr::Var(s)) = (&self.from, &self.to) else {
                    unreachable!()
                };
                (self.dfa_inv.clone().unwrap(), s.clone(), e.clone(), true)
            }
            _ => unreachable!(),
        };
        Ok(Box::new(MsBfsJoinId::new(
            lhs_iter,
            provider,
            dfa,
            start_var,
            end_var,
            self.path_var.clone(),
            reversed,
            desc,
            Some(estimate),
        )))
    }

    fn get_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        if let VarOr::Var(v) = &self.from
            && !self.from_assigned
        {
            vars.insert(v.clone());
        }
        if let VarOr::Var(v) = &self.to
            && !self.to_assigned
        {
            vars.insert(v.clone());
        }
        if let Some(pv) = &self.path_var {
            vars.insert(pv.clone());
        }
        vars
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        check_set_input_var(input_vars, &self.from, &mut self.from_assigned);
        check_set_input_var(input_vars, &self.to, &mut self.to_assigned);
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        let desc = format!("({})=[{} {}]=>({})", self.from, self.mode, self.expr, self.to);
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));

        let (Some(dfa), Some(dfa_inv)) = (self.dfa.as_ref(), self.dfa_inv.as_ref()) else {
            let mut unbound = Vec::new();
            if let VarOr::Var(v) = &self.from
                && !self.from_assigned
            {
                unbound.push(v.clone());
            }
            if let VarOr::Var(v) = &self.to
                && !self.to_assigned
                && !unbound.contains(v)
            {
                unbound.push(v.clone());
            }
            return Ok(Box::new(EmptyPathIter::new(
                unbound,
                self.path_var.clone(),
                desc,
                estimate,
            )));
        };

        match (self.from_assigned, self.to_assigned) {
            (true, true) => {
                let start_at_from = self.prefer_forward_direction(dfa, dfa_inv);
                if start_at_from {
                    self.build_check(
                        dfa.clone(),
                        self.from.clone(),
                        self.to.clone(),
                        false,
                        desc,
                        estimate,
                    )
                } else {
                    self.build_check(
                        dfa_inv.clone(),
                        self.to.clone(),
                        self.from.clone(),
                        true,
                        desc,
                        estimate,
                    )
                }
            }
            (true, false) => {
                let VarOr::Var(to_var) = &self.to else {
                    unreachable!("unassigned endpoint must be a variable")
                };
                self.build_enum(
                    dfa.clone(),
                    self.from.clone(),
                    to_var.clone(),
                    false,
                    desc,
                    estimate,
                )
            }
            (false, true) => {
                let VarOr::Var(from_var) = &self.from else {
                    unreachable!("unassigned endpoint must be a variable")
                };
                self.build_enum(
                    dfa_inv.clone(),
                    self.to.clone(),
                    from_var.clone(),
                    true,
                    desc,
                    estimate,
                )
            }
            (false, false) => {
                let (VarOr::Var(from_var), VarOr::Var(to_var)) = (&self.from, &self.to) else {
                    unreachable!("unassigned endpoints must be variables")
                };
                let start_at_from = self.prefer_forward_direction(dfa, dfa_inv);
                let (best_dfa, start_var, end_var, reversed) = if start_at_from {
                    (dfa, from_var.clone(), to_var.clone(), false)
                } else {
                    (dfa_inv, to_var.clone(), from_var.clone(), true)
                };

                if start_var != end_var && self.supports_ms_bfs() {
                    let provider = PathIndexProvider::new(self.catalog.clone());
                    return Ok(Box::new(UnfixedMsBfs::new(
                        provider,
                        best_dfa.clone(),
                        start_var,
                        end_var,
                        self.path_var.clone(),
                        reversed,
                        desc,
                        estimate,
                    )));
                }

                let child = if start_var == end_var {
                    self.build_check(
                        best_dfa.clone(),
                        VarOr::Var(start_var.clone()),
                        VarOr::Var(end_var.clone()),
                        reversed,
                        desc.clone(),
                        None,
                    )?
                } else {
                    self.build_enum(
                        best_dfa.clone(),
                        VarOr::Var(start_var.clone()),
                        end_var.clone(),
                        reversed,
                        desc.clone(),
                        None,
                    )?
                };

                let provider = PathIndexProvider::new(self.catalog.clone());
                Ok(Box::new(UnfixedComposite::new(
                    provider,
                    best_dfa,
                    start_var,
                    end_var,
                    self.path_var.clone(),
                    child,
                    desc,
                    estimate,
                )))
            }
        }
    }
}
