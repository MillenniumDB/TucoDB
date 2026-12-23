use tempfile::TempDir;

use tucodb::{Database, DatabaseConfig, Value};

fn create_agg_db() -> (TempDir, Database) {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("agg.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    db.execute(
        r#"INSERT
            (N1 :Person {name: "Alice", city: "NYC", age: 30, tag: "dev"}),
            (N2 :Person {name: "Bob", city: "NYC", age: 40, tag: "dev"}),
            (N3 :Person {name: "Carol", city: "NYC", age: 20, tag: "ops"}),
            (N4 :Person {name: "Dave", city: "LA", age: 50, tag: "dev"}),
            (N5 :Person {name: "Eve", city: "LA"}),
            (N1)-[:Knows]->(N2),
            (N1)-[:Knows]->(N3),
            (N2)-[:Knows]->(N3)"#,
    )
    .unwrap();

    (tmp, db)
}

#[test]
fn test_group_by_having_aggregates_and_order_by_alias() {
    let (_tmp, db) = create_agg_db();

    // 1. GROUP BY ?p.city with COUNT(*), COUNT(?p.age), COUNT(DISTINCT ?p.tag), SUM, AVG, MIN, MAX, COLLECT
    let q = "MATCH (?p :Person)
             GROUP BY ?p.city
             RETURN ?p.city,
                    COUNT(*) AS ?total,
                    COUNT(?p.age) AS ?with_age,
                    COUNT(DISTINCT ?p.tag) AS ?distinct_tags,
                    SUM(?p.age) AS ?sum_age,
                    AVG(?p.age) AS ?avg_age,
                    MIN(?p.age) AS ?min_age,
                    MAX(?p.age) AS ?max_age,
                    COLLECT(DISTINCT ?p.tag) AS ?tags
             ORDER BY ?total DESC";
    let res = db.query(q).unwrap();
    assert_eq!(res.len(), 2);

    // Row 0: NYC (3 people, 3 ages, 2 distinct tags, sum 90, avg 30.0, min 20, max 40)
    let r0 = res.rows()[0].values();
    assert_eq!(r0[0], Value::String("NYC".into()));
    assert_eq!(r0[1], Value::Int(3));
    assert_eq!(r0[2], Value::Int(3));
    assert_eq!(r0[3], Value::Int(2));
    assert_eq!(r0[4], Value::Int(90));
    assert_eq!(r0[5], Value::Double(30.0));
    assert_eq!(r0[6], Value::Int(20));
    assert_eq!(r0[7], Value::Int(40));
    if let Value::List(tags) = &r0[8] {
        assert_eq!(tags.len(), 2);
    } else {
        panic!("Expected List for COLLECT, got {:?}", r0[8]);
    }

    // Row 1: LA (2 people, 1 age because Eve has no age, 1 tag, sum 50, avg 50.0, min 50, max 50)
    let r1 = res.rows()[1].values();
    assert_eq!(r1[0], Value::String("LA".into()));
    assert_eq!(r1[1], Value::Int(2));
    assert_eq!(r1[2], Value::Int(1));
    assert_eq!(r1[3], Value::Int(1));
    assert_eq!(r1[4], Value::Int(50));
    assert_eq!(r1[5], Value::Double(50.0));
    assert_eq!(r1[6], Value::Int(50));
    assert_eq!(r1[7], Value::Int(50));

    // 2. HAVING + compound aggregate expression + TopK over HashGroupBy
    let q_having = "MATCH (?p :Person)
                    GROUP BY ?p.city
                    HAVING COUNT(*) > 2
                    RETURN ?p.city, SUM(?p.age) + 10 AS ?adjusted
                    ORDER BY ?adjusted DESC
                    LIMIT 1";
    let plan = db.explain(q_having, false).unwrap().to_string();
    assert!(
        plan.contains("HashGroupBy") && plan.contains("TopK"),
        "Expected TopK over HashGroupBy:\n{}",
        plan
    );
    let res_having = db.query(q_having).unwrap();
    assert_eq!(res_having.len(), 1);
    assert_eq!(
        res_having.rows()[0].values()[0],
        Value::String("NYC".into())
    );
    assert_eq!(res_having.rows()[0].values()[1], Value::Int(100));
}

