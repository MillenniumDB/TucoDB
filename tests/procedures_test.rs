use tempfile::TempDir;

use tucodb::{Database, Params, QueryResult, Value};

fn graph() -> (TempDir, Database) {
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("proc.db")).unwrap();
    db.execute(
        r#"INSERT (alice :Person {name: "Alice", age: 30}), (bob :Person {name: "Bob"}),
                  (acme :Company {name: "Acme"}), (alice)-[:Knows {since: 2020}]->(bob)"#,
    )
    .unwrap();
    (dir, db)
}

/// Sorted by name, because the procedures return their rows in any order.
fn counts(result: &QueryResult) -> Vec<(String, i64)> {
    let mut counts: Vec<(String, i64)> = result
        .iter()
        .map(|row| match row.values() {
            [Value::String(name), Value::Int(count)] => (name.to_string(), *count),
            other => panic!("expected (name, count), got {other:?}"),
        })
        .collect();
    counts.sort();
    counts
}

fn pairs(expected: &[(&str, i64)]) -> Vec<(String, i64)> {
    expected.iter().map(|(n, c)| (n.to_string(), *c)).collect()
}

#[test]
fn schema_procedures_list_names_and_counts() {
    let (_dir, db) = graph();

    let labels = db.query("CALL NODE_LABELS()").unwrap();
    assert_eq!(labels.columns(), ["?name", "?count"]);
    assert_eq!(counts(&labels), pairs(&[("Company", 1), ("Person", 2)]));

    let edges = db.query("CALL EDGE_LABELS()").unwrap();
    assert_eq!(counts(&edges), pairs(&[("Knows", 1)]));

    let keys = db.query("CALL PROPERTY_KEYS()").unwrap();
    assert_eq!(
        counts(&keys),
        pairs(&[("age", 1), ("name", 3), ("since", 1)])
    );
}

#[test]
fn schema_procedures_hide_unused_names_and_follow_transactions() {
    let (_dir, db) = graph();

    let mut tx = db.begin_write().unwrap();
    tx.execute("INSERT (x :Temp)").unwrap();
    let inside = tx.query("CALL NODE_LABELS()").unwrap();
    assert!(counts(&inside).contains(&("Temp".to_string(), 1)));
    tx.rollback().unwrap();

    db.execute("MATCH (?c :Company) DELETE ?c").unwrap();
    let after = db.query("CALL NODE_LABELS()").unwrap();
    assert_eq!(counts(&after), pairs(&[("Person", 2)]));
}

#[test]
fn call_supports_any_case_yield_and_further_clauses() {
    let (_dir, db) = graph();

    let result = db
        .query(
            "call node_labels() YIELD ?count AS ?n, ?NAME AS ?label \
             WHERE ?n > 1 RETURN ?label, ?n",
        )
        .unwrap();
    assert_eq!(counts(&result), pairs(&[("Person", 2)]));

    let star = db.query("CALL NODE_LABELS() YIELD *").unwrap();
    assert_eq!(star.columns(), ["?name", "?count"]);

    // One row per combination of both calls.
    let both = db
        .query(
            "CALL NODE_LABELS() YIELD ?name AS ?label CALL PROPERTY_KEYS() YIELD ?name AS ?key \
             RETURN ?label, ?key",
        )
        .unwrap();
    assert_eq!(both.len(), 2 * 3);

    let plan = db.explain("CALL NODE_LABELS()", true).unwrap().to_string();
    assert!(plan.contains("NODE_LABELS"), "{plan}");
}

