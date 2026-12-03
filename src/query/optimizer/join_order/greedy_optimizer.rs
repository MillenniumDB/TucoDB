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
