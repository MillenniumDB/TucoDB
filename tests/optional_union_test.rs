use tempfile::TempDir;

use tucodb::{Database, DatabaseConfig, DatabaseError, Value};

fn create_social_db() -> (TempDir, Database) {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("social.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    db.execute(
        r#"INSERT
            (N1 :Person {name: "Alice", city: "NYC"}),
            (N2 :Person {name: "Bob", city: "LA"}),
            (N3 :Person {name: "Carol", city: "NYC"}),
            (N4 :Person {name: "Dave", city: "Chicago"}),
            (C1 :Company {name: "Acme"}),
            (C2 :Company {name: "Globex"}),
            (N1)-[:Knows]->(N2),
            (N1)-[:Knows]->(N3),
            (N2)-[:Knows]->(N3),
            (N1)-[:WorksAt]->(C1),
            (N2)-[:WorksAt]->(C2)"#,
    )
    .unwrap();

    (tmp, db)
}

#[test]
fn test_optional_basic_nested_and_sibling() {
    let (_tmp, db) = create_social_db();

    // 1. Basic OPTIONAL with post-OPTIONAL property lookup (must yield NULL, never NodeId(0))
    let res = db
        .query(
            "MATCH (?p :Person) OPTIONAL { (?p)-[:WorksAt]->(?c :Company) } RETURN ?p.name, ?c.name ORDER BY ?p.name ASC",
        )
        .unwrap();
    let rows: Vec<(String, Value)> = res
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(n) => (n.to_string(), r.get(1).unwrap().clone()),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("Alice".to_string(), Value::String("Acme".into())),
            ("Bob".to_string(), Value::String("Globex".into())),
            ("Carol".to_string(), Value::Null),
            ("Dave".to_string(), Value::Null),
        ]
    );

    // 2. Nested OPTIONAL { ... OPTIONAL { ... } }
    let res_nested = db
        .query(
            "MATCH (?p :Person)
             OPTIONAL {
                 (?p)-[:Knows]->(?f :Person)
                 OPTIONAL { (?f)-[:WorksAt]->(?c :Company) }
             }
             RETURN ?p.name, ?f.name, ?c.name
             ORDER BY ?p.name ASC, ?f.name ASC",
        )
        .unwrap();
    assert_eq!(res_nested.len(), 5);
    let nested_tuples: Vec<(Value, Value, Value)> = res_nested
        .into_rows()
        .into_iter()
        .map(|r| {
            (
                r.get(0).unwrap().clone(),
                r.get(1).unwrap().clone(),
                r.get(2).unwrap().clone(),
            )
        })
        .collect();
    assert_eq!(
        nested_tuples,
        vec![
            (
                Value::String("Alice".into()),
                Value::String("Bob".into()),
                Value::String("Globex".into()),
            ),
            (
                Value::String("Alice".into()),
                Value::String("Carol".into()),
                Value::Null,
            ),
            (
                Value::String("Bob".into()),
                Value::String("Carol".into()),
                Value::Null,
            ),
            (Value::String("Carol".into()), Value::Null, Value::Null),
            (Value::String("Dave".into()), Value::Null, Value::Null),
        ]
    );

    // 3. Sibling OPTIONAL blocks + inner WHERE inside OPTIONAL
    let res_sib = db
        .query(
            r#"MATCH (?p :Person)
               OPTIONAL { (?p)-[:Knows]->(?f :Person) WHERE ?f.city == "NYC" }
               OPTIONAL { (?p)-[:WorksAt]->(?c :Company) }
               RETURN ?p.name, ?f.name, ?c.name
               ORDER BY ?p.name ASC"#,
        )
        .unwrap();
    let sib_tuples: Vec<(Value, Value, Value)> = res_sib
        .into_rows()
        .into_iter()
        .map(|r| {
            (
                r.get(0).unwrap().clone(),
                r.get(1).unwrap().clone(),
                r.get(2).unwrap().clone(),
            )
        })
        .collect();
    assert_eq!(
        sib_tuples,
        vec![
            (
                Value::String("Alice".into()),
                Value::String("Carol".into()),
                Value::String("Acme".into()),
            ),
            (
                Value::String("Bob".into()),
                Value::String("Carol".into()),
                Value::String("Globex".into()),
            ),
            (Value::String("Carol".into()), Value::Null, Value::Null),
            (Value::String("Dave".into()), Value::Null, Value::Null),
        ]
    );
}

#[test]
fn test_cypher_optional_match_is_rejected() {
    let (_tmp, db) = create_social_db();
    let err = db
        .query("MATCH (?p :Person) OPTIONAL MATCH (?p)-[:Knows]->(?f) RETURN ?p")
        .unwrap_err();
    assert!(
        matches!(err, DatabaseError::ParseError(_)),
        "Expected ParseError for Cypher OPTIONAL MATCH, got {:?}",
        err
    );
}

