use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::error::Result;
use crate::query::executor::binding_id_iter::{
    BindingIdIter, IndexNestedLoopJoinId, ProfiledBindingIdIter,
};
use crate::query::explain::PlanEstimate;
use crate::query::logical::pattern::OpBasicGraphPattern;
use crate::query::optimizer::join_order::{GreedyOptimizer, LeapfrogOptimizer};
use crate::query::optimizer::plan::Plan;
use crate::query::var::Var;

/// Cost-based [`Plan`] wrapper around a [`LeapfrogJoin`] multi-way core inside a mixed BGP.
///
/// Allows [`GreedyOptimizer`] to combine a worst-case-optimal Leapfrog core (cyclic/multi-way
/// edges, labels, point properties) with non-Leapfrog plans (property ranges, RPQ paths,
/// self-loops, 0-free-var existence checks, tensor/DateTime lookups, disjoint scans).
#[derive(Debug, Clone)]
pub struct LeapfrogPlan {
    catalog: Arc<GraphCatalog>,
    core_bgp: OpBasicGraphPattern,
    fallback_plans: Vec<Box<dyn Plan>>,
    outer_safe_vars: HashSet<Var>,
    input_vars: HashSet<Var>,
    all_vars: HashSet<Var>,
    /// Anonymous variables that must remain populated in `BindingId` (union of downstream
    /// referenced anonymous vars and variables needed by sibling remainder plans).
    keep_anon_vars: Option<HashSet<Var>>,
    base_output_size: f64,
    estimated_output_size: f64,
    estimated_cost: f64,
}

