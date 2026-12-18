use std::fs;
use std::process::Command;

use tempfile::tempdir;

const CLI_BIN: &str = env!("CARGO_BIN_EXE_tucodb");

#[test]
fn test_cli_help_and_version() {
    let help = Command::new(CLI_BIN)
        .arg("--help")
        .output()
        .expect("failed to run tucodb --help");
    assert!(help.status.success());
    let stderr = String::from_utf8_lossy(&help.stderr);
    assert!(stderr.contains("import"));
    assert!(stderr.contains("query"));
    assert!(stderr.contains("inspect"));

    let version = Command::new(CLI_BIN)
        .arg("--version")
        .output()
        .expect("failed to run tucodb --version");
    assert!(version.status.success());
    let stdout = String::from_utf8_lossy(&version.stdout);
    assert!(stdout.contains(&format!("tucodb {}", env!("CARGO_PKG_VERSION"))));

    for sub in ["import", "query", "inspect"] {
        let sub_help = Command::new(CLI_BIN)
            .args([sub, "--help"])
            .output()
            .expect("failed to run subcommand --help");
        assert!(sub_help.status.success(), "{sub} --help should succeed");

        let help_sub = Command::new(CLI_BIN)
            .args(["help", sub])
            .output()
            .expect("failed to run help <subcommand>");
        assert!(help_sub.status.success(), "help {sub} should succeed");
    }
}

#[test]
fn test_cli_unknown_or_missing_command_fails() {
    let missing = Command::new(CLI_BIN)
        .output()
        .expect("failed to run tucodb");
    assert!(!missing.status.success());

    let unknown = Command::new(CLI_BIN)
        .arg("nonexistent")
        .output()
        .expect("failed to run tucodb nonexistent");
    assert!(!unknown.status.success());
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(stderr.contains("Unknown command 'nonexistent'"));
}

