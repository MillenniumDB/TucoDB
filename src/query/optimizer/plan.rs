use std::collections::HashSet;
use std::fmt;

use crate::error::Result;
use crate::query::executor::binding_id_iter::assign_range::{
    AssignRange, InputVar, OutputVar, Term,
};
use crate::query::executor::binding_id_iter::{BindingIdIter, ProfiledBindingIdIter};
use crate::query::explain::PlanEstimate;
use crate::query::logical::pattern::VarOr;
use crate::query::var::Var;

/// Cost-based execution plan node used for ordering and index selection within a BGP.
pub trait Plan: fmt::Debug + Send {
    fn clone_box(&self) -> Box<dyn Plan>;
    fn estimate_output_size(&self) -> f64;
    fn estimate_cost(&self) -> f64 {
        self.estimate_output_size()
    }
    fn get_vars(&self) -> HashSet<Var>;
    fn set_input_vars(&mut self, input_vars: &HashSet<Var>);
    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>>;
    fn get_profiled_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        Ok(Box::new(ProfiledBindingIdIter::new(self.get_iter()?)))
    }

    fn cartesian_product_needed(&self, other: &dyn Plan) -> bool {
        let other_vars = other.get_vars();
        for v in &self.get_vars() {
            if other_vars.contains(v) {
                return false;
            }
        }
        true
    }

    /// If this plan is an RPQ [`PathPlan`](crate::query::optimizer::plans::PathPlan) that has
    /// exactly one endpoint bound by `bound_vars` and the other endpoint is an unbound variable,
    /// returns that unbound endpoint variable so the join orderer can evaluate binding both
    /// endpoints first (switching from `Enum` to bidirectional `Check`).
    fn path_other_unbound_endpoint(&self, _bound_vars: &HashSet<Var>) -> Option<Var> {
        None
    }

    /// Returns `true` if this plan is a half-bound endpoint-only `ANY` / `ANY SHORTEST WALKS`
    /// `PathPlan` eligible for bit-parallel multi-source BFS join batching over `lhs_vars`.
    fn can_use_ms_bfs_join(&self, _lhs_vars: &HashSet<Var>) -> bool {
        false
    }

    /// Builds a bit-parallel multi-source BFS join iterator wrapping `lhs_iter`.
    /// Only called when [`can_use_ms_bfs_join`](Self::can_use_ms_bfs_join) returned `true`.
    fn build_ms_bfs_join(
        &self,
        _lhs_iter: Box<dyn BindingIdIter>,
        _lhs_vars: &HashSet<Var>,
        _estimate: PlanEstimate,
    ) -> Result<Box<dyn BindingIdIter>> {
        unreachable!("build_ms_bfs_join called on a Plan where can_use_ms_bfs_join is false")
    }
}

impl Clone for Box<dyn Plan> {
    fn clone(&self) -> Self {
        self.clone_box()
    }
}

pub fn check_set_input_var<T>(input_vars: &HashSet<Var>, target: &VarOr<T>, assigned: &mut bool) {
    if let VarOr::Var(v) = target
        && input_vars.contains(v)
    {
        *assigned = true;
    }
}

pub fn get_assign_range_var_or<const N: usize, const M: usize>(
    target: &VarOr<[u8; M]>,
    assigned: bool,
    record_pos: usize,
) -> Box<dyn AssignRange<N>> {
    match target {
        VarOr::Var(v) => {
            if assigned {
                Box::new(InputVar::<N, M>::new(v.binding_id_pos, record_pos))
            } else {
                Box::new(OutputVar::<N, M>::new(v.binding_id_pos, record_pos))
            }
        }
        VarOr::Term(term) => Box::new(Term::<N, M>::new(*term, record_pos)),
    }
}