impl LeapfrogPlan {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        catalog: Arc<GraphCatalog>,
        core_bgp: OpBasicGraphPattern,
        fallback_plans: Vec<Box<dyn Plan>>,
        outer_safe_vars: HashSet<Var>,
        keep_anon_vars: Option<HashSet<Var>>,
        estimated_core_output: f64,
    ) -> Self {
        let mut all_vars = HashSet::new();
        for p in &fallback_plans {
            all_vars.extend(p.get_vars());
        }
        let est = estimated_core_output.max(1.0);
        Self {
            catalog,
            core_bgp,
            fallback_plans,
            input_vars: outer_safe_vars.clone(),
            outer_safe_vars,
            all_vars,
            keep_anon_vars,
            base_output_size: est,
            estimated_output_size: est,
            estimated_cost: est,
        }
    }

    fn build_iter(&self, profiled: bool) -> Result<Box<dyn BindingIdIter>> {
        // 1. Direct LeapfrogJoin on the core under the current `input_vars`.
        if let Some((mut lf_join, _)) =
            LeapfrogOptimizer::try_build(&self.catalog, &self.core_bgp, &self.input_vars)?
        {
            if let Some(ref keep) = self.keep_anon_vars {
                lf_join.prune_unreferenced_enum_targets(keep);
            }
            let iter: Box<dyn BindingIdIter> = Box::new(lf_join);
            return Ok(if profiled {
                Box::new(ProfiledBindingIdIter::new(iter))
            } else {
                iter
            });
        }

        // 2. If extra `input_vars` turned some core relation(s) into 0-free-var checks (e.g.,
        //    `(?a :Label)` after a selective range scan bound `?a`), split them off and still run
        //    Leapfrog on the remaining multi-way sub-core.
        if let Some(sub) =
            LeapfrogOptimizer::try_partition_mixed(&self.catalog, &self.core_bgp, &self.input_vars)?
            && let Some((mut lf_join, _)) =
                LeapfrogOptimizer::try_build(&self.catalog, &sub.core_bgp, &self.input_vars)?
        {
            let mut rem_plans: Vec<Box<dyn Plan>> = self
                .fallback_plans
                .iter()
                .filter(|p| {
                    let p_vars = p.get_vars();
                    // Keep any fallback plan whose vars are all already bound (0-free-var check)
                    // or that isn't covered by `sub.core_bgp`.
                    p_vars.iter().all(|v| self.input_vars.contains(v))
                        || !p_vars.iter().all(|v| sub.core_vars.contains(v))
                })
                .map(|p| p.clone_box())
                .collect();
            if !rem_plans.is_empty() {
                if let Some(ref keep) = self.keep_anon_vars {
                    let mut keep_with_rem = keep.clone();
                    for rp in &rem_plans {
                        keep_with_rem.extend(rp.get_vars());
                    }
                    lf_join.prune_unreferenced_enum_targets(&keep_with_rem);
                }
                let mut lf_iter: Box<dyn BindingIdIter> = Box::new(lf_join);
                if profiled {
                    lf_iter = Box::new(ProfiledBindingIdIter::new(lf_iter));
                }
                let rem_only_uses_inputs = rem_plans
                    .iter()
                    .all(|rp| rp.get_vars().iter().all(|v| self.input_vars.contains(v)));
                let est = PlanEstimate::new(self.estimated_output_size, self.estimated_cost);
                let join: Box<dyn BindingIdIter> = if rem_only_uses_inputs {
                    for rp in &mut rem_plans {
                        rp.set_input_vars(&self.input_vars);
                    }
                    let rem_plan = GreedyOptimizer::get_plan(&rem_plans);
                    let rem_iter = if profiled {
                        rem_plan.get_profiled_iter()?
                    } else {
                        rem_plan.get_iter()?
                    };
                    Box::new(IndexNestedLoopJoinId::with_estimate(rem_iter, lf_iter, est))
                } else {
                    let mut bound = self.input_vars.clone();
                    bound.extend(sub.core_vars);
                    for rp in &mut rem_plans {
                        rp.set_input_vars(&bound);
                    }
                    let rem_plan = GreedyOptimizer::get_plan(&rem_plans);
                    let rem_iter = if profiled {
                        rem_plan.get_profiled_iter()?
                    } else {
                        rem_plan.get_iter()?
                    };
                    Box::new(IndexNestedLoopJoinId::with_estimate(lf_iter, rem_iter, est))
                };
                return Ok(if profiled {
                    Box::new(ProfiledBindingIdIter::new(join))
                } else {
                    join
                });
            }
        }

        // 3. Final fallback: plan the core's base relations via GreedyOptimizer under `input_vars`.
        let mut plans: Vec<Box<dyn Plan>> = self
            .fallback_plans
            .iter()
            .map(|p| {
                let mut c = p.clone_box();
                c.set_input_vars(&self.input_vars);
                c
            })
            .collect();
        if plans.len() == 1 {
            let p = plans.pop().unwrap();
            return if profiled {
                p.get_profiled_iter()
            } else {
                p.get_iter()
            };
        }
        let plan = GreedyOptimizer::get_plan(&plans);
        if profiled {
            plan.get_profiled_iter()
        } else {
            plan.get_iter()
        }
    }
}

impl Plan for LeapfrogPlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        self.estimated_output_size
    }

    fn estimate_cost(&self) -> f64 {
        self.estimated_cost
    }

    fn get_vars(&self) -> HashSet<Var> {
        self.all_vars.clone()
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        self.input_vars = self.outer_safe_vars.clone();
        self.input_vars.extend(input_vars.iter().cloned());

        let newly_bound = self
            .all_vars
            .iter()
            .filter(|v| !self.outer_safe_vars.contains(*v) && self.input_vars.contains(*v))
            .count();

        if newly_bound == 0 {
            self.estimated_output_size = self.base_output_size;
            self.estimated_cost = self.base_output_size;
        } else {
            let total_nodes = (self.catalog.node_count_estimation().max(1)) as f64;
            let damped = (self.base_output_size / total_nodes.powi(newly_bound as i32)).max(1.0);
            self.estimated_output_size = damped;
            self.estimated_cost = damped;
        }
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        self.build_iter(false)
    }

    fn get_profiled_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        self.build_iter(true)
    }
}
