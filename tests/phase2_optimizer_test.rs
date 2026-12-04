use tempfile::NamedTempFile;

use rust_db::{Database, DatabaseConfig, Params, Value};

fn create_test_db() -> (NamedTempFile, Database) {
    let tmp = NamedTempFile::new().unwrap();
    let db = Database::create_with_config(
        tmp.path(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    db.execute(
        r#"INSERT
            (N1 :Person {name: "Alice", age: 30, score: -5.5}),
            (N2 :Person {name: "Bob", age: 25, score: 10}),
            (N3 :Person {name: "Carol", age: 35, score: 10.5}),
            (N4 :Person {name: "Dave", age: 20, score: 0}),
            (N5 :Person {name: "Eve", age: 40, score: 10.0}),
            (N6 :Person {name: "Frank", age: 30, score: -10}),
            (N1)-[:Knows {weight: 1}]->(N2),
            (N2)-[:Knows {weight: 5}]->(N3),
            (N3)-[:Knows {weight: 9}]->(N4),
            (N4)-[:Knows {weight: 3.5}]->(N5)"#,
    )
    .unwrap();

    (tmp, db)
}

#[test]
fn test_top_k_fusion_and_distinct_guard() {
    let (_tmp, db) = create_test_db();

    // 1. Non-distinct ORDER BY + LIMIT must fuse into TopK
    let explain_str = db
        .explain(
            "MATCH (?p :Person) ORDER BY ?p.age DESC, ?p.name ASC RETURN ?p.name, ?p.age LIMIT 3",
            false,
        )
        .unwrap()
        .to_string();
    assert!(
        explain_str.contains("TopK"),
        "Expected TopK fusion in plan:\n{}",
        explain_str
    );

    let res = db
        .query("MATCH (?p :Person) ORDER BY ?p.age DESC, ?p.name ASC RETURN ?p.name, ?p.age LIMIT 3")
        .unwrap();
    let got: Vec<(String, i64)> = res
        .rows()
        .iter()
        .map(|r| match (r.get(0).unwrap(), r.get(1).unwrap()) {
            (Value::String(n), Value::Int(a)) => (n.to_string(), *a),
            other => panic!("Unexpected row: {:?}", other),
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("Eve".to_string(), 40),
            ("Carol".to_string(), 35),
            ("Alice".to_string(), 30),
        ]
    );

    // 2. TopK with OFFSET + LIMIT
    let res_off = db
        .query(
            "MATCH (?p :Person) ORDER BY ?p.age DESC, ?p.name ASC RETURN ?p.name, ?p.age LIMIT 2 OFFSET 2",
        )
        .unwrap();
    let got_off: Vec<String> = res_off
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(n) => n.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(got_off, vec!["Alice", "Frank"]);

    // 3. TopK with LIMIT 0 returns 0 rows
    let res_zero = db
        .query("MATCH (?p :Person) ORDER BY ?p.age ASC RETURN ?p.name LIMIT 0")
        .unwrap();
    assert!(res_zero.is_empty());

    // 4. RETURN DISTINCT + ORDER BY + LIMIT must NOT fuse into TopK before DISTINCT
    let dist_str = db
        .explain(
            "MATCH (?p :Person) ORDER BY ?p.age DESC RETURN DISTINCT ?p.age LIMIT 3",
            false,
        )
        .unwrap()
        .to_string();
    assert!(
        !dist_str.contains("TopK"),
        "DISTINCT must not fuse into TopK:\n{}",
        dist_str
    );
    let res_dist = db
        .query("MATCH (?p :Person) ORDER BY ?p.age DESC RETURN DISTINCT ?p.age LIMIT 3")
        .unwrap();
    let ages: Vec<i64> = res_dist
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::Int(a) => *a,
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(ages, vec![40, 35, 30]);
}

#[test]
fn test_numeric_range_pushdown_mixed_int_double_and_negative() {
    let (_tmp, db) = create_test_db();

    // 1. Combined min + max inclusive range on integer property
    let q = "MATCH (?p :Person) WHERE ?p.age >= 25 AND ?p.age <= 35 RETURN ?p.name ORDER BY ?p.name ASC";
    let explain_str = db.explain(q, false).unwrap().to_string();
    assert!(
        explain_str.contains("key_value_node")
            || explain_str.contains("Range")
            || explain_str.contains("UnionId"),
        "Expected range scan pushdown in plan:\n{}",
        explain_str
    );
    let names: Vec<String> = db
        .query(q)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names, vec!["Alice", "Bob", "Carol", "Frank"]);

    // 2. Strict inequalities (> and <) across mixed Int and Double values + negatives
    let q2 = "MATCH (?p :Person) WHERE ?p.score > -10 AND ?p.score <= 10 RETURN ?p.name ORDER BY ?p.name ASC";
    let names2: Vec<String> = db
        .query(q2)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    // Alice (-5.5), Bob (10), Dave (0), Eve (10.0) match; Frank (-10) and Carol (10.5) excluded
    assert_eq!(names2, vec!["Alice", "Bob", "Dave", "Eve"]);

    // 3. Parameterized range bounds
    let mut params = Params::new();
    params.insert("min_age", Value::Int(30));
    params.insert("max_age", Value::Int(40));
    let q3 = "MATCH (?p :Person) WHERE ?p.age > $min_age AND ?p.age <= $max_age RETURN ?p.name ORDER BY ?p.name ASC";
    let names3: Vec<String> = db
        .query_with_params(q3, &params)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names3, vec!["Carol", "Eve"]);
}

#[test]
fn test_edge_property_range_pushdown() {
    let (_tmp, db) = create_test_db();

    let q = "MATCH (?a)-[?e :Knows]->(?b) WHERE ?e.weight >= 3 AND ?e.weight < 9 RETURN ?a.name, ?b.name ORDER BY ?a.name ASC";
    let explain_str = db.explain(q, false).unwrap().to_string();
    assert!(
        explain_str.contains("key_value_edge")
            || explain_str.contains("Range")
            || explain_str.contains("UnionId"),
        "Expected edge range scan pushdown in plan:\n{}",
        explain_str
    );

    let pairs: Vec<(String, String)> = db
        .query(q)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match (r.get(0).unwrap(), r.get(1).unwrap()) {
            (Value::String(a), Value::String(b)) => (a.to_string(), b.to_string()),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    // Bob->Carol (weight 5), Dave->Eve (weight 3.5)
    assert_eq!(
        pairs,
        vec![
            ("Bob".to_string(), "Carol".to_string()),
            ("Dave".to_string(), "Eve".to_string()),
        ]
    );
}
