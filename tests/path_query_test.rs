use std::collections::BTreeSet;

use tempfile::TempDir;

use hupaludb::{Database, DatabaseConfig, Value};

fn create_graph_db() -> (TempDir, Database) {
    let tmp = TempDir::new().unwrap();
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
        tmp.path(),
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
        tmp.path(),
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
        vec![
            "(A)-[:E]->(B)-[:E]->(A)",
            "(A)-[:E]->(C)-[:E]->(A)",
        ]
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
    let enum_simple_to_a = paths_of(
        "MATCH (A)=[ALL SIMPLE ?p :E+]=>(?t) WHERE ?t == A RETURN STR(?p)",
    );
    assert_eq!(
        enum_simple_to_a,
        vec!["(A)-[:E]->(B)-[:E]->(A)", "(A)-[:E]->(C)-[:E]->(A)"]
    );

    let enum_acyclic_to_a = paths_of(
        "MATCH (A)=[ACYCLIC ?p :E+]=>(?t) WHERE ?t == A RETURN STR(?p)",
    );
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
        tmp.path(),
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
    assert_eq!(lens_of("MATCH (S)=[SHORTEST 1 WALKS ?p :E+]=>(T) RETURN ?p"), vec![1]);
    assert_eq!(lens_of("MATCH (S)=[SHORTEST 2 WALKS ?p :E+]=>(T) RETURN ?p"), vec![1, 2]);
    assert_eq!(lens_of("MATCH (S)=[SHORTEST 3 WALKS ?p :E+]=>(T) RETURN ?p"), vec![1, 2, 2]);
    assert_eq!(lens_of("MATCH (S)=[SHORTEST 4 WALK ?p :E+]=>(T) RETURN ?p"), vec![1, 2, 2, 3]);
    assert_eq!(lens_of("MATCH (S)=[SHORTEST 5 WALKS ?p :E+]=>(T) RETURN ?p"), vec![1, 2, 2, 3, 3]);

    // Groups Check mode:
    assert_eq!(lens_of("MATCH (S)=[SHORTEST 1 GROUPS WALKS ?p :E+]=>(T) RETURN ?p"), vec![1]);
    assert_eq!(lens_of("MATCH (S)=[SHORTEST 2 GROUPS WALKS ?p :E+]=>(T) RETURN ?p"), vec![1, 2, 2]);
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
            assert_eq!(
                actual_set, oracle_set,
                "[{label_ctx}] ALL mismatch"
            );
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
            let expected_lens: Vec<usize> =
                oracle.iter().take(expected_count).map(|(l, _)| *l).collect();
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
        tmp.path(),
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
        OracleEdge { id: 0, from: "L1", label: "L", to: "L2" },
        OracleEdge { id: 1, from: "L2", label: "L", to: "L3" },
        OracleEdge { id: 2, from: "L3", label: "L", to: "L4" },
        OracleEdge { id: 3, from: "L4", label: "L", to: "L5" },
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
                    let graph = OracleGraph { nodes: &nodes, edges: &edges };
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
        ["L2", "L3", "L4", "L5"].into_iter().map(String::from).collect()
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
        OracleEdge { id: 0, from: "D1", label: "D", to: "D2" },
        OracleEdge { id: 1, from: "D1", label: "D", to: "D3" },
        OracleEdge { id: 2, from: "D2", label: "D", to: "D4" },
        OracleEdge { id: 3, from: "D3", label: "D", to: "D4" },
        OracleEdge { id: 4, from: "D4", label: "D", to: "D5" },
        OracleEdge { id: 5, from: "D4", label: "D", to: "D6" },
        OracleEdge { id: 6, from: "D5", label: "D", to: "D7" },
        OracleEdge { id: 7, from: "D6", label: "D", to: "D7" },
        OracleEdge { id: 8, from: "D7", label: "D", to: "D8" },
        OracleEdge { id: 9, from: "D7", label: "D", to: "D9" },
        OracleEdge { id: 10, from: "D8", label: "D", to: "D10" },
        OracleEdge { id: 11, from: "D9", label: "D", to: "D10" },
    ];
    let (_tmp, db) = build_db_from_spec(&nodes, &edges);

    let patterns = [(":D+", OracleDfa::plus("D")), ("^:D+", OracleDfa::inv_plus("D"))];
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
                    let graph = OracleGraph { nodes: &nodes, edges: &edges };
                    let paths = oracle_paths_between(&graph, dfa, r, s, t, 12, 4);
                    oracle_cache.insert((r as u8, s, t), paths);
                }
            }
        }

        let check_pairs = if *rpq == ":D+" {
            [("D1", "D10"), ("D1", "D7"), ("D1", "D4"), ("D4", "D10"), ("D10", "D1")]
        } else {
            [("D10", "D1"), ("D10", "D4"), ("D7", "D1"), ("D1", "D10"), ("D4", "D4")]
        };
        let fwd_sources = if *rpq == ":D+" { ["D1", "D4"] } else { ["D10", "D7"] };
        let rev_targets = if *rpq == ":D+" { ["D10", "D7"] } else { ["D1", "D4"] };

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
        OracleEdge { id: 0, from: "C1", label: "C", to: "C2" },
        OracleEdge { id: 1, from: "C1", label: "C", to: "C3" },
        OracleEdge { id: 2, from: "C2", label: "C", to: "C4" },
        OracleEdge { id: 3, from: "C3", label: "C", to: "C4" },
        OracleEdge { id: 4, from: "C1", label: "C", to: "C4" },
        OracleEdge { id: 5, from: "C2", label: "C", to: "C1" },
        OracleEdge { id: 6, from: "C3", label: "C", to: "C1" },
        OracleEdge { id: 7, from: "C4", label: "C", to: "C5" },
        OracleEdge { id: 8, from: "C4", label: "C", to: "C6" },
        OracleEdge { id: 9, from: "C5", label: "C", to: "C7" },
        OracleEdge { id: 10, from: "C6", label: "C", to: "C7" },
        OracleEdge { id: 11, from: "C4", label: "C", to: "C8" },
        OracleEdge { id: 12, from: "C8", label: "C", to: "C4" },
        OracleEdge { id: 13, from: "C4", label: "Alt", to: "C5" },
    ];
    let (_tmp, db) = build_db_from_spec(&nodes, &edges);

    let patterns = [
        (":C+", OracleDfa::plus("C")),
        (":C*", OracleDfa::star("C")),
        ("(:C | :Alt)+", OracleDfa::alt_plus("C", "Alt")),
        (":C / (:C | :Alt)+", OracleDfa::seq_then_alt_plus("C", "C", "Alt")),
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
                    let graph = OracleGraph { nodes: &nodes, edges: &edges };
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
    assert_eq!(query_check_paths(&db, "C1", "ALL ACYCLIC", ":C+", "C1").len(), 0);
    assert_eq!(query_check_paths(&db, "C1", "ALL SIMPLE", ":C+", "C1").len(), 2);
    assert_eq!(query_check_paths(&db, "C1", "ALL TRAILS", ":C+", "C1").len(), 4);
    assert_eq!(
        query_check_paths(&db, "C1", "SHORTEST 2 GROUPS WALKS", ":C+", "C1").len(),
        6 // 2 of len 2 + 4 of len 4
    );
    assert_eq!(
        query_check_paths(&db, "C1", "SHORTEST 2 GROUPS TRAILS", ":C+", "C1").len(),
        4 // 2 of len 2 + 2 of len 4
    );
    assert_eq!(query_check_paths(&db, "C1", "ALL ACYCLIC", ":C+", "C7").len(), 6);
    assert_eq!(query_check_paths(&db, "C1", "ALL SIMPLE", ":C+", "C7").len(), 6);
    assert_eq!(query_check_paths(&db, "C1", "ALL TRAILS", ":C+", "C7").len(), 36);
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
                    let graph = OracleGraph { nodes: &nodes, edges: &edges };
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
        OracleEdge { id: 0, from: "S1", label: "P", to: "S1" },
        OracleEdge { id: 1, from: "S1", label: "P", to: "S2" },
        OracleEdge { id: 2, from: "S2", label: "Q", to: "S1" },
        OracleEdge { id: 3, from: "S1", label: "P", to: "S3" },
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
                    let graph = OracleGraph { nodes: &nodes, edges: &edges };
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
    assert_eq!(query_check_paths(&db, "S1", "ALL ACYCLIC", ":P+", "S1").len(), 0);
    assert_eq!(query_check_paths(&db, "S1", "ALL SIMPLE", ":P+", "S1"), vec!["(S1)-[:P]->(S1)"]);
    assert_eq!(query_check_paths(&db, "S1", "ALL TRAILS", ":P+", "S1"), vec!["(S1)-[:P]->(S1)"]);
    assert_eq!(query_check_paths(&db, "S1", "SHORTEST 3 WALKS", ":P+", "S1").len(), 3);
    // S1 -> S3 along :P+: SIMPLE/ACYCLIC = [S1->S3], TRAILS = [S1->S3, S1->S1->S3]
    assert_eq!(query_check_paths(&db, "S1", "ALL SIMPLE", ":P+", "S3").len(), 1);
    assert_eq!(query_check_paths(&db, "S1", "ALL TRAILS", ":P+", "S3").len(), 2);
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
        tmp.path(),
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
        .explain("MATCH (H0)=[ANY SHORTEST ?p :E+]=>(?t) RETURN ?t, ?p", false)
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
