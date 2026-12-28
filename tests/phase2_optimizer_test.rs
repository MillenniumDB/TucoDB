use tempfile::TempDir;

use tucodb::{Database, DatabaseConfig, ImportConfig, Params, Value};

fn create_test_db() -> (TempDir, Database) {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("opt.db"),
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
        .query(
            "MATCH (?p :Person) ORDER BY ?p.age DESC, ?p.name ASC RETURN ?p.name, ?p.age LIMIT 3",
        )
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

    // 4a. RETURN DISTINCT + ORDER BY + LIMIT where ORDER BY keys are projected fuses into distinct TopK
    let dist_str = db
        .explain(
            "MATCH (?p :Person) ORDER BY ?p.age DESC RETURN DISTINCT ?p.age LIMIT 3",
            false,
        )
        .unwrap()
        .to_string();
    assert!(
        dist_str.contains("TopK") && dist_str.contains("distinct"),
        "Expected distinct TopK fusion when ORDER BY keys are projected:\n{}",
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

    // 4b. RETURN DISTINCT where ORDER BY references a non-projected key must NOT fuse into TopK
    let non_proj_dist = db
        .explain(
            "MATCH (?p :Person) ORDER BY ?p.age DESC RETURN DISTINCT ?p.name LIMIT 3",
            false,
        )
        .unwrap()
        .to_string();
    assert!(
        !non_proj_dist.contains("TopK"),
        "DISTINCT over different projection must not fuse into TopK:\n{}",
        non_proj_dist
    );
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

#[test]
fn test_datetime_range_pushdown_nodes_edges_timezones_and_null_safety() {
    let qm = r#"
        E1 :Event name:"Old"       on:date("1999-12-31")                          at:time("08:30:00Z")
        E2 :Event name:"Midnight"  on:date("2026-12-04")                          at:time("09:00:00Z")
        E3 :Event name:"SameTz"    on:datetime("2026-12-03T21:00:00-03:00")       at:time("06:00:00-03:00")
        E4 :Event name:"Midday"    on:datetime("2026-12-04T12:00:00Z")            at:time("12:00:00Z")
        E5 :Event name:"AfterNoon" on:datetime("2026-12-04T12:00:00.001Z")        at:time("12:00:00.001Z")
        E6 :Event name:"NoDate"
        E1->E2 :Next on:date("2020-01-01")
        E2->E3 :Next on:date("2026-12-04")
        E3->E4 :Next on:datetime("2026-12-04T06:00:00-03:00")
        E4->E5 :Next on:date("2030-01-01")
    "#;

    let tmp = TempDir::new().unwrap();
    let (db, _) = Database::import_from_str(
        qm,
        tmp.path().join("opt_import.db"),
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // 1. Inclusive Date + DateTime range spans all timezone variants of boundary instants
    let q1 = r#"
        MATCH (?e :Event)
        WHERE ?e.on >= date("2026-12-04") AND ?e.on <= datetime("2026-12-04T12:00:00Z")
        ORDER BY ?e.name ASC
        RETURN ?e.name
    "#;
    let plan1 = db.explain(q1, false).unwrap().to_string();
    assert!(
        plan1.contains("key_value_node [DateTime]"),
        "Expected DateTime node range scan:\n{}",
        plan1
    );
    let names1: Vec<String> = db
        .query(q1)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    // Midnight (2026-12-04), SameTz (2026-12-04T00:00:00Z via -03:00), Midday (12:00:00Z); AfterNoon excluded
    assert_eq!(names1, vec!["Midday", "Midnight", "SameTz"]);

    // 2. Exclusive lower bound excludes ALL timezone/subkind variants of the boundary instant
    let q2 = r#"
        MATCH (?e :Event)
        WHERE ?e.on > date("2026-12-04") AND ?e.on <= datetime("2026-12-04T12:00:00Z")
        ORDER BY ?e.name ASC
        RETURN ?e.name
    "#;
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
    assert_eq!(names2, vec!["Midday"]);

    // 3. Time-of-day range pushdown with timezone equivalence
    let q3 = r#"
        MATCH (?e :Event)
        WHERE ?e.at >= time("09:00:00Z") AND ?e.at <= time("12:00:00Z")
        ORDER BY ?e.name ASC
        RETURN ?e.name
    "#;
    let plan3 = db.explain(q3, false).unwrap().to_string();
    assert!(
        plan3.contains("key_value_node [DateTime]"),
        "Expected DateTime range scan for xsd:time:\n{}",
        plan3
    );
    let names3: Vec<String> = db
        .query(q3)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names3, vec!["Midday", "Midnight", "SameTz"]);

    // 4. Upper-bound-only WITH `IS NOT NULL` pushes down cleanly and excludes NoDate
    let q4 = r#"
        MATCH (?e :Event)
        WHERE ?e.on IS NOT NULL AND ?e.on < date("2026-12-04")
        ORDER BY ?e.name ASC
        RETURN ?e.name
    "#;
    let plan4 = db.explain(q4, false).unwrap().to_string();
    assert!(
        plan4.contains("key_value_node [DateTime]"),
        "Expected DateTime range scan for IS NOT NULL + upper bound:\n{}",
        plan4
    );
    let names4: Vec<String> = db
        .query(q4)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names4, vec!["Old"]);

    // 5. Upper-bound-only WITHOUT `IS NOT NULL` preserves MQL Null < DateTime semantics (NoDate included)
    let q5 = r#"
        MATCH (?e :Event)
        WHERE ?e.on < date("2026-12-04")
        ORDER BY ?e.name ASC
        RETURN ?e.name
    "#;
    let names5: Vec<String> = db
        .query(q5)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names5, vec!["NoDate", "Old"]);

    // 6. Edge DateTime range pushdown + parameterized bounds
    let mut params = Params::new();
    params.insert(
        "lo",
        Value::DateTime(tucodb::DateTime::parse_date("2026-01-01").unwrap()),
    );
    params.insert(
        "hi",
        Value::DateTime(tucodb::DateTime::parse_date("2027-01-01").unwrap()),
    );
    let q6 = "MATCH (?a)-[?e :Next]->(?b) WHERE ?e.on >= $lo AND ?e.on < $hi ORDER BY ?a.name ASC RETURN ?a.name, ?b.name";
    let plan6 = db
        .explain_with_params(q6, &params, false)
        .unwrap()
        .to_string();
    assert!(
        plan6.contains("key_value_edge [DateTime]"),
        "Expected DateTime edge range scan:\n{}",
        plan6
    );
    let edge_pairs: Vec<(String, String)> = db
        .query_with_params(q6, &params)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match (r.get(0).unwrap(), r.get(1).unwrap()) {
            (Value::String(a), Value::String(b)) => (a.to_string(), b.to_string()),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(
        edge_pairs,
        vec![
            ("Midnight".to_string(), "SameTz".to_string()),
            ("SameTz".to_string(), "Midday".to_string()),
        ]
    );
}

#[test]
fn test_string_range_pushdown_inline_and_external_strings() {
    let qm = r#"
        N1 :Item name:"Al"                  tag:""
        N2 :Item name:"Alice"               tag:"a"
        N3 :Item name:"Alice Wonderland"    tag:"ab"
        N4 :Item name:"Algorithmic Graphs"  tag:"long_external_tag"
        N5 :Item name:"Bob"
        N6 :Item name:"Bob Marley"
        N7 :Item name:"Carol"
        N8 :Item name:"Zebra Crossing"
        N1->N2 :Route code:"US"
        N2->N3 :Route code:"US-NY"
        N3->N4 :Route code:"US-CALIFORNIA"
        N4->N5 :Route code:"UT-SLC"
        N5->N6 :Route code:"CA-TORONTO"
    "#;

    let tmp = TempDir::new().unwrap();
    let (db, _) = Database::import_from_str(
        qm,
        tmp.path().join("opt_import.db"),
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // 1. Prefix range covering BOTH StrInl (<=8B) and StrExt (>8B)
    let q1 = r#"
        MATCH (?n :Item)
        WHERE ?n.name >= "Al" AND ?n.name < "Am"
        ORDER BY ?n.name ASC
        RETURN ?n.name
    "#;
    let plan1 = db.explain(q1, false).unwrap().to_string();
    assert!(
        plan1.contains("StrInl") && plan1.contains("StrExt"),
        "Expected StrInl + StrExt range scans in plan:\n{}",
        plan1
    );
    let names1: Vec<String> = db
        .query(q1)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(
        names1,
        vec!["Al", "Algorithmic Graphs", "Alice", "Alice Wonderland"]
    );

    // 2. Long (>8B) range bounds skip StrInl entirely and narrow StrExt to its 2-byte prefix
    let q2 = r#"
        MATCH (?n :Item)
        WHERE ?n.name >= "Algorithmic" AND ?n.name < "Algorithms"
        RETURN ?n.name
    "#;
    let plan2 = db.explain(q2, false).unwrap().to_string();
    assert!(
        plan2.contains("key_value_node [StrExt]") && !plan2.contains("StrInl"),
        "Expected StrExt-only range scan when no <=8B string can lie in bounds:\n{}",
        plan2
    );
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
    assert_eq!(names2, vec!["Algorithmic Graphs"]);

    // 3. Exclusive bounds across inline + external strings (`> "Alice" AND < "Bob"`)
    let q3 = r#"
        MATCH (?n :Item)
        WHERE ?n.name > "Alice" AND ?n.name < "Bob"
        ORDER BY ?n.name ASC
        RETURN ?n.name
    "#;
    let names3: Vec<String> = db
        .query(q3)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names3, vec!["Alice Wonderland"]);

    // 4. Empty string upper bound with IS NOT NULL skips StrExt completely
    let q4 = r#"
        MATCH (?n :Item)
        WHERE ?n.tag IS NOT NULL AND ?n.tag <= ""
        RETURN ?n.name
    "#;
    let plan4 = db.explain(q4, false).unwrap().to_string();
    assert!(
        plan4.contains("key_value_node [StrInl]") && !plan4.contains("StrExt"),
        "Expected StrInl-only range scan for <= \"\":\n{}",
        plan4
    );
    let names4: Vec<String> = db
        .query(q4)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names4, vec!["Al"]);

    // 5. Edge string prefix range pushdown across inline ("US", "US-NY") and external ("US-CALIFORNIA")
    let q5 = r#"
        MATCH (?a)-[?e :Route]->(?b)
        WHERE ?e.code >= "US" AND ?e.code < "UT"
        ORDER BY ?e.code ASC
        RETURN ?e.code
    "#;
    let plan5 = db.explain(q5, false).unwrap().to_string();
    assert!(
        plan5.contains("key_value_edge [StrInl]") && plan5.contains("key_value_edge [StrExt]"),
        "Expected StrInl + StrExt edge range scans:\n{}",
        plan5
    );
    let codes: Vec<String> = db
        .query(q5)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(codes, vec!["US", "US-CALIFORNIA", "US-NY"]);

    // 6. Conflicting mixed-family bounds fall back gracefully to Filter without dropping rows
    let q6 = r#"
        MATCH (?n :Item)
        WHERE ?n.name >= 0 AND ?n.name <= "Al"
        RETURN ?n.name
    "#;
    let names6: Vec<String> = db
        .query(q6)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(names6, vec!["Al"]);
}

