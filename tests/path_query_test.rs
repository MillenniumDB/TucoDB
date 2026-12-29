use std::collections::BTreeSet;

use tempfile::TempDir;

use tucodb::{Database, DatabaseConfig, Value};

fn create_graph_db() -> (TempDir, Database) {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("path.db"),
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
    if let Value::Path(path) = plus_cycle.rows()[0].get(0).unwrap() {
        // N1 -> N2 -> N1 has 3 nodes (2 hops)
        assert_eq!(path.node_count(), 3);
        assert_eq!(path.len(), 2);
        assert_eq!(path.start, path.end());
    } else {
        panic!(
            "Expected Path for ?p, got {:?}",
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
        explain.contains("PathBfsEnumEndpoint") && explain.contains("reverse"),
        "Expected reverse PathBfsEnumEndpoint:\n{}",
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
        explain.contains("PathBfsCheck") && explain.contains("bidirectional"),
        "Expected bidirectional PathBfsCheck:\n{}",
        explain
    );
    let res_bidir = db.query(q_bidir).unwrap();
    assert_eq!(res_bidir.len(), 1);
    if let Value::Path(path) = res_bidir.rows()[0].get(0).unwrap() {
        // Shortest path N1 -> (N2|N3) -> N4 -> N5 -> N6 has 5 nodes (4 hops)
        assert_eq!(path.node_count(), 5);
        assert_eq!(path.len(), 4);
    } else {
        panic!("Expected Path, got {:?}", res_bidir.rows()[0].get(0));
    }

    // 2. ALL SHORTEST on diamond N1 -> {N2, N3} -> N4 -> must return BOTH 2-hop paths!
    let res_all = db
        .query("MATCH (N1)=[ALL SHORTEST ?p :Knows+]=>(N4) RETURN ?p")
        .unwrap();
    assert_eq!(res_all.len(), 2);
    for row in res_all.rows() {
        if let Value::Path(path) = row.get(0).unwrap() {
            assert_eq!(path.node_count(), 3);
            assert_eq!(path.len(), 2);
        } else {
            panic!("Expected Path, got {:?}", row.get(0));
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
            assert!(matches!(vals[2], Value::Path(ref p) if p.node_count() == 2 && p.len() == 1));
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

#[test]
fn test_unfixed_composite_direction_selection_and_nullable() {
    let (_tmp, db) = create_graph_db();

    // 1. Non-nullable unfixed RPQ uses label-seeded UnfixedComposite and picks reverse direction
    //    when end-label (:Follows, 1 edge) is more selective than start-label (:Knows, 6 edges).
    let q_seq = "MATCH (?a)=[ANY SHORTEST ?p :Knows+ / :Follows]=>(?b) RETURN ?a.name, ?b.name, ?p";
    let explain_seq = db.explain(q_seq, false).unwrap().to_string();
    assert!(
        explain_seq.contains("UnfixedComposite")
            && explain_seq.contains("label-seeded")
            && explain_seq.contains("reverse"),
        "Expected label-seeded reverse UnfixedComposite:\n{}",
        explain_seq
    );
    let res_seq = db.query(q_seq).unwrap();
    // N1, N2, N3, N4, N5 can all reach N6 via :Knows+ / :Follows? Wait: N5 has no outgoing :Knows,
    // so only N1, N2, N3, N4 reach N5 via :Knows+ and then N6 via :Follows!
    let mut from_names: Vec<String> = res_seq
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    from_names.sort();
    assert_eq!(from_names, vec!["N1", "N2", "N3", "N4"]);
    for row in res_seq.rows() {
        assert_eq!(row.get(1), Some(&Value::string("N6")));
        // Verify reconstructed path is in canonical from -> ... -> to order with exact edge labels/directions
        if let Value::Path(path) = row.get(2).unwrap() {
            assert!(path.node_count() >= 3);
            let first = db.node_name(path.start).unwrap().unwrap().to_string();
            let last = db.node_name(path.end()).unwrap().unwrap().to_string();
            assert_eq!(Value::string(first), *row.get(0).unwrap());
            assert_eq!(last, "N6");
            // Every step along `:Knows+ / :Follows` must be forward (`inverse == false`),
            // ending in `:Follows` and preceded by `:Knows` edges.
            assert!(path.steps.iter().all(|s| !s.inverse));
            let formatted = path.format_with_catalog(db.catalog());
            assert!(formatted.ends_with("-[:Follows]->(N6)"), "got: {formatted}");
            assert!(formatted.contains("-[:Knows]->"), "got: {formatted}");
        } else {
            panic!("Expected Path, got {:?}", row.get(2));
        }
    }

    // 2. Nullable unfixed RPQ uses all-nodes UnfixedComposite and includes length-0 self matches
    let q_star = "MATCH (?a)=[:Follows*]=>(?b) RETURN ?a.name, ?b.name";
    let explain_star = db.explain(q_star, false).unwrap().to_string();
    assert!(
        explain_star.contains("UnfixedComposite") && explain_star.contains("all-nodes"),
        "Expected all-nodes UnfixedComposite:\n{}",
        explain_star
    );
    let res_star = db.query(q_star).unwrap();
    // 6 self-matches (N1..N6) + 1 edge match (N5 -> N6) = 7 pairs
    assert_eq!(res_star.len(), 7);
}

#[test]
fn test_all_shortest_dag_multi_diamond_and_multi_final_and_empty_optional() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("path.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // 3 chained diamonds: S -> {A1, A2} -> M1 -> {B1, B2} -> M2 -> {C1, C2} -> T (2^3 = 8 shortest walks)
    db.execute(
        r#"INSERT
            (S :N), (A1 :N), (A2 :N), (M1 :N), (B1 :N), (B2 :N), (M2 :N), (C1 :N), (C2 :N), (T :N),
            (S)-[:E]->(A1), (S)-[:E]->(A2),
            (A1)-[:E]->(M1), (A2)-[:E]->(M1),
            (M1)-[:E]->(B1), (M1)-[:E]->(B2),
            (B1)-[:E]->(M2), (B2)-[:E]->(M2),
            (M2)-[:E]->(C1), (M2)-[:E]->(C2),
            (C1)-[:E]->(T), (C2)-[:E]->(T)"#,
    )
    .unwrap();

    // Both bound (AllShortestWalksCheck)
    let check_res = db
        .query("MATCH (S)=[ALL SHORTEST ?p :E+]=>(T) RETURN ?p")
        .unwrap();
    assert_eq!(check_res.len(), 8);
    let unique_check: BTreeSet<String> = check_res
        .rows()
        .iter()
        .map(|r| format!("{}", r.get(0).unwrap()))
        .collect();
    assert_eq!(unique_check.len(), 8);

    // Lazy LIMIT on AllShortestWalksCheck stops early and yields 3 distinct shortest paths
    let limited = db
        .query("MATCH (S)=[ALL SHORTEST ?p :E+]=>(T) RETURN ?p LIMIT 3")
        .unwrap();
    assert_eq!(limited.len(), 3);

    // One bound + MULTIPLE_FINAL DFA (`:E{1,6}` has 6 final states!)
    let enum_res = db
        .query("MATCH (S)=[ALL SHORTEST ?p :E{1,6}]=>(?x) WHERE ?x == T RETURN ?p")
        .unwrap();
    assert_eq!(enum_res.len(), 8);

    // OPTIONAL with non-existent edge label (exercises EmptyPathIter::assign_nulls)
    let opt_missing = db
        .query(
            "MATCH (?n :N) OPTIONAL { (?n)=[?p :NoSuchEdge+]=>(?t) } WHERE ?n == S RETURN ?n, ?t, ?p",
        )
        .unwrap();
    assert_eq!(opt_missing.len(), 1);
    assert_eq!(opt_missing.rows()[0].get(1), Some(&Value::Null));
    assert_eq!(opt_missing.rows()[0].get(2), Some(&Value::Null));
}

#[test]
fn test_path_value_edge_labels_directions_str_and_multi_path_vars() {
    let (_tmp, db) = create_graph_db();

    // 1. Mixed forward + inverse edges in bidirectional check, forward enum, reverse enum, and STR(?p)
    //    Path N2 <-[:Knows]- N1 -[:Knows]-> N3 -[:Knows]-> N4
    //    And N1 -[:Knows]-> N2 <-[:Knows]- N1? Better: N4 <-[:Knows]- N2 <-[:Knows]- N1
    let bidir_mixed = db
        .query("MATCH (N6)=[ANY SHORTEST ?p ^:Follows / ^:Knows]=>(N4) RETURN STR(?p) AS ?s")
        .unwrap();
    assert_eq!(bidir_mixed.len(), 1);
    assert_eq!(
        bidir_mixed.rows()[0].get(0),
        Some(&Value::string("(N6)<-[:Follows]-(N5)<-[:Knows]-(N4)"))
    );

    // Same query via forward enum
    let fwd_mixed = db
        .query("MATCH (N6)=[ANY SHORTEST ?p ^:Follows / ^:Knows]=>(?t) RETURN STR(?p) AS ?s")
        .unwrap();
    assert_eq!(fwd_mixed.len(), 1);
    assert_eq!(
        fwd_mixed.rows()[0].get(0),
        Some(&Value::string("(N6)<-[:Follows]-(N5)<-[:Knows]-(N4)"))
    );

    // Same query via reverse enum (incoming syntax)
    let rev_mixed = db
        .query("MATCH (N4)<=[ANY SHORTEST ?p ^:Follows / ^:Knows]=(?a) RETURN STR(?p) AS ?s")
        .unwrap();
    assert_eq!(rev_mixed.len(), 1);
    assert_eq!(
        rev_mixed.rows()[0].get(0),
        Some(&Value::string("(N6)<-[:Follows]-(N5)<-[:Knows]-(N4)"))
    );

    // 2. 0-length path formats as `(N1)`
    let zero_hop = db
        .query("MATCH (N1)=[ANY SHORTEST ?p :Knows*]=>(N1) RETURN ?p, STR(?p)")
        .unwrap();
    assert_eq!(zero_hop.len(), 1);
    assert!(matches!(zero_hop.rows()[0].get(0), Some(Value::Path(p)) if p.is_empty()));
    assert_eq!(zero_hop.rows()[0].get(1), Some(&Value::string("(N1)")));

    // 3. Two distinct path variables in the same BGP share PathStore cleanly without colliding
    let two_paths = db
        .query(
            r#"MATCH (N4)=[ANY SHORTEST ?p1 :Knows+]=>(?m),
                     (?m)=[ANY SHORTEST ?p2 :Follows+]=>(?t)
               RETURN STR(?p1), STR(?p2)"#,
        )
        .unwrap();
    assert_eq!(two_paths.len(), 1);
    assert_eq!(
        two_paths.rows()[0].get(0),
        Some(&Value::string("(N4)-[:Knows]->(N5)"))
    );
    assert_eq!(
        two_paths.rows()[0].get(1),
        Some(&Value::string("(N5)-[:Follows]->(N6)"))
    );

    // 4. Parallel edges with different labels produce distinct Value::Path values in ALL SHORTEST
    db.execute("INSERT (N5)-[:AltLink]->(N6)").unwrap();
    let parallel = db
        .query(
            "MATCH (N5)=[ALL SHORTEST ?p (:Follows | :AltLink)]=>(N6) RETURN STR(?p) AS ?s ORDER BY ?s ASC",
        )
        .unwrap();
    assert_eq!(parallel.len(), 2);
    assert_eq!(
        parallel.rows()[0].get(0),
        Some(&Value::string("(N5)-[:AltLink]->(N6)"))
    );
    assert_eq!(
        parallel.rows()[1].get(0),
        Some(&Value::string("(N5)-[:Follows]->(N6)"))
    );
}

#[test]
fn test_gql_trails_simple_acyclic_semantics() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("path.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // Figure-8 graph on A with two cycles A->B->A and A->C->A, plus branch A->D and C->D:
    //   A -> B -> A
    //   A -> C -> A
    //   A -> D, C -> D
    db.execute(
        r#"INSERT
            (A :N), (B :N), (C :N), (D :N),
            (A)-[:E]->(B), (B)-[:E]->(A),
            (A)-[:E]->(C), (C)-[:E]->(A),
            (A)-[:E]->(D), (C)-[:E]->(D)"#,
    )
    .unwrap();

    let paths_of = |q: &str| -> Vec<String> {
        let mut out: Vec<String> = db
            .query(q)
            .unwrap()
            .into_rows()
            .into_iter()
            .map(|r| match r.get(0).unwrap() {
                Value::String(s) => s.to_string(),
                other => panic!("Expected string, got {:?}", other),
            })
            .collect();
        out.sort();
        out
    };

    // 1. A -> A along :E+:
    //    - ACYCLIC: 0 paths (start cannot be revisited)
    //    - SIMPLE:  2 paths (A->B->A, A->C->A; closing at start allowed, no further extension)
    //    - TRAILS:  4 paths (A->B->A, A->C->A, A->B->A->C->A, A->C->A->B->A; distinct edges only)
    assert_eq!(
        paths_of("MATCH (A)=[ALL ACYCLIC ?p :E+]=>(A) RETURN STR(?p)"),
        Vec::<String>::new()
    );
    assert_eq!(
        paths_of("MATCH (A)=[ALL SIMPLE ?p :E+]=>(A) RETURN STR(?p)"),
        vec!["(A)-[:E]->(B)-[:E]->(A)", "(A)-[:E]->(C)-[:E]->(A)",]
    );
    assert_eq!(
        paths_of("MATCH (A)=[ALL TRAILS ?p :E+]=>(A) RETURN STR(?p)"),
        vec![
            "(A)-[:E]->(B)-[:E]->(A)",
            "(A)-[:E]->(B)-[:E]->(A)-[:E]->(C)-[:E]->(A)",
            "(A)-[:E]->(C)-[:E]->(A)",
            "(A)-[:E]->(C)-[:E]->(A)-[:E]->(B)-[:E]->(A)",
        ]
    );

    // 2. A -> D along :E+:
    //    - ALL ACYCLIC / ALL SIMPLE: A->D (len 1), A->C->D (len 2)
    //    - ALL TRAILS: also allows A->B->A->D (len 3) and A->B->A->C->D (len 4)
    assert_eq!(
        paths_of("MATCH (A)=[ALL ACYCLIC ?p :E+]=>(D) RETURN STR(?p)"),
        vec!["(A)-[:E]->(C)-[:E]->(D)", "(A)-[:E]->(D)"]
    );
    assert_eq!(
        paths_of("MATCH (A)=[ALL SIMPLE ?p :E+]=>(D) RETURN STR(?p)"),
        vec!["(A)-[:E]->(C)-[:E]->(D)", "(A)-[:E]->(D)"]
    );
    assert_eq!(
        paths_of("MATCH (A)=[ALL TRAILS ?p :E+]=>(D) RETURN STR(?p)"),
        vec![
            "(A)-[:E]->(B)-[:E]->(A)-[:E]->(C)-[:E]->(A)-[:E]->(D)",
            "(A)-[:E]->(B)-[:E]->(A)-[:E]->(C)-[:E]->(D)",
            "(A)-[:E]->(B)-[:E]->(A)-[:E]->(D)",
            "(A)-[:E]->(C)-[:E]->(A)-[:E]->(B)-[:E]->(A)-[:E]->(D)",
            "(A)-[:E]->(C)-[:E]->(A)-[:E]->(D)",
            "(A)-[:E]->(C)-[:E]->(D)",
            "(A)-[:E]->(D)",
        ]
    );

    // 3. Enum (1 bound endpoint) for ALL SIMPLE & ALL TRAILS & standalone restrictor shorthand
    let enum_simple_to_a =
        paths_of("MATCH (A)=[ALL SIMPLE ?p :E+]=>(?t) WHERE ?t == A RETURN STR(?p)");
    assert_eq!(
        enum_simple_to_a,
        vec!["(A)-[:E]->(B)-[:E]->(A)", "(A)-[:E]->(C)-[:E]->(A)"]
    );

    let enum_acyclic_to_a =
        paths_of("MATCH (A)=[ACYCLIC ?p :E+]=>(?t) WHERE ?t == A RETURN STR(?p)");
    assert!(enum_acyclic_to_a.is_empty());

    // 4. SHORTEST k and SHORTEST k GROUPS on TRAILS (both Check and Enum)
    assert_eq!(
        paths_of("MATCH (A)=[SHORTEST 2 TRAILS ?p :E+]=>(D) RETURN STR(?p)"),
        vec!["(A)-[:E]->(C)-[:E]->(D)", "(A)-[:E]->(D)"]
    );
    assert_eq!(
        paths_of("MATCH (A)=[SHORTEST 2 GROUPS TRAIL ?p :E+]=>(A) RETURN STR(?p)"),
        vec![
            "(A)-[:E]->(B)-[:E]->(A)",
            "(A)-[:E]->(B)-[:E]->(A)-[:E]->(C)-[:E]->(A)",
            "(A)-[:E]->(C)-[:E]->(A)",
            "(A)-[:E]->(C)-[:E]->(A)-[:E]->(B)-[:E]->(A)",
        ]
    );
    // SHORTEST 1 GROUPS TRAILS == ALL SHORTEST TRAILS (only the 2 paths of length 2)
    assert_eq!(
        paths_of("MATCH (A)=[SHORTEST 1 GROUP TRAILS ?p :E+]=>(A) RETURN STR(?p)"),
        vec!["(A)-[:E]->(B)-[:E]->(A)", "(A)-[:E]->(C)-[:E]->(A)"]
    );
}

#[test]
fn test_gql_shortest_k_and_groups_walks_and_errors() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("path.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // Multi-length DAG + cycle:
    //   S -> T                       (len 1: 1 walk)
    //   S -> M1 -> T, S -> M2 -> T   (len 2: 2 walks)
    //   S -> X1 -> Y1 -> T           (len 3: 1 walk)
    //   S -> C -> S                  (cycle of length 2 on S -> produces len 3 walk S->C->S->T too!)
    db.execute(
        r#"INSERT
            (S :N), (T :N), (M1 :N), (M2 :N), (X1 :N), (Y1 :N), (C :N),
            (S)-[:E]->(T),
            (S)-[:E]->(M1), (M1)-[:E]->(T),
            (S)-[:E]->(M2), (M2)-[:E]->(T),
            (S)-[:E]->(X1), (X1)-[:E]->(Y1), (Y1)-[:E]->(T),
            (S)-[:E]->(C), (C)-[:E]->(S)"#,
    )
    .unwrap();

    let lens_of = |q: &str| -> Vec<usize> {
        let mut out: Vec<usize> = db
            .query(q)
            .unwrap()
            .into_rows()
            .into_iter()
            .map(|r| match r.get(0).unwrap() {
                Value::Path(p) => p.len(),
                other => panic!("Expected Path, got {:?}", other),
            })
            .collect();
        out.sort();
        out
    };

    // Check mode (both S and T bound):
    //   len 1: 1 walk
    //   len 2: 2 walks (M1, M2)
    //   len 3: 2 walks (X1->Y1, C->S->T)
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 1 WALKS ?p :E+]=>(T) RETURN ?p"),
        vec![1]
    );
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 2 WALKS ?p :E+]=>(T) RETURN ?p"),
        vec![1, 2]
    );
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 3 WALKS ?p :E+]=>(T) RETURN ?p"),
        vec![1, 2, 2]
    );
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 4 WALK ?p :E+]=>(T) RETURN ?p"),
        vec![1, 2, 2, 3]
    );
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 5 WALKS ?p :E+]=>(T) RETURN ?p"),
        vec![1, 2, 2, 3, 3]
    );

    // Groups Check mode:
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 1 GROUPS WALKS ?p :E+]=>(T) RETURN ?p"),
        vec![1]
    );
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 2 GROUPS WALKS ?p :E+]=>(T) RETURN ?p"),
        vec![1, 2, 2]
    );
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 3 GROUPS WALKS ?p :E+]=>(T) RETURN ?p"),
        vec![1, 2, 2, 3, 3]
    );

    // Enum mode (T unbound) + cycle termination on S -> C -> S -> ...:
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 3 WALKS ?p :E+]=>(?t) WHERE ?t == S RETURN ?p"),
        vec![2, 4, 6]
    );
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 2 GROUPS WALKS ?p :E*]=>(?t) WHERE ?t == S RETURN ?p"),
        vec![0, 2]
    );
    assert_eq!(
        lens_of("MATCH (S)=[SHORTEST 2 GROUPS ?p :E+]=>(?t) WHERE ?t == T RETURN ?p"),
        vec![1, 2, 2]
    );

    // Disallowed semantics produce clean parse errors
    for bad in [
        "MATCH (S)=[ALL WALKS ?p :E+]=>(T) RETURN ?p",
        "MATCH (S)=[ALL ?p :E+]=>(T) RETURN ?p",
        "MATCH (S)=[SHORTEST 0 WALKS ?p :E+]=>(T) RETURN ?p",
        "MATCH (S)=[SHORTEST :E+]=>(T) RETURN ?p",
    ] {
        assert!(db.query(bad).is_err(), "Expected parse error for: {bad}");
    }
}

// =============================================================================
// Exhaustive GQL Semantic Permutation Matrix + Independent Reference Oracle
// =============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OracleRestrictor {
    Walks,
    Trails,
    Simple,
    Acyclic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OracleSelector {
    Any,
    All,
    AnyShortest,
    AllShortest,
    ShortestK(usize),
    ShortestKGroups(usize),
}

#[derive(Clone, Debug)]
struct OracleEdge {
    id: usize,
    from: &'static str,
    label: &'static str,
    to: &'static str,
}

#[derive(Clone, Debug)]
struct OracleDfa {
    /// transitions[state] = list of (label, inverse, next_state)
    transitions: Vec<Vec<(&'static str, bool, usize)>>,
    start: usize,
    accepting: Vec<bool>,
}

impl OracleDfa {
    fn plus(label: &'static str) -> Self {
        Self {
            transitions: vec![vec![(label, false, 1)], vec![(label, false, 1)]],
            start: 0,
            accepting: vec![false, true],
        }
    }

