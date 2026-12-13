use std::collections::BTreeSet;

use tempfile::NamedTempFile;

use hupaludb::{Database, DatabaseConfig, Value};

fn create_graph_db() -> (NamedTempFile, Database) {
    let tmp = NamedTempFile::new().unwrap();
    let db = Database::create_with_config(
        tmp.path(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // Diamond + chain + cycle + multi-label edges:
    //   N1 --Knows--> N2 --Knows--> N4 --Knows--> N5
    //   N1 --Knows--> N3 --Knows--> N4
    //   N2 --Knows--> N1  (cycle!)
    //   N5 --Follows--> N6
    db.execute(
        r#"INSERT
            (N1 :Person {name: "N1"}),
            (N2 :Person {name: "N2"}),
            (N3 :Person {name: "N3"}),
            (N4 :Person {name: "N4"}),
            (N5 :Person {name: "N5"}),
            (N6 :Person {name: "N6"}),
            (N1)-[:Knows]->(N2),
            (N2)-[:Knows]->(N4),
            (N1)-[:Knows]->(N3),
            (N3)-[:Knows]->(N4),
            (N4)-[:Knows]->(N5),
            (N2)-[:Knows]->(N1),
            (N5)-[:Follows]->(N6)"#,
    )
    .unwrap();

    (tmp, db)
}

#[test]
fn test_rpq_quantifiers_and_cycles() {
    let (_tmp, db) = create_graph_db();

    // 1. Kleene star `*` (includes 0-length self-match N1)
    let star: BTreeSet<String> = db
        .query("MATCH (N1)=[:Knows*]=>(?b) RETURN ?b.name")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(
        star,
        ["N1", "N2", "N3", "N4", "N5"]
            .into_iter()
            .map(String::from)
            .collect()
    );

    // 2. Kleene plus `+` from N1 -> N1 is STILL reachable via cycle N1->N2->N1!
    let plus_cycle = db
        .query("MATCH (N1)=[ANY SHORTEST ?p :Knows+]=>(N1) RETURN ?p")
        .unwrap();
    assert_eq!(plus_cycle.len(), 1);
    if let Value::List(nodes) = plus_cycle.rows()[0].get(0).unwrap() {
        // N1 -> N2 -> N1 has 3 nodes (2 hops)
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[0], nodes[2]);
    } else {
        panic!(
            "Expected List for path ?p, got {:?}",
            plus_cycle.rows()[0].get(0)
        );
    }

    // 3. Optional `?` (0 or 1 hop) from N1 -> {N1, N2, N3}
    let opt: BTreeSet<String> = db
        .query("MATCH (N1)=[:Knows?]=>(?b) RETURN ?b.name")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(
        opt,
        ["N1", "N2", "N3"].into_iter().map(String::from).collect()
    );

    // 4. Bounded quantifier `{2,3}` from N1 along :Knows
    let bounded: BTreeSet<String> = db
        .query("MATCH (N1)=[:Knows{2,3}]=>(?b) RETURN ?b.name")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    // 2 hops: N1 (via N2), N4 (via N2/N3); 3 hops: N2, N3, N5
    assert_eq!(
        bounded,
        ["N1", "N2", "N3", "N4", "N5"]
            .into_iter()
            .map(String::from)
            .collect()
    );

    // Exact `{2}` hops from N4 along (:Knows | :Follows): N4->N5->N6 reaches N6
    let exact2: BTreeSet<String> = db
        .query("MATCH (N4)=[(:Knows | :Follows){2}]=>(?b) RETURN ?b.name")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(exact2, ["N6"].into_iter().map(String::from).collect());
}

#[test]
fn test_rpq_sequence_alternation_inverse_and_incoming_direction() {
    let (_tmp, db) = create_graph_db();

    // 1. Sequence `:Knows+ / :Follows` from N1 reaches N6!
    let seq = db
        .query("MATCH (N1)=[:Knows+ / :Follows]=>(?b) RETURN ?b.name")
        .unwrap();
    assert_eq!(seq.len(), 1);
    assert_eq!(seq.rows()[0].values()[0], Value::String("N6".into()));

    // 2. Inverse `^:Knows` from N4 reaches N2 and N3
    let inv: BTreeSet<String> = db
        .query("MATCH (N4)=[^:Knows]=>(?b) RETURN ?b.name")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(inv, ["N2", "N3"].into_iter().map(String::from).collect());

    // 3. Incoming MQL syntax `(N6)<=[ :Knows+ / :Follows ]=(?a)` (reverse BFS!)
    let incoming_q = "MATCH (N6)<=[ :Knows+ / :Follows ]=(?a) RETURN ?a.name";
    let explain = db.explain(incoming_q, false).unwrap().to_string();
    assert!(
        explain.contains("BfsPathIter") && explain.contains("reverse"),
        "Expected reverse BfsPathIter:\n{}",
        explain
    );
    let incoming: BTreeSet<String> = db
        .query(incoming_q)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(
        incoming,
        ["N1", "N2", "N3", "N4"]
            .into_iter()
            .map(String::from)
            .collect()
    );
}

#[test]
fn test_any_shortest_bidirectional_and_all_shortest_diamond() {
    let (_tmp, db) = create_graph_db();

    // 1. ANY SHORTEST with both endpoints bound -> bidirectional BFS
    let q_bidir = "MATCH (N1)=[ANY SHORTEST ?p (:Knows | :Follows)+]=>(N6) RETURN ?p";
    let explain = db.explain(q_bidir, false).unwrap().to_string();
    assert!(
        explain.contains("BfsPathIter") && explain.contains("bidirectional"),
        "Expected bidirectional BfsPathIter:\n{}",
        explain
    );
    let res_bidir = db.query(q_bidir).unwrap();
    assert_eq!(res_bidir.len(), 1);
    if let Value::List(nodes) = res_bidir.rows()[0].get(0).unwrap() {
        // Shortest path N1 -> (N2|N3) -> N4 -> N5 -> N6 has 5 nodes (4 hops)
        assert_eq!(nodes.len(), 5);
    } else {
        panic!("Expected List, got {:?}", res_bidir.rows()[0].get(0));
    }

    // 2. ALL SHORTEST on diamond N1 -> {N2, N3} -> N4 -> must return BOTH 2-hop paths!
    let res_all = db
        .query("MATCH (N1)=[ALL SHORTEST ?p :Knows+]=>(N4) RETURN ?p")
        .unwrap();
    assert_eq!(res_all.len(), 2);
    for row in res_all.rows() {
        if let Value::List(nodes) = row.get(0).unwrap() {
            assert_eq!(nodes.len(), 3);
        } else {
            panic!("Expected List, got {:?}", row.get(0));
        }
    }
    assert_ne!(res_all.rows()[0].get(0), res_all.rows()[1].get(0));

    // 3. RPQ combined with BGP property + OPTIONAL { path }
    let res_opt = db
        .query(
            r#"MATCH (?p :Person)
               OPTIONAL { (?p)=[ANY SHORTEST ?path :Follows+]=>(?t :Person) }
               RETURN ?p.name, ?t.name, ?path
               ORDER BY ?p.name ASC"#,
        )
        .unwrap();
    assert_eq!(res_opt.len(), 6);
    // Only N5 has a :Follows+ path (to N6); others must have Null for both ?t.name and ?path
    for row in res_opt.rows() {
        let vals = row.values();
        if vals[0] == Value::String("N5".into()) {
            assert_eq!(vals[1], Value::String("N6".into()));
            assert!(matches!(vals[2], Value::List(ref v) if v.len() == 2));
        } else {
            assert_eq!(vals[1], Value::Null);
            assert_eq!(vals[2], Value::Null);
        }
    }
}

#[test]
fn test_rpq_same_source_and_target_var() {
    let (_tmp, db) = create_graph_db();
    // Add a cycle N2 -> N1 so N1 and N2 have non-empty :Knows+ self-paths, while N3..N6 do not.
    db.execute("INSERT (N2)-[:Knows]->(N1)").unwrap();

    let mut nodes: Vec<String> = db
        .query("MATCH (?x)=[:Knows+]=>(?x) RETURN ?x.name")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    nodes.sort();
    assert_eq!(nodes, vec!["N1", "N2"]);
}
