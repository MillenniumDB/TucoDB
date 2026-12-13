use tempfile::NamedTempFile;

use hupaludb::{Database, DatabaseConfig, DatabaseError, Value};

fn create_social_db() -> (NamedTempFile, Database) {
    let tmp = NamedTempFile::new().unwrap();
    let db = Database::create_with_config(
        tmp.path(),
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
    let q_exists =
        "MATCH (?p :Person) WHERE EXISTS { (?p)-[:Knows]->(?f) } RETURN ?p.name ORDER BY ?p.name ASC";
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