    fn inv_plus(label: &'static str) -> Self {
        Self {
            transitions: vec![vec![(label, true, 1)], vec![(label, true, 1)]],
            start: 0,
            accepting: vec![false, true],
        }
    }

    fn star(label: &'static str) -> Self {
        Self {
            transitions: vec![vec![(label, false, 0)]],
            start: 0,
            accepting: vec![true],
        }
    }

    fn bidir_plus(label: &'static str) -> Self {
        Self {
            transitions: vec![
                vec![(label, false, 1), (label, true, 1)],
                vec![(label, false, 1), (label, true, 1)],
            ],
            start: 0,
            accepting: vec![false, true],
        }
    }

    fn bounded(label: &'static str, min_hops: usize, max_hops: usize) -> Self {
        let mut transitions = vec![Vec::new(); max_hops + 1];
        let mut accepting = vec![false; max_hops + 1];
        for s in 0..=max_hops {
            if s >= min_hops {
                accepting[s] = true;
            }
            if s < max_hops {
                transitions[s].push((label, false, s + 1));
            }
        }
        Self {
            transitions,
            start: 0,
            accepting,
        }
    }

    fn alt_plus(l1: &'static str, l2: &'static str) -> Self {
        Self {
            transitions: vec![
                vec![(l1, false, 1), (l2, false, 1)],
                vec![(l1, false, 1), (l2, false, 1)],
            ],
            start: 0,
            accepting: vec![false, true],
        }
    }

    fn seq_then_alt_plus(first: &'static str, l1: &'static str, l2: &'static str) -> Self {
        Self {
            transitions: vec![
                vec![(first, false, 1)],
                vec![(l1, false, 2), (l2, false, 2)],
                vec![(l1, false, 2), (l2, false, 2)],
            ],
            start: 0,
            accepting: vec![false, false, true],
        }
    }
}

struct OracleGraph<'a> {
    nodes: &'a [&'static str],
    edges: &'a [OracleEdge],
}

#[derive(Clone, Copy)]
struct ProductStep {
    next_node: usize,
    next_state: usize,
    edge_id: usize,
    label: &'static str,
    inv: bool,
}

/// Independent brute-force BFS reference oracle for a single `(src, dst)` pair.
///
/// Returns `(len, formatted_path)` pairs in non-decreasing length order.
/// Uses backward co-reachability pruning on the `(node, dfa_state)` product graph so that
/// `WALKS` terminates cleanly on arbitrary cyclic graphs once `need_k` paths and `need_groups`
/// distinct length groups have been collected (or all finite walks are exhausted).
fn oracle_paths_between(
    graph: &OracleGraph<'_>,
    dfa: &OracleDfa,
    restrictor: OracleRestrictor,
    src: &'static str,
    dst: &'static str,
    need_k: usize,
    need_groups: usize,
) -> Vec<(usize, String)> {
    use std::collections::{HashMap, HashSet, VecDeque};

    let nodes = graph.nodes;
    let edges = graph.edges;
    let node_to_idx: HashMap<&'static str, usize> =
        nodes.iter().enumerate().map(|(i, &n)| (n, i)).collect();
    let num_nodes = nodes.len();
    let num_states = dfa.transitions.len();

    // Precompute outgoing product transitions for each (node_idx, state)
    let mut adj: Vec<Vec<ProductStep>> = vec![Vec::new(); num_nodes * num_states];
    let mut rev_adj: Vec<Vec<usize>> = vec![Vec::new(); num_nodes * num_states];

    for (u_idx, &u_name) in nodes.iter().enumerate() {
        for (q, trans) in dfa.transitions.iter().enumerate() {
            let from_key = u_idx * num_states + q;
            for &(lbl, inv, next_q) in trans {
                for e in edges {
                    if e.label != lbl {
                        continue;
                    }
                    let next_name = if !inv && e.from == u_name {
                        e.to
                    } else if inv && e.to == u_name {
                        e.from
                    } else {
                        continue;
                    };
                    if let Some(&v_idx) = node_to_idx.get(next_name) {
                        let to_key = v_idx * num_states + next_q;
                        adj[from_key].push(ProductStep {
                            next_node: v_idx,
                            next_state: next_q,
                            edge_id: e.id,
                            label: e.label,
                            inv,
                        });
                        rev_adj[to_key].push(from_key);
                    }
                }
            }
        }
    }

    // Backward co-reachability from (dst, accepting states)
    let dst_idx = node_to_idx[dst];
    let src_idx = node_to_idx[src];
    let mut can_reach_dst = vec![false; num_nodes * num_states];
    let mut rq = VecDeque::new();
    for (q, &is_acc) in dfa.accepting.iter().enumerate() {
        if is_acc {
            let key = dst_idx * num_states + q;
            if !can_reach_dst[key] {
                can_reach_dst[key] = true;
                rq.push_back(key);
            }
        }
    }
    while let Some(cur) = rq.pop_front() {
        for &prev in &rev_adj[cur] {
            if !can_reach_dst[prev] {
                can_reach_dst[prev] = true;
                rq.push_back(prev);
            }
        }
    }

    let start_key = src_idx * num_states + dfa.start;
    if !can_reach_dst[start_key] {
        return Vec::new();
    }

    #[derive(Clone)]
    struct BfsPath {
        node: usize,
        state: usize,
        visited_nodes: Vec<usize>,
        visited_edges: Vec<usize>,
        formatted: String,
        len: usize,
    }

    let mut queue = VecDeque::new();
    queue.push_back(BfsPath {
        node: src_idx,
        state: dfa.start,
        visited_nodes: vec![src_idx],
        visited_edges: Vec::new(),
        formatted: format!("({})", src),
        len: 0,
    });

    let mut results: Vec<(usize, String)> = Vec::new();
    let mut distinct_lens: HashSet<usize> = HashSet::new();
    let mut stop_after_len: Option<usize> = None;

    while let Some(cur) = queue.pop_front() {
        if let Some(max_l) = stop_after_len
            && cur.len > max_l
        {
            break;
        }

        if cur.node == dst_idx && dfa.accepting[cur.state] {
            results.push((cur.len, cur.formatted.clone()));
            distinct_lens.insert(cur.len);
            if restrictor == OracleRestrictor::Walks
                && results.len() >= need_k
                && distinct_lens.len() >= need_groups
                && stop_after_len.is_none()
            {
                // Finish the current length level completely so group/tie sets are exact
                stop_after_len = Some(cur.len);
            }
        }

        if let Some(max_l) = stop_after_len
            && cur.len >= max_l
        {
            continue;
        }

        // For SIMPLE: if we already closed a cycle back at start (len > 0 && node == src), stop extending.
        if restrictor == OracleRestrictor::Simple && cur.len > 0 && cur.node == src_idx {
            continue;
        }

        let key = cur.node * num_states + cur.state;
        for &step in &adj[key] {
            let ProductStep {
                next_node,
                next_state,
                edge_id,
                label,
                inv,
            } = step;
            let next_key = next_node * num_states + next_state;
            if !can_reach_dst[next_key] {
                continue;
            }
            match restrictor {
                OracleRestrictor::Walks => {}
                OracleRestrictor::Trails => {
                    if cur.visited_edges.contains(&edge_id) {
                        continue;
                    }
                }
                OracleRestrictor::Acyclic => {
                    if cur.visited_nodes.contains(&next_node) {
                        continue;
                    }
                }
                OracleRestrictor::Simple => {
                    if cur.visited_nodes.contains(&next_node) {
                        let closes_at_start = next_node == src_idx && dfa.accepting[next_state];
                        if !closes_at_start {
                            continue;
                        }
                    }
                }
            }

            let mut next_nodes = cur.visited_nodes.clone();
            next_nodes.push(next_node);
            let mut next_edges = cur.visited_edges.clone();
            next_edges.push(edge_id);
            let step_str = if inv {
                format!("<-[:{}]-({})", label, nodes[next_node])
            } else {
                format!("-[:{}]->({})", label, nodes[next_node])
            };
            queue.push_back(BfsPath {
                node: next_node,
                state: next_state,
                visited_nodes: next_nodes,
                visited_edges: next_edges,
                formatted: format!("{}{}", cur.formatted, step_str),
                len: cur.len + 1,
            });
        }
    }

    results
}

fn verify_pair_against_oracle(
    label_ctx: &str,
    selector: OracleSelector,
    oracle: &[(usize, String)],
    actual_paths: &[String],
) {
    // No duplicate paths should ever be emitted for a single (src, dst) pair
    let actual_set: BTreeSet<&str> = actual_paths.iter().map(|s| s.as_str()).collect();
    assert_eq!(
        actual_set.len(),
        actual_paths.len(),
        "[{label_ctx}] duplicate paths emitted: {actual_paths:?}"
    );

    let oracle_set: BTreeSet<&str> = oracle.iter().map(|(_, p)| p.as_str()).collect();
    let min_len = oracle.first().map(|(l, _)| *l);
    let shortest_set: BTreeSet<&str> = match min_len {
        Some(ml) => oracle
            .iter()
            .filter(|(l, _)| *l == ml)
            .map(|(_, p)| p.as_str())
            .collect(),
        None => BTreeSet::new(),
    };

    match selector {
        OracleSelector::Any => {
            if oracle.is_empty() {
                assert!(
                    actual_paths.is_empty(),
                    "[{label_ctx}] expected 0 paths, got {actual_paths:?}"
                );
            } else {
                assert_eq!(
                    actual_paths.len(),
                    1,
                    "[{label_ctx}] ANY expected 1 path, got {actual_paths:?}"
                );
                assert!(
                    oracle_set.contains(actual_paths[0].as_str()),
                    "[{label_ctx}] ANY returned invalid path {} not in oracle",
                    actual_paths[0]
                );
            }
        }
        OracleSelector::AnyShortest => {
            if oracle.is_empty() {
                assert!(
                    actual_paths.is_empty(),
                    "[{label_ctx}] expected 0 paths, got {actual_paths:?}"
                );
            } else {
                assert_eq!(
                    actual_paths.len(),
                    1,
                    "[{label_ctx}] ANY SHORTEST expected 1 path, got {actual_paths:?}"
                );
                assert!(
                    shortest_set.contains(actual_paths[0].as_str()),
                    "[{label_ctx}] ANY SHORTEST returned non-shortest path {}, shortest={shortest_set:?}",
                    actual_paths[0]
                );
            }
        }
        OracleSelector::All => {
            assert_eq!(actual_set, oracle_set, "[{label_ctx}] ALL mismatch");
        }
        OracleSelector::AllShortest => {
            assert_eq!(
                actual_set, shortest_set,
                "[{label_ctx}] ALL SHORTEST mismatch"
            );
        }
        OracleSelector::ShortestK(k) => {
            let expected_count = k.min(oracle.len());
            assert_eq!(
                actual_paths.len(),
                expected_count,
                "[{label_ctx}] SHORTEST {k} count mismatch: actual={actual_paths:?}, oracle={oracle:?}"
            );
            if expected_count == 0 {
                return;
            }
            let expected_lens: Vec<usize> = oracle
                .iter()
                .take(expected_count)
                .map(|(l, _)| *l)
                .collect();
            let max_allowed_len = *expected_lens.last().unwrap();

            // Map path string -> length from oracle
            let mut oracle_len_map = std::collections::HashMap::new();
            for (l, p) in oracle {
                oracle_len_map.insert(p.as_str(), *l);
            }

            let mut actual_lens: Vec<usize> = Vec::with_capacity(actual_paths.len());
            for p in actual_paths {
                let &l = oracle_len_map.get(p.as_str()).unwrap_or_else(|| {
                    panic!("[{label_ctx}] SHORTEST {k} emitted path not in oracle: {p}")
                });
                actual_lens.push(l);
            }
            actual_lens.sort();
            assert_eq!(
                actual_lens, expected_lens,
                "[{label_ctx}] SHORTEST {k} length multiset mismatch: actual={actual_paths:?}"
            );

            // Every oracle path strictly shorter than `max_allowed_len` must be present
            for (l, p) in oracle {
                if *l < max_allowed_len {
                    assert!(
                        actual_set.contains(p.as_str()),
                        "[{label_ctx}] SHORTEST {k} missing strictly-shorter path {p}"
                    );
                }
            }
        }
        OracleSelector::ShortestKGroups(k) => {
            let mut seen_lens: Vec<usize> = Vec::new();
            let mut expected_set: BTreeSet<&str> = BTreeSet::new();
            for (l, p) in oracle {
                if !seen_lens.contains(l) {
                    if seen_lens.len() == k {
                        break;
                    }
                    seen_lens.push(*l);
                }
                expected_set.insert(p.as_str());
            }
            assert_eq!(
                actual_set, expected_set,
                "[{label_ctx}] SHORTEST {k} GROUPS mismatch"
            );
        }
    }
}

/// Returns all 23 valid GQL semantic permutations, plus multiple `k` values for `SHORTEST k`
/// and `SHORTEST k GROUPS` (39 mode configurations total).
fn all_gql_semantic_modes() -> Vec<(String, OracleSelector, OracleRestrictor)> {
    let restrictors = [
        ("WALKS", OracleRestrictor::Walks),
        ("TRAILS", OracleRestrictor::Trails),
        ("SIMPLE", OracleRestrictor::Simple),
        ("ACYCLIC", OracleRestrictor::Acyclic),
    ];

    let mut out = Vec::new();
    for (r_str, r) in restrictors {
        out.push((format!("ANY {r_str}"), OracleSelector::Any, r));
        if r != OracleRestrictor::Walks {
            out.push((format!("ALL {r_str}"), OracleSelector::All, r));
        }
        out.push((
            format!("ANY SHORTEST {r_str}"),
            OracleSelector::AnyShortest,
            r,
        ));
        out.push((
            format!("ALL SHORTEST {r_str}"),
            OracleSelector::AllShortest,
            r,
        ));
        for k in [1, 2, 3, 5, 10] {
            out.push((
                format!("SHORTEST {k} {r_str}"),
                OracleSelector::ShortestK(k),
                r,
            ));
        }
        for k in [1, 2, 3] {
            out.push((
                format!("SHORTEST {k} GROUPS {r_str}"),
                OracleSelector::ShortestKGroups(k),
                r,
            ));
        }
    }
    out
}

fn query_check_paths(db: &Database, src: &str, mode: &str, rpq: &str, dst: &str) -> Vec<String> {
    let q = format!("MATCH ({src})=[{mode} ?p {rpq}]=>({dst}) RETURN STR(?p)");
    db.query(&q)
        .unwrap_or_else(|e| panic!("Query failed: {q}\nError: {e}"))
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Expected string for STR(?p), got {other:?}"),
        })
        .collect()
}

fn query_fwd_enum_paths(
    db: &Database,
    src: &str,
    mode: &str,
    rpq: &str,
) -> std::collections::HashMap<String, Vec<String>> {
    let q = format!("MATCH ({src})=[{mode} ?p {rpq}]=>(?t) RETURN STR(?t), STR(?p)");
    let mut grouped: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for row in db
        .query(&q)
        .unwrap_or_else(|e| panic!("Query failed: {q}\nError: {e}"))
        .into_rows()
    {
        let t = match row.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Expected string for STR(?t), got {other:?}"),
        };
        let p = match row.get(1).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Expected string for STR(?p), got {other:?}"),
        };
        grouped.entry(t).or_default().push(p);
    }
    grouped
}

fn query_rev_enum_paths(
    db: &Database,
    dst: &str,
    mode: &str,
    rpq: &str,
) -> std::collections::HashMap<String, Vec<String>> {
    let q = format!("MATCH ({dst})<=[{mode} ?p {rpq}]=(?s) RETURN STR(?s), STR(?p)");
    let mut grouped: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for row in db
        .query(&q)
        .unwrap_or_else(|e| panic!("Query failed: {q}\nError: {e}"))
        .into_rows()
    {
        let s = match row.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Expected string for STR(?s), got {other:?}"),
        };
        let p = match row.get(1).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Expected string for STR(?p), got {other:?}"),
        };
        grouped.entry(s).or_default().push(p);
    }
    grouped
}

fn query_unfixed_paths(
    db: &Database,
    mode: &str,
    rpq: &str,
) -> std::collections::HashMap<(String, String), Vec<String>> {
    let q = format!("MATCH (?s)=[{mode} ?p {rpq}]=>(?t) RETURN STR(?s), STR(?t), STR(?p)");
    let mut grouped: std::collections::HashMap<(String, String), Vec<String>> =
        std::collections::HashMap::new();
    for row in db
        .query(&q)
        .unwrap_or_else(|e| panic!("Query failed: {q}\nError: {e}"))
        .into_rows()
    {
        let s = match row.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Expected string for STR(?s), got {other:?}"),
        };
        let t = match row.get(1).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Expected string for STR(?t), got {other:?}"),
        };
        let p = match row.get(2).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Expected string for STR(?p), got {other:?}"),
        };
        grouped.entry((s, t)).or_default().push(p);
    }
    grouped
}

fn build_db_from_spec(nodes: &[&str], edges: &[OracleEdge]) -> (TempDir, Database) {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("path.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();
    let mut parts: Vec<String> = nodes.iter().map(|n| format!("({n} :Node)")).collect();
    for e in edges {
        parts.push(format!("({})-[:{}]->({})", e.from, e.label, e.to));
    }
    let insert = format!("INSERT {}", parts.join(", "));
    db.execute(&insert).unwrap();
    (tmp, db)
}

#[test]
fn test_matrix_line_subgraph_all_semantics_check_and_enum() {
    // Pure line: L1 -> L2 -> L3 -> L4 -> L5
    let nodes = ["L1", "L2", "L3", "L4", "L5"];
    let edges = vec![
        OracleEdge {
            id: 0,
            from: "L1",
            label: "L",
            to: "L2",
        },
        OracleEdge {
            id: 1,
            from: "L2",
            label: "L",
            to: "L3",
        },
        OracleEdge {
            id: 2,
            from: "L3",
            label: "L",
            to: "L4",
        },
        OracleEdge {
            id: 3,
            from: "L4",
            label: "L",
            to: "L5",
        },
    ];
    let (_tmp, db) = build_db_from_spec(&nodes, &edges);

    let patterns = [
        (":L+", OracleDfa::plus("L"), true),
        (":L*", OracleDfa::star("L"), true),
        (":L{2,3}", OracleDfa::bounded("L", 2, 3), true),
        ("(:L | ^:L)+", OracleDfa::bidir_plus("L"), false),
    ];

    let modes = all_gql_semantic_modes();
    for (rpq, dfa, test_unfixed) in &patterns {
        // Precompute oracle for every (restrictor, src, dst)
        let mut oracle_cache = std::collections::HashMap::new();
        for r in [
            OracleRestrictor::Walks,
            OracleRestrictor::Trails,
            OracleRestrictor::Simple,
            OracleRestrictor::Acyclic,
        ] {
            for &s in &nodes {
                for &t in &nodes {
                    let graph = OracleGraph {
                        nodes: &nodes,
                        edges: &edges,
                    };
                    let paths = oracle_paths_between(&graph, dfa, r, s, t, 12, 4);
                    oracle_cache.insert((r as u8, s, t), paths);
                }
            }
        }

        for (mode_str, selector, restrictor) in &modes {
            // 1. Check mode on representative pairs (start->end, mid->end, self, unreachable reverse)
            for &(s, t) in &[("L1", "L5"), ("L2", "L4"), ("L1", "L1"), ("L5", "L1")] {
                let actual = query_check_paths(&db, s, mode_str, rpq, t);
                let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                verify_pair_against_oracle(
                    &format!("Line Check ({s})=[{mode_str} {rpq}]=>({t})"),
                    *selector,
                    oracle,
                    &actual,
                );
            }

            // 2. Forward Enum from L1 and L3 -> verify EVERY target in the line
            for &s in &["L1", "L3"] {
                let grouped = query_fwd_enum_paths(&db, s, mode_str, rpq);
                for &t in &nodes {
                    let actual = grouped.get(t).map(Vec::as_slice).unwrap_or(&[]);
                    let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                    verify_pair_against_oracle(
                        &format!("Line FwdEnum ({s})=[{mode_str} {rpq}]=>(?t={t})"),
                        *selector,
                        oracle,
                        actual,
                    );
                }
                assert!(
                    grouped.keys().all(|k| nodes.contains(&k.as_str())),
                    "Unexpected target node in {grouped:?}"
                );
            }

            // 3. Reverse Enum into L5 and L3 -> verify EVERY source in the line
            for &t in &["L5", "L3"] {
                let grouped = query_rev_enum_paths(&db, t, mode_str, rpq);
                for &s in &nodes {
                    let actual = grouped.get(s).map(Vec::as_slice).unwrap_or(&[]);
                    let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                    verify_pair_against_oracle(
                        &format!("Line RevEnum ({t})<=[{mode_str} {rpq}]=(?s={s})"),
                        *selector,
                        oracle,
                        actual,
                    );
                }
            }

            // 4. Unfixed (?s -> ?t) for DAG patterns
            if *test_unfixed {
                let unfixed = query_unfixed_paths(&db, mode_str, rpq);
                for &s in &nodes {
                    for &t in &nodes {
                        let actual = unfixed
                            .get(&(s.to_string(), t.to_string()))
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                        verify_pair_against_oracle(
                            &format!("Line Unfixed (?s={s})=[{mode_str} {rpq}]=>(?t={t})"),
                            *selector,
                            oracle,
                            actual,
                        );
                    }
                }
            }
        }
    }

    // Also verify endpoint-only mode (no `?p` variable -> PathBfsEnumEndpoint) on Line
    let endpoint_only: BTreeSet<String> = db
        .query("MATCH (L1)=[ANY WALKS :L+]=>(?t) RETURN STR(?t)")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {other:?}"),
        })
        .collect();
    assert_eq!(
        endpoint_only,
        ["L2", "L3", "L4", "L5"]
            .into_iter()
            .map(String::from)
            .collect()
    );

    // Explicit sanity check: on `(:L | ^:L)+` from L1 to L1,
    // WALKS allows backtracking `L1->L2<-L1` (len 2), whereas TRAILS forbids reusing edge L1->L2 (0 paths)!
    assert_eq!(
        query_check_paths(&db, "L1", "ALL SHORTEST WALKS", "(:L | ^:L)+", "L1"),
        vec!["(L1)-[:L]->(L2)<-[:L]-(L1)".to_string()]
    );
    assert!(
        query_check_paths(&db, "L1", "ALL TRAILS", "(:L | ^:L)+", "L1").is_empty(),
        "TRAILS must forbid traversing the same edge forward then backward"
    );
}

