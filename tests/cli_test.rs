use std::fs;
use std::process::Command;

use tempfile::tempdir;

const CLI_BIN: &str = env!("CARGO_BIN_EXE_rust-db");

#[test]
fn test_cli_help_and_version() {
    let help = Command::new(CLI_BIN)
        .arg("--help")
        .output()
        .expect("failed to run rust-db --help");
    assert!(help.status.success());
    let stderr = String::from_utf8_lossy(&help.stderr);
    assert!(stderr.contains("import"));
    assert!(stderr.contains("query"));
    assert!(stderr.contains("inspect"));

    let version = Command::new(CLI_BIN)
        .arg("--version")
        .output()
        .expect("failed to run rust-db --version");
    assert!(version.status.success());
    let stdout = String::from_utf8_lossy(&version.stdout);
    assert!(stdout.contains(&format!("rust-db {}", env!("CARGO_PKG_VERSION"))));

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
        .expect("failed to run rust-db");
    assert!(!missing.status.success());

    let unknown = Command::new(CLI_BIN)
        .arg("nonexistent")
        .output()
        .expect("failed to run rust-db nonexistent");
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

    // 1. rust-db import
    let import_out = Command::new(CLI_BIN)
        .args(["import", qm_path.to_str().unwrap(), db_dir.to_str().unwrap()])
        .output()
        .expect("failed to run rust-db import");
    assert!(
        import_out.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );
    let import_stdout = String::from_utf8_lossy(&import_out.stdout);
    assert!(import_stdout.contains("Nodes imported:        2"));
    assert!(import_stdout.contains("Edges imported:        1"));

    // 2. rust-db inspect
    let inspect_out = Command::new(CLI_BIN)
        .args(["inspect", db_dir.to_str().unwrap()])
        .output()
        .expect("failed to run rust-db inspect");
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

    // 3. rust-db query (inline table output)
    let query_out = Command::new(CLI_BIN)
        .args([
            "query",
            db_dir.to_str().unwrap(),
            "MATCH (?a :Person)-[:Knows]->(?b :Person) RETURN ?a.name, ?b.name",
        ])
        .output()
        .expect("failed to run rust-db query");
    assert!(
        query_out.status.success(),
        "query failed: {}",
        String::from_utf8_lossy(&query_out.stderr)
    );
    let query_stdout = String::from_utf8_lossy(&query_out.stdout);
    assert!(query_stdout.contains("\"Alice\""));
    assert!(query_stdout.contains("\"Bob\""));

    // 4. rust-db query --csv --file
    let csv_out = Command::new(CLI_BIN)
        .args([
            "query",
            "--csv",
            "--file",
            query_file.to_str().unwrap(),
            db_dir.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run rust-db query --csv --file");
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
        .expect("failed to run rust-db import");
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
