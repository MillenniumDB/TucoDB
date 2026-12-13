use std::fs;
use std::process::Command;

use tempfile::tempdir;

const CLI_BIN: &str = env!("CARGO_BIN_EXE_hupaludb");

#[test]
fn test_cli_help_and_version() {
    let help = Command::new(CLI_BIN)
        .arg("--help")
        .output()
        .expect("failed to run hupaludb --help");
    assert!(help.status.success());
    let stderr = String::from_utf8_lossy(&help.stderr);
    assert!(stderr.contains("import"));
    assert!(stderr.contains("query"));
    assert!(stderr.contains("inspect"));

    let version = Command::new(CLI_BIN)
        .arg("--version")
        .output()
        .expect("failed to run hupaludb --version");
    assert!(version.status.success());
    let stdout = String::from_utf8_lossy(&version.stdout);
    assert!(stdout.contains(&format!("hupaludb {}", env!("CARGO_PKG_VERSION"))));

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
        .expect("failed to run hupaludb");
    assert!(!missing.status.success());

    let unknown = Command::new(CLI_BIN)
        .arg("nonexistent")
        .output()
        .expect("failed to run hupaludb nonexistent");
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

    // 1. hupaludb import
    let import_out = Command::new(CLI_BIN)
        .args(["import", qm_path.to_str().unwrap(), db_dir.to_str().unwrap()])
        .output()
        .expect("failed to run hupaludb import");
    assert!(
        import_out.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );
    let import_stdout = String::from_utf8_lossy(&import_out.stdout);
    assert!(import_stdout.contains("Nodes imported:        2"));
    assert!(import_stdout.contains("Edges imported:        1"));

    // 2. hupaludb inspect
    let inspect_out = Command::new(CLI_BIN)
        .args(["inspect", db_dir.to_str().unwrap()])
        .output()
        .expect("failed to run hupaludb inspect");
    assert!(
        inspect_out.status.success(),
        "inspect failed: {}",
        String::from_utf8_lossy(&inspect_out.stderr)
    );
    let inspect_stdout = String::from_utf8_lossy(&inspect_out.stdout);
    assert!(inspect_stdout.contains("Total Nodes:           2"));
    assert!(inspect_stdout.contains("Total Edges:           1"));
    assert!(inspect_stdout.contains("Person"));
    assert!(inspect_stdout.contains("Knows"));

    // 3. hupaludb query (inline table output)
    let query_out = Command::new(CLI_BIN)
        .args([
            "query",
            db_dir.to_str().unwrap(),
            "MATCH (?a :Person)-[:Knows]->(?b :Person) RETURN ?a.name, ?b.name",
        ])
        .output()
        .expect("failed to run hupaludb query");
    assert!(
        query_out.status.success(),
        "query failed: {}",
        String::from_utf8_lossy(&query_out.stderr)
    );
    let query_stdout = String::from_utf8_lossy(&query_out.stdout);
    assert!(query_stdout.contains("\"Alice\""));
    assert!(query_stdout.contains("\"Bob\""));

    // 4. hupaludb query --csv --file
    let csv_out = Command::new(CLI_BIN)
        .args([
            "query",
            "--csv",
            "--file",
            query_file.to_str().unwrap(),
            db_dir.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run hupaludb query --csv --file");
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
        .args(["import", qm_path.to_str().unwrap(), db_dir.to_str().unwrap()])
        .output()
        .expect("failed to run hupaludb import");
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
            .expect("failed to spawn hupaludb import");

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
        assert!(stdout.contains("Nodes imported:        3"), "stdout:\n{}", stdout);
        assert!(stdout.contains("Edges imported:        1"), "stdout:\n{}", stdout);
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
    let st = Command::new(CLI_BIN).args(["import"]).arg(&qm).arg(&graph).status().unwrap();
    assert!(st.success());
    let out = Command::new(CLI_BIN).args(["inspect", "--check"]).arg(&graph).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("OK: "));
}
