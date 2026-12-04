use tempfile::NamedTempFile;

use rust_db::{Database, DatabaseConfig, Value};

fn create_agg_db() -> (NamedTempFile, Database) {
    let tmp = NamedTempFile::new().unwrap();
    let db = Database::create_with_config(
        tmp.path(),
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
    assert_eq!(res_having.rows()[0].values()[0], Value::String("NYC".into()));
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