#[test]
fn test_matrix_chained_diamonds_all_semantics_check_and_enum() {
    // 3 chained diamonds:
    //   D1 -> D2, D1 -> D3, D2 -> D4, D3 -> D4
    //   D4 -> D5, D4 -> D6, D5 -> D7, D6 -> D7
    //   D7 -> D8, D7 -> D9, D8 -> D10, D9 -> D10
    // Yielding 2 paths D1->D4 (len 2), 4 paths D1->D7 (len 4), 8 paths D1->D10 (len 6).
    let nodes = ["D1", "D2", "D3", "D4", "D5", "D6", "D7", "D8", "D9", "D10"];
    let edges = vec![
        OracleEdge {
            id: 0,
            from: "D1",
            label: "D",
            to: "D2",
        },
        OracleEdge {
            id: 1,
            from: "D1",
            label: "D",
            to: "D3",
        },
        OracleEdge {
            id: 2,
            from: "D2",
            label: "D",
            to: "D4",
        },
        OracleEdge {
            id: 3,
            from: "D3",
            label: "D",
            to: "D4",
        },
        OracleEdge {
            id: 4,
            from: "D4",
            label: "D",
            to: "D5",
        },
        OracleEdge {
            id: 5,
            from: "D4",
            label: "D",
            to: "D6",
        },
        OracleEdge {
            id: 6,
            from: "D5",
            label: "D",
            to: "D7",
        },
        OracleEdge {
            id: 7,
            from: "D6",
            label: "D",
            to: "D7",
        },
        OracleEdge {
            id: 8,
            from: "D7",
            label: "D",
            to: "D8",
        },
        OracleEdge {
            id: 9,
            from: "D7",
            label: "D",
            to: "D9",
        },
        OracleEdge {
            id: 10,
            from: "D8",
            label: "D",
            to: "D10",
        },
        OracleEdge {
            id: 11,
            from: "D9",
            label: "D",
            to: "D10",
        },
    ];
    let (_tmp, db) = build_db_from_spec(&nodes, &edges);

    let patterns = [
        (":D+", OracleDfa::plus("D")),
        ("^:D+", OracleDfa::inv_plus("D")),
    ];
    let modes = all_gql_semantic_modes();

    for (rpq, dfa) in &patterns {
        let mut oracle_cache = std::collections::HashMap::new();
        for r in [
            OracleRestrictor::Walks,
            OracleRestrictor::Trails,
            OracleRestrictor::Simple,
            OracleRestrictor::Acyclic,
        ] {
            for &s in &nodes {
                for &t in &nodes {
                    let graph = OracleGraph {
                        nodes: &nodes,
                        edges: &edges,
                    };
                    let paths = oracle_paths_between(&graph, dfa, r, s, t, 12, 4);
                    oracle_cache.insert((r as u8, s, t), paths);
                }
            }
        }

        let check_pairs = if *rpq == ":D+" {
            [
                ("D1", "D10"),
                ("D1", "D7"),
                ("D1", "D4"),
                ("D4", "D10"),
                ("D10", "D1"),
            ]
        } else {
            [
                ("D10", "D1"),
                ("D10", "D4"),
                ("D7", "D1"),
                ("D1", "D10"),
                ("D4", "D4"),
            ]
        };
        let fwd_sources = if *rpq == ":D+" {
            ["D1", "D4"]
        } else {
            ["D10", "D7"]
        };
        let rev_targets = if *rpq == ":D+" {
            ["D10", "D7"]
        } else {
            ["D1", "D4"]
        };

        for (mode_str, selector, restrictor) in &modes {
            // 1. Check mode
            for &(s, t) in &check_pairs {
                let actual = query_check_paths(&db, s, mode_str, rpq, t);
                let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                verify_pair_against_oracle(
                    &format!("Diamonds Check ({s})=[{mode_str} {rpq}]=>({t})"),
                    *selector,
                    oracle,
                    &actual,
                );
            }

            // 2. Forward Enum
            for &s in &fwd_sources {
                let grouped = query_fwd_enum_paths(&db, s, mode_str, rpq);
                for &t in &nodes {
                    let actual = grouped.get(t).map(Vec::as_slice).unwrap_or(&[]);
                    let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                    verify_pair_against_oracle(
                        &format!("Diamonds FwdEnum ({s})=[{mode_str} {rpq}]=>(?t={t})"),
                        *selector,
                        oracle,
                        actual,
                    );
                }
            }

            // 3. Reverse Enum
            for &t in &rev_targets {
                let grouped = query_rev_enum_paths(&db, t, mode_str, rpq);
                for &s in &nodes {
                    let actual = grouped.get(s).map(Vec::as_slice).unwrap_or(&[]);
                    let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                    verify_pair_against_oracle(
                        &format!("Diamonds RevEnum ({t})<=[{mode_str} {rpq}]=(?s={s})"),
                        *selector,
                        oracle,
                        actual,
                    );
                }
            }

            // 4. Unfixed mode on `:D+`
            if *rpq == ":D+" {
                let unfixed = query_unfixed_paths(&db, mode_str, rpq);
                for &s in &nodes {
                    for &t in &nodes {
                        let actual = unfixed
                            .get(&(s.to_string(), t.to_string()))
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                        verify_pair_against_oracle(
                            &format!("Diamonds Unfixed (?s={s})=[{mode_str} {rpq}]=>(?t={t})"),
                            *selector,
                            oracle,
                            actual,
                        );
                    }
                }
            }
        }
    }

    // Confirm exact 8 paths D1 -> D10 on the 3 chained diamonds
    assert_eq!(
        query_check_paths(&db, "D1", "ALL SHORTEST WALKS", ":D+", "D10").len(),
        8
    );
    assert_eq!(
        query_check_paths(&db, "D1", "SHORTEST 5 WALKS", ":D+", "D10").len(),
        5
    );
    assert_eq!(
        query_check_paths(&db, "D1", "SHORTEST 10 WALKS", ":D+", "D10").len(),
        8
    );
}

#[test]
fn test_matrix_cyclic_diamonds_and_figure8_all_semantics_check_and_enum() {
    // Non-trivial cyclic multi-length diamonds + figure-8 + interior cycle + parallel edge:
    //   C1 -> C2 -> C4, C1 -> C3 -> C4, C1 -> C4        (diamond + shortcut)
    //   C2 -> C1, C3 -> C1                              (figure-8 return cycles on C1)
    //   C4 -> C5 -> C7, C4 -> C6 -> C7                  (second diamond)
    //   C4 -> C8 -> C4                                  (interior 2-cycle on C4)
    //   C4 -[:Alt]-> C5                                 (parallel edge with second label)
    //
    // On C1 -> C1 along :C+, all 4 restrictors strictly diverge:
    //   ACYCLIC = 0, SIMPLE = 2, TRAILS = 4, WALKS = infinite (2@len2, 4@len4, 8@len6...)
    // On C1 -> C7 along :C+, restrictors strictly diverge across lengths:
    //   ACYCLIC = SIMPLE = 6 (2@len3, 4@len4)
    //   TRAILS = 36 (2@len3, 4@len4, 6@len5, 8@len6, 8@len7, 4@len8, 4@len9)
    //   WALKS = infinite (2@len3, 4@len4, 6@len5, 12@len6, ...)
    let nodes = ["C1", "C2", "C3", "C4", "C5", "C6", "C7", "C8"];
    let edges = vec![
        OracleEdge {
            id: 0,
            from: "C1",
            label: "C",
            to: "C2",
        },
        OracleEdge {
            id: 1,
            from: "C1",
            label: "C",
            to: "C3",
        },
        OracleEdge {
            id: 2,
            from: "C2",
            label: "C",
            to: "C4",
        },
        OracleEdge {
            id: 3,
            from: "C3",
            label: "C",
            to: "C4",
        },
        OracleEdge {
            id: 4,
            from: "C1",
            label: "C",
            to: "C4",
        },
        OracleEdge {
            id: 5,
            from: "C2",
            label: "C",
            to: "C1",
        },
        OracleEdge {
            id: 6,
            from: "C3",
            label: "C",
            to: "C1",
        },
        OracleEdge {
            id: 7,
            from: "C4",
            label: "C",
            to: "C5",
        },
        OracleEdge {
            id: 8,
            from: "C4",
            label: "C",
            to: "C6",
        },
        OracleEdge {
            id: 9,
            from: "C5",
            label: "C",
            to: "C7",
        },
        OracleEdge {
            id: 10,
            from: "C6",
            label: "C",
            to: "C7",
        },
        OracleEdge {
            id: 11,
            from: "C4",
            label: "C",
            to: "C8",
        },
        OracleEdge {
            id: 12,
            from: "C8",
            label: "C",
            to: "C4",
        },
        OracleEdge {
            id: 13,
            from: "C4",
            label: "Alt",
            to: "C5",
        },
    ];
    let (_tmp, db) = build_db_from_spec(&nodes, &edges);

    let patterns = [
        (":C+", OracleDfa::plus("C")),
        (":C*", OracleDfa::star("C")),
        ("(:C | :Alt)+", OracleDfa::alt_plus("C", "Alt")),
        (
            ":C / (:C | :Alt)+",
            OracleDfa::seq_then_alt_plus("C", "C", "Alt"),
        ),
    ];

    let modes = all_gql_semantic_modes();

    for (rpq, dfa) in &patterns {
        let mut oracle_cache = std::collections::HashMap::new();
        for r in [
            OracleRestrictor::Walks,
            OracleRestrictor::Trails,
            OracleRestrictor::Simple,
            OracleRestrictor::Acyclic,
        ] {
            for &s in &nodes {
                for &t in &nodes {
                    let graph = OracleGraph {
                        nodes: &nodes,
                        edges: &edges,
                    };
                    let paths = oracle_paths_between(&graph, dfa, r, s, t, 12, 4);
                    oracle_cache.insert((r as u8, s, t), paths);
                }
            }
        }

        for (mode_str, selector, restrictor) in &modes {
            // 1. Check mode on key pairs exercising cycles, shortcuts, diamonds, and unreachable targets
            for &(s, t) in &[
                ("C1", "C7"),
                ("C1", "C1"),
                ("C1", "C4"),
                ("C4", "C7"),
                ("C4", "C4"),
                ("C7", "C1"),
            ] {
                let actual = query_check_paths(&db, s, mode_str, rpq, t);
                let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                verify_pair_against_oracle(
                    &format!("Cyclic Check ({s})=[{mode_str} {rpq}]=>({t})"),
                    *selector,
                    oracle,
                    &actual,
                );
            }

            // 2. Forward Enum from C1 and C4 -> verify EVERY target in C1..C8
            for &s in &["C1", "C4"] {
                let grouped = query_fwd_enum_paths(&db, s, mode_str, rpq);
                for &t in &nodes {
                    let actual = grouped.get(t).map(Vec::as_slice).unwrap_or(&[]);
                    let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                    verify_pair_against_oracle(
                        &format!("Cyclic FwdEnum ({s})=[{mode_str} {rpq}]=>(?t={t})"),
                        *selector,
                        oracle,
                        actual,
                    );
                }
            }

            // 3. Reverse Enum into C7 and C1 -> verify EVERY source in C1..C8
            for &t in &["C7", "C1"] {
                let grouped = query_rev_enum_paths(&db, t, mode_str, rpq);
                for &s in &nodes {
                    let actual = grouped.get(s).map(Vec::as_slice).unwrap_or(&[]);
                    let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                    verify_pair_against_oracle(
                        &format!("Cyclic RevEnum ({t})<=[{mode_str} {rpq}]=(?s={s})"),
                        *selector,
                        oracle,
                        actual,
                    );
                }
            }
        }
    }

    // Verify strict semantic separation on C1 -> C1 and C1 -> C7 (proving non-degeneracy)
    assert_eq!(
        query_check_paths(&db, "C1", "ALL ACYCLIC", ":C+", "C1").len(),
        0
    );
    assert_eq!(
        query_check_paths(&db, "C1", "ALL SIMPLE", ":C+", "C1").len(),
        2
    );
    assert_eq!(
        query_check_paths(&db, "C1", "ALL TRAILS", ":C+", "C1").len(),
        4
    );
    assert_eq!(
        query_check_paths(&db, "C1", "SHORTEST 2 GROUPS WALKS", ":C+", "C1").len(),
        6 // 2 of len 2 + 4 of len 4
    );
    assert_eq!(
        query_check_paths(&db, "C1", "SHORTEST 2 GROUPS TRAILS", ":C+", "C1").len(),
        4 // 2 of len 2 + 2 of len 4
    );
    assert_eq!(
        query_check_paths(&db, "C1", "ALL ACYCLIC", ":C+", "C7").len(),
        6
    );
    assert_eq!(
        query_check_paths(&db, "C1", "ALL SIMPLE", ":C+", "C7").len(),
        6
    );
    assert_eq!(
        query_check_paths(&db, "C1", "ALL TRAILS", ":C+", "C7").len(),
        36
    );
    assert_eq!(
        query_check_paths(&db, "C1", "SHORTEST 3 GROUPS TRAILS", ":C+", "C7").len(),
        12 // 2@len3 + 4@len4 + 6@len5
    );
    assert_eq!(
        query_check_paths(&db, "C1", "SHORTEST 3 GROUPS SIMPLE", ":C+", "C7").len(),
        6 // only 2 length groups exist (len3, len4)
    );
    // Parallel edge (:C | :Alt)+ from C4 -> C7 gives 3 shortest paths of len 2
    assert_eq!(
        query_check_paths(&db, "C4", "ALL SHORTEST WALKS", "(:C | :Alt)+", "C7").len(),
        3
    );

    // Also verify Unfixed (?s -> ?t) on the cyclic graph for `:C+` and `:C*` across all 23 modes
    for (rpq, dfa) in [(":C+", OracleDfa::plus("C")), (":C*", OracleDfa::star("C"))] {
        let mut oracle_cache = std::collections::HashMap::new();
        for r in [
            OracleRestrictor::Walks,
            OracleRestrictor::Trails,
            OracleRestrictor::Simple,
            OracleRestrictor::Acyclic,
        ] {
            for &s in &nodes {
                for &t in &nodes {
                    let graph = OracleGraph {
                        nodes: &nodes,
                        edges: &edges,
                    };
                    let paths = oracle_paths_between(&graph, &dfa, r, s, t, 6, 3);
                    oracle_cache.insert((r as u8, s, t), paths);
                }
            }
        }

        for (mode_str, selector, restrictor) in &modes {
            // Skip k=10 on unfixed cyclic to keep runtime snappy while still covering all 23 modes
            if matches!(selector, OracleSelector::ShortestK(10)) {
                continue;
            }
            let unfixed = query_unfixed_paths(&db, mode_str, rpq);
            for &s in &nodes {
                for &t in &nodes {
                    let actual = unfixed
                        .get(&(s.to_string(), t.to_string()))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                    verify_pair_against_oracle(
                        &format!("Cyclic Unfixed (?s={s})=[{mode_str} {rpq}]=>(?t={t})"),
                        *selector,
                        oracle,
                        actual,
                    );
                }
            }
        }
    }
}

#[test]
fn test_matrix_self_loop_and_asymmetric_cycle_all_semantics() {
    // 1-hop self-loop on S1 + asymmetric 2-label cycle S1 -[:P]-> S2 -[:Q]-> S1 + exit S1 -[:P]-> S3
    let nodes = ["S1", "S2", "S3"];
    let edges = vec![
        OracleEdge {
            id: 0,
            from: "S1",
            label: "P",
            to: "S1",
        },
        OracleEdge {
            id: 1,
            from: "S1",
            label: "P",
            to: "S2",
        },
        OracleEdge {
            id: 2,
            from: "S2",
            label: "Q",
            to: "S1",
        },
        OracleEdge {
            id: 3,
            from: "S1",
            label: "P",
            to: "S3",
        },
    ];
    let (_tmp, db) = build_db_from_spec(&nodes, &edges);

    // DFA for (:P / :Q)+: state 0 -[:P]-> 1 -[:Q]-> 2[acc] -[:P]-> 1
    let pq_plus = OracleDfa {
        transitions: vec![
            vec![("P", false, 1)],
            vec![("Q", false, 2)],
            vec![("P", false, 1)],
        ],
        start: 0,
        accepting: vec![false, false, true],
    };

    let patterns = [
        (":P+", OracleDfa::plus("P")),
        (":P*", OracleDfa::star("P")),
        ("(:P / :Q)+", pq_plus),
    ];
    let modes = all_gql_semantic_modes();

    for (rpq, dfa) in &patterns {
        let mut oracle_cache = std::collections::HashMap::new();
        for r in [
            OracleRestrictor::Walks,
            OracleRestrictor::Trails,
            OracleRestrictor::Simple,
            OracleRestrictor::Acyclic,
        ] {
            for &s in &nodes {
                for &t in &nodes {
                    let graph = OracleGraph {
                        nodes: &nodes,
                        edges: &edges,
                    };
                    let paths = oracle_paths_between(&graph, dfa, r, s, t, 12, 4);
                    oracle_cache.insert((r as u8, s, t), paths);
                }
            }
        }

        for (mode_str, selector, restrictor) in &modes {
            // Check every pair (3x3 = 9 pairs)
            for &s in &nodes {
                for &t in &nodes {
                    let actual = query_check_paths(&db, s, mode_str, rpq, t);
                    let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                    verify_pair_against_oracle(
                        &format!("SelfLoop Check ({s})=[{mode_str} {rpq}]=>({t})"),
                        *selector,
                        oracle,
                        &actual,
                    );
                }
            }

            // FwdEnum from S1 and S2
            for &s in &["S1", "S2"] {
                let grouped = query_fwd_enum_paths(&db, s, mode_str, rpq);
                for &t in &nodes {
                    let actual = grouped.get(t).map(Vec::as_slice).unwrap_or(&[]);
                    let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                    verify_pair_against_oracle(
                        &format!("SelfLoop FwdEnum ({s})=[{mode_str} {rpq}]=>(?t={t})"),
                        *selector,
                        oracle,
                        actual,
                    );
                }
            }

            // RevEnum into S1 and S3
            for &t in &["S1", "S3"] {
                let grouped = query_rev_enum_paths(&db, t, mode_str, rpq);
                for &s in &nodes {
                    let actual = grouped.get(s).map(Vec::as_slice).unwrap_or(&[]);
                    let oracle = &oracle_cache[&(*restrictor as u8, s, t)];
                    verify_pair_against_oracle(
                        &format!("SelfLoop RevEnum ({t})<=[{mode_str} {rpq}]=(?s={s})"),
                        *selector,
                        oracle,
                        actual,
                    );
                }
            }
        }
    }

    // Explicit sanity checks on 1-hop self-loop S1 -[:P]-> S1 and exit S1 -[:P]-> S3:
    assert_eq!(
        query_check_paths(&db, "S1", "ALL ACYCLIC", ":P+", "S1").len(),
        0
    );
    assert_eq!(
        query_check_paths(&db, "S1", "ALL SIMPLE", ":P+", "S1"),
        vec!["(S1)-[:P]->(S1)"]
    );
    assert_eq!(
        query_check_paths(&db, "S1", "ALL TRAILS", ":P+", "S1"),
        vec!["(S1)-[:P]->(S1)"]
    );
    assert_eq!(
        query_check_paths(&db, "S1", "SHORTEST 3 WALKS", ":P+", "S1").len(),
        3
    );
    // S1 -> S3 along :P+: SIMPLE/ACYCLIC = [S1->S3], TRAILS = [S1->S3, S1->S1->S3]
    assert_eq!(
        query_check_paths(&db, "S1", "ALL SIMPLE", ":P+", "S3").len(),
        1
    );
    assert_eq!(
        query_check_paths(&db, "S1", "ALL TRAILS", ":P+", "S3").len(),
        2
    );
}