#[test]
fn test_global_aggregation_including_empty_input() {
    let (_tmp, db) = create_agg_db();

    // 1. Implicit global aggregation with unaliased header
    let res = db
        .query("MATCH (?p :Person) RETURN COUNT(?p), SUM(?p.age)")
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.rows()[0].values()[0], Value::Int(5));
    assert_eq!(res.rows()[0].values()[1], Value::Int(140));
    assert!(
        res.columns()[0].contains("COUNT"),
        "Expected descriptive header for unaliased aggregate, got {:?}",
        res.columns()
    );

    // 2. Empty input global aggregation must still emit 1 row!
    let empty = db
        .query(
            r#"MATCH (?p :Person) WHERE ?p.city == "Nowhere"
               RETURN COUNT(*) AS ?c, SUM(?p.age) AS ?s, AVG(?p.age) AS ?a, MIN(?p.age) AS ?mn, MAX(?p.age) AS ?mx, COLLECT(?p.name) AS ?lst"#,
        )
        .unwrap();
    assert_eq!(empty.len(), 1);
    let vals = empty.rows()[0].values();
    assert_eq!(vals[0], Value::Int(0));
    assert_eq!(vals[1], Value::Null);
    assert_eq!(vals[2], Value::Null);
    assert_eq!(vals[3], Value::Null);
    assert_eq!(vals[4], Value::Null);
    assert_eq!(vals[5], Value::List(vec![]));
}

#[test]
fn test_optional_combined_with_count_non_null() {
    let (_tmp, db) = create_agg_db();

    // People with no outgoing Knows edge get ?f = Null, so COUNT(?f) MUST be 0 (not 1!)
    let res = db
        .query(
            "MATCH (?p :Person)
             OPTIONAL { (?p)-[:Knows]->(?f :Person) }
             GROUP BY ?p.name
             RETURN ?p.name, COUNT(?f) AS ?friends
             ORDER BY ?friends DESC, ?p.name ASC",
        )
        .unwrap();
    let got: Vec<(String, i64)> = res
        .into_rows()
        .into_iter()
        .map(|r| match (r.get(0).unwrap(), r.get(1).unwrap()) {
            (Value::String(n), Value::Int(c)) => (n.to_string(), *c),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("Alice".to_string(), 2),
            ("Bob".to_string(), 1),
            ("Carol".to_string(), 0),
            ("Dave".to_string(), 0),
            ("Eve".to_string(), 0),
        ]
    );
}

#[test]
fn test_having_return_alias_and_explain_nodes() {
    let (_tmp, db) = create_agg_db();

    let q = r#"MATCH (?p :Person)
               GROUP BY ?p.city
               HAVING ?city == "NYC" AND ?cnt > 2
               ORDER BY ?cnt DESC
               RETURN ?p.city AS ?city, COUNT(*) AS ?cnt"#;

    let plan = db.explain(q, false).unwrap().to_string();
    assert!(
        plan.contains("OpGroupBy")
            && plan.contains("OpHaving")
            && plan.contains("HashGroupBy")
            && plan.contains("Having"),
        "Expected OpGroupBy/OpHaving/HashGroupBy/Having in EXPLAIN output:\n{}",
        plan
    );

    let res = db.query(q).unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.rows()[0].values()[0], Value::String("NYC".into()));
    assert_eq!(res.rows()[0].values()[1], Value::Int(3));
}

#[test]
fn test_having_global_without_group_by() {
    let (_tmp, db) = create_agg_db();

    // Passing global HAVING
    let pass = db
        .query("MATCH (?p :Person) HAVING COUNT(*) == 5 RETURN COUNT(*) AS ?c")
        .unwrap();
    assert_eq!(pass.len(), 1);
    assert_eq!(pass.rows()[0].values()[0], Value::Int(5));

    // Failing global HAVING
    let fail = db
        .query("MATCH (?p :Person) HAVING COUNT(*) > 10 RETURN COUNT(*) AS ?c")
        .unwrap();
    assert_eq!(fail.len(), 0);

    // Empty input with HAVING COUNT(*) == 0 keeps the 1 global row
    let empty_pass = db
        .query(
            r#"MATCH (?p :Person) WHERE ?p.city == "Nowhere"
               HAVING COUNT(*) == 0
               RETURN COUNT(*) AS ?c"#,
        )
        .unwrap();
    assert_eq!(empty_pass.len(), 1);
    assert_eq!(empty_pass.rows()[0].values()[0], Value::Int(0));

    // Empty input with HAVING COUNT(*) > 0 filters out the 1 global row
    let empty_fail = db
        .query(
            r#"MATCH (?p :Person) WHERE ?p.city == "Nowhere"
               HAVING COUNT(*) > 0
               RETURN COUNT(*) AS ?c"#,
        )
        .unwrap();
    assert_eq!(empty_fail.len(), 0);
}