#[test]
fn test_exists_and_not_exists() {
    let (_tmp, db) = create_social_db();

    // 1. Top-level EXISTS -> SemiJoin
    let q_exists = "MATCH (?p :Person) WHERE EXISTS { (?p)-[:Knows]->(?f) } RETURN ?p.name ORDER BY ?p.name ASC";
    let plan_exists = db.explain(q_exists, false).unwrap().to_string();
    assert!(
        plan_exists.contains("SemiJoin"),
        "Expected SemiJoin in plan:\n{}",
        plan_exists
    );
    let names: Vec<String> = db
        .query(q_exists)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names, vec!["Alice", "Bob"]);

    // 2. Top-level NOT EXISTS -> AntiJoin
    let q_not = "MATCH (?p :Person) WHERE NOT EXISTS { (?p)-[:WorksAt]->(?c) } RETURN ?p.name ORDER BY ?p.name ASC";
    let plan_not = db.explain(q_not, false).unwrap().to_string();
    assert!(
        plan_not.contains("AntiJoin"),
        "Expected AntiJoin in plan:\n{}",
        plan_not
    );
    let names_not: Vec<String> = db
        .query(q_not)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names_not, vec!["Carol", "Dave"]);

    // 3. Nested EXISTS inside OR (falls back to ExistsExpr)
    let q_or = r#"MATCH (?p :Person)
                  WHERE ?p.city == "Chicago" OR EXISTS { (?p)-[:WorksAt]->(?c :Company) WHERE ?c.name == "Acme" }
                  RETURN ?p.name ORDER BY ?p.name ASC"#;
    let names_or: Vec<String> = db
        .query(q_or)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names_or, vec!["Alice", "Dave"]);
}

#[test]
fn test_union_and_union_all_and_errors() {
    let (_tmp, db) = create_social_db();

    // 1. UNION deduplicates overlapping rows (Alice appears in both branches)
    let q_union = r#"
        MATCH (?p :Person) WHERE ?p.city == "NYC" RETURN ?p.name
        UNION
        MATCH (?p :Person)-[:WorksAt]->(?c :Company) RETURN ?p.name
    "#;
    let mut rows_union: Vec<String> = db
        .query(q_union)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    rows_union.sort();
    assert_eq!(rows_union, vec!["Alice", "Bob", "Carol"]);

    // 2. UNION ALL preserves duplicates (Alice appears twice)
    let q_union_all = r#"
        MATCH (?p :Person) WHERE ?p.city == "NYC" RETURN ?p.name
        UNION ALL
        MATCH (?p :Person)-[:WorksAt]->(?c :Company) RETURN ?p.name
    "#;
    let mut rows_all: Vec<String> = db
        .query(q_union_all)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    rows_all.sort();
    assert_eq!(rows_all, vec!["Alice", "Alice", "Bob", "Carol"]);

    // 3. Mismatched column count fails to parse
    let err_cols = db
        .query("MATCH (?p :Person) RETURN ?p.name UNION MATCH (?p :Person) RETURN ?p.name, ?p.city")
        .unwrap_err();
    assert!(matches!(err_cols, DatabaseError::ParseError(_)));

    // 4. Mixing UNION and UNION ALL fails to parse
    let err_mix = db
        .query(
            "MATCH (?p :Person) RETURN ?p.name UNION MATCH (?p :Person) RETURN ?p.name UNION ALL MATCH (?p :Person) RETURN ?p.name",
        )
        .unwrap_err();
    assert!(matches!(err_mix, DatabaseError::ParseError(_)));
}