#[test]
fn test_dense_bitset_sorted_cursor_single_label_and_hub_skew() {
    // 360+ node skewed hub graph that crosses PROMOTE_THRESHOLD (256) to exercise:
    // - Adaptive DenseBitSet promotion & sparse dirty-word reset
    // - SortedLabelCursor monotonic B+Tree leaf seeking across sorted frontiers
    // - Work-balanced bidirectional BFS (high-degree hub H0 vs low-degree target T)
    // - SingleLabelAnyWalksEnum & SingleLabel AnyWalksBfsCheck fast paths
    // - Parallel-edge deduplication (duplicate H0 -[:E]-> M0)
    // - Reusable scratch buffers across multi-probe joins
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("path.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    let mut stmts = vec![
        "(H0 :Hub)".to_string(),
        "(B1 :Bridge)".to_string(),
        "(B2 :Bridge)".to_string(),
        "(B3 :Bridge)".to_string(),
        "(T :Target :Probe)".to_string(),
        "(ISO :Isolated :Probe)".to_string(),
    ];
    for i in 0..300 {
        let probe = if i % 30 == 0 { " :Probe" } else { "" };
        stmts.push(format!("(M{i} :Mid{probe})"));
        stmts.push(format!("(H0)-[:E]->(M{i})"));
    }
    // Duplicate parallel edge on H0 -> M0 (must not cause duplicate results in ANY SHORTEST WALKS)
    stmts.push("(H0)-[:E]->(M0)".to_string());
    // Second fanout layer on M0..M49 to ensure multi-level sorted frontiers
    for i in 0..50 {
        stmts.push(format!("(K{i} :Leaf)"));
        stmts.push(format!("(M{i})-[:E]->(K{i})"));
    }
    // Single shortest path H0 -> M150 -> B1 -> B2 -> B3 -> T (length 5)
    stmts.push("(M150)-[:E]->(B1)".to_string());
    stmts.push("(B1)-[:E]->(B2)".to_string());
    stmts.push("(B2)-[:E]->(B3)".to_string());
    stmts.push("(B3)-[:E]->(T)".to_string());
    // Multi-label alternating path H0 -[:E]-> M200 -[:F]-> B2 -[:E]-> B3 -[:F]-> T (length 4)
    stmts.push("(M200)-[:F]->(B2)".to_string());
    stmts.push("(B3)-[:F]->(T)".to_string());

    db.execute(&format!("INSERT {}", stmts.join(", "))).unwrap();

    // 1. Single-label Enum (with path & endpoint-only) crossing DenseBitSet promotion (>350 nodes)
    let explain_enum = db
        .explain(
            "MATCH (H0)=[ANY SHORTEST ?p :E+]=>(?t) RETURN ?t, ?p",
            false,
        )
        .unwrap()
        .to_string();
    assert!(
        explain_enum.contains("PathBfsEnum") && explain_enum.contains("single-label"),
        "Expected single-label PathBfsEnum:\n{explain_enum}"
    );
    let enum_with_path = db
        .query("MATCH (H0)=[ANY SHORTEST ?p :E+]=>(?t) RETURN ?t, ?p")
        .unwrap();
    // 300 M + 50 K + B1, B2, B3, T = 354 reachable nodes
    assert_eq!(enum_with_path.len(), 354);

    let enum_endpoint = db
        .query("MATCH (H0)=[ANY SHORTEST :E*]=>(?t) RETURN ?t")
        .unwrap();
    // 354 + H0 (0-hop) = 355
    assert_eq!(enum_endpoint.len(), 355);

    // 2. Single-label Bidirectional Check (with path & reachability-only) on skewed hub H0 -> T
    let q_check = "MATCH (H0)=[ANY SHORTEST ?p :E+]=>(T) RETURN STR(?p)";
    let explain_check = db.explain(q_check, false).unwrap().to_string();
    assert!(
        explain_check.contains("PathBfsCheck")
            && explain_check.contains("bidirectional")
            && explain_check.contains("single-label"),
        "Expected bidirectional single-label PathBfsCheck:\n{explain_check}"
    );
    let check_res = db.query(q_check).unwrap();
    assert_eq!(check_res.len(), 1);
    assert_eq!(
        check_res.rows()[0].get(0),
        Some(&Value::string(
            "(H0)-[:E]->(M150)-[:E]->(B1)-[:E]->(B2)-[:E]->(B3)-[:E]->(T)"
        ))
    );

    let check_reach_only = db
        .query("MATCH (H0)=[ANY SHORTEST :E+]=>(T) RETURN 1")
        .unwrap();
    assert_eq!(check_reach_only.len(), 1);

    // Unreachable target forces full sorted-frontier expansion + dense bitset
    assert_eq!(
        db.query("MATCH (H0)=[ANY SHORTEST ?p :E+]=>(ISO) RETURN ?p")
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        db.query("MATCH (H0)=[ANY SHORTEST :E+]=>(ISO) RETURN 1")
            .unwrap()
            .len(),
        0
    );

    // 3. Multi-state DFA Bidirectional Check exercising ProductVisitedSet + SortedLabelCursor
    let multi_res = db
        .query("MATCH (H0)=[ANY SHORTEST ?p (:E / :F)+]=>(T) RETURN STR(?p)")
        .unwrap();
    assert_eq!(multi_res.len(), 1);
    assert_eq!(
        multi_res.rows()[0].get(0),
        Some(&Value::string(
            "(H0)-[:E]->(M200)-[:F]->(B2)-[:E]->(B3)-[:F]->(T)"
        ))
    );

    // 4. Multi-probe join reusing AnyWalksBfsCheck scratch buffers and dirty-word bitset reset
    let join_probes = db
        .query("MATCH (?t :Probe), (H0)=[ANY SHORTEST ?p :E+]=>(?t) RETURN STR(?t), STR(?p)")
        .unwrap();
    // 10 M probes (M0, M30, ..., M270) + T = 11 matches; ISO is excluded cleanly
    assert_eq!(join_probes.len(), 11);

    // 5. Verify 2-step RPQ join-ordering lookahead chooses:
    //    - PathBfsCheck when both endpoints are selective (:Hub [1] x :Target [1])
    //    - PathBfsEnum when the other endpoint is broad (:Hub [1] x :Mid [300])
    let q_selective =
        "MATCH (?s :Hub), (?t :Target), (?s)=[ANY SHORTEST ?p :E+]=>(?t) RETURN STR(?t), STR(?p)";
    let explain_sel = db.explain(q_selective, false).unwrap().to_string();
    assert!(
        explain_sel.contains("PathBfsCheck"),
        "Expected selective endpoints to bind first and use PathBfsCheck:\n{explain_sel}"
    );
    assert_eq!(db.query(q_selective).unwrap().len(), 1);

    let q_broad = "MATCH (?s :Hub), (?t :Mid), (?s)=[ANY SHORTEST ?p :E+]=>(?t) RETURN COUNT(?p)";
    let explain_broad = db.explain(q_broad, false).unwrap().to_string();
    assert!(
        explain_broad.contains("PathBfsEnum"),
        "Expected broad target label to stay on PathBfsEnum:\n{explain_broad}"
    );
    let broad_res = db.query(q_broad).unwrap();
    assert_eq!(broad_res.rows()[0].get(0), Some(&Value::Int(300)));
}

// =============================================================================
// Deep-Dive RPQ Verification: Non-Simple / Non-Trail Shortest Walks,
// Incomparability, Parallel Same-Label Edges, Automaton Edge Cases & Errors
// =============================================================================

impl OracleDfa {
    fn mod_k_plus(label: &'static str, k: usize) -> Self {
        assert!(k >= 1);
        let mut transitions = vec![Vec::new(); k + 1];
        for (s, slot) in transitions.iter_mut().enumerate().take(k) {
            slot.push((label, false, s + 1));
        }
        transitions[k].push((label, false, 1));
        let mut accepting = vec![false; k + 1];
        accepting[k] = true;
        Self {
            transitions,
            start: 0,
            accepting,
        }
    }

    fn bidir_min_ge(label: &'static str, min_hops: usize) -> Self {
        let mut transitions = vec![Vec::new(); min_hops + 1];
        for (s, slot) in transitions.iter_mut().enumerate() {
            let next = (s + 1).min(min_hops);
            slot.push((label, false, next));
            slot.push((label, true, next));
        }
        let mut accepting = vec![false; min_hops + 1];
        accepting[min_hops] = true;
        Self {
            transitions,
            start: 0,
            accepting,
        }
    }

