//! Regression tests for confirmed path-related bugs discovered in the audit.
//!
//! Every test in this file asserts the **expected correct behavior** and is EXPECTED TO FAIL
//! until the corresponding bug is fixed.
//!
//! Bug IDs:
//! - P1: `ChainNode` 16-bit `dfa_state` overflow / truncation (`path_store.rs`, `automaton.rs`).
//! - P2: Unbounded recursion in `RpqDfa::max_finite_hops` (`automaton.rs`) causes stack overflow.
//! - P3: `UNION` branches sharing a `?x` name between `Path` and `Node` corrupt or reject types.
//! - P4: Edge variable bound in BGP / `LET` / `OPTIONAL` used as a path endpoint aliases `NodeId`.
//! - P5: Sibling `OPTIONAL` / `WHERE EXISTS` after `OPTIONAL` drops correlation on shared path endpoints.
//! - P6: `Value::Path` nested inside `Value::List` silently degrades to a raw internal string on `SET`.

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::Command;

use tempfile::TempDir;

use hupaludb::{Database, DatabaseConfig, Params, Value};

fn create_db(insert_mql: &str) -> (TempDir, Database) {
    let dir = TempDir::new().unwrap();
    let db = Database::create_with_config(
        dir.path(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();
    db.execute(insert_mql).unwrap();
    (dir, db)
}

/// P1: `ChainNode::new` / `ChainNode::root` pack `dfa_state` into 16 bits
/// (`debug_assert!(dfa_state <= u16::MAX as u32)`), while `RpqDfa::compile_with` allows > 65,535
/// minimal DFA states using `u32`. Valid RPQs with > 65,535 DFA states panic in debug builds
/// and silently truncate `dfa_state` (or panic on arena/visited mismatch) in release builds.
#[test]
fn p1_large_dfa_exceeding_u16_states_does_not_panic_or_truncate() {
    let (_dir, db) = create_db(
        "INSERT (N1 :Node), (N2 :Node), (N1)-[:C]->(N2), (N2)-[:A]->(N2), (N2)-[:B]->(N2)",
    );

    let res = catch_unwind(AssertUnwindSafe(|| {
        db.query(
            "MATCH (N1)=[ANY SHORTEST ?p :C / ((:A | :B)* / :A / (:A | :B){15})]=>(N2) RETURN ?p",
        )
    }));

    assert!(
        res.is_ok(),
        "valid RPQ with > 65535 DFA states must not panic"
    );
    if let Ok(qr) = res.unwrap() {
        assert_eq!(qr.len(), 1);
        let Value::Path(p) = qr.rows()[0].get(0).unwrap() else {
            panic!("expected Value::Path, got {:?}", qr.rows()[0].get(0));
        };
        assert_eq!(p.len(), 17);
    }
}

/// P2: `RpqDfa::max_finite_hops` traverses the DFA with unbounded recursion (`fn dfs`),
/// causing a process-aborting stack overflow on valid acyclic RPQs with deep chains.
#[test]
fn p2_deep_acyclic_rpq_max_finite_hops_does_not_stack_overflow() {
    let dir = TempDir::new().unwrap();
    let db_dir = dir.path().join("db");
    fs::create_dir_all(&db_dir).unwrap();
    {
        let db = Database::create_with_config(
            &db_dir,
            DatabaseConfig::default().with_buffer_pool_mb(4),
        )
        .unwrap();
        db.execute("INSERT (N1 :Node), (N2 :Node), (N1)-[:A]->(N2), (N2)-[:B]->(N1)")
            .unwrap();
    }

    let mut s = 0x9E37_79B9_7F4A_7C15u64;
    let mut seq = String::with_capacity(15_000 * 5);
    for i in 0..15_000 {
        if i > 0 {
            seq.push_str(" / ");
        }
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
        if (s >> 63) == 0 {
            seq.push_str(":A");
        } else {
            seq.push_str(":B");
        }
    }

    let query_path = dir.path().join("deep_acyclic.mql");
    let query = format!("MATCH (N1)=[ANY SHORTEST ?p {seq}]=>(?t) RETURN ?t");
    fs::write(&query_path, query).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_hupaludb"))
        .args([
            "query",
            db_dir.to_str().unwrap(),
            "--file",
            query_path.to_str().unwrap(),
        ])
        .output()
        .expect("failed to spawn hupaludb CLI");

    assert!(
        output.status.success(),
        "valid acyclic RPQ crashed or failed with status {:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// P3: `UNION` / `UNION ALL` branches share a single `VarManager`. Reusing a variable name `?x` as
/// `Path` in one branch and `Node` in another either corrupts `NodeId` materialization into
/// `Value::Null` (when `Path` appears first) or fails validation (when `Node` appears first).
#[test]
fn p3_union_reusing_path_var_name_as_node_preserves_types() {
    let (_dir, db) = create_db(
        "INSERT (A :Node), (B :Node), (P1 :Person), (P2 :Person), (A)-[:E]->(B)",
    );

    let q_path_first =
        "MATCH (A)=[ANY SHORTEST ?x :E+]=>(B) RETURN ?x UNION ALL MATCH (?x :Person) RETURN ?x";
    let qr_a = db.query(q_path_first).expect("path-first UNION ALL failed");
    assert_eq!(qr_a.len(), 3);
    let path_count_a = qr_a
        .rows()
        .iter()
        .filter(|r| matches!(r.get(0), Some(Value::Path(_))))
        .count();
    let node_count_a = qr_a
        .rows()
        .iter()
        .filter(|r| matches!(r.get(0), Some(Value::Node(_))))
        .count();
    assert_eq!(
        (path_count_a, node_count_a),
        (1, 2),
        "expected 1 Path and 2 Nodes in path-first UNION ALL, got {:?}",
        qr_a.rows()
            .iter()
            .map(|r| r.get(0).cloned())
            .collect::<Vec<_>>()
    );

    let q_node_first =
        "MATCH (?x :Person) RETURN ?x UNION ALL MATCH (A)=[ANY SHORTEST ?x :E+]=>(B) RETURN ?x";
    let qr_b = db.query(q_node_first).expect("node-first UNION ALL failed");
    assert_eq!(qr_b.len(), 3);
    let path_count_b = qr_b
        .rows()
        .iter()
        .filter(|r| matches!(r.get(0), Some(Value::Path(_))))
        .count();
    let node_count_b = qr_b
        .rows()
        .iter()
        .filter(|r| matches!(r.get(0), Some(Value::Node(_))))
        .count();
    assert_eq!(
        (path_count_b, node_count_b),
        (1, 2),
        "expected 1 Path and 2 Nodes in node-first UNION ALL, got {:?}",
        qr_b.rows()
            .iter()
            .map(|r| r.get(0).cloned())
            .collect::<Vec<_>>()
    );
}

/// P4a: An edge variable `?e` reused as a path endpoint within the same BGP reads raw 6-byte
/// `EdgeId(0)` from `BindingId` as `NodeId(0)` and fabricates paths from an edge.
#[test]
fn p4a_same_bgp_edge_var_as_path_endpoint_does_not_alias_node_id() {
    let (_dir, db) = create_db("INSERT (A :Node), (B :Node), (A)-[:E]->(B)");

    if let Ok(qr) =
        db.query("MATCH (A)-[?e :E]->(B), (?e)=[ANY SHORTEST ?p :E+]=>(?t) RETURN ?e, ?t, ?p")
    {
        assert!(
            qr.is_empty(),
            "edge variable ?e must never match as a starting node for a path: {:?}",
            qr.rows()
        );
    }
}

/// P4b: An edge variable bound via `LET ?x = ?e` and fed to a subsequent `MATCH (?x)=[...]=>(?t)`
/// copies `EdgeId` into the `BindingId` slot read as `NodeId`.
#[test]
fn p4b_let_bound_edge_var_as_path_endpoint_does_not_alias_node_id() {
    let (_dir, db) = create_db("INSERT (A :Node), (B :Node), (A)-[:E]->(B)");

    if let Ok(qr) = db.query(
        "MATCH (A)-[?e :E]->(B) LET ?x = ?e MATCH (?x)=[ANY SHORTEST ?p :E+]=>(?t) RETURN ?e, ?t, ?p",
    ) {
        assert!(
            qr.is_empty(),
            "LET-bound edge variable ?x must never match as a starting node for a path: {:?}",
            qr.rows()
        );
    }
}

/// P4c: An edge variable `?e` referenced inside an `OPTIONAL` path pattern aliases `NodeId(0)` and
/// populates non-null `?t` / `?p`.
#[test]
fn p4c_optional_edge_var_as_path_endpoint_does_not_alias_node_id() {
    let (_dir, db) = create_db("INSERT (A :Node), (B :Node), (A)-[:E]->(B)");

    if let Ok(qr) = db.query(
        "MATCH (A)-[?e :E]->(B) OPTIONAL { (?e)=[ANY SHORTEST ?p :E+]=>(?t) } RETURN ?e, ?t, ?p",
    ) {
        assert_eq!(qr.len(), 1);
        assert_eq!(qr.rows()[0].get(1), Some(&Value::Null));
        assert_eq!(qr.rows()[0].get(2), Some(&Value::Null));
    }
}

/// P5a: Sibling `OPTIONAL` blocks share `?y`, but `optimize_scoped_subplan` restores
/// `safe_assigned_vars`, so the second `OPTIONAL` runs uncorrelated `UnfixedComposite` and
/// overwrites `?y` (both from `P4` and from `Null`) with `P5`.
#[test]
fn p5a_sibling_optional_sharing_path_endpoint_preserves_join_and_bindings() {
    let (_dir, db) = create_db(
        "INSERT (P1 :Person), (P2 :Person), (P4 :Person), (P5 :Person), (P6 :Person), \
         (P2)-[:Knows]->(P4), (P5)-[:Follows]->(P6)",
    );

    let qr = db
        .query(
            "MATCH (?x :Person) \
             OPTIONAL { (?x)=[ANY SHORTEST ?p :Knows+]=>(?y) } \
             OPTIONAL { (?y)=[ANY SHORTEST ?q :Follows+]=>(?z) } \
             RETURN STR(?x), STR(?y), STR(?z), ?p, ?q",
        )
        .unwrap();

    assert_eq!(qr.len(), 5);

    let row_p2 = qr
        .rows()
        .iter()
        .find(|r| r.get(0) == Some(&Value::string("P2")))
        .expect("missing row for P2");
    assert_eq!(row_p2.get(1), Some(&Value::string("P4")));
    assert_eq!(row_p2.get(2), Some(&Value::Null));
    assert!(matches!(row_p2.get(3), Some(Value::Path(p)) if p.len() == 1));
    assert_eq!(row_p2.get(4), Some(&Value::Null));

    let row_p1 = qr
        .rows()
        .iter()
        .find(|r| r.get(0) == Some(&Value::string("P1")))
        .expect("missing row for P1");
    assert_eq!(row_p1.get(1), Some(&Value::Null));
    assert_eq!(row_p1.get(2), Some(&Value::Null));
    assert_eq!(row_p1.get(3), Some(&Value::Null));
    assert_eq!(row_p1.get(4), Some(&Value::Null));
}

/// P5b: When a sibling `OPTIONAL` finds zero matches on a shared variable `?y`,
/// `IndexLeftOuterJoin` calls `right.assign_nulls(ctx)` on the inner `BGPIter`, wiping `?y` from
/// `P4` back to `Null`.
#[test]
fn p5b_sibling_optional_miss_does_not_wipe_prior_optional_path_endpoint() {
    let (_dir, db) =
        create_db("INSERT (P1 :Person), (P2 :Person), (P4 :Person), (P2)-[:Knows]->(P4)");

    let qr = db
        .query(
            "MATCH (?x :Person) \
             OPTIONAL { (?x)=[ANY SHORTEST ?p :Knows+]=>(?y) } \
             OPTIONAL { (?y)=[ANY SHORTEST ?q :Follows+]=>(?z) } \
             RETURN STR(?x), STR(?y), STR(?z), ?p, ?q",
        )
        .unwrap();

    assert_eq!(qr.len(), 3);
    let row_p2 = qr
        .rows()
        .iter()
        .find(|r| r.get(0) == Some(&Value::string("P2")))
        .expect("missing row for P2");
    assert_eq!(
        row_p2.get(1),
        Some(&Value::string("P4")),
        "missing match in second OPTIONAL must not wipe ?y bound by first OPTIONAL"
    );
    assert_eq!(row_p2.get(2), Some(&Value::Null));
    assert!(matches!(row_p2.get(3), Some(Value::Path(p)) if p.len() == 1));
    assert_eq!(row_p2.get(4), Some(&Value::Null));
}

/// P5c: `WHERE EXISTS { (?y)=[:Follows+]=>(?z) }` after `OPTIONAL { (?x)=[:Knows+]=>(?y) }` must
/// correlate on `?y`, not scan all `:Follows+` paths via an uncorrelated `UnfixedComposite`.
#[test]
fn p5c_exists_after_optional_correlates_on_optional_path_endpoint() {
    let (_dir, db) = create_db(
        "INSERT (P1 :Person), (P2 :Person), (P4 :Person), (P5 :Person), (P6 :Person), \
         (P2)-[:Knows]->(P4), (P5)-[:Follows]->(P6)",
    );

    let qr = db
        .query(
            "MATCH (?x :Person) \
             OPTIONAL { (?x)=[ANY SHORTEST ?p :Knows+]=>(?y) } \
             WHERE EXISTS { (?y)=[ANY SHORTEST ?q :Follows+]=>(?z) } \
             RETURN STR(?x), STR(?y)",
        )
        .unwrap();

    assert!(
        qr.is_empty(),
        "no ?y bound by OPTIONAL has outgoing :Follows, expected 0 rows, got {:?}",
        qr.rows()
    );
}

/// P6: `Value::to_record` forbids storing `Value::Path` as a property directly, but nesting a
/// `Value::Path` inside `Value::List` silently encodes it as `TAG_STRING` with raw internal
/// `_n0`/`Label(1)` IDs instead of preserving `Value::Path` or rejecting it consistently.
#[test]
fn p6_nested_path_value_in_list_property_is_rejected_or_preserved() {
    let (_dir, db) = create_db("INSERT (A :Node), (B :Node), (A)-[:E]->(B)");

    let path_qr = db
        .query("MATCH (A)=[ANY SHORTEST ?p :E+]=>(B) RETURN ?p")
        .unwrap();
    let path_val = path_qr.rows()[0].get(0).unwrap().clone();
    assert!(matches!(path_val, Value::Path(_)));

    let direct = db.execute_with_params(
        "MATCH (?a :Node) WHERE STR(?a) == \"A\" SET ?a.direct = $p",
        &Params::new().set("p", path_val.clone()),
    );
    assert!(direct.is_err(), "direct Value::Path property must error");

    let nested = db.execute_with_params(
        "MATCH (?a :Node) WHERE STR(?a) == \"A\" SET ?a.nested = $p",
        &Params::new().set("p", Value::List(vec![path_val.clone()])),
    );
    if nested.is_ok() {
        let fetched = db
            .query("MATCH (?a :Node) WHERE STR(?a) == \"A\" RETURN ?a.nested")
            .unwrap();
        assert_eq!(
            fetched.rows()[0].get(0),
            Some(&Value::List(vec![path_val])),
            "nested Value::Path in List silently degraded instead of rejecting or preserving"
        );
    }
}
