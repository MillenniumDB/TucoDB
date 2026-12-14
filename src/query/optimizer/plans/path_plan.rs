use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::catalog::ids::NodeId;
use crate::error::Result;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::{
    AllShortestWalksCheck, AllShortestWalksEnum, AnyWalksBfsCheck, AnyWalksBfsEnum, EmptyPathIter,
    PathIndexProvider, RESTRICT_ACYCLIC, RESTRICT_SIMPLE, RESTRICT_TRAILS, RestrictedBfsCheck,
    RestrictedBfsEnum, RpqDfa, ShortestKGroupsWalksCheck, ShortestKGroupsWalksEnum,
    ShortestKWalksCheck, ShortestKWalksEnum, SingleLabelAnyWalksEnum, UnfixedComposite,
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
}

impl PathPlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        from: VarOr<NodeId>,
        to: VarOr<NodeId>,
        path_var: Option<Var>,
        mode: PathMode,
        expr: PathExpr,
    ) -> Self {
        let from_assigned = !from.is_var();
        let to_assigned = !to.is_var();
        let mode = mode.canonicalize();
        let dfa = RpqDfa::compile(&expr, &catalog);
        let dfa_inv = if dfa.is_some() {
            RpqDfa::compile(&expr.invert(), &catalog)
        } else {
            None
        };
        Self {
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
        }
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
        match self.mode.restrictor {
            PathRestrictor::Walks => match self.mode.selector {
                PathSelector::Any | PathSelector::AnyShortest => Ok(Box::new(AnyWalksBfsCheck::new(
                    provider,
                    dfa,
                    start,
                    end,
                    self.path_var.clone(),
                    reversed,
                    desc,
                    estimate,
                ))),
                PathSelector::AllShortest => Ok(Box::new(AllShortestWalksCheck::new(
                    provider,
                    dfa,
                    start,
                    end,
                    self.path_var.clone(),
                    reversed,
                    desc,
                    estimate,
                ))),
                PathSelector::ShortestK(k) => Ok(Box::new(ShortestKWalksCheck::new(
                    provider,
                    dfa,
                    start,
                    end,
                    self.path_var.clone(),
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
                    self.path_var.clone(),
                    reversed,
                    k,
                    desc,
                    estimate,
                ))),
                PathSelector::All => Err(crate::error::DatabaseError::QueryExecution(
                    "ALL WALKS path semantic is not allowed".into(),
                )),
            },
            PathRestrictor::Trails => Ok(Box::new(RestrictedBfsCheck::<RESTRICT_TRAILS>::new(
                provider,
                dfa,
                start,
                end,
                self.path_var.clone(),
                reversed,
                self.mode.selector,
                desc,
                estimate,
            ))),
            PathRestrictor::Simple => Ok(Box::new(RestrictedBfsCheck::<RESTRICT_SIMPLE>::new(
                provider,
                dfa,
                start,
                end,
                self.path_var.clone(),
                reversed,
                self.mode.selector,
                desc,
                estimate,
            ))),
            PathRestrictor::Acyclic => Ok(Box::new(RestrictedBfsCheck::<RESTRICT_ACYCLIC>::new(
                provider,
                dfa,
                start,
                end,
                self.path_var.clone(),
                reversed,
                self.mode.selector,
                desc,
                estimate,
            ))),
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
        let want_path = self.path_var.is_some();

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
                                self.path_var.clone(),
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
                            self.path_var.clone(),
                            reversed,
                            desc,
                            estimate,
                        )),
                        (false, true) => Box::new(AnyWalksBfsEnum::<false, true>::new(
                            provider,
                            dfa,
                            start,
                            end,
                            self.path_var.clone(),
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
                        self.path_var.clone(),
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
                        self.path_var.clone(),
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
                    self.path_var.clone(),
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
                    self.path_var.clone(),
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
                self.path_var.clone(),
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
                self.path_var.clone(),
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
                self.path_var.clone(),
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
        match (self.from_assigned, self.to_assigned) {
            (true, true) => 1.0,
            (true, false) | (false, true) => n.sqrt().max(5.0),
            (false, false) => n * n.sqrt(),
        }
    }

    fn estimate_cost(&self) -> f64 {
        // Penalize unbound path scans so GreedyOptimizer always binds at least one endpoint first
        let base = self.estimate_output_size();
        match (self.from_assigned, self.to_assigned) {
            (true, true) => base * 5.0,
            (true, false) | (false, true) => base * 10.0,
            (false, false) => base * 100.0,
        }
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