#[test]
fn test_cli_import_inspect_and_query_roundtrip() {
    let tmp = tempdir().unwrap();
    let qm_path = tmp.path().join("sample.qm");
    let db_dir = tmp.path().join("sample_graph");
    let query_file = tmp.path().join("q.mql");

    fs::write(
        &qm_path,
        concat!(
            "N1 :Person name:\"Alice\" age:30\n",
            "N2 :Person name:\"Bob\" age:45\n",
            "N1->N2 :Knows since:2020\n",
        ),
    )
    .unwrap();
    fs::write(
        &query_file,
        "MATCH (?p :Person) ORDER BY ?p.age DESC RETURN ?p, ?p.name AS ?name, ?p.age AS ?age",
    )
    .unwrap();

    // 1. tucodb import
    let import_out = Command::new(CLI_BIN)
        .args([
            "import",
            qm_path.to_str().unwrap(),
            db_dir.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run tucodb import");
    assert!(
        import_out.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );
    let import_stdout = String::from_utf8_lossy(&import_out.stdout);
    assert!(import_stdout.contains("Nodes imported:        2"));
    assert!(import_stdout.contains("Edges imported:        1"));

    // 2. tucodb inspect
    let inspect_out = Command::new(CLI_BIN)
        .args(["inspect", db_dir.to_str().unwrap()])
        .output()
        .expect("failed to run tucodb inspect");
    assert!(
        inspect_out.status.success(),
        "inspect failed: {}",
        String::from_utf8_lossy(&inspect_out.stderr)
    );
    let inspect_stdout = String::from_utf8_lossy(&inspect_out.stdout);
    assert!(inspect_stdout.contains("Format version: 1.0.0"));
    assert!(inspect_stdout.contains("Total Nodes:           2"));
    assert!(inspect_stdout.contains("Total Edges:           1"));
    assert!(inspect_stdout.contains("Person"));
    assert!(inspect_stdout.contains("Knows"));

    // 3. tucodb query (inline table output)
    let query_out = Command::new(CLI_BIN)
        .args([
            "query",
            db_dir.to_str().unwrap(),
            "MATCH (?a :Person)-[:Knows]->(?b :Person) RETURN ?a.name, ?b.name",
        ])
        .output()
        .expect("failed to run tucodb query");
    assert!(
        query_out.status.success(),
        "query failed: {}",
        String::from_utf8_lossy(&query_out.stderr)
    );
    let query_stdout = String::from_utf8_lossy(&query_out.stdout);
    assert!(query_stdout.contains("\"Alice\""));
    assert!(query_stdout.contains("\"Bob\""));

    // 4. tucodb query --csv --file
    let csv_out = Command::new(CLI_BIN)
        .args([
            "query",
            "--csv",
            "--file",
            query_file.to_str().unwrap(),
            db_dir.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run tucodb query --csv --file");
    assert!(
        csv_out.status.success(),
        "query --csv --file failed: {}",
        String::from_utf8_lossy(&csv_out.stderr)
    );
    let csv_stdout = String::from_utf8_lossy(&csv_out.stdout).replace("\r\n", "\n");
    assert_eq!(csv_stdout, "?p,?name,?age\nN2,Bob,45\nN1,Alice,30\n");
}

#[test]
fn test_cli_import_prints_line_warnings_to_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let qm_path = dir.path().join("bad.qm");
    let db_dir = dir.path().join("bad_db");

    fs::write(
        &qm_path,
        concat!(
            "N1 :Place name:Altamira administrative_scale:Municipality\n",
            "N2 :Place name:\"Campamento \"El Sapo\"\" social_space:\"Residential\"\n",
            "N3 :Place name:\"Valid\"\n",
        ),
    )
    .unwrap();

    let import_out = Command::new(CLI_BIN)
        .args([
            "import",
            qm_path.to_str().unwrap(),
            db_dir.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run tucodb import");
    assert!(import_out.status.success());

    let stderr = String::from_utf8_lossy(&import_out.stderr);
    assert!(stderr.contains("Warning: line 1:"), "stderr:\n{}", stderr);
    assert!(stderr.contains("Warning: line 2:"), "stderr:\n{}", stderr);
    assert!(!stderr.contains("Warning: line 3:"), "stderr:\n{}", stderr);
    assert!(
        stderr.contains("Parsing warnings:      2"),
        "stderr:\n{}",
        stderr
    );

    let stdout = String::from_utf8_lossy(&import_out.stdout);
    assert!(stdout.contains("Nodes imported:        3"));
    assert!(stdout.contains("Node label tuples:     3"));
    assert!(stdout.contains("Node property tuples:  1"));
    assert!(stdout.contains("Total import time:"));
}

#[test]
fn test_cli_import_from_stdin_dash_and_piped() {
    use std::io::Write;
    use std::process::Stdio;

    let qm_data = concat!(
        "N1 :Person name:\"Alice\" age:30\n",
        "N2 :Person name:\"Bob\" age:45\n",
        "N_bad :Place name:UnquotedBad\n",
        "N1 -> N2 :Knows since:2024\n",
    );

    for (label, use_dash) in [("dash", true), ("piped", false)] {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join(format!("stdin_{}", label));

        let mut cmd = Command::new(CLI_BIN);
        if use_dash {
            cmd.args(["import", "-", db_dir.to_str().unwrap()]);
        } else {
            cmd.args(["import", db_dir.to_str().unwrap()]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn tucodb import");

        child
            .stdin
            .take()
            .unwrap()
            .write_all(qm_data.as_bytes())
            .unwrap();

        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "stdin ({}) import failed: {}",
            label,
            String::from_utf8_lossy(&out.stderr)
        );

        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stdout.contains("Input:  <stdin>"), "stdout:\n{}", stdout);
        assert!(
            stdout.contains("Nodes imported:        3"),
            "stdout:\n{}",
            stdout
        );
        assert!(
            stdout.contains("Edges imported:        1"),
            "stdout:\n{}",
            stdout
        );
        assert!(stdout.contains("Total import time:"), "stdout:\n{}", stdout);
        assert!(stderr.contains("Warning: line 3:"), "stderr:\n{}", stderr);

        // Verify the imported DB is queryable
        let q_out = Command::new(CLI_BIN)
            .args([
                "query",
                "--csv",
                db_dir.to_str().unwrap(),
                "MATCH (?a :Person)-[:Knows]->(?b :Person) RETURN ?a.name AS ?a, ?b.name AS ?b",
            ])
            .output()
            .unwrap();
        assert!(q_out.status.success());
        let csv = String::from_utf8_lossy(&q_out.stdout).replace("\r\n", "\n");
        assert_eq!(csv, "?a,?b\nAlice,Bob\n");
    }
}

#[test]
fn test_cli_inspect_check() {
    let dir = tempfile::TempDir::new().unwrap();
    let qm = dir.path().join("g.qm");
    std::fs::write(&qm, "A :P v:1\nB :P v:2\nA -> B :E\n").unwrap();
    let graph = dir.path().join("g");
    let st = Command::new(CLI_BIN)
        .args(["import"])
        .arg(&qm)
        .arg(&graph)
        .status()
        .unwrap();
    assert!(st.success());
    let out = Command::new(CLI_BIN)
        .args(["inspect", "--check"])
        .arg(&graph)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("OK: "));
}

#[test]
fn test_cli_query_and_inspect_respect_os_file_locks() {
    use tucodb::{Database, DatabaseConfig};

    let dir = tempdir().unwrap();
    let qm = dir.path().join("g.qm");
    let graph = dir.path().join("g");
    fs::write(&qm, "A :P v:1\nB :P v:2\nA -> B :E\n").unwrap();

    let st = Command::new(CLI_BIN)
        .args(["import"])
        .arg(&qm)
        .arg(&graph)
        .status()
        .unwrap();
    assert!(st.success());

    // 1. While an exclusive RW handle is open, CLI query (RW or RO) and inspect must fail cleanly.
    {
        let _rw = Database::open(&graph).unwrap();

        let q_rw = Command::new(CLI_BIN)
            .args(["query", "--csv"])
            .arg(&graph)
            .arg("MATCH (?n :P) RETURN ?n")
            .output()
            .unwrap();
        assert!(
            !q_rw.status.success(),
            "RW query should fail when DB is locked"
        );
        assert!(
            String::from_utf8_lossy(&q_rw.stderr)
                .to_lowercase()
                .contains("locked"),
            "stderr: {}",
            String::from_utf8_lossy(&q_rw.stderr)
        );

        let q_ro = Command::new(CLI_BIN)
            .args(["query", "--read-only", "--csv"])
            .arg(&graph)
            .arg("MATCH (?n :P) RETURN ?n")
            .output()
            .unwrap();
        assert!(
            !q_ro.status.success(),
            "RO query should fail when RW lock is held"
        );

        let insp = Command::new(CLI_BIN)
            .args(["inspect", "--check"])
            .arg(&graph)
            .output()
            .unwrap();
        assert!(
            !insp.status.success(),
            "inspect should fail when RW lock is held"
        );
        assert!(
            String::from_utf8_lossy(&insp.stderr)
                .to_lowercase()
                .contains("locked"),
            "stderr: {}",
            String::from_utf8_lossy(&insp.stderr)
        );
    }

    // 2. While a shared RO handle is open, inspect and --read-only query succeed concurrently,
    //    while RW query is rejected.
    {
        let _ro =
            Database::open_with_config(&graph, DatabaseConfig::default().with_read_only(true))
                .unwrap();

        let insp = Command::new(CLI_BIN)
            .args(["inspect", "--check"])
            .arg(&graph)
            .output()
            .unwrap();
        assert!(
            insp.status.success(),
            "inspect should share lock with RO handle: {}",
            String::from_utf8_lossy(&insp.stderr)
        );

        let q_ro = Command::new(CLI_BIN)
            .args(["query", "--read-only", "--csv"])
            .arg(&graph)
            .arg("MATCH (?n :P) ORDER BY ?n.v ASC RETURN ?n")
            .output()
            .unwrap();
        assert!(
            q_ro.status.success(),
            "RO query should share lock with RO handle: {}",
            String::from_utf8_lossy(&q_ro.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&q_ro.stdout).replace("\r\n", "\n"),
            "?n\nA\nB\n"
        );

        let q_rw = Command::new(CLI_BIN)
            .args(["query", "--csv"])
            .arg(&graph)
            .arg("MATCH (?n :P) RETURN ?n")
            .output()
            .unwrap();
        assert!(
            !q_rw.status.success(),
            "RW query must fail when another handle holds a shared lock"
        );
    }
}

#[test]
fn test_cli_query_read_only_rejects_updates_and_rw_commits() {
    let dir = tempdir().unwrap();
    let qm = dir.path().join("g.qm");
    let graph = dir.path().join("g");
    fs::write(&qm, "A :P v:1\n").unwrap();

    assert!(
        Command::new(CLI_BIN)
            .args(["import"])
            .arg(&qm)
            .arg(&graph)
            .status()
            .unwrap()
            .success()
    );

    // Read-only mode refuses mutations.
    let ro_mut = Command::new(CLI_BIN)
        .args(["query", "--read-only"])
        .arg(&graph)
        .arg("INSERT (B :P {v: 2})")
        .output()
        .unwrap();
    assert!(!ro_mut.status.success());
    let stderr = String::from_utf8_lossy(&ro_mut.stderr).to_lowercase();
    assert!(
        stderr.contains("read-only"),
        "expected read-only error, got: {stderr}"
    );

    // Read-write mode commits cleanly through Database.
    let rw_mut = Command::new(CLI_BIN)
        .args(["query"])
        .arg(&graph)
        .arg("INSERT (B :P {v: 2})")
        .output()
        .unwrap();
    assert!(
        rw_mut.status.success(),
        "RW update failed: {}",
        String::from_utf8_lossy(&rw_mut.stderr)
    );

    let check = Command::new(CLI_BIN)
        .args(["query", "--read-only", "--csv"])
        .arg(&graph)
        .arg("MATCH (?n :P) ORDER BY ?n.v ASC RETURN ?n")
        .output()
        .unwrap();
    assert!(check.status.success());
    assert_eq!(
        String::from_utf8_lossy(&check.stdout).replace("\r\n", "\n"),
        "?n\nA\nB\n"
    );
}

#[test]
fn test_cli_import_spill_options_and_failed_import_cleanup() {
    let dir = tempdir().unwrap();
    let qm = dir.path().join("spill.qm");
    let spill_dir = dir.path().join("spill_tmp");
    let graph = dir.path().join("spill_graph");
    fs::write(
        &qm,
        concat!(
            "N1 :Item v:10\n",
            "N2 :Item v:20\n",
            "N3 :Item v:30\n",
            "N4 :Item v:40\n",
            "N1 -> N2 :Link\n",
            "N2 -> N3 :Link\n",
            "N3 -> N4 :Link\n",
        ),
    )
    .unwrap();

    // Import with explicit --temp-dir and low --mem-limit to exercise disk spilling.
    let out = Command::new(CLI_BIN)
        .args(["import", "--temp-dir"])
        .arg(&spill_dir)
        .args(["--mem-limit", "2"])
        .arg(&qm)
        .arg(&graph)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "import with spill options failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(spill_dir.is_dir());

    let check = Command::new(CLI_BIN)
        .args(["inspect", "--check"])
        .arg(&graph)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );

    // A failed import (missing input file) must not leave an empty output folder behind.
    let missing_qm = dir.path().join("does_not_exist.qm");
    let failed_graph = dir.path().join("should_not_exist");
    let failed = Command::new(CLI_BIN)
        .args(["import"])
        .arg(&missing_qm)
        .arg(&failed_graph)
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(
        !failed_graph.exists(),
        "failed import should not leave behind {}",
        failed_graph.display()
    );
}

#[test]
fn test_cli_formats_nodes_and_edges_with_grammar_names() {
    let dir = tempdir().unwrap();
    let qm = dir.path().join("names.qm");
    let graph = dir.path().join("names_graph");
    fs::write(
        &qm,
        concat!(
            "N1 :Person name:\"Alice\"\n",
            "N2 :Person name:\"Bob\"\n",
            "\"My Node\" :Special\n",
            "N1 -> N2 :Knows since:2020\n",
            "N1 -> \"My Node\" :Links\n",
        ),
    )
    .unwrap();

    assert!(
        Command::new(CLI_BIN)
            .args(["import"])
            .arg(&qm)
            .arg(&graph)
            .status()
            .unwrap()
            .success()
    );

    // Table output for MATCH uses grammar names (`N1`, `N2`, `_e0`), never `Edge(0)` or `N1 (0)`.
    let match_table = Command::new(CLI_BIN)
        .args(["query"])
        .arg(&graph)
        .arg("MATCH (?a :Person)-[?e :Knows]->(?b :Person) RETURN ?a, ?e, ?b")
        .output()
        .unwrap();
    assert!(match_table.status.success());
    let table_out = String::from_utf8_lossy(&match_table.stdout);
    assert!(
        table_out.contains("| N1 | _e0 | N2 |"),
        "table:\n{table_out}"
    );
    assert!(!table_out.contains("Edge("), "table:\n{table_out}");
    assert!(!table_out.contains("Node("), "table:\n{table_out}");

    // Table and CSV output for DESCRIBE resolve nested nodes & edges recursively.
    let desc_table = Command::new(CLI_BIN)
        .args(["query"])
        .arg(&graph)
        .arg("DESCRIBE OUTGOING N1")
        .output()
        .unwrap();
    assert!(desc_table.status.success());
    let desc_out = String::from_utf8_lossy(&desc_table.stdout);
    assert!(
        desc_out.contains(r#"[{"edge": _e0, "label": "Knows", "to": N2}, {"edge": _e1, "label": "Links", "to": "My Node"}]"#),
        "describe table:\n{desc_out}"
    );
    assert!(!desc_out.contains("Edge("), "describe table:\n{desc_out}");
    assert!(!desc_out.contains("Node("), "describe table:\n{desc_out}");
}