#[test]
fn test_count_distinct_star() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("agg.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // Diamond: A -> B -> D and A -> C -> D produces two 2-hop paths with identical (?a, ?d)
    db.execute(
        r#"INSERT
            (A :Person {name: "A", grp: "g1"}),
            (B :Person {name: "B", grp: "g1"}),
            (C :Person {name: "C", grp: "g1"}),
            (D :Person {name: "D", grp: "g2"}),
            (E :Person {name: "E", grp: "g2"}),
            (A)-[:Knows]->(B),
            (A)-[:Knows]->(C),
            (B)-[:Knows]->(D),
            (C)-[:Knows]->(D),
            (B)-[:Knows]->(E)"#,
    )
    .unwrap();

    let q = "MATCH (?a :Person)-[:Knows]->()-[:Knows]->(?d :Person)
             RETURN COUNT(*) AS ?raw, COUNT(DISTINCT *) AS ?uniq";
    let plan = db.explain(q, false).unwrap().to_string();
    assert!(
        plan.contains("COUNT(DISTINCT *)"),
        "Expected COUNT(DISTINCT *) in EXPLAIN output:\n{}",
        plan
    );

    let res = db.query(q).unwrap();
    assert_eq!(res.len(), 1);
    // Paths: A->B->D, A->C->D (dup A,D), A->B->E => raw=3, distinct (?a,?d)=2
    assert_eq!(res.rows()[0].values()[0], Value::Int(3));
    assert_eq!(res.rows()[0].values()[1], Value::Int(2));

    // Grouped COUNT(DISTINCT *) combined with OPTIONAL (rows with NULL are still distinct bindings)
    let grouped = db
        .query(
            "MATCH (?p :Person)
             OPTIONAL { (?p)-[:Knows]->(?f :Person) }
             GROUP BY ?p.grp
             ORDER BY ?p.grp ASC
             RETURN ?p.grp, COUNT(*) AS ?raw, COUNT(DISTINCT *) AS ?uniq",
        )
        .unwrap();
    assert_eq!(grouped.len(), 2);
    // g1: (A,B), (A,C), (B,D), (B,E), (C,D) => 5 raw, 5 distinct
    assert_eq!(grouped.rows()[0].values()[0], Value::String("g1".into()));
    assert_eq!(grouped.rows()[0].values()[1], Value::Int(5));
    assert_eq!(grouped.rows()[0].values()[2], Value::Int(5));
    // g2: (D,NULL), (E,NULL) => 2 raw, 2 distinct
    assert_eq!(grouped.rows()[1].values()[0], Value::String("g2".into()));
    assert_eq!(grouped.rows()[1].values()[1], Value::Int(2));
    assert_eq!(grouped.rows()[1].values()[2], Value::Int(2));
}

#[test]
fn test_grouped_entity_properties_after_where() {
    let (_tmp, db) = create_agg_db();

    // ?p.name is loaded BEFORE GROUP BY in WHERE; post-group HAVING & RETURN must still resolve
    // ?p.name, ?p.age, LABELS(?p), and PROPERTIES(?p) from the grouped entity ?p.
    let res = db
        .query(
            r#"MATCH (?p :Person)
               OPTIONAL { (?p)-[:Knows]->(?f :Person) }
               WHERE ?p.name == "Alice" OR ?p.name == "Bob"
               GROUP BY ?p
               HAVING ?p.age >= 30
               ORDER BY ?p.name ASC
               RETURN ?p.name, ?p.age, LABELS(?p) AS ?lbls, COUNT(?f) AS ?friends"#,
        )
        .unwrap();
    assert_eq!(res.len(), 2);

    assert_eq!(res.rows()[0].values()[0], Value::String("Alice".into()));
    assert_eq!(res.rows()[0].values()[1], Value::Int(30));
    assert_eq!(
        res.rows()[0].values()[2],
        Value::List(vec![Value::String("Person".into())])
    );
    assert_eq!(res.rows()[0].values()[3], Value::Int(2));

    assert_eq!(res.rows()[1].values()[0], Value::String("Bob".into()));
    assert_eq!(res.rows()[1].values()[1], Value::Int(40));
    assert_eq!(res.rows()[1].values()[3], Value::Int(1));
}

#[test]
fn test_group_by_return_star() {
    let (_tmp, db) = create_agg_db();

    let res = db
        .query(
            "MATCH (?p :Person)
             GROUP BY ?p.city
             ORDER BY ?p.city ASC
             RETURN *",
        )
        .unwrap();
    assert_eq!(res.columns(), &["?p.city"]);
    assert_eq!(res.len(), 2);
    assert_eq!(res.rows()[0].values()[0], Value::String("LA".into()));
    assert_eq!(res.rows()[1].values()[0], Value::String("NYC".into()));
}