#[test]
fn test_hash_optional_and_anti_join_on_union_and_equi_join() {
    let (_tmp, db) = create_social_db();

    // 1. OPTIONAL { ... UNION ... } -> planned as HashLeftOuterJoin over Union
    let q_opt_union = "MATCH (?p :Person) \
                       OPTIONAL { (?p)-[:Knows]->(?x) UNION (?p)-[:WorksAt]->(?x) } \
                       RETURN ?p.name, ?x.name ORDER BY ?p.name ASC, ?x.name ASC";
    let explain = db.explain(q_opt_union, false).unwrap().to_string();
    assert!(
        explain.contains("HashLeftOuterJoin") && explain.contains("Union"),
        "Expected HashLeftOuterJoin over Union:\n{}",
        explain
    );
    let rows: Vec<(String, Value)> = db
        .query(q_opt_union)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => (s.to_string(), r.get(1).unwrap().clone()),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("Alice".to_string(), Value::from("Acme")),
            ("Alice".to_string(), Value::from("Bob")),
            ("Alice".to_string(), Value::from("Carol")),
            ("Bob".to_string(), Value::from("Carol")),
            ("Bob".to_string(), Value::from("Globex")),
            ("Carol".to_string(), Value::Null),
            ("Dave".to_string(), Value::Null),
        ]
    );

    // 2. WHERE NOT EXISTS { ... UNION ... } -> planned as HashAntiJoin over Union
    let q_anti_union = "MATCH (?p :Person) \
                        WHERE NOT EXISTS { (?p)-[:Knows]->(?x) UNION (?p)-[:WorksAt]->(?x) } \
                        RETURN ?p.name ORDER BY ?p.name ASC";
    let explain_anti = db.explain(q_anti_union, false).unwrap().to_string();
    assert!(
        explain_anti.contains("HashAntiJoin") && explain_anti.contains("Union"),
        "Expected HashAntiJoin over Union:\n{}",
        explain_anti
    );
    let anti_names: Vec<Value> = db
        .query(q_anti_union)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| r.get(0).unwrap().clone())
        .collect();
    assert_eq!(anti_names, vec![Value::from("Carol"), Value::from("Dave")]);

    // 3. WHERE EXISTS { ... UNION ... } -> planned as HashSemiJoin over Union
    let q_semi_union = "MATCH (?p :Person) \
                        WHERE EXISTS { (?p)-[:Knows]->(?x) UNION (?p)-[:WorksAt]->(?x) } \
                        RETURN ?p.name ORDER BY ?p.name ASC";
    let explain_semi = db.explain(q_semi_union, false).unwrap().to_string();
    assert!(
        explain_semi.contains("HashSemiJoin") && explain_semi.contains("Union"),
        "Expected HashSemiJoin over Union:\n{}",
        explain_semi
    );
    let semi_names: Vec<Value> = db
        .query(q_semi_union)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| r.get(0).unwrap().clone())
        .collect();
    assert_eq!(semi_names, vec![Value::from("Alice"), Value::from("Bob")]);

    // 4. Disconnected equi-join OPTIONAL (`?a.city == ?b.city`) -> HashLeftOuterJoin
    let q_opt_eq = r#"MATCH (?a :Person)
                      OPTIONAL { (?b :Person) WHERE ?a.city == ?b.city AND ?b.name != "Alice" }
                      RETURN ?a.name, ?b.name ORDER BY ?a.name ASC, ?b.name ASC"#;
    let explain_eq = db.explain(q_opt_eq, false).unwrap().to_string();
    assert!(
        explain_eq.contains("HashLeftOuterJoin"),
        "Expected HashLeftOuterJoin for disconnected equi-join OPTIONAL:\n{}",
        explain_eq
    );
    let eq_rows: Vec<(String, Value)> = db
        .query(q_opt_eq)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => (s.to_string(), r.get(1).unwrap().clone()),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(
        eq_rows,
        vec![
            ("Alice".to_string(), Value::from("Carol")),
            ("Bob".to_string(), Value::from("Bob")),
            ("Carol".to_string(), Value::from("Carol")),
            ("Dave".to_string(), Value::from("Dave")),
        ]
    );

    // 5. Disconnected equi-join NOT EXISTS -> HashAntiJoin
    let q_anti_eq = r#"MATCH (?a :Person)
                       WHERE NOT EXISTS { (?b :Person) WHERE ?a.city == ?b.city AND ?b.name == "Carol" }
                       RETURN ?a.name ORDER BY ?a.name ASC"#;
    let explain_anti_eq = db.explain(q_anti_eq, false).unwrap().to_string();
    assert!(
        explain_anti_eq.contains("HashAntiJoin"),
        "Expected HashAntiJoin for disconnected equi-join NOT EXISTS:\n{}",
        explain_anti_eq
    );
    let anti_eq_names: Vec<Value> = db
        .query(q_anti_eq)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| r.get(0).unwrap().clone())
        .collect();
    assert_eq!(anti_eq_names, vec![Value::from("Bob"), Value::from("Dave")]);

    // 6. Sibling OPTIONAL producing Null ?f followed by UNION OPTIONAL preserves P5d (Null matches nothing)
    let q_null_union = "MATCH (?p :Person) \
                        OPTIONAL { (?p)-[:Knows]->(?f :Person) } \
                        OPTIONAL { (?f)-[:WorksAt]->(?c :Company) UNION (?f)-[:Knows]->(?c :Person) } \
                        RETURN ?p.name, ?f.name, ?c.name ORDER BY ?p.name ASC, ?f.name ASC, ?c.name ASC";
    let null_rows: Vec<(Value, Value, Value)> = db
        .query(q_null_union)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| {
            (
                r.get(0).unwrap().clone(),
                r.get(1).unwrap().clone(),
                r.get(2).unwrap().clone(),
            )
        })
        .collect();
    assert_eq!(
        null_rows,
        vec![
            (
                Value::from("Alice"),
                Value::from("Bob"),
                Value::from("Carol")
            ),
            (
                Value::from("Alice"),
                Value::from("Bob"),
                Value::from("Globex")
            ),
            (Value::from("Alice"), Value::from("Carol"), Value::Null),
            (Value::from("Bob"), Value::from("Carol"), Value::Null),
            (Value::from("Carol"), Value::Null, Value::Null),
            (Value::from("Dave"), Value::Null, Value::Null),
        ]
    );
}