#[test]
fn call_takes_arguments_by_position_or_name() {
    let (_dir, db) = graph();
    db.execute(r#"CREATE TEXT INDEX "names" WITH { property: "name", target: "node" }"#)
        .unwrap();
    db.execute(r#"CREATE BM25 INDEX "ranked" WITH { property: "name", target: "node" }"#)
        .unwrap();
    let params = Params::new()
        .set("labels", Value::list(vec![Value::string("Person")]))
        .set("none", Value::Null);
    let found = |query: &str| db.query_with_params(query, &params).unwrap().len();

    // The same call, written in every way.
    for query in [
        r#"CALL TEXT_SEARCH("names", "ali", "prefix", 0)"#,
        r#"CALL Text_Search("names", "ali", mode="prefix", max_errors=0)"#,
        r#"CALL text_search(QUERY="ali", Index_Name="names")"#,
        r#"CALL TEXT_SEARCH("names", "ali")"#,
    ] {
        assert_eq!(found(query), 1, "{query}");
    }

    for query in [
        r#"CALL BM25_SEARCH("ranked", "alice acme", 5, "Person", 1.5, 1)"#,
        r#"CALL BM25_SEARCH("ranked", "alice acme", 5, label="Person", k1=1.5)"#,
        r#"CALL BM25_SEARCH("ranked", "alice acme", LIMIT=5, labels=["Person"], b=1)"#,
        r#"CALL BM25_SEARCH("ranked", "alice acme", labels = ["Person"])"#,
        r#"CALL BM25_SEARCH("ranked", "alice acme", labels=$labels)"#,
        r#"CALL BM25_SEARCH("ranked", "alice acme", labels=[$labels, "Person"])"#,
        r#"CALL BM25_SEARCH("ranked", "alice acme", 1)"#,
    ] {
        assert_eq!(found(query), 1, "{query}");
    }

    // NULL is a value of the wrong type, not a way to leave an argument out.
    for (query, expected) in [
        (
            r#"CALL TEXT_SEARCH("names", $none)"#,
            "TEXT_SEARCH query must be a string, got NULL",
        ),
        (
            r#"CALL TEXT_SEARCH("names", "ali", mode=$none)"#,
            "TEXT_SEARCH mode must be a string, got NULL",
        ),
        (
            r#"CALL BM25_SEARCH("ranked", "alice", k1=NULL)"#,
            "BM25_SEARCH k1 must be a number, got NULL",
        ),
        (
            r#"CALL BM25_SEARCH("ranked", "alice", labels=["Person", $none])"#,
            "BM25_SEARCH labels must be a string or a list of strings",
        ),
        (
            r#"CALL HYBRID_SEARCH("ranked", "alice", "emb", $none)"#,
            "HYBRID_SEARCH dense_query must be a tensor, got NULL",
        ),
    ] {
        let err = db
            .query_with_params(query, &params)
            .unwrap_err()
            .to_string();
        assert!(err.contains(expected), "{query}: {err}");
    }
}

#[test]
fn bm25_parameters_default_to_the_ones_of_the_index() {
    let (_dir, db) = graph();
    db.execute(
        r#"INSERT (a :Doc {body: "rust rust rust graph"}), (b :Doc {body: "graph"}),
                  (c :Doc {body: "rust and many other words in a longer text"})"#,
    )
    .unwrap();
    db.execute(r#"CREATE BM25 INDEX "docs" WITH { property: "body", k1: 3.0, b: 0.2 }"#)
        .unwrap();

    let scores = |args: &str| -> Vec<f64> {
        db.query(&format!(
            r#"CALL BM25_SEARCH("docs", "rust"{args}) YIELD ?score RETURN ?score"#
        ))
        .unwrap()
        .iter()
        .map(|row| match row.get(0) {
            Some(Value::Double(score)) => *score,
            other => panic!("expected a score, got {other:?}"),
        })
        .collect()
    };

    let of_index = scores("");
    assert_eq!(of_index.len(), 2);
    assert_eq!(scores(", k1=3.0, b=0.2"), of_index);
    assert_ne!(scores(", k1=1.2"), of_index);
    assert_ne!(scores(", b=0.9"), of_index);
}

#[test]
fn call_rejects_invalid_calls() {
    let (_dir, db) = graph();

    for (query, expected) in [
        ("CALL NOPE()", "Unknown procedure: \"NOPE\". Available"),
        (
            "CALL NODE_LABELS(1)",
            "NODE_LABELS takes at most 0 argument(s), got 1",
        ),
        (
            "CALL TEXT_SEARCH(\"idx\")",
            "TEXT_SEARCH is missing the argument \"query\"",
        ),
        (
            "CALL TEXT_SEARCH(\"idx\", \"q\", nope=1)",
            "TEXT_SEARCH has no argument \"nope\". Arguments: index_name, query, mode, max_errors, tokens",
        ),
        (
            "CALL TEXT_SEARCH(\"idx\", \"q\", query=\"r\")",
            "TEXT_SEARCH got the argument \"query\" more than once",
        ),
        (
            "CALL TEXT_SEARCH(\"idx\", \"q\", \"match\", 0, \"all\", 1)",
            "TEXT_SEARCH takes at most 5 argument(s), got 6",
        ),
        (
            "CALL BM25_SEARCH(\"idx\", \"q\", label=\"A\", labels=\"B\")",
            "BM25_SEARCH got the argument \"labels\" more than once",
        ),
        (
            "CALL BM25_SEARCH(\"idx\", \"q\", limit=5, \"A\")",
            "Positional arguments must come before named ones in CALL BM25_SEARCH",
        ),
        // The old `{name: value}` options format is rejected (dict literals are not options maps).
        (
            "CALL BM25_SEARCH(\"idx\", \"q\", {\"limit\": 5})",
            "BM25_SEARCH limit must be a non-negative integer",
        ),
        (
            "CALL HYBRID_SEARCH(\"i\", \"q\", dense_query=1)",
            "HYBRID_SEARCH is missing the argument \"dense_property\"",
        ),
        (
            "CALL TEXT_SEARCH(5, \"q\")",
            "TEXT_SEARCH index_name must be a string, got Int(5)",
        ),
        (
            "CALL BM25_SEARCH(\"idx\", \"q\", -1)",
            "BM25_SEARCH limit must be a non-negative integer",
        ),
        (
            "CALL BM25_SEARCH(\"idx\", \"q\", labels=[\"A\", 1])",
            "BM25_SEARCH labels must be a string or a list of strings",
        ),
        (
            "CALL TEXT_SEARCH(\"idx\", \"q\", \"match\", 256)",
            "max_errors must be at most 255",
        ),
        (
            "CALL TEXT_SEARCH(\"idx\", \"q\", tokens=\"neither\")",
            "Invalid TEXT_SEARCH tokens \"neither\". Expected one of: all, any",
        ),
        (
            "CALL NODE_LABELS() YIELD ?nope",
            "Valid yield variables: { name, count }",
        ),
        (
            "CALL NODE_LABELS() YIELD ?name, ?NAME",
            "Duplicate yield variable",
        ),
    ] {
        let err = db.query(query).unwrap_err().to_string();
        assert!(err.contains(expected), "{query}: {err}");
    }
}