#[test]
fn test_distinct_sum_avg_and_nan_decimal_semantics() {
    use tucodb::catalog::Decimal;
    use tucodb::query::executor::binding::Binding;
    use tucodb::query::executor::binding_iter::{BindingIter, HashGroupBy, PhysicalAggregate};
    use tucodb::query::expr::VarExpr;
    use tucodb::query::logical::AggregateKind;
    use tucodb::query::var::{Var, VarManager, VarType};

    // 1. End-to-end SUM(DISTINCT) and AVG(DISTINCT) + non-numeric skip
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("agg.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();
    db.execute(
        r#"INSERT
            (N1 :Item {v: 10}),
            (N2 :Item {v: 10}),
            (N3 :Item {v: 20}),
            (N4 :Item {v: "skip_me"})"#,
    )
    .unwrap();

    let res = db
        .query(
            "MATCH (?i :Item)
             RETURN SUM(?i.v) AS ?s, SUM(DISTINCT ?i.v) AS ?sd,
                    AVG(?i.v) AS ?a, AVG(DISTINCT ?i.v) AS ?ad",
        )
        .unwrap();
    let row = res.rows()[0].values();
    assert_eq!(row[0], Value::Int(40));
    assert_eq!(row[1], Value::Int(30));
    assert_eq!(row[2], Value::Double(40.0 / 3.0));
    assert_eq!(row[3], Value::Double(15.0));

    // All non-numeric -> SUM and AVG return Null
    let non_num = db
        .query(
            r#"MATCH (?i :Item) WHERE ?i.v == "skip_me" RETURN SUM(?i.v) AS ?s, AVG(?i.v) AS ?a"#,
        )
        .unwrap();
    assert_eq!(non_num.rows()[0].values()[0], Value::Null);
    assert_eq!(non_num.rows()[0].values()[1], Value::Null);

    // 2. Unit-test HashGroupBy directly with Value::Decimal and Value::Double(f64::NAN)
    #[derive(Debug)]
    struct VecIter {
        var: Var,
        vals: Vec<Value>,
        idx: usize,
    }
    impl BindingIter for VecIter {
        fn begin(
            &mut self,
            _ctx: &mut tucodb::query::context::ExecutionContext,
        ) -> tucodb::error::Result<()> {
            self.idx = 0;
            Ok(())
        }
        fn next(
            &mut self,
            ctx: &mut tucodb::query::context::ExecutionContext,
        ) -> tucodb::error::Result<bool> {
            if self.idx < self.vals.len() {
                ctx.binding.set(&self.var, self.vals[self.idx].clone());
                self.idx += 1;
                Ok(true)
            } else {
                Ok(false)
            }
        }
        fn assign_nulls(&mut self, ctx: &mut tucodb::query::context::ExecutionContext) {
            ctx.binding.set(&self.var, Value::Null);
        }
        fn explain(&self) -> tucodb::query::explain::PlanNode {
            tucodb::query::explain::PlanNode::new("VecIter")
        }
    }

    let mut vm = VarManager::new();
    let v_in = vm.create_var("x", VarType::Variant);
    let v_sum = vm.create_var("sum", VarType::Variant);
    let v_avg = vm.create_var("avg", VarType::Variant);
    let v_min = vm.create_var("min", VarType::Variant);
    let v_max = vm.create_var("max", VarType::Variant);

    // Leading NaN must NOT poison MIN/MAX or SUM/AVG
    let child = Box::new(VecIter {
        var: v_in.clone(),
        vals: vec![
            Value::Double(f64::NAN),
            Value::Double(5.0),
            Value::Double(2.0),
            Value::Double(f64::NAN),
        ],
        idx: 0,
    });
    let mut gb = HashGroupBy::new(
        child,
        vec![],
        vec![
            PhysicalAggregate {
                kind: AggregateKind::Sum,
                expr: Some(Box::new(VarExpr::new(v_in.clone()))),
                distinct: false,
                star_vars: vec![],
                target_var: v_sum.clone(),
            },
            PhysicalAggregate {
                kind: AggregateKind::Avg,
                expr: Some(Box::new(VarExpr::new(v_in.clone()))),
                distinct: false,
                star_vars: vec![],
                target_var: v_avg.clone(),
            },
            PhysicalAggregate {
                kind: AggregateKind::Min,
                expr: Some(Box::new(VarExpr::new(v_in.clone()))),
                distinct: false,
                star_vars: vec![],
                target_var: v_min.clone(),
            },
            PhysicalAggregate {
                kind: AggregateKind::Max,
                expr: Some(Box::new(VarExpr::new(v_in.clone()))),
                distinct: false,
                star_vars: vec![],
                target_var: v_max.clone(),
            },
        ],
    );
    let mut ctx = vm.create_context(db.catalog().clone());
    ctx.binding = Binding::new(vm.total_var_count());
    gb.begin(&mut ctx).unwrap();
    assert!(gb.next(&mut ctx).unwrap());
    assert_eq!(ctx.binding.get(&v_sum), &Value::Double(7.0));
    assert_eq!(ctx.binding.get(&v_avg), &Value::Double(3.5));
    assert_eq!(ctx.binding.get(&v_min), &Value::Double(2.0));
    assert_eq!(ctx.binding.get(&v_max), &Value::Double(5.0));

    // Decimal values: pure Decimal SUM stays Decimal; AVG returns Double
    let child_dec = Box::new(VecIter {
        var: v_in.clone(),
        vals: vec![Value::Decimal(Decimal(100)), Value::Decimal(Decimal(250))],
        idx: 0,
    });
    let mut gb_dec = HashGroupBy::new(
        child_dec,
        vec![],
        vec![
            PhysicalAggregate {
                kind: AggregateKind::Sum,
                expr: Some(Box::new(VarExpr::new(v_in.clone()))),
                distinct: false,
                star_vars: vec![],
                target_var: v_sum.clone(),
            },
            PhysicalAggregate {
                kind: AggregateKind::Avg,
                expr: Some(Box::new(VarExpr::new(v_in.clone()))),
                distinct: false,
                star_vars: vec![],
                target_var: v_avg.clone(),
            },
        ],
    );
    gb_dec.begin(&mut ctx).unwrap();
    assert!(gb_dec.next(&mut ctx).unwrap());
    assert_eq!(ctx.binding.get(&v_sum), &Value::Decimal(Decimal(350)));
    // Decimal(250) is 0.025 (4 fractional digits): mean of 0.01 and 0.025.
    assert_eq!(ctx.binding.get(&v_avg), &Value::Double(0.0175));

    // Mixed Decimal + Int stays an exact Decimal, like `+`: 0.01 + 50 = 50.01
    let child_mix = Box::new(VecIter {
        var: v_in.clone(),
        vals: vec![Value::Decimal(Decimal(100)), Value::Int(50)],
        idx: 0,
    });
    let mut gb_mix = HashGroupBy::new(
        child_mix,
        vec![],
        vec![PhysicalAggregate {
            kind: AggregateKind::Sum,
            expr: Some(Box::new(VarExpr::new(v_in.clone()))),
            distinct: false,
            star_vars: vec![],
            target_var: v_sum.clone(),
        }],
    );
    gb_mix.begin(&mut ctx).unwrap();
    assert!(gb_mix.next(&mut ctx).unwrap());
    assert_eq!(ctx.binding.get(&v_sum), &Value::Decimal(Decimal(500_100)));
}

#[test]
fn test_aggregation_validation_errors() {
    let (_tmp, db) = create_agg_db();

    let invalid_queries = [
        // Ungrouped variable in RETURN
        "MATCH (?p :Person) GROUP BY ?p.city RETURN ?p, COUNT(*)",
        // Ungrouped property in RETURN
        "MATCH (?p :Person) GROUP BY ?p.city RETURN ?p.name, COUNT(*)",
        // Ungrouped property in HAVING
        "MATCH (?p :Person) GROUP BY ?p.city HAVING ?p.age > 20 RETURN ?p.city",
        // Ungrouped property in ORDER BY
        "MATCH (?p :Person) GROUP BY ?p.city ORDER BY ?p.age DESC RETURN ?p.city",
        // Ungrouped entity inside LABELS()
        "MATCH (?p :Person) GROUP BY ?p.city RETURN LABELS(?p), COUNT(*)",
        // Nested aggregate
        "MATCH (?p :Person) RETURN SUM(COUNT(*))",
        // Aggregate in WHERE
        "MATCH (?p :Person) WHERE COUNT(*) > 1 RETURN ?p",
        // Aggregate in GROUP BY
        "MATCH (?p :Person) GROUP BY COUNT(*) RETURN COUNT(*)",
        // RETURN * with global aggregation (no GROUP BY)
        "MATCH (?p :Person) HAVING COUNT(*) > 0 RETURN *",
    ];

    for q in invalid_queries {
        let res = db.query(q);
        assert!(
            res.is_err(),
            "Expected validation error for query:\n  {}\nbut it succeeded with {:?}",
            q,
            res.ok().map(|r| r.len())
        );
    }
}