#[test]
fn test_hash_optional_and_anti_join_with_group_by_subplan() {
    use tucodb::query::logical::expr::{AggregateKind, LogicalExpr};
    use tucodb::query::logical::op::{AggregateSpec, Op};
    use tucodb::query::logical::pattern::{OpBasicGraphPattern, VarOr};
    use tucodb::query::{Optimizer, VarManager, VarType};

    let (_tmp, db) = create_social_db();
    let catalog = db.catalog().clone();

    // Build: Left = MATCH (?p :Person), Right = GROUP BY ?p over (?p)-[:Knows]->(?f) RETURN COUNT(*) AS ?cnt
    let mut vm = VarManager::new();
    let p = vm.create_var("p", VarType::Node);
    let f = vm.create_var("f", VarType::Node);
    let e = vm.create_var(".e0", VarType::Edge);
    let cnt = vm.create_var("cnt", VarType::Variant);

    let mut left_bgp = OpBasicGraphPattern::new();
    left_bgp.add_node_label(VarOr::Var(p.clone()), VarOr::Term("Person".to_string()));

    let mut right_bgp = OpBasicGraphPattern::new();
    right_bgp.add_edge(
        VarOr::Var(p.clone()),
        VarOr::Var(f),
        VarOr::Term("Knows".to_string()),
        VarOr::Var(e),
    );

    let right_group = Op::GroupBy {
        op: Box::new(Op::BasicGraphPattern(right_bgp)),
        group_items: vec![(LogicalExpr::Var(p.clone()), p.clone())],
        aggregates: vec![AggregateSpec {
            kind: AggregateKind::Count,
            expr: None,
            distinct: false,
            target_var: cnt.clone(),
        }],
    };

    // 1. Op::Optional with GroupBy RHS -> HashLeftOuterJoin over HashGroupBy
    let opt_op = Op::Optional {
        left: Box::new(Op::BasicGraphPattern(left_bgp.clone())),
        right: Box::new(right_group.clone()),
    };
    let mut opt = Optimizer::new(catalog.clone(), vm.clone());
    let mut iter = opt.optimize(&opt_op).unwrap();
    let explain = iter.explain().format_tree(None);
    assert!(
        explain.contains("HashLeftOuterJoin") && explain.contains("HashGroupBy"),
        "Expected HashLeftOuterJoin over HashGroupBy:\n{}",
        explain
    );
    let mut ctx = opt.create_context();
    iter.begin(&mut ctx).unwrap();
    let mut got = Vec::new();
    while iter.next(&mut ctx).unwrap() {
        let p_name = match ctx.binding.get(&p) {
            Value::Node(nid) => catalog
                .get_node_name_typed(*nid)
                .unwrap()
                .unwrap()
                .to_plain_string(),
            other => panic!("unexpected {:?}", other),
        };
        got.push((p_name, ctx.binding.get(&cnt).clone()));
    }
    got.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        got,
        vec![
            ("N1".to_string(), Value::Int(2)),
            ("N2".to_string(), Value::Int(1)),
            ("N3".to_string(), Value::Null),
            ("N4".to_string(), Value::Null),
        ]
    );

    // 2. Op::AntiJoin with GroupBy RHS -> HashAntiJoin over HashGroupBy
    let anti_op = Op::AntiJoin {
        left: Box::new(Op::BasicGraphPattern(left_bgp)),
        right: Box::new(right_group),
    };
    let mut opt2 = Optimizer::new(catalog.clone(), vm);
    let mut iter2 = opt2.optimize(&anti_op).unwrap();
    let explain2 = iter2.explain().format_tree(None);
    assert!(
        explain2.contains("HashAntiJoin") && explain2.contains("HashGroupBy"),
        "Expected HashAntiJoin over HashGroupBy:\n{}",
        explain2
    );
    let mut ctx2 = opt2.create_context();
    iter2.begin(&mut ctx2).unwrap();
    let mut anti_nodes = Vec::new();
    while iter2.next(&mut ctx2).unwrap() {
        let p_name = match ctx2.binding.get(&p) {
            Value::Node(nid) => catalog
                .get_node_name_typed(*nid)
                .unwrap()
                .unwrap()
                .to_plain_string(),
            other => panic!("unexpected {:?}", other),
        };
        anti_nodes.push(p_name);
    }
    anti_nodes.sort();
    assert_eq!(anti_nodes, vec!["N3", "N4"]);
}
