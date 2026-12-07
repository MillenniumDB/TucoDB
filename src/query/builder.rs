use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::assign_range::{
    AssignRange, EqualColumn, InputVar, OutputVar, Term,
};
use crate::query::executor::binding_id_iter::{
    BindingIdIter, EmptyBindingIdIter, IndexNestedLoopJoinId, IndexScan, NodeScan,
};
use crate::query::executor::binding_iter::assign_properties::{AssignProperties, PropertyRequest};
use crate::query::executor::binding_iter::{
    BGPIter, BindingIter, DistinctHash, Filter, OrderBy, Slice,
};
use crate::query::expr::BindingExpr;
use crate::query::var::{Var, VarType};

/// Programmatic Query Plan Builder for constructing, optimizing, and executing graph queries.
pub struct PlanBuilder {
    pub catalog: Arc<GraphCatalog>,
    next_var_id: usize,
    current_binding_id_pos: usize,
    vars: Vec<Var>,
}

impl PlanBuilder {
    pub fn new(catalog: Arc<GraphCatalog>) -> Self {
        Self {
            catalog,
            next_var_id: 0,
            current_binding_id_pos: 0,
            vars: Vec::new(),
        }
    }

    /// Allocates a new variable in the query plan.
    pub fn create_var(&mut self, name: impl Into<String>, var_type: VarType) -> Var {
        let id = self.next_var_id;
        self.next_var_id += 1;
        let pos = self.current_binding_id_pos;
        self.current_binding_id_pos += var_type.size();

        let var = Var::new(id, name, var_type, pos);
        self.vars.push(var.clone());
        var
    }

    pub fn total_binding_id_size(&self) -> usize {
        self.current_binding_id_pos
    }

    pub fn total_var_count(&self) -> usize {
        self.next_var_id
    }

    /// Creates an ExecutionContext configured for this query plan.
    pub fn create_context(&self) -> ExecutionContext {
        ExecutionContext::new(
            self.catalog.clone(),
            self.total_binding_id_size(),
            self.total_var_count(),
        )
    }

    // -----------------------------------------------------------------------
    // ID-level Iterator Builders (BindingIdIter)
    // -----------------------------------------------------------------------

    /// Scans all nodes from the `node_name` B+Tree.
    pub fn scan_all_nodes(&self, var: Var) -> Box<dyn BindingIdIter> {
        Box::new(NodeScan::new(self.catalog.node_name.clone(), var, false))
    }

    /// Scans nodes with a specific label from `label_node` (B+Tree<10>: Label(4) + Node(6)).
    pub fn scan_node_label(&self, var: Var, label_name: &str) -> Result<Box<dyn BindingIdIter>> {
        let label_id = self.catalog.get_label_id(label_name);
        if !label_id.is_valid() {
            return Ok(Box::new(EmptyBindingIdIter));
        }

        let ranges: Vec<Box<dyn AssignRange<10>>> = vec![
            Box::new(Term::<10, 4>::new(label_id.to_4_bytes(), 0)),
            Box::new(OutputVar::<10, 6>::new(var.binding_id_pos, 4)),
        ];

        Ok(Box::new(IndexScan::new(
            self.catalog.label_node.clone(),
            ranges,
        )))
    }

    /// Checks if a bound node has a specific label using `node_label` (B+Tree<10>: Node(6) + Label(4)).
    pub fn check_node_label(&self, var: Var, label_name: &str) -> Result<Box<dyn BindingIdIter>> {
        let label_id = self.catalog.get_label_id(label_name);
        if !label_id.is_valid() {
            return Ok(Box::new(EmptyBindingIdIter));
        }

        let ranges: Vec<Box<dyn AssignRange<10>>> = vec![
            Box::new(InputVar::<10, 6>::new(var.binding_id_pos, 0)),
            Box::new(Term::<10, 4>::new(label_id.to_4_bytes(), 6)),
        ];

        Ok(Box::new(IndexScan::new(
            self.catalog.node_label.clone(),
            ranges,
        )))
    }

