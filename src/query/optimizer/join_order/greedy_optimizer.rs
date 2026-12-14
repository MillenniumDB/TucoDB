use crate::query::optimizer::plan::Plan;
use crate::query::optimizer::plans::IndexNestedLoopPlan;

pub struct GreedyOptimizer;

impl GreedyOptimizer {
    pub fn get_plan(real_base_plans: &[Box<dyn Plan>]) -> Box<dyn Plan> {
        assert!(!real_base_plans.is_empty(), "Base plans must not be empty");
        let base_plans_size = real_base_plans.len();

        let mut base_plans: Vec<Option<Box<dyn Plan>>> = real_base_plans
            .iter()
            .map(|p| Some(p.clone_box()))
            .collect();

        // 1. Choose the first scan (lowest estimated cost)
        let mut best_index = 0;
        let mut best_cost = f64::INFINITY;
        for (j, plan_opt) in base_plans.iter().enumerate() {
            if let Some(plan) = plan_opt {
                let current_element_cost = plan.estimate_cost();
                if current_element_cost < best_cost {
                    best_cost = current_element_cost;
                    best_index = j;
                }
            }
        }

        let mut root_plan = base_plans[best_index].take().unwrap();

        // 2. Iteratively choose the next scan to form a left-deep IndexNestedLoopJoin
        for _ in 1..base_plans_size {
            best_index = 0;
            best_cost = f64::INFINITY;
            let mut best_step_plan: Option<Box<dyn Plan>> = None;

            // First pass: try non-cartesian joins (sharing at least one variable)
            for (j, plan_opt) in base_plans.iter().enumerate() {
                if let Some(candidate) = plan_opt
                    && !candidate.cartesian_product_needed(&*root_plan)
                {
                    let nested_loop_plan = Box::new(IndexNestedLoopPlan::new(
                        root_plan.clone_box(),
                        candidate.clone_box(),
                    ));
                    let nested_loop_cost = nested_loop_plan.estimate_cost();

                    if nested_loop_cost < best_cost {
                        best_cost = nested_loop_cost;
                        best_index = j;
                        best_step_plan = Some(nested_loop_plan);
                    }
                }
            }

            // 2-step RPQ endpoint-binding lookahead:
            // When the cheapest connected next step is a half-bound `PathPlan` (running expensive
            // `Enum`), check whether binding its other endpoint via a selective plan `ep_plan`
            // first—and then executing bidirectional `Check`—has lower total 2-step cost.
            if let Some(ref enum_step) = best_step_plan {
                let root_vars = root_plan.get_vars();
                if let Some(target_var) = base_plans[best_index]
                    .as_ref()
                    .and_then(|p| p.path_other_unbound_endpoint(&root_vars))
                {
                    let path_cand = base_plans[best_index].as_ref().unwrap();
                    let mut best_lookahead_total = f64::INFINITY;
                    let mut lookahead_pick: Option<(usize, Box<dyn Plan>)> = None;

                    for (k, ep_opt) in base_plans.iter().enumerate() {
                        if k == best_index {
                            continue;
                        }
                        let Some(ep_cand) = ep_opt else {
                            continue;
                        };
                        if !ep_cand.get_vars().contains(&target_var) {
                            continue;
                        }

                        // Option 1: Enum first, then filter by `ep_cand`
                        let enum_then_ep = IndexNestedLoopPlan::new(
                            enum_step.clone_box(),
                            ep_cand.clone_box(),
                        );
                        let enum_total = enum_then_ep.estimate_cost();

                        // Option 2: Bind `ep_cand` first, then run `PathPlan` as `Check`
                        let root_with_ep = Box::new(IndexNestedLoopPlan::new(
                            root_plan.clone_box(),
                            ep_cand.clone_box(),
                        ));
                        let ep_then_check = IndexNestedLoopPlan::new(
                            root_with_ep.clone_box(),
                            path_cand.clone_box(),
                        );
                        let check_total = ep_then_check.estimate_cost();

                        if check_total < enum_total && check_total < best_lookahead_total {
                            best_lookahead_total = check_total;
                            lookahead_pick = Some((k, root_with_ep));
                        }
                    }

                    if let Some((k, step_plan)) = lookahead_pick {
                        best_index = k;
                        best_step_plan = Some(step_plan);
                    }
                }
            }

            // Fallback pass: if all remaining elements form a cross product, pick the best one
            if best_cost == f64::INFINITY {
                best_index = 0;
                for (j, plan_opt) in base_plans.iter().enumerate() {
                    if let Some(candidate) = plan_opt {
                        let nested_loop_plan = Box::new(IndexNestedLoopPlan::new(
                            root_plan.clone_box(),
                            candidate.clone_box(),
                        ));
                        let nested_loop_cost = nested_loop_plan.estimate_cost();

                        if nested_loop_cost <= best_cost {
                            best_cost = nested_loop_cost;
                            best_index = j;
                            best_step_plan = Some(nested_loop_plan);
                        }
                    }
                }
            }

            base_plans[best_index] = None;
            root_plan = best_step_plan.expect("Must produce a step plan");
        }

        root_plan
    }
}
