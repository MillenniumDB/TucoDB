//! Regression tests for path-related bugs found in the path audit.
//!
//! - P2 (fixed): unbounded recursion in `RpqDfa::max_finite_hops` (`automaton.rs`) overflowed the
//!   stack on valid acyclic RPQs with deep chains. Kept as a regression test.
//! - P6 (fixed): a `Value::Path` nested inside a `Value::List` was stored as a raw internal string
//!   on `SET`; it's now rejected like a direct path. Only reachable through query parameters, so
//!   it can't be an MQL integration test.
//!
//! The other path bugs from the audit (P1, P3, P4, P5) have MQL regression tests in
//! `integration_tests/known_bugs_paths/`.

use std::fs;
use std::process::Command;

use tempfile::TempDir;

use tucodb::{Database, DatabaseConfig, Params, Value};

fn create_db(insert_mql: &str) -> (TempDir, Database) {
    let dir = TempDir::new().unwrap();
    let db =
        Database::create_with_config(dir.path(), DatabaseConfig::default().with_buffer_pool_mb(4))
            .unwrap();
    db.execute(insert_mql).unwrap();
    (dir, db)
}

/// P2: `RpqDfa::max_finite_hops` traverses the DFA with unbounded recursion (`fn dfs`),
/// causing a process-aborting stack overflow on valid acyclic RPQs with deep chains.
#[test]
fn p2_deep_acyclic_rpq_max_finite_hops_does_not_stack_overflow() {
    let dir = TempDir::new().unwrap();
    let db_dir = dir.path().join("db");
    fs::create_dir_all(&db_dir).unwrap();
    {
        let db =
            Database::create_with_config(&db_dir, DatabaseConfig::default().with_buffer_pool_mb(4))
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

    let output = Command::new(env!("CARGO_BIN_EXE_tucodb"))
        .args([
            "query",
            db_dir.to_str().unwrap(),
            "--file",
            query_path.to_str().unwrap(),
        ])
        .output()
        .expect("failed to spawn tucodb CLI");

    assert!(
        output.status.success(),
        "valid acyclic RPQ crashed or failed with status {:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// P6: `Value::to_record` forbids storing `Value::Path` as a property directly. Nesting it inside a
/// `Value::List` or `Value::Dict` used to store its display string with raw internal
/// `_n0`/`Label(1)` IDs; it must be rejected the same way.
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
    assert!(nested.is_err(), "Value::Path nested in a List must error");

    let in_dict = db.execute_with_params(
        "MATCH (?a :Node) WHERE STR(?a) == \"A\" SET ?a.in_dict = $p",
        &Params::new().set(
            "p",
            Value::Dict(
                [("p".to_string(), Value::List(vec![path_val]))]
                    .into_iter()
                    .collect(),
            ),
        ),
    );
    assert!(in_dict.is_err(), "Value::Path nested in a Dict must error");

    let fetched = db
        .query("MATCH (?a :Node) WHERE STR(?a) == \"A\" RETURN ?a.nested, ?a.in_dict")
        .unwrap();
    assert_eq!(fetched.rows()[0].get(0), Some(&Value::Null));
    assert_eq!(fetched.rows()[0].get(1), Some(&Value::Null));
}