    /// Scans directed edges: `from -> to :label`
    /// Intelligently chooses the optimal B+Tree based on bound variables:
    /// - If `from` is bound: uses `label_from_to_edge` with prefix `(Label, From)`.
    /// - If `to` is bound: uses `to_label_from_edge` with prefix `(To, Label)`.
    /// - If neither is bound: uses `label_from_to_edge` with prefix `Label`.
    pub fn scan_edge(
        &self,
        from_var: Var,
        from_is_bound: bool,
        label_name: &str,
        to_var: Var,
        to_is_bound: bool,
        edge_var: Option<Var>,
    ) -> Result<Box<dyn BindingIdIter>> {
        let label_id = self.catalog.get_label_id(label_name);
        if !label_id.is_valid() {
            return Ok(Box::new(EmptyBindingIdIter));
        }

        if from_is_bound {
            // label_from_to_edge: Label(4) + From(6) + To(6) + Edge(6)
            let mut ranges: Vec<Box<dyn AssignRange<22>>> = Vec::new();
            ranges.push(Box::new(Term::<22, 4>::new(label_id.to_4_bytes(), 0)));
            ranges.push(Box::new(InputVar::<22, 6>::new(from_var.binding_id_pos, 4)));

            if to_is_bound {
                ranges.push(Box::new(InputVar::<22, 6>::new(to_var.binding_id_pos, 10)));
            } else {
                ranges.push(Box::new(OutputVar::<22, 6>::new(to_var.binding_id_pos, 10)));
            }

            if let Some(e_var) = edge_var {
                ranges.push(Box::new(OutputVar::<22, 6>::new(e_var.binding_id_pos, 16)));
            }

            Ok(Box::new(IndexScan::new(
                self.catalog.label_from_to_edge.clone(),
                ranges,
            )))
        } else if to_is_bound {
            // to_label_from_edge: To(6) + Label(4) + From(6) + Edge(6)
            let mut ranges: Vec<Box<dyn AssignRange<22>>> = Vec::new();
            ranges.push(Box::new(InputVar::<22, 6>::new(to_var.binding_id_pos, 0)));
            ranges.push(Box::new(Term::<22, 4>::new(label_id.to_4_bytes(), 6)));
            ranges.push(Box::new(OutputVar::<22, 6>::new(
                from_var.binding_id_pos,
                10,
            )));

            if let Some(e_var) = edge_var {
                ranges.push(Box::new(OutputVar::<22, 6>::new(e_var.binding_id_pos, 16)));
            }

            Ok(Box::new(IndexScan::new(
                self.catalog.to_label_from_edge.clone(),
                ranges,
            )))
        } else {
            // Neither from nor to is bound: label_from_to_edge with prefix Label(4)
            let mut ranges: Vec<Box<dyn AssignRange<22>>> = Vec::new();
            ranges.push(Box::new(Term::<22, 4>::new(label_id.to_4_bytes(), 0)));
            ranges.push(Box::new(OutputVar::<22, 6>::new(
                from_var.binding_id_pos,
                4,
            )));
            if from_var == to_var {
                ranges.push(Box::new(EqualColumn::<22, 6>::new(10, 4)));
            } else {
                ranges.push(Box::new(OutputVar::<22, 6>::new(to_var.binding_id_pos, 10)));
            }

            if let Some(e_var) = edge_var {
                ranges.push(Box::new(OutputVar::<22, 6>::new(e_var.binding_id_pos, 16)));
            }

            Ok(Box::new(IndexScan::new(
                self.catalog.label_from_to_edge.clone(),
                ranges,
            )))
        }
    }

    /// Scans incoming directed edges: `to <- from :label`
    pub fn scan_incoming_edge(
        &self,
        to_var: Var,
        to_is_bound: bool,
        label_name: &str,
        from_var: Var,
        from_is_bound: bool,
        edge_var: Option<Var>,
    ) -> Result<Box<dyn BindingIdIter>> {
        self.scan_edge(
            from_var,
            from_is_bound,
            label_name,
            to_var,
            to_is_bound,
            edge_var,
        )
    }

    /// Joins two ID-level iterators with an IndexNestedLoopJoin.
    pub fn join(
        &self,
        lhs: Box<dyn BindingIdIter>,
        rhs: Box<dyn BindingIdIter>,
    ) -> Box<dyn BindingIdIter> {
        Box::new(IndexNestedLoopJoinId::new(lhs, rhs))
    }

    // -----------------------------------------------------------------------
    // High-Level Value Iterator Builders (BindingIter)
    // -----------------------------------------------------------------------

    /// Wraps a `BindingIdIter` pipeline into a `BGPIter` that materializes `vars` into `Value`s.
    pub fn to_bgp(&self, id_iter: Box<dyn BindingIdIter>, vars: Vec<Var>) -> Box<dyn BindingIter> {
        Box::new(BGPIter::new(id_iter, vars))
    }

    /// Attaches on-demand property lookups.
    pub fn assign_properties(
        &self,
        child: Box<dyn BindingIter>,
        requests: Vec<PropertyRequest>,
    ) -> Box<dyn BindingIter> {
        Box::new(AssignProperties::new(child, requests))
    }

    /// Filters tuples matching boolean expressions.
    pub fn filter(
        &self,
        child: Box<dyn BindingIter>,
        filters: Vec<Box<dyn BindingExpr>>,
    ) -> Box<dyn BindingIter> {
        Box::new(Filter::new(child, filters))
    }

    /// Orders tuples by criteria `(Var, ascending: bool)`.
    pub fn order_by(
        &self,
        child: Box<dyn BindingIter>,
        criteria: Vec<(Var, bool)>,
    ) -> Box<dyn BindingIter> {
        Box::new(OrderBy::new(child, criteria))
    }

    /// Deduplicates tuples based on projected variables.
    pub fn distinct(
        &self,
        child: Box<dyn BindingIter>,
        projected_vars: Vec<Var>,
    ) -> Box<dyn BindingIter> {
        Box::new(DistinctHash::new(child, projected_vars))
    }

    /// Applies OFFSET and LIMIT.
    pub fn slice(
        &self,
        child: Box<dyn BindingIter>,
        offset: usize,
        limit: usize,
    ) -> Box<dyn BindingIter> {
        Box::new(Slice::new(child, offset, limit))
    }

    // -----------------------------------------------------------------------
    // Execution Runner
    // -----------------------------------------------------------------------

    /// Executes the plan to completion, collecting projected variables for each matching row.
    pub fn execute(
        &self,
        plan: &mut Box<dyn BindingIter>,
        ctx: &mut ExecutionContext,
        project_vars: &[Var],
    ) -> Result<Vec<Vec<Value>>> {
        plan.begin(ctx)?;
        let mut results = Vec::new();

        while plan.next(ctx)? {
            let row: Vec<Value> = project_vars
                .iter()
                .map(|v| ctx.binding.get(v).clone())
                .collect();
            results.push(row);
        }

        Ok(results)
    }
}