    fn seq_steps(steps: &[(&'static str, bool)]) -> Self {
        let n = steps.len();
        let mut transitions = vec![Vec::new(); n + 1];
        for (i, &(lbl, inv)) in steps.iter().enumerate() {
            transitions[i].push((lbl, inv, i + 1));
        }
        let mut accepting = vec![false; n + 1];
        accepting[n] = true;
        Self {
            transitions,
            start: 0,
            accepting,
        }
    }

    /// Compiles `(A / B)+ / C` where `A, B, C` are distinct directed symbols.
    fn pair_cycle_plus_then(
        a: (&'static str, bool),
        b: (&'static str, bool),
        c: (&'static str, bool),
    ) -> Self {
        Self {
            transitions: vec![
                vec![(a.0, a.1, 1)],
                vec![(b.0, b.1, 2)],
                vec![(a.0, a.1, 1), (c.0, c.1, 3)],
                vec![],
            ],
            start: 0,
            accepting: vec![false, false, false, true],
        }
    }

    /// Compiles `(A / B)* / C` where `A, B, C` are distinct directed symbols.
    fn pair_cycle_star_then(
        a: (&'static str, bool),
        b: (&'static str, bool),
        c: (&'static str, bool),
    ) -> Self {
        Self {
            transitions: vec![
                vec![(a.0, a.1, 1), (c.0, c.1, 2)],
                vec![(b.0, b.1, 0)],
                vec![],
            ],
            start: 0,
            accepting: vec![false, false, true],
        }
    }

    fn bidir_single(label: &'static str) -> Self {
        Self {
            transitions: vec![vec![(label, false, 1), (label, true, 1)], vec![]],
            start: 0,
            accepting: vec![false, true],
        }
    }

    fn accepts_word(&self, word: &[(&'static str, bool)]) -> bool {
        let mut state = self.start;
        for &(lbl, inv) in word {
            let Some(&(_, _, next)) = self.transitions[state]
                .iter()
                .find(|&&(l, i, _)| l == lbl && i == inv)
            else {
                return false;
            };
            state = next;
        }
        self.accepting[state]
    }
}

/// Edge-ID-aware brute-force BFS reference oracle. Formatting includes `#edge_id` on every step
/// so parallel same-label edges are never collapsed.
fn oracle_paths_between_with_edge_ids(
    graph: &OracleGraph<'_>,
    dfa: &OracleDfa,
    restrictor: OracleRestrictor,
    src: &'static str,
    dst: &'static str,
    need_k: usize,
    need_groups: usize,
) -> Vec<(usize, String)> {
    use std::collections::{HashMap, HashSet, VecDeque};

    let nodes = graph.nodes;
    let edges = graph.edges;
    let node_to_idx: HashMap<&'static str, usize> =
        nodes.iter().enumerate().map(|(i, &n)| (n, i)).collect();
    let num_nodes = nodes.len();
    let num_states = dfa.transitions.len();

    let mut adj: Vec<Vec<ProductStep>> = vec![Vec::new(); num_nodes * num_states];
    let mut rev_adj: Vec<Vec<usize>> = vec![Vec::new(); num_nodes * num_states];

    for (u_idx, &u_name) in nodes.iter().enumerate() {
        for (q, trans) in dfa.transitions.iter().enumerate() {
            let from_key = u_idx * num_states + q;
            for &(lbl, inv, next_q) in trans {
                for e in edges {
                    if e.label != lbl {
                        continue;
                    }
                    let next_name = if !inv && e.from == u_name {
                        e.to
                    } else if inv && e.to == u_name {
                        e.from
                    } else {
                        continue;
                    };
                    if let Some(&v_idx) = node_to_idx.get(next_name) {
                        let to_key = v_idx * num_states + next_q;
                        adj[from_key].push(ProductStep {
                            next_node: v_idx,
                            next_state: next_q,
                            edge_id: e.id,
                            label: e.label,
                            inv,
                        });
                        rev_adj[to_key].push(from_key);
                    }
                }
            }
        }
    }

    let dst_idx = node_to_idx[dst];
    let src_idx = node_to_idx[src];
    let mut can_reach_dst = vec![false; num_nodes * num_states];
    let mut rq = VecDeque::new();
    for (q, &is_acc) in dfa.accepting.iter().enumerate() {
        if is_acc {
            let key = dst_idx * num_states + q;
            if !can_reach_dst[key] {
                can_reach_dst[key] = true;
                rq.push_back(key);
            }
        }
    }
    while let Some(cur) = rq.pop_front() {
        for &prev in &rev_adj[cur] {
            if !can_reach_dst[prev] {
                can_reach_dst[prev] = true;
                rq.push_back(prev);
            }
        }
    }

    let start_key = src_idx * num_states + dfa.start;
    if !can_reach_dst[start_key] {
        return Vec::new();
    }

    #[derive(Clone)]
    struct BfsPath {
        node: usize,
        state: usize,
        visited_nodes: Vec<usize>,
        visited_edges: Vec<usize>,
        formatted: String,
        len: usize,
    }

    let mut queue = VecDeque::new();
    queue.push_back(BfsPath {
        node: src_idx,
        state: dfa.start,
        visited_nodes: vec![src_idx],
        visited_edges: Vec::new(),
        formatted: format!("({})", src),
        len: 0,
    });

    let mut results: Vec<(usize, String)> = Vec::new();
    let mut distinct_lens: HashSet<usize> = HashSet::new();
    let mut stop_after_len: Option<usize> = None;

    while let Some(cur) = queue.pop_front() {
        if let Some(max_l) = stop_after_len
            && cur.len > max_l
        {
            break;
        }

        if cur.node == dst_idx && dfa.accepting[cur.state] {
            results.push((cur.len, cur.formatted.clone()));
            distinct_lens.insert(cur.len);
            if restrictor == OracleRestrictor::Walks
                && results.len() >= need_k
                && distinct_lens.len() >= need_groups
                && stop_after_len.is_none()
            {
                stop_after_len = Some(cur.len);
            }
        }

        if let Some(max_l) = stop_after_len
            && cur.len >= max_l
        {
            continue;
        }

        if restrictor == OracleRestrictor::Simple && cur.len > 0 && cur.node == src_idx {
            continue;
        }

        let key = cur.node * num_states + cur.state;
        for &step in &adj[key] {
            let ProductStep {
                next_node,
                next_state,
                edge_id,
                label,
                inv,
            } = step;
            let next_key = next_node * num_states + next_state;
            if !can_reach_dst[next_key] {
                continue;
            }
            match restrictor {
                OracleRestrictor::Walks => {}
                OracleRestrictor::Trails => {
                    if cur.visited_edges.contains(&edge_id) {
                        continue;
                    }
                }
                OracleRestrictor::Acyclic => {
                    if cur.visited_nodes.contains(&next_node) {
                        continue;
                    }
                }
                OracleRestrictor::Simple => {
                    if cur.visited_nodes.contains(&next_node) {
                        let closes_at_start = next_node == src_idx && dfa.accepting[next_state];
                        if !closes_at_start {
                            continue;
                        }
                    }
                }
            }

            let mut next_nodes = cur.visited_nodes.clone();
            next_nodes.push(next_node);
            let mut next_edges = cur.visited_edges.clone();
            next_edges.push(edge_id);
            let step_str = if inv {
                format!("<-[:{}#{}]-({})", label, edge_id, nodes[next_node])
            } else {
                format!("-[:{}#{}]->({})", label, edge_id, nodes[next_node])
            };
            queue.push_back(BfsPath {
                node: next_node,
                state: next_state,
                visited_nodes: next_nodes,
                visited_edges: next_edges,
                formatted: format!("{}{}", cur.formatted, step_str),
                len: cur.len + 1,
            });
        }
    }

    results
}

fn format_graph_path_with_edge_ids(db: &Database, path: &tucodb::GraphPath) -> String {
    use std::fmt::Write as _;
    let catalog = db.catalog();
    let mut out = String::new();
    let start_name = db.node_name(path.start).unwrap().unwrap();
    let _ = write!(out, "({})", start_name);
    for step in &path.steps {
        let lbl = catalog.get_label_name(step.label_id).unwrap();
        let nid = db.node_name(step.node_id).unwrap().unwrap();
        if step.inverse {
            let _ = write!(out, "<-[:{}#{}]-({})", lbl, step.edge_id.id, nid);
        } else {
            let _ = write!(out, "-[:{}#{}]->({})", lbl, step.edge_id.id, nid);
        }
    }
    out
}

fn assert_rpq_matches_oracle_dfa(
    db: &Database,
    rpq_str: &str,
    oracle_dfa: &OracleDfa,
    labels: &[&'static str],
) {
    let mut var_mgr = tucodb::query::VarManager::new();
    let op = tucodb::query::parse_query_with_catalog(
        &format!("MATCH (S)=[{rpq_str}]=>(T) RETURN 1"),
        &mut var_mgr,
        db.catalog().clone(),
    );
    // Extract PathExpr directly if parse succeeded; verify word equivalence up to len 4.
    if let Ok(tucodb::query::Op::Return { op: inner, .. }) = op
        && let tucodb::query::Op::BasicGraphPattern(bgp) = *inner
    {
        let expr = &bgp.paths[0].expr;
        let compiled = tucodb::query::RpqDfa::compile(expr, db.catalog()).unwrap();
        let mut syms = Vec::new();
        for &l in labels {
            let lid = db.catalog().get_label_id(l);
            syms.push((l, lid, false));
            syms.push((l, lid, true));
        }

        fn check_words(
            compiled: &tucodb::query::RpqDfa,
            oracle: &OracleDfa,
            syms: &[(&'static str, tucodb::LabelId, bool)],
            word_ids: &mut Vec<(tucodb::LabelId, bool)>,
            word_names: &mut Vec<(&'static str, bool)>,
            max_len: usize,
            rpq_str: &str,
        ) {
            let mut st = compiled.start_state;
            let mut acc_compiled = true;
            for &(lid, inv) in word_ids.iter() {
                if let Some(t) = compiled.from_to_connections[st as usize]
                    .iter()
                    .find(|t| t.label_id == lid && t.inverse == inv)
                {
                    st = t.to;
                } else {
                    acc_compiled = false;
                    break;
                }
            }
            if acc_compiled {
                acc_compiled = compiled.is_final_state[st as usize];
            }
            let acc_oracle = oracle.accepts_word(word_names);
            assert_eq!(
                acc_compiled, acc_oracle,
                "DFA mismatch for `{rpq_str}` on word {word_names:?}"
            );
            if word_ids.len() < max_len {
                for &(name, lid, inv) in syms {
                    word_ids.push((lid, inv));
                    word_names.push((name, inv));
                    check_words(
                        compiled, oracle, syms, word_ids, word_names, max_len, rpq_str,
                    );
                    word_ids.pop();
                    word_names.pop();
                }
            }
        }
        check_words(
            &compiled,
            oracle_dfa,
            &syms,
            &mut Vec::new(),
            &mut Vec::new(),
            4,
            rpq_str,
        );
    }
}

#[test]
fn test_nonsimple_and_nontrail_shortest_walks_strict_hierarchy() {
    // Graph A: Strict 4-way length separation on `S != T` with modular RPQ `(:E / :E / :E)+`:
    //   - Self-loop S -> S                                  => shortest WALK = len 3 (S->S->S->T, non-trail, non-simple!)
    //   - 5-cycle   S -> C1 -> C2 -> C3 -> C4 -> S          => shortest TRAIL = len 6 (S->C1->C2->C3->C4->S->T, non-simple!)
    //   - 9-hop path S -> P1 -> ... -> P8 -> T              => shortest SIMPLE/ACYCLIC = len 9
    //   - Exit edge S -> T
    let nodes_a = [
        "S", "T", "C1", "C2", "C3", "C4", "P1", "P2", "P3", "P4", "P5", "P6", "P7", "P8",
    ];
    let edges_a = vec![
        OracleEdge {
            id: 0,
            from: "S",
            label: "E",
            to: "S",
        },
        OracleEdge {
            id: 1,
            from: "S",
            label: "E",
            to: "T",
        },
        OracleEdge {
            id: 2,
            from: "S",
            label: "E",
            to: "C1",
        },
        OracleEdge {
            id: 3,
            from: "C1",
            label: "E",
            to: "C2",
        },
        OracleEdge {
            id: 4,
            from: "C2",
            label: "E",
            to: "C3",
        },
        OracleEdge {
            id: 5,
            from: "C3",
            label: "E",
            to: "C4",
        },
        OracleEdge {
            id: 6,
            from: "C4",
            label: "E",
            to: "S",
        },
        OracleEdge {
            id: 7,
            from: "S",
            label: "E",
            to: "P1",
        },
        OracleEdge {
            id: 8,
            from: "P1",
            label: "E",
            to: "P2",
        },
        OracleEdge {
            id: 9,
            from: "P2",
            label: "E",
            to: "P3",
        },
        OracleEdge {
            id: 10,
            from: "P3",
            label: "E",
            to: "P4",
        },
        OracleEdge {
            id: 11,
            from: "P4",
            label: "E",
            to: "P5",
        },
        OracleEdge {
            id: 12,
            from: "P5",
            label: "E",
            to: "P6",
        },
        OracleEdge {
            id: 13,
            from: "P6",
            label: "E",
            to: "P7",
        },
        OracleEdge {
            id: 14,
            from: "P7",
            label: "E",
            to: "P8",
        },
        OracleEdge {
            id: 15,
            from: "P8",
            label: "E",
            to: "T",
        },
    ];
    let (_tmp_a, db_a) = build_db_from_spec(&nodes_a, &edges_a);
    let rpq_mod3 = "(:E / :E / :E)+";
    let dfa_mod3 = OracleDfa::mod_k_plus("E", 3);
    assert_rpq_matches_oracle_dfa(&db_a, rpq_mod3, &dfa_mod3, &["E"]);

    let shortest_len = |db: &Database, s: &str, mode: &str, rpq: &str, t: &str| -> Option<usize> {
        let rows = db
            .query(&format!("MATCH ({s})=[{mode} ?p {rpq}]=>({t}) RETURN ?p"))
            .unwrap()
            .into_rows();
        rows.first().map(|r| match r.get(0).unwrap() {
            Value::Path(p) => p.len(),
            other => panic!("Expected Path, got {other:?}"),
        })
    };

    assert_eq!(
        shortest_len(&db_a, "S", "ALL SHORTEST WALKS", rpq_mod3, "T"),
        Some(3)
    );
    assert_eq!(
        shortest_len(&db_a, "S", "ALL SHORTEST TRAILS", rpq_mod3, "T"),
        Some(6)
    );
    assert_eq!(
        shortest_len(&db_a, "S", "ALL SHORTEST SIMPLE", rpq_mod3, "T"),
        Some(9)
    );
    assert_eq!(
        shortest_len(&db_a, "S", "ALL SHORTEST ACYCLIC", rpq_mod3, "T"),
        Some(9)
    );

    let modes = all_gql_semantic_modes();
    let mut oracle_a = std::collections::HashMap::new();
    for r in [
        OracleRestrictor::Walks,
        OracleRestrictor::Trails,
        OracleRestrictor::Simple,
        OracleRestrictor::Acyclic,
    ] {
        for &s in &nodes_a {
            for &t in &nodes_a {
                let g = OracleGraph {
                    nodes: &nodes_a,
                    edges: &edges_a,
                };
                oracle_a.insert(
                    (r as u8, s, t),
                    oracle_paths_between(&g, &dfa_mod3, r, s, t, 12, 4),
                );
            }
        }
    }
    for (mode_str, selector, restrictor) in &modes {
        for &(s, t) in &[("S", "T"), ("S", "S"), ("C1", "T"), ("T", "S")] {
            let actual = query_check_paths(&db_a, s, mode_str, rpq_mod3, t);
            verify_pair_against_oracle(
                &format!("Mod3 Check ({s})=[{mode_str} {rpq_mod3}]=>({t})"),
                *selector,
                &oracle_a[&(*restrictor as u8, s, t)],
                &actual,
            );
        }
        let fwd = query_fwd_enum_paths(&db_a, "S", mode_str, rpq_mod3);
        for &t in &nodes_a {
            let actual = fwd.get(t).map(Vec::as_slice).unwrap_or(&[]);
            verify_pair_against_oracle(
                &format!("Mod3 FwdEnum (S)=[{mode_str} {rpq_mod3}]=>(?t={t})"),
                *selector,
                &oracle_a[&(*restrictor as u8, "S", t)],
                actual,
            );
        }
        let rev = query_rev_enum_paths(&db_a, "T", mode_str, rpq_mod3);
        for &s in &nodes_a {
            let actual = rev.get(s).map(Vec::as_slice).unwrap_or(&[]);
            verify_pair_against_oracle(
                &format!("Mod3 RevEnum (T)<=[{mode_str} {rpq_mod3}]=(?s={s})"),
                *selector,
                &oracle_a[&(*restrictor as u8, s, "T")],
                actual,
            );
        }
    }

    // Graph B: Strict separation on BOTH `S != T` and `S == T` using undirected `(:E | ^:E){3,}` and `{4,}`:
    //   - Direct edge S -> T
    //   - 3-cycle S -> A -> B -> S with 2-cycle A -> U -> A (no 2-cycle at S!)
    //   - 5-hop simple path S -> P1 -> P2 -> P3 -> P4 -> T
    //   - 6-cycle S -> Q1 -> Q2 -> Q3 -> Q4 -> Q5 -> S
    let nodes_b = [
        "S", "T", "U", "A", "B", "P1", "P2", "P3", "P4", "Q1", "Q2", "Q3", "Q4", "Q5",
    ];
    let edges_b = vec![
        OracleEdge {
            id: 0,
            from: "S",
            label: "E",
            to: "T",
        },
        OracleEdge {
            id: 1,
            from: "A",
            label: "E",
            to: "U",
        },
        OracleEdge {
            id: 2,
            from: "U",
            label: "E",
            to: "A",
        },
        OracleEdge {
            id: 3,
            from: "S",
            label: "E",
            to: "A",
        },
        OracleEdge {
            id: 4,
            from: "A",
            label: "E",
            to: "B",
        },
        OracleEdge {
            id: 5,
            from: "B",
            label: "E",
            to: "S",
        },
        OracleEdge {
            id: 6,
            from: "S",
            label: "E",
            to: "P1",
        },
        OracleEdge {
            id: 7,
            from: "P1",
            label: "E",
            to: "P2",
        },
        OracleEdge {
            id: 8,
            from: "P2",
            label: "E",
            to: "P3",
        },
        OracleEdge {
            id: 9,
            from: "P3",
            label: "E",
            to: "P4",
        },
        OracleEdge {
            id: 10,
            from: "P4",
            label: "E",
            to: "T",
        },
        OracleEdge {
            id: 11,
            from: "S",
            label: "E",
            to: "Q1",
        },
        OracleEdge {
            id: 12,
            from: "Q1",
            label: "E",
            to: "Q2",
        },
        OracleEdge {
            id: 13,
            from: "Q2",
            label: "E",
            to: "Q3",
        },
        OracleEdge {
            id: 14,
            from: "Q3",
            label: "E",
            to: "Q4",
        },
        OracleEdge {
            id: 15,
            from: "Q4",
            label: "E",
            to: "Q5",
        },
        OracleEdge {
            id: 16,
            from: "Q5",
            label: "E",
            to: "S",
        },
    ];
    let (_tmp_b, db_b) = build_db_from_spec(&nodes_b, &edges_b);
    let rpq_ge3 = "(:E | ^:E){3,}";
    let rpq_ge4 = "(:E | ^:E){4,}";
    let dfa_ge3 = OracleDfa::bidir_min_ge("E", 3);
    let dfa_ge4 = OracleDfa::bidir_min_ge("E", 4);
    assert_rpq_matches_oracle_dfa(&db_b, rpq_ge3, &dfa_ge3, &["E"]);
    assert_rpq_matches_oracle_dfa(&db_b, rpq_ge4, &dfa_ge4, &["E"]);

    // S -> T along (:E | ^:E){3,}: WALKS=3 (S->T<-S->T), TRAILS=4 (S->A->B->S->T), SIMPLE=5, ACYCLIC=5
    assert_eq!(
        shortest_len(&db_b, "S", "ALL SHORTEST WALKS", rpq_ge3, "T"),
        Some(3)
    );
    assert_eq!(
        shortest_len(&db_b, "S", "ALL SHORTEST TRAILS", rpq_ge3, "T"),
        Some(4)
    );
    assert_eq!(
        shortest_len(&db_b, "S", "ALL SHORTEST SIMPLE", rpq_ge3, "T"),
        Some(5)
    );
    assert_eq!(
        shortest_len(&db_b, "S", "ALL SHORTEST ACYCLIC", rpq_ge3, "T"),
        Some(5)
    );

    // S -> S along (:E | ^:E){4,}: WALKS=4, TRAILS=5 (2-cycle + 3-cycle), SIMPLE=6 (6-cycle), ACYCLIC=None
    assert_eq!(
        shortest_len(&db_b, "S", "ALL SHORTEST WALKS", rpq_ge4, "S"),
        Some(4)
    );
    assert_eq!(
        shortest_len(&db_b, "S", "ALL SHORTEST TRAILS", rpq_ge4, "S"),
        Some(5)
    );
    assert_eq!(
        shortest_len(&db_b, "S", "ALL SHORTEST SIMPLE", rpq_ge4, "S"),
        Some(6)
    );
    assert_eq!(
        shortest_len(&db_b, "S", "ALL SHORTEST ACYCLIC", rpq_ge4, "S"),
        None
    );

    for (rpq, dfa) in [(rpq_ge3, &dfa_ge3), (rpq_ge4, &dfa_ge4)] {
        let mut oracle_b = std::collections::HashMap::new();
        for r in [
            OracleRestrictor::Walks,
            OracleRestrictor::Trails,
            OracleRestrictor::Simple,
            OracleRestrictor::Acyclic,
        ] {
            for &s in &nodes_b {
                for &t in &nodes_b {
                    let g = OracleGraph {
                        nodes: &nodes_b,
                        edges: &edges_b,
                    };
                    oracle_b.insert(
                        (r as u8, s, t),
                        oracle_paths_between(&g, dfa, r, s, t, 12, 4),
                    );
                }
            }
        }
        for (mode_str, selector, restrictor) in &modes {
            for &(s, t) in &[("S", "T"), ("S", "S"), ("U", "T")] {
                let actual = query_check_paths(&db_b, s, mode_str, rpq, t);
                verify_pair_against_oracle(
                    &format!("HierB Check ({s})=[{mode_str} {rpq}]=>({t})"),
                    *selector,
                    &oracle_b[&(*restrictor as u8, s, t)],
                    &actual,
                );
            }
            let fwd = query_fwd_enum_paths(&db_b, "S", mode_str, rpq);
            for &t in &nodes_b {
                let actual = fwd.get(t).map(Vec::as_slice).unwrap_or(&[]);
                verify_pair_against_oracle(
                    &format!("HierB FwdEnum (S)=[{mode_str} {rpq}]=>(?t={t})"),
                    *selector,
                    &oracle_b[&(*restrictor as u8, "S", t)],
                    actual,
                );
            }
            let rev = query_rev_enum_paths(&db_b, "S", mode_str, rpq);
            for &s in &nodes_b {
                let actual = rev.get(s).map(Vec::as_slice).unwrap_or(&[]);
                verify_pair_against_oracle(
                    &format!("HierB RevEnum (S)<=[{mode_str} {rpq}]=(?s={s})"),
                    *selector,
                    &oracle_b[&(*restrictor as u8, s, "S")],
                    actual,
                );
            }
        }
    }
}

#[test]
fn test_nonsimple_nontrail_backtrack_bowtie_and_oscillation_all_semantics() {
    // Combines 3 non-simple/non-trail gadgets:
    //   1. Edge-backtrack gadget: X -[:A]-> Y, X -[:B]-> Z, Y -[:B]-> W, X -[:C]-> T
    //   2. Bowtie/lollipop gadget: S -[:A]-> M, M -[:B]-> L, L -[:C]-> M, M -[:D]-> T2
    //   3. DFA-state-revisit cycle gadget: P0 -[:A]-> P1, P1 -[:B]-> P0, P0 -[:C]-> P2, P1 -[:C]-> P3
    let nodes = [
        "X", "Y", "Z", "W", "T", "S", "M", "L", "T2", "P0", "P1", "P2", "P3",
    ];
    let edges = vec![
        OracleEdge {
            id: 0,
            from: "X",
            label: "A",
            to: "Y",
        },
        OracleEdge {
            id: 1,
            from: "X",
            label: "B",
            to: "Z",
        },
        OracleEdge {
            id: 2,
            from: "Y",
            label: "B",
            to: "W",
        },
        OracleEdge {
            id: 3,
            from: "X",
            label: "C",
            to: "T",
        },
        OracleEdge {
            id: 4,
            from: "S",
            label: "A",
            to: "M",
        },
        OracleEdge {
            id: 5,
            from: "M",
            label: "B",
            to: "L",
        },
        OracleEdge {
            id: 6,
            from: "L",
            label: "C",
            to: "M",
        },
        OracleEdge {
            id: 7,
            from: "M",
            label: "D",
            to: "T2",
        },
        OracleEdge {
            id: 8,
            from: "P0",
            label: "A",
            to: "P1",
        },
        OracleEdge {
            id: 9,
            from: "P1",
            label: "B",
            to: "P0",
        },
        OracleEdge {
            id: 10,
            from: "P0",
            label: "C",
            to: "P2",
        },
        OracleEdge {
            id: 11,
            from: "P1",
            label: "C",
            to: "P3",
        },
    ];
    let (_tmp, db) = build_db_from_spec(&nodes, &edges);

    let patterns = [
        (
            ":A / ^:A / :B",
            OracleDfa::seq_steps(&[("A", false), ("A", true), ("B", false)]),
            vec![("X", "Z"), ("S", "M"), ("P0", "P2")],
        ),
        (
            ":A / :B / ^:B / ^:A / :C",
            OracleDfa::seq_steps(&[
                ("A", false),
                ("B", false),
                ("B", true),
                ("A", true),
                ("C", false),
            ]),
            vec![("X", "T"), ("S", "T2")],
        ),
        (
            "(:A / ^:A)+ / :B",
            OracleDfa::pair_cycle_plus_then(("A", false), ("A", true), ("B", false)),
            vec![("X", "Z"), ("S", "L")],
        ),
        (
            ":A / :B / :C / :D",
            OracleDfa::seq_steps(&[("A", false), ("B", false), ("C", false), ("D", false)]),
            vec![("S", "T2"), ("X", "T")],
        ),
        (
            "(:A / :B)+ / :C",
            OracleDfa::pair_cycle_plus_then(("A", false), ("B", false), ("C", false)),
            vec![("P0", "P2"), ("P1", "P3"), ("X", "T")],
        ),
        (
            "(:A / :B)* / :C",
            OracleDfa::pair_cycle_star_then(("A", false), ("B", false), ("C", false)),
            vec![("P0", "P2"), ("P1", "P3"), ("X", "T")],
        ),
    ];

    for (rpq, dfa, _) in &patterns {
        assert_rpq_matches_oracle_dfa(&db, rpq, dfa, &["A", "B", "C", "D"]);
    }

    let modes = all_gql_semantic_modes();
    for (rpq, dfa, check_pairs) in &patterns {
        let mut oracle_cache = std::collections::HashMap::new();
        for r in [
            OracleRestrictor::Walks,
            OracleRestrictor::Trails,
            OracleRestrictor::Simple,
            OracleRestrictor::Acyclic,
        ] {
            for &s in &nodes {
                for &t in &nodes {
                    let g = OracleGraph {
                        nodes: &nodes,
                        edges: &edges,
                    };
                    oracle_cache.insert(
                        (r as u8, s, t),
                        oracle_paths_between(&g, dfa, r, s, t, 12, 4),
                    );
                }
            }
        }

        for (mode_str, selector, restrictor) in &modes {
            for &(s, t) in check_pairs {
                let actual = query_check_paths(&db, s, mode_str, rpq, t);
                verify_pair_against_oracle(
                    &format!("Gadget Check ({s})=[{mode_str} {rpq}]=>({t})"),
                    *selector,
                    &oracle_cache[&(*restrictor as u8, s, t)],
                    &actual,
                );
            }
            for &s in &["X", "S", "P0"] {
                let grouped = query_fwd_enum_paths(&db, s, mode_str, rpq);
                for &t in &nodes {
                    let actual = grouped.get(t).map(Vec::as_slice).unwrap_or(&[]);
                    verify_pair_against_oracle(
                        &format!("Gadget FwdEnum ({s})=[{mode_str} {rpq}]=>(?t={t})"),
                        *selector,
                        &oracle_cache[&(*restrictor as u8, s, t)],
                        actual,
                    );
                }
            }
            for &t in &["Z", "T", "T2", "P2"] {
                let grouped = query_rev_enum_paths(&db, t, mode_str, rpq);
                for &s in &nodes {
                    let actual = grouped.get(s).map(Vec::as_slice).unwrap_or(&[]);
                    verify_pair_against_oracle(
                        &format!("Gadget RevEnum ({t})<=[{mode_str} {rpq}]=(?s={s})"),
                        *selector,
                        &oracle_cache[&(*restrictor as u8, s, t)],
                        actual,
                    );
                }
            }
            // Unfixed (?s -> ?t)
            if !matches!(selector, OracleSelector::ShortestK(10)) {
                let unfixed = query_unfixed_paths(&db, mode_str, rpq);
                for &s in &nodes {
                    for &t in &nodes {
                        let actual = unfixed
                            .get(&(s.to_string(), t.to_string()))
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        verify_pair_against_oracle(
                            &format!("Gadget Unfixed (?s={s})=[{mode_str} {rpq}]=>(?t={t})"),
                            *selector,
                            &oracle_cache[&(*restrictor as u8, s, t)],
                            actual,
                        );
                    }
                }
            }
        }
    }

    // Explicit sanity checks proving non-simple/non-trail separation:
    assert_eq!(
        query_check_paths(&db, "X", "ALL SHORTEST WALKS", ":A / ^:A / :B", "Z"),
        vec!["(X)-[:A]->(Y)<-[:A]-(X)-[:B]->(Z)"]
    );
    assert!(query_check_paths(&db, "X", "ALL TRAILS", ":A / ^:A / :B", "Z").is_empty());
    assert_eq!(
        query_check_paths(
            &db,
            "X",
            "ALL SHORTEST WALKS",
            ":A / :B / ^:B / ^:A / :C",
            "T"
        ),
        vec!["(X)-[:A]->(Y)-[:B]->(W)<-[:B]-(Y)<-[:A]-(X)-[:C]->(T)"]
    );
    assert!(query_check_paths(&db, "S", "ALL SIMPLE", ":A / :B / :C / :D", "T2").is_empty());
    assert_eq!(
        query_check_paths(&db, "S", "ALL TRAILS", ":A / :B / :C / :D", "T2"),
        vec!["(S)-[:A]->(M)-[:B]->(L)-[:C]->(M)-[:D]->(T2)"]
    );
    assert_eq!(
        query_check_paths(&db, "X", "SHORTEST 3 WALKS", "(:A / ^:A)+ / :B", "Z").len(),
        3
    );
    assert!(query_check_paths(&db, "X", "ALL TRAILS", "(:A / ^:A)+ / :B", "Z").is_empty());
}

#[test]
fn test_simple_vs_trails_incomparability_selfloop_bidir_and_parallel_same_label() {
    // 1. Incomparability between SIMPLE and TRAILS:
    //    - A -[:E]-> B with `(:E | ^:E)+` from A to A: SIMPLE allows (A)->(B)<-(A), TRAILS forbids!
    //    - A -[:E]-> B -[:E]-> A -[:E]-> C with `:E+` from A to C: TRAILS allows, SIMPLE forbids!
    {
        let nodes = ["A", "B", "C"];
        let edges = vec![
            OracleEdge {
                id: 0,
                from: "A",
                label: "E",
                to: "B",
            },
            OracleEdge {
                id: 1,
                from: "B",
                label: "E",
                to: "A",
            },
            OracleEdge {
                id: 2,
                from: "A",
                label: "E",
                to: "C",
            },
        ];
        // Wait: A->B->A is a 2-cycle with 2 distinct edges, so use isolated edge D->F for pure 1-edge backtrack!
        let mut all_nodes = nodes.to_vec();
        all_nodes.extend(["D", "F"]);
        let mut all_edges = edges;
        all_edges.push(OracleEdge {
            id: 3,
            from: "D",
            label: "E",
            to: "F",
        });
        let (_tmp, db) = build_db_from_spec(&all_nodes, &all_edges);

        // D -> F -> D: SIMPLE allows (1 path), TRAILS & ACYCLIC return 0
        assert_eq!(
            query_check_paths(&db, "D", "ALL SIMPLE", "(:E | ^:E)+", "D"),
            vec!["(D)-[:E]->(F)<-[:E]-(D)"]
        );
        assert!(query_check_paths(&db, "D", "ALL TRAILS", "(:E | ^:E)+", "D").is_empty());
        assert!(query_check_paths(&db, "D", "ALL ACYCLIC", "(:E | ^:E)+", "D").is_empty());

        // A -> B -> A -> C along `:E+` / `:E{3,}`: TRAILS allows bowtie, SIMPLE & ACYCLIC forbid!
        let mut trails_a_to_c = query_check_paths(&db, "A", "ALL TRAILS", ":E+", "C");
        trails_a_to_c.sort();
        assert_eq!(
            trails_a_to_c,
            vec!["(A)-[:E]->(B)-[:E]->(A)-[:E]->(C)", "(A)-[:E]->(C)"]
        );
        assert_eq!(
            query_check_paths(&db, "A", "ALL SIMPLE", ":E+", "C"),
            vec!["(A)-[:E]->(C)"]
        );
        assert_eq!(
            query_check_paths(&db, "A", "ALL TRAILS", ":E{3,}", "C"),
            vec!["(A)-[:E]->(B)-[:E]->(A)-[:E]->(C)"]
        );
        assert!(query_check_paths(&db, "A", "ALL SIMPLE", ":E{3,}", "C").is_empty());
        assert!(query_check_paths(&db, "A", "ALL ACYCLIC", ":E{3,}", "C").is_empty());
    }

    // 2. Bidirectional single self-loop U -[:S]-> U
    {
        let nodes = ["U"];
        let edges = vec![OracleEdge {
            id: 0,
            from: "U",
            label: "S",
            to: "U",
        }];
        let (_tmp, db) = build_db_from_spec(&nodes, &edges);

        let dfa_single = OracleDfa::bidir_single("S");
        let dfa_plus = OracleDfa::bidir_plus("S");
        let modes = all_gql_semantic_modes();

        for (rpq, dfa) in [("(:S | ^:S)", &dfa_single), ("(:S | ^:S)+", &dfa_plus)] {
            for r in [
                OracleRestrictor::Walks,
                OracleRestrictor::Trails,
                OracleRestrictor::Simple,
                OracleRestrictor::Acyclic,
            ] {
                let g = OracleGraph {
                    nodes: &nodes,
                    edges: &edges,
                };
                let oracle = oracle_paths_between(&g, dfa, r, "U", "U", 12, 4);
                for (mode_str, selector, r2) in &modes {
                    if *r2 != r {
                        continue;
                    }
                    let check = query_check_paths(&db, "U", mode_str, rpq, "U");
                    verify_pair_against_oracle(
                        &format!("SelfLoopBidir Check (U)=[{mode_str} {rpq}]=>(U)"),
                        *selector,
                        &oracle,
                        &check,
                    );
                    let fwd = query_fwd_enum_paths(&db, "U", mode_str, rpq);
                    verify_pair_against_oracle(
                        &format!("SelfLoopBidir FwdEnum (U)=[{mode_str} {rpq}]=>(?t=U)"),
                        *selector,
                        &oracle,
                        fwd.get("U").map(Vec::as_slice).unwrap_or(&[]),
                    );
                    let rev = query_rev_enum_paths(&db, "U", mode_str, rpq);
                    verify_pair_against_oracle(
                        &format!("SelfLoopBidir RevEnum (U)<=[{mode_str} {rpq}]=(?s=U)"),
                        *selector,
                        &oracle,
                        rev.get("U").map(Vec::as_slice).unwrap_or(&[]),
                    );
                    let unfixed = query_unfixed_paths(&db, mode_str, rpq);
                    verify_pair_against_oracle(
                        &format!("SelfLoopBidir Unfixed (?s=U)=[{mode_str} {rpq}]=>(?t=U)"),
                        *selector,
                        &oracle,
                        unfixed
                            .get(&("U".to_string(), "U".to_string()))
                            .map(Vec::as_slice)
                            .unwrap_or(&[]),
                    );
                }
            }
        }

        assert_eq!(
            query_check_paths(&db, "U", "ALL TRAILS", "(:S | ^:S)+", "U").len(),
            2
        );
        assert_eq!(
            query_check_paths(&db, "U", "ALL SIMPLE", "(:S | ^:S)+", "U").len(),
            2
        );
        assert_eq!(
            query_check_paths(&db, "U", "ALL ACYCLIC", "(:S | ^:S)+", "U").len(),
            0
        );
        assert_eq!(
            query_check_paths(&db, "U", "SHORTEST 2 GROUPS WALKS", "(:S | ^:S)+", "U").len(),
            6
        );
    }

    // 3. Same-label parallel edges P1 -[:Par]-> P2 (x2), P2 -[:Par]-> P3
    {
        let nodes = ["P1", "P2", "P3"];
        let edges = vec![
            OracleEdge {
                id: 0,
                from: "P1",
                label: "Par",
                to: "P2",
            },
            OracleEdge {
                id: 1,
                from: "P1",
                label: "Par",
                to: "P2",
            },
            OracleEdge {
                id: 2,
                from: "P2",
                label: "Par",
                to: "P3",
            },
        ];
        let (_tmp, db) = build_db_from_spec(&nodes, &edges);

        // Verify distinct EdgeIds exist in DB (0, 1, 2)
        let eid_rows = db.query("MATCH (P1)-[?e :Par]->(P2) RETURN ?e").unwrap();
        assert_eq!(eid_rows.len(), 2);

        // ANY / ANY SHORTEST WALKS returns 1 path
        assert_eq!(
            db.query("MATCH (P1)=[ANY WALKS ?p :Par+]=>(P2) RETURN ?p")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            db.query("MATCH (P1)=[ANY SHORTEST WALKS ?p :Par+]=>(P2) RETURN ?p")
                .unwrap()
                .len(),
            1
        );

        // ALL SHORTEST WALKS P1 -> P2 returns 2 distinct GraphPaths (distinct EdgeIds)
        for q in [
            "MATCH (P1)=[ALL SHORTEST WALKS ?p :Par+]=>(P2) RETURN ?p",
            "MATCH (P1)=[ALL SHORTEST WALKS ?p :Par+]=>(?t) WHERE ?t == P2 RETURN ?p",
            "MATCH (P2)<=[ALL SHORTEST WALKS ?p :Par+]=(?s) WHERE ?s == P1 RETURN ?p",
            "MATCH (?s)=[ALL SHORTEST WALKS ?p :Par+]=>(?t) WHERE ?s == P1 AND ?t == P2 RETURN ?p",
        ] {
            let res = db.query(q).unwrap();
            assert_eq!(res.len(), 2, "Expected 2 parallel shortest paths for: {q}");
            let e0 = match res.rows()[0].get(0).unwrap() {
                Value::Path(p) => p.steps[0].edge_id,
                other => panic!("Expected Path, got {other:?}"),
            };
            let e1 = match res.rows()[1].get(0).unwrap() {
                Value::Path(p) => p.steps[0].edge_id,
                other => panic!("Expected Path, got {other:?}"),
            };
            assert_ne!(e0, e1, "Parallel shortest paths must have distinct EdgeIds");
        }

        // COUNT(DISTINCT ?p) preserves both parallel paths
        let cnt_distinct = db
            .query("MATCH (P1)=[ALL SHORTEST WALKS ?p :Par+]=>(P2) RETURN COUNT(?p), COUNT(DISTINCT ?p)")
            .unwrap();
        assert_eq!(cnt_distinct.rows()[0].get(0), Some(&Value::Int(2)));
        assert_eq!(cnt_distinct.rows()[0].get(1), Some(&Value::Int(2)));

        // P1 -> P3 has 2 shortest paths
        assert_eq!(
            db.query("MATCH (P1)=[ALL SHORTEST WALKS ?p :Par+]=>(P3) RETURN ?p")
                .unwrap()
                .len(),
            2
        );

        // Full edge-ID-aware oracle check across all 39 modes on `(:Par | ^:Par)+`
        let dfa_bidir = OracleDfa::bidir_plus("Par");
        let g = OracleGraph {
            nodes: &nodes,
            edges: &edges,
        };
        let modes = all_gql_semantic_modes();
        for (mode_str, selector, restrictor) in &modes {
            for &(s, t) in &[("P1", "P1"), ("P1", "P2"), ("P1", "P3")] {
                let oracle =
                    oracle_paths_between_with_edge_ids(&g, &dfa_bidir, *restrictor, s, t, 12, 4);
                let actual: Vec<String> = db
                    .query(&format!(
                        "MATCH ({s})=[{mode_str} ?p (:Par | ^:Par)+]=>({t}) RETURN ?p"
                    ))
                    .unwrap()
                    .into_rows()
                    .into_iter()
                    .map(|r| match r.get(0).unwrap() {
                        Value::Path(p) => format_graph_path_with_edge_ids(&db, p),
                        other => panic!("Expected Path, got {other:?}"),
                    })
                    .collect();
                verify_pair_against_oracle(
                    &format!("Parallel Check ({s})=[{mode_str} (:Par | ^:Par)+]=>({t})"),
                    *selector,
                    &oracle,
                    &actual,
                );
            }
        }
    }
}

#[test]
fn test_rpq_automaton_quantifiers_inverted_groups_and_multi_final_hub_skew() {
    // 1. Inverted parenthesized RPQs + double-caret + degenerate quantifiers
    {
        let nodes = ["N1", "N2", "N3", "N4", "ISO"];
        let edges = vec![
            OracleEdge {
                id: 0,
                from: "N1",
                label: "A",
                to: "N2",
            },
            OracleEdge {
                id: 1,
                from: "N2",
                label: "B",
                to: "N3",
            },
            OracleEdge {
                id: 2,
                from: "N3",
                label: "A",
                to: "N4",
            },
            OracleEdge {
                id: 3,
                from: "N2",
                label: "C",
                to: "N1",
            },
        ];
        let (_tmp, db) = build_db_from_spec(&nodes, &edges);

        // `^(:A / :B)` == `^:B / ^:A`
        let pairs = [
            ("^(:A / :B)", "^:B / ^:A"),
            ("^(:A | :B)", "^:A | ^:B"),
            ("^(:A / :B)+", "(^:B / ^:A)+"),
            ("^(^:A)", ":A"),
            ("^^:A", ":A"),
            ("^(:A / ^:C / :A)", "^:A / :C / ^:A"),
        ];
        for (inv_rpq, manual_rpq) in pairs {
            for mode in [
                "ANY SHORTEST WALKS",
                "ALL SHORTEST WALKS",
                "ALL TRAILS",
                "SHORTEST 3 WALKS",
            ] {
                let q1 = format!(
                    "MATCH (?s)=[{mode} ?p {inv_rpq}]=>(?t) RETURN STR(?s), STR(?t), STR(?p)"
                );
                let q2 = format!(
                    "MATCH (?s)=[{mode} ?p {manual_rpq}]=>(?t) RETURN STR(?s), STR(?t), STR(?p)"
                );
                let mut r1: Vec<String> = db
                    .query(&q1)
                    .unwrap()
                    .into_rows()
                    .into_iter()
                    .map(|r| format!("{:?}", r.values()))
                    .collect();
                let mut r2: Vec<String> = db
                    .query(&q2)
                    .unwrap()
                    .into_rows()
                    .into_iter()
                    .map(|r| format!("{:?}", r.values()))
                    .collect();
                r1.sort();
                r2.sort();
                assert_eq!(
                    r1, r2,
                    "Mismatch between `{inv_rpq}` and `{manual_rpq}` in {mode}"
                );
            }
        }

        // Degenerate / nullable quantifiers
        assert_eq!(
            query_check_paths(&db, "N1", "ALL SHORTEST WALKS", ":A{0}", "N1"),
            vec!["(N1)"]
        );
        assert!(query_check_paths(&db, "N1", "ALL SHORTEST WALKS", ":A{0,0}", "N2").is_empty());
        assert_eq!(
            query_check_paths(&db, "ISO", "ALL ACYCLIC", ":NoSuch*", "ISO"),
            vec!["(ISO)"]
        );
        assert_eq!(
            query_check_paths(&db, "ISO", "ALL SIMPLE", ":A?", "ISO"),
            vec!["(ISO)"]
        );
        assert_eq!(
            db.query("MATCH (?s)=[ANY WALKS ?p :NoSuch*]=>(?t) RETURN ?s, ?t")
                .unwrap()
                .len(),
            5
        );
        assert_eq!(
            db.query("MATCH (?s)=[ANY WALKS ?p :NoSuch+]=>(?t) RETURN ?s, ?t")
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            query_fwd_enum_paths(&db, "N1", "ALL TRAILS", "(:A?){2,3}")
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>(),
            ["N1", "N2"].into_iter().map(String::from).collect()
        );
        assert_eq!(
            query_fwd_enum_paths(&db, "N1", "ANY SHORTEST WALKS", "(:A*)*")
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>(),
            ["N1", "N2"].into_iter().map(String::from).collect()
        );
        assert_eq!(
            query_fwd_enum_paths(&db, "N1", "ANY SHORTEST WALKS", ":A | :NoSuch")
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>(),
            ["N2"].into_iter().map(String::from).collect()
        );
    }

    // 2. Multiple accepting states + hub skew (`:E{1,4}`):
    //    Hub S has 300 dead-end :E edges + S -> X -> Y -> T + self-loop T -> T.
    //    Ensures bidirectional Check (AnyWalks & AllShortest) returns exact len-3 shortest path,
    //    not len-4 via self-loop T->T, and SHORTEST 2 WALKS returns [3, 4].
    {
        let tmp = TempDir::new().unwrap();
        let db = Database::create_with_config(
            tmp.path().join("path.db"),
            DatabaseConfig::default().with_buffer_pool_mb(4),
        )
        .unwrap();
        let mut stmts = vec![
            "(S :Node)".to_string(),
            "(X :Node)".to_string(),
            "(Y :Node)".to_string(),
            "(T :Node)".to_string(),
            "(S)-[:E]->(X)".to_string(),
            "(X)-[:E]->(Y)".to_string(),
            "(Y)-[:E]->(T)".to_string(),
            "(T)-[:E]->(T)".to_string(),
        ];
        for i in 0..300 {
            stmts.push(format!("(D{i} :Dead)"));
            stmts.push(format!("(S)-[:E]->(D{i})"));
        }
        db.execute(&format!("INSERT {}", stmts.join(", "))).unwrap();

        let any_res = db
            .query("MATCH (S)=[ANY SHORTEST ?p :E{1,4}]=>(T) RETURN STR(?p)")
            .unwrap();
        assert_eq!(any_res.len(), 1);
        assert_eq!(
            any_res.rows()[0].get(0),
            Some(&Value::string("(S)-[:E]->(X)-[:E]->(Y)-[:E]->(T)"))
        );

        let all_res = db
            .query("MATCH (S)=[ALL SHORTEST ?p :E{1,4}]=>(T) RETURN STR(?p)")
            .unwrap();
        assert_eq!(all_res.len(), 1);
        assert_eq!(
            all_res.rows()[0].get(0),
            Some(&Value::string("(S)-[:E]->(X)-[:E]->(Y)-[:E]->(T)"))
        );

        let mut sk_lens: Vec<usize> = db
            .query("MATCH (S)=[SHORTEST 2 WALKS ?p :E{1,4}]=>(T) RETURN ?p")
            .unwrap()
            .into_rows()
            .into_iter()
            .map(|r| match r.get(0).unwrap() {
                Value::Path(p) => p.len(),
                other => panic!("Expected Path, got {other:?}"),
            })
            .collect();
        sk_lens.sort();
        assert_eq!(sk_lens, vec![3, 4]);
    }

    // 3. Reversed execution parity (`reversed = true`) on asymmetric non-simple RPQ:
    //    50 `:Common` edges vs 1 `:Rare` edge -> optimizer picks reverse direction!
    {
        let tmp = TempDir::new().unwrap();
        let db = Database::create_with_config(
            tmp.path().join("path.db"),
            DatabaseConfig::default().with_buffer_pool_mb(4),
        )
        .unwrap();
        let mut stmts = vec![
            "(A :Node)".to_string(),
            "(B :Node)".to_string(),
            "(C :Node)".to_string(),
            "(A)-[:Common]->(B)".to_string(),
            "(A)-[:Rare]->(C)".to_string(),
        ];
        for i in 0..50 {
            stmts.push(format!("(Z{i} :Node)"));
            stmts.push(format!("(Z{i})-[:Common]->(A)"));
        }
        db.execute(&format!("INSERT {}", stmts.join(", "))).unwrap();

        let q_check =
            "MATCH (A)=[ALL SHORTEST WALKS ?p :Common / ^:Common / :Rare]=>(C) RETURN STR(?p)";
        let explain = db.explain(q_check, false).unwrap().to_string();
        assert!(
            explain.contains("PathAllShortestCheck"),
            "Expected PathAllShortestCheck:\n{explain}"
        );
        let res = db.query(q_check).unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(
            res.rows()[0].get(0),
            Some(&Value::string(
                "(A)-[:Common]->(B)<-[:Common]-(A)-[:Rare]->(C)"
            ))
        );

        // Unfixed reverse `(?s)=[ALL TRAILS ?p :Common+ / :Rare]=>(?t)`
        let q_unfixed =
            "MATCH (?s)=[ALL TRAILS ?p :Common+ / :Rare]=>(?t) RETURN STR(?s), STR(?t), STR(?p)";
        let explain_unf = db.explain(q_unfixed, false).unwrap().to_string();
        assert!(
            explain_unf.contains("UnfixedComposite") && explain_unf.contains("reverse"),
            "Expected reverse UnfixedComposite:\n{explain_unf}"
        );
        let res_unf = db.query(q_unfixed).unwrap();
        assert_eq!(res_unf.len(), 50);
        for row in res_unf.rows() {
            assert_eq!(row.get(1), Some(&Value::string("C")));
            let p_str = match row.get(2).unwrap() {
                Value::String(s) => s.to_string(),
                other => panic!("Expected string, got {other:?}"),
            };
            assert!(
                p_str.ends_with("-[:Common]->(A)-[:Rare]->(C)"),
                "got {p_str}"
            );
        }
    }
}

#[test]
fn test_rpq_corner_cases_empty_isolated_same_var_endpoint_only_clauses_and_errors() {
    // 1. Empty graph (0 nodes, 0 edges)
    {
        let tmp = TempDir::new().unwrap();
        let db = Database::create_with_config(
            tmp.path().join("path.db"),
            DatabaseConfig::default().with_buffer_pool_mb(4),
        )
        .unwrap();
        assert_eq!(
            db.query("MATCH (?s)=[:E*]=>(?t) RETURN ?s, ?t")
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            db.query("MATCH (?s)=[:NoSuch*]=>(?t) RETURN ?s, ?t")
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            db.query("MATCH (?s)=[:E+]=>(?t) RETURN ?s, ?t")
                .unwrap()
                .len(),
            0
        );
    }

    // 2. Isolated node, same endpoint variable, endpoint-only parity, MQL clauses & re-entrancy
    let nodes = ["A", "B", "C", "ISO"];
    let edges = vec![
        OracleEdge {
            id: 0,
            from: "A",
            label: "E",
            to: "B",
        },
        OracleEdge {
            id: 1,
            from: "B",
            label: "E",
            to: "A",
        },
        OracleEdge {
            id: 2,
            from: "A",
            label: "E",
            to: "C",
        },
    ];
    let (_tmp, db) = build_db_from_spec(&nodes, &edges);

    let modes = all_gql_semantic_modes();

    // Isolated node on nullable vs non-nullable across ALL 39 mode configs
    for (mode_str, _, _) in &modes {
        let star_iso = query_check_paths(&db, "ISO", mode_str, ":E*", "ISO");
        assert_eq!(
            star_iso,
            vec!["(ISO)"],
            "Failed nullable ISO for {mode_str}"
        );
        let plus_iso = query_check_paths(&db, "ISO", mode_str, ":E+", "ISO");
        assert!(
            plus_iso.is_empty(),
            "Failed non-nullable ISO for {mode_str}"
        );
    }

    // Same endpoint variable `(?x)=[MODE ?p RPQ]=>(?x)` (both unfixed and pre-bound)
    for rpq in [":E+", ":E*", "(:E | ^:E)+"] {
        for (mode_str, selector, restrictor) in &modes {
            if matches!(selector, OracleSelector::ShortestK(10)) {
                continue;
            }
            let g = OracleGraph {
                nodes: &nodes,
                edges: &edges,
            };
            let dfa = match rpq {
                ":E+" => OracleDfa::plus("E"),
                ":E*" => OracleDfa::star("E"),
                _ => OracleDfa::bidir_plus("E"),
            };

            // Unfixed `(?x)=[...]=>(?x)`
            let q_unf = format!("MATCH (?x)=[{mode_str} ?p {rpq}]=>(?x) RETURN STR(?x), STR(?p)");
            let mut grouped_unf: std::collections::HashMap<String, Vec<String>> =
                std::collections::HashMap::new();
            for row in db.query(&q_unf).unwrap().into_rows() {
                let x = match row.get(0).unwrap() {
                    Value::String(s) => s.to_string(),
                    other => panic!("Expected string, got {other:?}"),
                };
                let p = match row.get(1).unwrap() {
                    Value::String(s) => s.to_string(),
                    other => panic!("Expected string, got {other:?}"),
                };
                grouped_unf.entry(x).or_default().push(p);
            }

            // Pre-bound `(?x :Node), (?x)=[...]=>(?x)`
            let q_bound = format!(
                "MATCH (?x :Node), (?x)=[{mode_str} ?p {rpq}]=>(?x) RETURN STR(?x), STR(?p)"
            );
            let mut grouped_bound: std::collections::HashMap<String, Vec<String>> =
                std::collections::HashMap::new();
            for row in db.query(&q_bound).unwrap().into_rows() {
                let x = match row.get(0).unwrap() {
                    Value::String(s) => s.to_string(),
                    other => panic!("Expected string, got {other:?}"),
                };
                let p = match row.get(1).unwrap() {
                    Value::String(s) => s.to_string(),
                    other => panic!("Expected string, got {other:?}"),
                };
                grouped_bound.entry(x).or_default().push(p);
            }

            for &x in &nodes {
                let oracle = oracle_paths_between(&g, &dfa, *restrictor, x, x, 12, 4);
                verify_pair_against_oracle(
                    &format!("SameVar Unfixed ({x})=[{mode_str} {rpq}]=>({x})"),
                    *selector,
                    &oracle,
                    grouped_unf.get(x).map(Vec::as_slice).unwrap_or(&[]),
                );
                verify_pair_against_oracle(
                    &format!("SameVar PreBound ({x})=[{mode_str} {rpq}]=>({x})"),
                    *selector,
                    &oracle,
                    grouped_bound.get(x).map(Vec::as_slice).unwrap_or(&[]),
                );
            }
        }
    }

    // Endpoint-only (no `?p`) vs with-`?p` parity across all 23 GQL semantics
    for (mode_str, _, _) in &modes {
        let mut ep_only: Vec<String> = db
            .query(&format!("MATCH (A)=[{mode_str} :E+]=>(?t) RETURN STR(?t)"))
            .unwrap()
            .into_rows()
            .into_iter()
            .map(|r| match r.get(0).unwrap() {
                Value::String(s) => s.to_string(),
                other => panic!("Unexpected: {other:?}"),
            })
            .collect();
        let mut with_p: Vec<String> = db
            .query(&format!(
                "MATCH (A)=[{mode_str} ?p :E+]=>(?t) RETURN STR(?t)"
            ))
            .unwrap()
            .into_rows()
            .into_iter()
            .map(|r| match r.get(0).unwrap() {
                Value::String(s) => s.to_string(),
                other => panic!("Unexpected: {other:?}"),
            })
            .collect();
        ep_only.sort();
        with_p.sort();
        assert_eq!(
            ep_only, with_p,
            "Endpoint-only parity failed for {mode_str}"
        );
    }

    // SHORTEST 1 == ANY SHORTEST and SHORTEST 1 GROUPS == ALL SHORTEST across all 4 restrictors
    for r in ["WALKS", "TRAILS", "SIMPLE", "ACYCLIC"] {
        let s1 = query_check_paths(&db, "A", &format!("SHORTEST 1 {r}"), ":E+", "A");
        let anys = query_check_paths(&db, "A", &format!("ANY SHORTEST {r}"), ":E+", "A");
        assert_eq!(s1.len(), anys.len(), "SHORTEST 1 vs ANY SHORTEST for {r}");

        let mut g1 = query_check_paths(&db, "A", &format!("SHORTEST 1 GROUPS {r}"), ":E+", "A");
        let mut alls = query_check_paths(&db, "A", &format!("ALL SHORTEST {r}"), ":E+", "A");
        g1.sort();
        alls.sort();
        assert_eq!(g1, alls, "SHORTEST 1 GROUPS vs ALL SHORTEST for {r}");
    }

    // MQL clauses:
    // a) OPTIONAL with outer NULL propagation into a nullable RPQ must NOT probe NodeId(0)!
    let opt_null = db
        .query(
            "MATCH (?x :Node) OPTIONAL { (?x)-[:NoSuch]->(?y) OPTIONAL { (?y)=[:E*]=>(?z) } } WHERE ?x == ISO RETURN ?x, ?y, ?z",
        )
        .unwrap();
    assert_eq!(opt_null.len(), 1);
    assert_eq!(opt_null.rows()[0].get(1), Some(&Value::Null));
    assert_eq!(opt_null.rows()[0].get(2), Some(&Value::Null));

    // b) WHERE EXISTS / NOT EXISTS across multiple outer rows
    let mut exists_names: Vec<String> = db
        .query("MATCH (?x :Node) WHERE EXISTS { (?x)=[ANY SHORTEST :E+]=>(C) } RETURN STR(?x)")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {other:?}"),
        })
        .collect();
    exists_names.sort();
    assert_eq!(exists_names, vec!["A", "B"]);

    let mut not_exists_acyc: Vec<String> = db
        .query("MATCH (?x :Node) WHERE NOT EXISTS { (?x)=[ACYCLIC :E+]=>(?x) } RETURN STR(?x)")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("Unexpected: {other:?}"),
        })
        .collect();
    not_exists_acyc.sort();
    assert_eq!(not_exists_acyc, vec!["A", "B", "C", "ISO"]);

    // c) LIMIT / OFFSET on path queries
    let limited = db
        .query("MATCH (A)=[SHORTEST 4 WALKS ?p :E+]=>(C) RETURN ?p LIMIT 2 OFFSET 1")
        .unwrap();
    assert_eq!(limited.len(), 2);

    // d) UNION / UNION ALL reusing `?p` in both branches
    let union_res = db
        .query(
            "MATCH (A)=[ANY SHORTEST ?p :E+]=>(B) RETURN STR(?p) UNION ALL MATCH (B)=[ANY SHORTEST ?p :E+]=>(C) RETURN STR(?p)",
        )
        .unwrap();
    assert_eq!(union_res.len(), 2);

    // e) Each UNION branch has its own variables: `?x` may be a node in one and a path in another
    let node_count = db.query("MATCH (?x :Node) RETURN ?x").unwrap().len();
    let mixed = db
        .query("MATCH (?x :Node) RETURN ?x UNION MATCH (A)=[?x :E+]=>(B) RETURN ?x")
        .unwrap();
    assert_eq!(mixed.len(), node_count + 1);
    assert!(
        mixed
            .rows()
            .iter()
            .any(|r| matches!(r.get(0), Some(Value::Path(_))))
    );
    assert!(
        mixed
            .rows()
            .iter()
            .all(|r| !matches!(r.get(0), Some(Value::Null)))
    );

    // Negative error tests: path variable collisions, duplicate path vars, invalid bounds
    for bad in [
        "MATCH (A)=[?p :E+]=>(B), (B)=[?p :E+]=>(C) RETURN ?p",
        "MATCH (A)=[?p :E+]=>(B) OPTIONAL { (B)=[?p :E+]=>(C) } RETURN ?p",
        "MATCH (A)=[?p :E+]=>(B) WHERE EXISTS { (B)=[?p :E+]=>(C) } RETURN ?p",
        "MATCH (?p :Node), (A)=[?p :E+]=>(B) RETURN ?p",
        "MATCH (A)=[?p :E+]=>(?p) RETURN ?p",
        "MATCH (A)=[?p :E+]=>(B), (?p :Node) RETURN ?p",
        "MATCH (A)-[?p :E]->(B), (A)=[?p :E+]=>(B) RETURN ?p",
        "MATCH (A)=[:E{3,2}]=>(B) RETURN 1",
        "MATCH (A)=[:E{4294967296}]=>(B) RETURN 1",
        "MATCH (A)=[:E{1,99999999}]=>(B) RETURN 1",
    ] {
        assert!(db.query(bad).is_err(), "Expected error for: {bad}");
    }
}

#[test]
fn test_path_materialization_elision_correctness() {
    // Diamond + isolated node:
    //   S -> M1 -> T
    //   S -> M2 -> T
    //   ISO (disconnected)
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("path.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();
    db.execute(
        "INSERT (S :N), (M1 :N), (M2 :N), (T :N), (ISO :N), \
         (S)-[:E]->(M1), (M1)-[:E]->(T), (S)-[:E]->(M2), (M2)-[:E]->(T)",
    )
    .unwrap();

    let single_int = |q: &str| -> i64 {
        let res = db
            .query(q)
            .unwrap_or_else(|e| panic!("Query failed: {q}: {e}"));
        assert_eq!(res.len(), 1, "Expected 1 row for: {q}");
        match res.rows()[0].get(0) {
            Some(Value::Int(i)) => *i,
            other => panic!("Expected Int for {q}, got {other:?}"),
        }
    };

    // 1. Existence-only COUNT(?p) across Enum & Check & multi-path selectors
    assert_eq!(
        single_int("MATCH (S)=[ANY SHORTEST ?p :E+]=>(?t) RETURN COUNT(?p)"),
        3
    );
    assert_eq!(
        single_int("MATCH (S)=[ALL SHORTEST ?p :E+]=>(?t) RETURN COUNT(?p)"),
        4
    );
    assert_eq!(
        single_int("MATCH (S)=[ALL SHORTEST ?p :E+]=>(T) RETURN COUNT(?p)"),
        2
    );
    assert_eq!(
        single_int("MATCH (S)=[SHORTEST 2 WALKS ?p :E+]=>(T) RETURN COUNT(?p)"),
        2
    );
    assert_eq!(
        single_int("MATCH (S)=[ALL TRAILS ?p :E+]=>(T) RETURN COUNT(?p)"),
        2
    );
    assert_eq!(
        single_int("MATCH (S)=[ANY SHORTEST ?p :E+]=>(ISO) RETURN COUNT(?p)"),
        0
    );

    // 2. COUNT(DISTINCT ?p) and COUNT(DISTINCT *) MUST still materialize distinct GraphPaths!
    //    If ?p were wrongly replaced by a constant sentinel, COUNT(DISTINCT ?p) would return 1 instead of 2.
    assert_eq!(
        single_int("MATCH (S)=[ALL SHORTEST ?p :E+]=>(T) RETURN COUNT(DISTINCT ?p)"),
        2
    );
    assert_eq!(
        single_int("MATCH (S)=[ALL SHORTEST ?p :E+]=>(?t) RETURN COUNT(DISTINCT ?p)"),
        4
    );
    assert_eq!(
        single_int("MATCH (S)=[ALL SHORTEST ?p :E+]=>(T) RETURN COUNT(DISTINCT *)"),
        2
    );

    // 3. OPTIONAL + existence-only consumers: matched => non-null, unmatched => Null!
    assert_eq!(
        single_int("MATCH (?x :N) OPTIONAL { (?x)=[ANY SHORTEST ?p :E+]=>(T) } RETURN COUNT(?p)"),
        3 // S, M1, M2 reach T; T and ISO do not
    );
    assert_eq!(
        single_int(
            "MATCH (?x :N) OPTIONAL { (?x)=[ANY SHORTEST ?p :E+]=>(T) } WHERE ?p IS NOT NULL RETURN COUNT(?x)"
        ),
        3
    );
    assert_eq!(
        single_int(
            "MATCH (?x :N) OPTIONAL { (?x)=[ANY SHORTEST ?p :E+]=>(T) } WHERE ?p IS NULL RETURN COUNT(?x)"
        ),
        2 // T and ISO
    );
    assert_eq!(
        single_int("MATCH (?x :N) OPTIONAL { (?x)=[ANY SHORTEST ?p :E+]=>(ISO) } RETURN COUNT(?p)"),
        0
    );

    // 4. LET with nullness check vs full path consumer
    assert_eq!(
        single_int(
            "MATCH (?x :N) OPTIONAL { (?x)=[ANY SHORTEST ?p :E+]=>(T) } LET ?has = (?p IS NOT NULL) WHERE ?has == true RETURN COUNT(?x)"
        ),
        3
    );

    // 5. Unused named path variable
    assert_eq!(
        single_int("MATCH (S)=[ANY SHORTEST ?unused :E+]=>(?t) RETURN COUNT(?t)"),
        3
    );

    // 6. Full consumers (RETURN ?p, STR(?p), LEN(?p), GROUP BY ?p, ORDER BY ?p) still return Value::Path
    let full = db
        .query("MATCH (S)=[ALL SHORTEST ?p :E+]=>(T) RETURN ?p, LEN(?p), STR(?p)")
        .unwrap();
    assert_eq!(full.len(), 2);
    for row in full.rows() {
        assert!(matches!(row.get(0), Some(Value::Path(p)) if p.len() == 2));
        assert_eq!(row.get(1), Some(&Value::Int(2)));
        assert!(matches!(row.get(2), Some(Value::String(s)) if s.contains("->(T)")));
    }

    let grouped = db
        .query("MATCH (S)=[ALL SHORTEST ?p :E+]=>(T) GROUP BY ?p RETURN ?p, COUNT(*)")
        .unwrap();
    assert_eq!(grouped.len(), 2);
}

#[test]
fn test_restricted_check_co_reachability_and_fallback() {
    // 1. Shortest walk violates TRAILS (L1 -> L2 <- L1), while a longer valid 3-cycle trail exists:
    //    L1 -> L2 -> L3 -> L1 (over :E), plus backtracking (:E | ^:E)+
    // 2. Multi-state DFA (:A / :B / :C) where shortest walk repeats interior node X:
    //    S -[:A]-> X -[:B]-> X -[:C]-> T (walk len 3, invalid ACYCLIC/SIMPLE)
    //    S -[:A]-> Y -[:B]-> Z -[:C]-> T (len 3 valid) and another graph where only len > walk exists:
    //    P0 -[:A]-> P1 -[:B]-> P0 -[:C]-> P2 (walk len 3 repeats P0, invalid ACYCLIC/SIMPLE!)
    //    P0 -[:A]-> P3 -[:A]-> P4 -[:B]-> P5 -[:C]-> P2 (valid ACYCLIC len 4 under :A+ / :B / :C!)
    // 3. Dead-end clique trap attached to P0 (K4) that cannot reach P2 or DEAD.
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("path.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();
    db.execute(
        "INSERT (L1 :N), (L2 :N), (L3 :N), (DEAD :N), \
         (L1)-[:E]->(L2), (L2)-[:E]->(L3), (L3)-[:E]->(L1), \
         (P0 :P), (P1 :P), (P2 :P), (P3 :P), (P4 :P), (P5 :P), \
         (P0)-[:A]->(P1), (P1)-[:B]->(P0), (P0)-[:C]->(P2), \
         (P0)-[:A]->(P3), (P3)-[:A]->(P4), (P4)-[:B]->(P5), (P5)-[:C]->(P2), \
         (T1 :Trap), (T2 :Trap), (T3 :Trap), (T4 :Trap), \
         (P0)-[:A]->(T1), (T1)-[:A]->(T2), (T2)-[:A]->(T3), (T3)-[:A]->(T4), \
         (T4)-[:A]->(T1), (T1)-[:A]->(T3), (T2)-[:A]->(T4), (T3)-[:A]->(T1)",
    )
    .unwrap();

    // (a) ANY TRAILS on (:E | ^:E)+ from L1 to L1:
    //     Shortest walk is len-2 backtrack L1->L2<-L1 (NOT a trail!), so Stage 2 MUST fall back
    //     to Stage 3 and find a len-3 cycle trail (L1->L2->L3->L1 or reverse).
    let trail_res = db
        .query("MATCH (L1)=[ANY TRAILS ?p (:E | ^:E)+]=>(L1) RETURN LEN(?p), STR(?p)")
        .unwrap();
    assert_eq!(trail_res.len(), 1);
    assert_eq!(trail_res.rows()[0].get(0), Some(&Value::Int(3)));

    // (b) ANY ACYCLIC / ANY SIMPLE on (:A+ / :B / :C) from P0 to P2:
    //     Shortest walk is len 3 (P0->P1->P0->P2, repeats P0!), invalid for both ACYCLIC & SIMPLE.
    //     Must fall back to Stage 3, prune the cyclic trap K4, and find the len-4 acyclic path!
    for mode in [
        "ANY ACYCLIC",
        "ANY SIMPLE",
        "ALL SHORTEST ACYCLIC",
        "ALL SHORTEST SIMPLE",
    ] {
        let q = format!("MATCH (P0)=[{mode} ?p :A+ / :B / :C]=>(P2) RETURN LEN(?p), STR(?p)");
        let res = db.query(&q).unwrap();
        assert_eq!(res.len(), 1, "Expected 1 path for {mode}");
        assert_eq!(
            res.rows()[0].get(0),
            Some(&Value::Int(4)),
            "Expected len 4 for {mode}"
        );
        assert_eq!(
            res.rows()[0].get(1),
            Some(&Value::string(
                "(P0)-[:A]->(P3)-[:A]->(P4)-[:B]->(P5)-[:C]->(P2)"
            ))
        );
    }

    // (c) Unreachable bounded restricted checks into DEAD (even with cyclic trap K4 attached!)
    for mode in [
        "ANY SIMPLE",
        "ALL TRAILS",
        "ANY ACYCLIC",
        "ALL SHORTEST TRAILS",
    ] {
        let q = format!("MATCH (P0)=[{mode} ?p :A{{1,8}}]=>(DEAD) RETURN COUNT(?p)");
        let res = db.query(&q).unwrap();
        assert_eq!(res.rows()[0].get(0), Some(&Value::Int(0)));
    }

    // (d) Repeated probes via join (exercises RestrictedBfsCheck::begin() scratch buffer resets)
    let join_res = db
        .query("MATCH (?s :N), (?t :N), (?s)=[ANY ACYCLIC ?p :E+]=>(?t) RETURN COUNT(?p)")
        .unwrap();
    // Among {L1, L2, L3, DEAD}: each of L1,L2,L3 reaches the other 2 => 6 ordered pairs; DEAD reaches 0.
    assert_eq!(join_res.rows()[0].get(0), Some(&Value::Int(6)));
}

#[test]
fn test_csr_cache_lazy_promotion_and_acid_invalidation() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("path.db"),
        DatabaseConfig::default().with_buffer_pool_mb(8),
    )
    .unwrap();

    // Create a 120-node component N0..N119 with ~720 :Knows edges (incl. parallel edges on N0->N1)
    // plus an isolated node U0.
    let mut parts = Vec::new();
    for i in 0..120 {
        parts.push(format!("(N{i} :Person)"));
    }
    parts.push("(U0 :Isolated)".to_string());
    for i in 0..120 {
        for step in [1, 2, 3, 5, 7, 11] {
            let dst = (i + step) % 120;
            parts.push(format!("(N{i})-[:Knows]->(N{dst})"));
        }
    }
    // Add 3 parallel edges N0 -> N1 to verify DISTINCT_NODE dedup & ALL SHORTEST preservation on CSR.
    parts.push("(N0)-[:Knows]->(N1)".to_string());
    parts.push("(N0)-[:Knows]->(N1)".to_string());
    db.execute(&format!("INSERT {}", parts.join(", "))).unwrap();

    let csr_cache = &db.catalog().csr_cache;
    assert_eq!(csr_cache.cached_count(), 0);

    // 1. Cold tiny 1-hop Check must NOT trigger eager CSR build.
    let short_check = db
        .query("MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(N1) RETURN COUNT(?p)")
        .unwrap();
    assert_eq!(short_check.rows()[0].get(0), Some(&Value::Int(1)));
    assert_eq!(
        csr_cache.cached_count(),
        0,
        "Short cold check should stay on B+Tree without eagerly building CSR"
    );

    // 2. Full Enum crosses heat threshold (>= 512 edges) and promotes (:Knows, fwd) to CSR.
    for _ in 0..2 {
        let enum_res = db
            .query("MATCH (N0)=[ANY SHORTEST :Knows+]=>(?t) RETURN COUNT(?t)")
            .unwrap();
        assert_eq!(enum_res.rows()[0].get(0), Some(&Value::Int(120)));
    }
    assert!(
        csr_cache.cached_count() >= 1 && csr_cache.memory_bytes() > 0,
        "Expected CSR cache to populate after full label traversal"
    );

    // 3. Parallel edges & lazy LIMIT work identically on CSR.
    let par_res = db
        .query("MATCH (N0)=[ALL SHORTEST ?p :Knows+]=>(N1) RETURN COUNT(?p)")
        .unwrap();
    assert_eq!(par_res.rows()[0].get(0), Some(&Value::Int(3)));

    let lim_res = db
        .query("MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(?t) RETURN ?t LIMIT 5")
        .unwrap();
    assert_eq!(lim_res.len(), 5);

    // 4. Unreachable Check warms up CSR, then INSERT inside uncommitted WriteTransaction MUST be visible.
    let disconn_before = db
        .query("MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(U0) RETURN COUNT(?p)")
        .unwrap();
    assert_eq!(disconn_before.rows()[0].get(0), Some(&Value::Int(0)));

    {
        let mut tx = db.begin_write().unwrap();
        tx.execute("INSERT (N0)-[:Knows]->(U0)").unwrap();
        let inside_tx = tx
            .query("MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(U0) RETURN COUNT(?p)")
            .unwrap();
        assert_eq!(inside_tx.rows()[0].get(0), Some(&Value::Int(1)));
        // Rollback MUST invalidate and clear any cached CSR built inside the tx.
        tx.rollback().unwrap();
    }
    assert_eq!(csr_cache.cached_count(), 0);
    let after_rollback = db
        .query("MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(U0) RETURN COUNT(?p)")
        .unwrap();
    assert_eq!(after_rollback.rows()[0].get(0), Some(&Value::Int(0)));

    // 5. Committed INSERT -> warm CSR -> DELETE edge -> must immediately see 0!
    db.execute("INSERT (N0)-[:Knows]->(U0)").unwrap();
    for _ in 0..2 {
        let enum_res = db
            .query("MATCH (N0)=[ANY SHORTEST :Knows+]=>(?t) RETURN COUNT(?t)")
            .unwrap();
        assert_eq!(enum_res.rows()[0].get(0), Some(&Value::Int(121)));
    }
    assert!(csr_cache.cached_count() >= 1);

    db.execute("MATCH (N0)-[?e :Knows]->(U0) DELETE ?e")
        .unwrap();
    let after_delete = db
        .query("MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(U0) RETURN COUNT(?p)")
        .unwrap();
    assert_eq!(after_delete.rows()[0].get(0), Some(&Value::Int(0)));

    // 6. Committed INSERT via bridge node B -> DETACH DELETE B -> must immediately see 0!
    db.execute("INSERT (B_TMP :Bridge), (N0)-[:Knows]->(B_TMP), (B_TMP)-[:Knows]->(U0)")
        .unwrap();
    for _ in 0..2 {
        let via_bridge = db
            .query("MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(U0) RETURN COUNT(?p)")
            .unwrap();
        assert_eq!(via_bridge.rows()[0].get(0), Some(&Value::Int(1)));
    }
    db.execute("MATCH (?b :Bridge) DETACH DELETE ?b").unwrap();
    let after_detach = db
        .query("MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(U0) RETURN COUNT(?p)")
        .unwrap();
    assert_eq!(after_detach.rows()[0].get(0), Some(&Value::Int(0)));
}

#[test]
fn test_ms_bfs_join_and_unfixed_correctness() {
    // 140 nodes (> 2 full 64-wide MS-BFS batches!) across two components + isolated nodes +
    // duplicate lhs sources via two groups pointing to the same starting node.
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("path.db"),
        DatabaseConfig::default().with_buffer_pool_mb(8),
    )
    .unwrap();

    let mut parts = Vec::new();
    // 70-node cyclic ring R0..R69 (:Src + :E) + alternating (:A / :B)
    for i in 0..70 {
        parts.push(format!("(R{i} :Src :Ring)"));
    }
    // 70-node DAG chain D0..D69 (:Src + :E) + 2 isolated nodes ISO0, ISO1
    for i in 0..70 {
        parts.push(format!("(D{i} :Src :Dag)"));
    }
    parts.push("(ISO0 :Src :Iso)".to_string());
    parts.push("(ISO1 :Iso)".to_string());
    parts.push("(G1 :Grp)".to_string());
    parts.push("(G2 :Grp)".to_string());
    // Both G1 and G2 point to the same D0 and R0 -> tests duplicate lhs source multiplicity!
    parts.push("(G1)-[:Has]->(D0)".to_string());
    parts.push("(G2)-[:Has]->(D0)".to_string());
    parts.push("(G1)-[:Has]->(R0)".to_string());
    parts.push("(G2)-[:Has]->(R0)".to_string());

    for i in 0..70 {
        let next = (i + 1) % 70;
        let skip = (i + 7) % 70;
        parts.push(format!("(R{i})-[:E]->(R{next})"));
        parts.push(format!("(R{i})-[:E]->(R{skip})"));
        if i % 2 == 0 {
            parts.push(format!("(R{i})-[:A]->(R{next})"));
        } else {
            parts.push(format!("(R{i})-[:B]->(R{next})"));
        }
    }
    for i in 0..69 {
        parts.push(format!("(D{i})-[:E]->(D{})", i + 1));
    }
    // Rare target edge for testing reverse UnfixedMsBfs direction selection
    parts.push("(D69)-[:Rare]->(ISO1)".to_string());
    db.execute(&format!("INSERT {}", parts.join(", "))).unwrap();

    let pair_set = |q: &str| -> BTreeSet<(String, String)> {
        db.query(q)
            .unwrap_or_else(|e| panic!("Query failed: {q}: {e}"))
            .into_rows()
            .into_iter()
            .map(|r| {
                let a = match r.get(0).unwrap() {
                    Value::String(s) => s.to_string(),
                    other => panic!("Expected string col 0: {other:?}"),
                };
                let b = match r.get(1).unwrap() {
                    Value::String(s) => s.to_string(),
                    other => panic!("Expected string col 1: {other:?}"),
                };
                (a, b)
            })
            .collect()
    };

    // 1. Differential exactness: MS-BFS (no ?p) vs Path-materializing reference (STR(?p))
    //    across >2 full 64-wide batches, covering :E+, :E*, :E{1,3} (multi-final), (:A/:B)+,
    //    reverse-directed (:E+ / :Rare), both Unfixed and Multi-Source Join!
    for (ms_q, ref_q, expect_explain_sub) in [
        (
            "MATCH (?a :Src), (?a)=[ANY SHORTEST :E+]=>(?b) RETURN STR(?a), STR(?b)",
            "MATCH (?a :Src), (?a)=[ANY SHORTEST ?p :E+]=>(?b) RETURN STR(?a), STR(?b), STR(?p)",
            "PathBfsEnumMsJoin",
        ),
        (
            "MATCH (?a :Src), (?a)=[ANY SHORTEST :E*]=>(?b) RETURN STR(?a), STR(?b)",
            "MATCH (?a :Src), (?a)=[ANY SHORTEST ?p :E*]=>(?b) RETURN STR(?a), STR(?b), STR(?p)",
            "PathBfsEnumMsJoin",
        ),
        (
            "MATCH (?a :Src), (?a)=[ANY SHORTEST :E{1,3}]=>(?b) RETURN STR(?a), STR(?b)",
            "MATCH (?a :Src), (?a)=[ANY SHORTEST ?p :E{1,3}]=>(?b) RETURN STR(?a), STR(?b), STR(?p)",
            "PathBfsEnum",
        ),
        (
            "MATCH (?a :Ring), (?a)=[ANY SHORTEST (:A / :B)+]=>(?b) RETURN STR(?a), STR(?b)",
            "MATCH (?a :Ring), (?a)=[ANY SHORTEST ?p (:A / :B)+]=>(?b) RETURN STR(?a), STR(?b), STR(?p)",
            "PathBfsEnumMsJoin",
        ),
        (
            "MATCH (?b :Iso), (?a)=[ANY SHORTEST :E+ / :Rare]=>(?b) RETURN STR(?a), STR(?b)",
            "MATCH (?b :Iso), (?a)=[ANY SHORTEST ?p :E+ / :Rare]=>(?b) RETURN STR(?a), STR(?b), STR(?p)",
            "PathBfsEnumMsJoin",
        ),
        (
            "MATCH (?a)=[ANY SHORTEST :E+]=>(?b) RETURN STR(?a), STR(?b)",
            "MATCH (?a)=[ANY SHORTEST ?p :E+]=>(?b) RETURN STR(?a), STR(?b), STR(?p)",
            "ms-bfs",
        ),
        (
            "MATCH (?a)=[ANY SHORTEST :E*]=>(?b) RETURN STR(?a), STR(?b)",
            "MATCH (?a)=[ANY SHORTEST ?p :E*]=>(?b) RETURN STR(?a), STR(?b), STR(?p)",
            "ms-bfs",
        ),
        (
            "MATCH (?a)=[ANY SHORTEST :E{1,3}]=>(?b) RETURN STR(?a), STR(?b)",
            "MATCH (?a)=[ANY SHORTEST ?p :E{1,3}]=>(?b) RETURN STR(?a), STR(?b), STR(?p)",
            "UnfixedComposite",
        ),
        (
            "MATCH (?a)=[ANY SHORTEST :E+ / :Rare]=>(?b) RETURN STR(?a), STR(?b)",
            "MATCH (?a)=[ANY SHORTEST ?p :E+ / :Rare]=>(?b) RETURN STR(?a), STR(?b), STR(?p)",
            "ms-bfs",
        ),
    ] {
        let exp = db.explain(ms_q, false).unwrap().to_string();
        assert!(
            exp.contains(expect_explain_sub),
            "Expected '{expect_explain_sub}' in EXPLAIN for {ms_q}:\n{exp}"
        );
        let ms_rows = db.query(ms_q).unwrap().len();
        let ref_rows = db.query(ref_q).unwrap().len();
        assert_eq!(ms_rows, ref_rows, "Row count mismatch for {ms_q}");
        assert_eq!(
            pair_set(ms_q),
            pair_set(ref_q),
            "Pair set mismatch for {ms_q}"
        );
    }

    // 2. Duplicate lhs sources (G1->D0, G2->D0, G1->R0, G2->R0) preserve exact multiplicity & lhs vars
    let dup_ms = db
        .query("MATCH (?g :Grp)-[:Has]->(?a), (?a)=[ANY SHORTEST :E{1,4}]=>(?b) RETURN STR(?g), STR(?a), STR(?b)")
        .unwrap();
    let dup_ref = db
        .query("MATCH (?g :Grp)-[:Has]->(?a), (?a)=[ANY SHORTEST ?p :E{1,4}]=>(?b) RETURN STR(?g), STR(?a), STR(?b), STR(?p)")
        .unwrap();
    assert_eq!(dup_ms.len(), dup_ref.len());
    let to_triples = |res: tucodb::QueryResult| -> BTreeSet<(String, String, String)> {
        res.into_rows()
            .into_iter()
            .map(|r| {
                (
                    format!("{}", r.get(0).unwrap()),
                    format!("{}", r.get(1).unwrap()),
                    format!("{}", r.get(2).unwrap()),
                )
            })
            .collect()
    };
    assert_eq!(to_triples(dup_ms), to_triples(dup_ref));

    // 3. Lazy LIMIT works cleanly on MsBfsJoinId and UnfixedMsBfs
    let lim_join = db
        .query("MATCH (?a :Src), (?a)=[ANY SHORTEST :E+]=>(?b) RETURN ?a, ?b LIMIT 5")
        .unwrap();
    assert_eq!(lim_join.len(), 5);
    let lim_unfixed = db
        .query("MATCH (?a)=[ANY SHORTEST :E+]=>(?b) RETURN ?a, ?b LIMIT 5")
        .unwrap();
    assert_eq!(lim_unfixed.len(), 5);
}

#[test]
fn test_opt10_degree_flip_1hop_and_wide_alt_fusion() {
    use tucodb::query::context::ExecutionContext;
    use tucodb::query::executor::binding_id_iter::BindingIdIter;
    use tucodb::query::executor::binding_id_iter::paths::{
        AnyWalksBfsEnum, PathIndexProvider, RpqDfa,
    };
    use tucodb::query::logical::path::PathExpr;
    use tucodb::query::logical::pattern::VarOr;
    use tucodb::query::var::{Var, VarType};

    let dir = tempfile::tempdir().unwrap();
    let db = Database::create_with_config(
        dir.path().join("opt10.db"),
        DatabaseConfig::default().with_buffer_pool_mb(16),
    )
    .unwrap();

    // 1. Hub-to-hub 1-hop & 2-hop subgraph (degree 80 > 64 threshold on both ends)
    let mut parts = vec![
        "(H_out)".to_string(),
        "(H_in)".to_string(),
        "(H_in2)".to_string(),
        "(H_dead)".to_string(),
        "(Bridge)".to_string(),
    ];
    for i in 0..80 {
        parts.push(format!("(O{i})"));
        parts.push(format!("(I{i})"));
        parts.push(format!("(H_out)-[:Hub]->(O{i})"));
        parts.push(format!("(I{i})-[:Hub]->(H_in)"));
        parts.push(format!("(I{i})-[:Hub]->(H_in2)"));
        parts.push(format!("(I{i})-[:Hub]->(H_dead)"));
    }
    // Direct 1-hop between H_out and H_in
    parts.push("(H_out)-[:Hub]->(H_in)".to_string());
    // 2-hop only between H_out and H_in2 (no direct 1-hop edge!)
    parts.push("(H_out)-[:Hub]->(Bridge)".to_string());
    parts.push("(Bridge)-[:Hub]->(H_in2)".to_string());
    // Secondary label for general-DFA alternation (:Hub | :Alt)+
    parts.push("(H_out)-[:Alt]->(O0)".to_string());
    parts.push("(I0)-[:Alt]->(H_in)".to_string());

    // 2. Dynamic degree-aware flip subgraph for RestrictedBfsCheck:
    //    H0 has 80 outgoing :Knows edges; T has in-degree 2.
    parts.push("(H0)".to_string());
    parts.push("(M1)".to_string());
    parts.push("(M2)".to_string());
    parts.push("(N1)".to_string());
    parts.push("(N2)".to_string());
    parts.push("(P1)".to_string());
    parts.push("(P2)".to_string());
    parts.push("(P3)".to_string());
    parts.push("(T)".to_string());
    for i in 0..80 {
        parts.push(format!("(S{i})"));
        parts.push(format!("(H0)-[:Knows]->(S{i})"));
    }
    // Two shortest 3-hop paths + one 4-hop path + a back-edge cycle M1 -> H0
    parts.push("(H0)-[:Knows]->(M1)".to_string());
    parts.push("(M1)-[:Knows]->(H0)".to_string());
    parts.push("(M1)-[:Knows]->(M2)".to_string());
    parts.push("(M2)-[:Knows]->(T)".to_string());
    parts.push("(H0)-[:Knows]->(N1)".to_string());
    parts.push("(N1)-[:Knows]->(N2)".to_string());
    parts.push("(N2)-[:Knows]->(T)".to_string());
    parts.push("(H0)-[:Knows]->(P1)".to_string());
    parts.push("(P1)-[:Knows]->(P2)".to_string());
    parts.push("(P2)-[:Knows]->(P3)".to_string());
    parts.push("(P3)-[:Knows]->(T)".to_string());

    // Asymmetric 3-step sequence (:A / :B / :C) from high-degree H0 (80 :A edges) to degree-1 T_seq
    parts.push("(X1)".to_string());
    parts.push("(Y1)".to_string());
    parts.push("(T_seq)".to_string());
    for i in 0..80 {
        parts.push(format!("(H0)-[:A]->(S{i})"));
    }
    parts.push("(H0)-[:A]->(X1)".to_string());
    parts.push("(X1)-[:B]->(Y1)".to_string());
    parts.push("(Y1)-[:C]->(T_seq)".to_string());

    // 3. Wide-alternation subgraph: 80 nodes with 5 labels :L0..:L4 + :Noise edges
    for i in 0..80 {
        parts.push(format!("(W{i})"));
    }
    for i in 0..79 {
        let lbl = i % 5;
        parts.push(format!("(W{i})-[:L{lbl}]->(W{})", i + 1));
        if i + 3 < 80 {
            let lbl2 = (i + 2) % 5;
            parts.push(format!("(W{i})-[:L{lbl2}]->(W{})", i + 3));
        }
        parts.push(format!("(W{i})-[:Noise]->(W{})", (i + 11) % 80));
    }

    db.execute(&format!("INSERT {}", parts.join(", "))).unwrap();

    let val_to_str = |v: &Value| -> String {
        match v {
            Value::String(s) => s.to_string(),
            other => format!("{other}"),
        }
    };
    let single_str = |q: &str| -> Option<String> {
        let rows = db
            .query(q)
            .unwrap_or_else(|e| panic!("Query failed: {q}: {e}"))
            .into_rows();
        rows.first().map(|r| val_to_str(r.get(0).unwrap()))
    };
    let str_set = |q: &str| -> BTreeSet<String> {
        db.query(q)
            .unwrap_or_else(|e| panic!("Query failed: {q}: {e}"))
            .into_rows()
            .into_iter()
            .map(|r| val_to_str(r.get(0).unwrap()))
            .collect()
    };

    // --- 1. Hub-to-hub 1-hop short-circuit (run twice to exercise cold B+Tree and warm CSR) ---
    for _pass in 0..2 {
        assert_eq!(
            single_str("MATCH (H_out)=[ANY SHORTEST ?p :Hub+]=>(H_in) RETURN STR(?p)").as_deref(),
            Some("(H_out)-[:Hub]->(H_in)")
        );
        assert_eq!(
            single_str("MATCH (H_out)=[ANY SHORTEST ?p :Hub+]=>(H_in) RETURN COUNT(?p)").as_deref(),
            Some("1")
        );
        assert_eq!(
            single_str("MATCH (H_in)=[ANY SHORTEST ?p ^:Hub+]=>(H_out) RETURN STR(?p)").as_deref(),
            Some("(H_in)<-[:Hub]-(H_out)")
        );
        assert_eq!(
            single_str("MATCH (H_out)=[ANY SHORTEST ?p (:Hub | :Alt)+]=>(H_in) RETURN STR(?p)")
                .as_deref(),
            Some("(H_out)-[:Hub]->(H_in)")
        );
        assert_eq!(
            single_str("MATCH (H_out)=[ANY SHORTEST ?p (:Hub | :Alt)+]=>(H_in) RETURN COUNT(?p)")
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            single_str("MATCH (H_out)=[ANY SHORTEST ACYCLIC ?p :Hub+]=>(H_in) RETURN STR(?p)")
                .as_deref(),
            Some("(H_out)-[:Hub]->(H_in)")
        );
        assert_eq!(
            single_str("MATCH (H_out)=[ANY TRAILS ?p :Hub+]=>(H_in) RETURN STR(?p)").as_deref(),
            Some("(H_out)-[:Hub]->(H_in)")
        );
        // 2-hop hub-to-hub (direct probe returns None, falls back to BFS cleanly)
        assert_eq!(
            single_str("MATCH (H_out)=[ANY SHORTEST ?p :Hub+]=>(H_in2) RETURN STR(?p)").as_deref(),
            Some("(H_out)-[:Hub]->(Bridge)-[:Hub]->(H_in2)")
        );
        assert_eq!(
            single_str("MATCH (H_out)=[ANY SHORTEST ACYCLIC ?p :Hub+]=>(H_in2) RETURN STR(?p)")
                .as_deref(),
            Some("(H_out)-[:Hub]->(Bridge)-[:Hub]->(H_in2)")
        );
        // Unreachable hub-to-hub
        assert_eq!(
            single_str("MATCH (H_out)=[ANY SHORTEST ?p :Hub+]=>(H_dead) RETURN STR(?p)"),
            None
        );
    }

    // --- 2. Dynamic degree-aware direction flip in RestrictedBfsCheck ---
    let expected_shortest_3: BTreeSet<String> = [
        "(H0)-[:Knows]->(M1)-[:Knows]->(M2)-[:Knows]->(T)".to_string(),
        "(H0)-[:Knows]->(N1)-[:Knows]->(N2)-[:Knows]->(T)".to_string(),
    ]
    .into_iter()
    .collect();
    let expected_all_acyclic: BTreeSet<String> = [
        "(H0)-[:Knows]->(M1)-[:Knows]->(M2)-[:Knows]->(T)".to_string(),
        "(H0)-[:Knows]->(N1)-[:Knows]->(N2)-[:Knows]->(T)".to_string(),
        "(H0)-[:Knows]->(P1)-[:Knows]->(P2)-[:Knows]->(P3)-[:Knows]->(T)".to_string(),
    ]
    .into_iter()
    .collect();

    for _pass in 0..2 {
        assert_eq!(
            str_set("MATCH (H0)=[ALL SHORTEST ACYCLIC ?p :Knows+]=>(T) RETURN STR(?p)"),
            expected_shortest_3
        );
        assert_eq!(
            str_set("MATCH (H0)=[ALL SHORTEST SIMPLE ?p :Knows+]=>(T) RETURN STR(?p)"),
            expected_shortest_3
        );
        assert_eq!(
            str_set("MATCH (H0)=[ALL SHORTEST TRAILS ?p :Knows+]=>(T) RETURN STR(?p)"),
            expected_shortest_3
        );
        assert_eq!(
            str_set("MATCH (H0)=[ALL ACYCLIC ?p :Knows+]=>(T) RETURN STR(?p)"),
            expected_all_acyclic
        );
        // Asymmetric sequence (:A / :B / :C) with dynamic flip verifies canonical edge order
        assert_eq!(
            single_str("MATCH (H0)=[ALL SHORTEST ACYCLIC ?p :A / :B / :C]=>(T_seq) RETURN STR(?p)")
                .as_deref(),
            Some("(H0)-[:A]->(X1)-[:B]->(Y1)-[:C]->(T_seq)")
        );
        assert_eq!(
            single_str(
                "MATCH (T_seq)=[ALL SHORTEST ACYCLIC ?p ^:C / ^:B / ^:A]=>(H0) RETURN STR(?p)"
            )
            .as_deref(),
            Some("(T_seq)<-[:C]-(Y1)<-[:B]-(X1)<-[:A]-(H0)")
        );
    }

    // --- 3. Cold B+Tree wide-alternation fusion (forward, inverse, with & without path, LIMIT) ---
    let expected_w: BTreeSet<String> = (1..80).map(|i| format!("W{i}")).collect();
    assert_eq!(
        str_set("MATCH (W0)=[ANY SHORTEST (:L0|:L1|:L2|:L3|:L4)+]=>(?t) RETURN STR(?t)"),
        expected_w
    );
    let expected_w_rev: BTreeSet<String> = (0..79).map(|i| format!("W{i}")).collect();
    assert_eq!(
        str_set("MATCH (W79)=[ANY SHORTEST (^:L0|^:L1|^:L2|^:L3|^:L4)+]=>(?t) RETURN STR(?t)"),
        expected_w_rev
    );
    // With path materialization and lazy LIMIT
    let with_paths = db
        .query("MATCH (W0)=[ANY SHORTEST ?p (:L0|:L1|:L2|:L3|:L4)+]=>(?t) RETURN STR(?t), STR(?p)")
        .unwrap();
    assert_eq!(with_paths.len(), 79);
    let limited = db
        .query("MATCH (W0)=[ANY SHORTEST ?p (:L0|:L1|:L2|:L3|:L4)+]=>(?t) RETURN STR(?t), STR(?p) LIMIT 5")
        .unwrap();
    assert_eq!(limited.len(), 5);

    // Direct cold B+Tree (`without_csr`) vs CSR parity on `AnyWalksBfsEnum`
    let catalog = db.catalog().clone();
    let w0_id = catalog.get_node("W0").unwrap().unwrap();
    let dfa_wide = RpqDfa::compile(
        &PathExpr::Repeat {
            inner: Box::new(PathExpr::Alt(
                (0..5)
                    .map(|i| PathExpr::Label {
                        label: format!("L{i}"),
                        inverse: false,
                    })
                    .collect(),
            )),
            min: 1,
            max: None,
        },
        &catalog,
    )
    .unwrap();
    let run_enum = |use_csr: bool| -> BTreeSet<u64> {
        let prov = if use_csr {
            PathIndexProvider::new(catalog.clone())
        } else {
            PathIndexProvider::without_csr(catalog.clone())
        };
        let end_var = Var::new(0, "?t", VarType::Node, 0);
        let mut it = AnyWalksBfsEnum::<false, false>::new(
            prov,
            dfa_wide.clone(),
            VarOr::Term(w0_id),
            end_var.clone(),
            None,
            false,
            "wide_test".into(),
            None,
        );
        let mut ctx = ExecutionContext::new(catalog.clone(), 16, 1);
        it.begin(&mut ctx).unwrap();
        let mut out = BTreeSet::new();
        while it.next(&mut ctx).unwrap() {
            out.insert(ctx.binding_id.read6(end_var.binding_id_pos));
        }
        out
    };
    let bpt_set = run_enum(false);
    let csr_set = run_enum(true);
    assert_eq!(bpt_set.len(), 79);
    assert_eq!(bpt_set, csr_set);
}

#[test]
fn test_rpq_wildcard_edge_label_and_edge_inclusive_formatting() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("wildcard.db");
    let db =
        Database::create_with_config(&db_path, DatabaseConfig::default().with_buffer_pool_mb(4))
            .unwrap();

    db.execute(
        r#"INSERT
            (A :Node), (B :Node), (C :Node), (D :Node), (E :Node),
            (A)-[:Knows]->(B),
            (B)-[:Follows]->(C),
            (D)-[:Mentors]->(C),
            (C)-[:Likes]->(E)"#,
    )
    .unwrap();

    let as_str = |v: &Value| -> String {
        match v {
            Value::String(s) => s.to_string(),
            other => panic!("expected Value::String, got {:?}", other),
        }
    };

    // 1. Single-hop wildcard `:_`
    let hop1: Vec<String> = db
        .query("MATCH (A)=[:_]=>(?t) RETURN STR(?t) ORDER BY STR(?t)")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| as_str(r.get(0).unwrap()))
        .collect();
    assert_eq!(hop1, vec!["B"]);

    // 2. Transitive forward wildcard `:_+` traverses :Knows -> :Follows -> :Likes
    let fwd: Vec<(String, String)> = db
        .query("MATCH (A)=[ANY SHORTEST ?p :_+]=>(?t) RETURN STR(?t), STR(?p) ORDER BY STR(?t)")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| (as_str(r.get(0).unwrap()), as_str(r.get(1).unwrap())))
        .collect();
    assert_eq!(
        fwd,
        vec![
            ("B".to_string(), "(A)-[:Knows]->(B)".to_string()),
            (
                "C".to_string(),
                "(A)-[:Knows]->(B)-[:Follows]->(C)".to_string()
            ),
            (
                "E".to_string(),
                "(A)-[:Knows]->(B)-[:Follows]->(C)-[:Likes]->(E)".to_string()
            ),
        ]
    );

    // 3. Inverse wildcard `^:_` and undirected shortest path `(:_ | ^:_)+` reaches D via C <-[:Mentors]- D
    let inv: Vec<String> = db
        .query("MATCH (C)=[^:_]=>(?t) RETURN STR(?t) ORDER BY STR(?t)")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| as_str(r.get(0).unwrap()))
        .collect();
    assert_eq!(inv, vec!["B", "D"]);

    let undir = db
        .query("MATCH (A)=[ANY SHORTEST ?p (:_ | ^:_)+]=>(D) RETURN STR(?p), STR(?p, false), STR(?p, true)")
        .unwrap();
    assert_eq!(undir.len(), 1);
    let p_plain = as_str(undir.rows()[0].get(0).unwrap());
    let p_false = as_str(undir.rows()[0].get(1).unwrap());
    let p_edges = as_str(undir.rows()[0].get(2).unwrap());
    assert_eq!(p_plain, "(A)-[:Knows]->(B)-[:Follows]->(C)<-[:Mentors]-(D)");
    assert_eq!(p_false, p_plain);
    assert_eq!(
        p_edges,
        "(A)-[_e0 :Knows]->(B)-[_e1 :Follows]->(C)<-[_e2 :Mentors]-(D)"
    );

    // 4. Rust API `GraphPath::format_with_catalog_edges` matches `STR(?p, true)`
    let raw_p = db
        .query("MATCH (A)=[ANY SHORTEST ?p (:_ | ^:_)+]=>(D) RETURN ?p")
        .unwrap();
    let Value::Path(gp) = raw_p.rows()[0].get(0).unwrap() else {
        panic!("expected Value::Path");
    };
    assert_eq!(gp.format_with_catalog(db.catalog()), p_plain);
    assert_eq!(gp.format_with_catalog_edges(db.catalog()), p_edges);

    // `:*` is rejected (only `:_` is the wildcard, avoiding confusion with Kleene `*`)
    assert!(db.query("MATCH (A)=[:*]=>(?t) RETURN ?t").is_err());

    // 5. CLI `--path-edges` flag outputs edge IDs in CSV mode
    drop(db);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_tucodb"))
        .args([
            "query",
            "--csv",
            "--path-edges",
            db_path.to_str().unwrap(),
            "MATCH (A)=[ANY SHORTEST ?p (:_ | ^:_)+]=>(D) RETURN ?p",
        ])
        .output()
        .expect("failed to run tucodb query --path-edges");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines, vec!["?p", &p_edges]);

    // 6. Empty-edges graph: `:_` matches nothing, `:_*` matches 0-hop self path
    let dir2 = TempDir::new().unwrap();
    let db_empty = Database::create(dir2.path().join("no_edges.db")).unwrap();
    db_empty.execute("INSERT (X :Node)").unwrap();
    assert_eq!(
        db_empty
            .query("MATCH (X)=[:_]=>(?t) RETURN ?t")
            .unwrap()
            .len(),
        0
    );
    let zero_hop = db_empty
        .query("MATCH (X)=[:_*]=>(?t) RETURN STR(?t)")
        .unwrap();
    assert_eq!(zero_hop.len(), 1);
    assert_eq!(as_str(zero_hop.rows()[0].get(0).unwrap()), "X");
}