#[test]
fn test_ordered_property_scan_asc_desc_offset_sparse_nulls_and_fallback() {
    let qm = r#"
        N1 :Item name:"a"   rank:30  when:date("2024-03-01") mix:10    long_code:"long_code_030"
        N2 :Item name:"b"   rank:10  when:date("2024-01-01") mix:2.5   long_code:"long_code_010"
        N3 :Item name:"c"   rank:50  when:date("2024-05-01") mix:50    long_code:"long_code_050"
        N4 :Item name:"d"   rank:20  when:date("2024-02-01") mix:15.5  long_code:"long_code_020"
        N5 :Item name:"e"   rank:40  when:date("2024-04-01") mix:30    long_code:"long_code_040"
        N6 :Other name:"z"  rank:99  when:date("2025-01-01") mix:99    long_code:"long_code_099"
    "#;
    let tmp = TempDir::new().unwrap();
    let (db, _) = Database::import_from_str(
        qm,
        tmp.path().join("opt_import.db"),
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // 1. Homogeneous Int DESC LIMIT K OFFSET O uses OrderedPropertyScan and respects :Item label
    let q_desc = "MATCH (?n :Item) ORDER BY ?n.rank DESC RETURN ?n.rank, ?n.name LIMIT 2 OFFSET 1";
    let plan_desc = db.explain(q_desc, false).unwrap().to_string();
    assert!(
        plan_desc.contains("OrderedPropertyScan"),
        "Expected OrderedPropertyScan for DESC TopK:\n{}",
        plan_desc
    );
    let rows_desc: Vec<i64> = db
        .query(q_desc)
        .unwrap()
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::Int(v) => *v,
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(rows_desc, vec![40, 30]);

    // 2. Homogeneous DateTime ASC LIMIT 3 uses OrderedPropertyScan
    let q_dt = "MATCH (?n :Item) ORDER BY ?n.when ASC RETURN ?n.name LIMIT 3";
    let plan_dt = db.explain(q_dt, false).unwrap().to_string();
    assert!(
        plan_dt.contains("OrderedPropertyScan"),
        "Expected OrderedPropertyScan for DateTime ASC TopK:\n{}",
        plan_dt
    );
    let rows_dt: Vec<String> = db
        .query(q_dt)
        .unwrap()
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(rows_dt, vec!["b", "d", "a"]);

    // 3. Mixed Int + Double falls back transparently and sorts numerically across types
    let rows_mix: Vec<String> = db
        .query("MATCH (?n :Item) ORDER BY ?n.mix ASC RETURN ?n.name LIMIT 4")
        .unwrap()
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    // 2.5 (b), 10 (a), 15.5 (d), 30 (e)
    assert_eq!(rows_mix, vec!["b", "a", "d", "e"]);

    // 4. External String (>8B) falls back transparently and returns exact lexicographic order
    let rows_ext: Vec<String> = db
        .query("MATCH (?n :Item) ORDER BY ?n.long_code ASC RETURN ?n.name LIMIT 3")
        .unwrap()
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(rows_ext, vec!["b", "d", "a"]);

    // 5. Sparse property with Nulls: ASC puts Null first, DESC puts Null last
    let qm_sparse = r#"
        S1 :Doc name:"ten"   score:10
        S2 :Doc name:"none1"
        S3 :Doc name:"thirty" score:30
        S4 :Doc name:"none2"
        S5 :Doc name:"twenty" score:20
    "#;
    let tmp_s = TempDir::new().unwrap();
    let (db_s, _) = Database::import_from_str(
        qm_sparse,
        tmp_s.path().join("sparse.db"),
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    let asc_scores: Vec<Option<i64>> = db_s
        .query("MATCH (?d :Doc) ORDER BY ?d.score ASC RETURN ?d.score LIMIT 4")
        .unwrap()
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::Null => None,
            Value::Int(v) => Some(*v),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    // Null sorts last in both directions.
    assert_eq!(asc_scores, vec![Some(10), Some(20), Some(30), None]);

    let desc_scores: Vec<Option<i64>> = db_s
        .query("MATCH (?d :Doc) ORDER BY ?d.score DESC RETURN ?d.score LIMIT 5")
        .unwrap()
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::Null => None,
            Value::Int(v) => Some(*v),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(desc_scores, vec![Some(30), Some(20), Some(10), None, None]);
}
