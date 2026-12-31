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

#[cfg(feature = "compressed-import")]
#[test]
fn test_cli_import_compressed_bz2_and_gz_files_and_stdin() {
    use bzip2::write::BzEncoder;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use std::process::Stdio;

    let tmp = tempfile::TempDir::new().unwrap();
    let qm = concat!(
        "Ada :Person name:\"Ada Lovelace\"\n",
        "Alan :Person name:\"Alan Turing\"\n",
        "Ada -> Alan :Inspired\n",
    );

    let mut bz = BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    bz.write_all(qm.as_bytes()).unwrap();
    let bz_bytes = bz.finish().unwrap();

    let mut gz = GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(qm.as_bytes()).unwrap();
    let gz_bytes = gz.finish().unwrap();

    let bz_file = tmp.path().join("sample.qm.bz2");
    let gz_file = tmp.path().join("sample.qm.gz");
    std::fs::write(&bz_file, &bz_bytes).unwrap();
    std::fs::write(&gz_file, &gz_bytes).unwrap();

    // 1. Direct `.qm.bz2` file import via CLI
    let g_bz = tmp.path().join("graph_bz");
    let out_bz = Command::new(CLI_BIN)
        .args(["import"])
        .arg(&bz_file)
        .arg(&g_bz)
        .output()
        .unwrap();
    assert!(
        out_bz.status.success(),
        "bz2 import failed: {}",
        String::from_utf8_lossy(&out_bz.stderr)
    );

    // 2. Direct `.qm.gz` file import via CLI
    let g_gz = tmp.path().join("graph_gz");
    let out_gz = Command::new(CLI_BIN)
        .args(["import"])
        .arg(&gz_file)
        .arg(&g_gz)
        .output()
        .unwrap();
    assert!(
        out_gz.status.success(),
        "gz import failed: {}",
        String::from_utf8_lossy(&out_gz.stderr)
    );

    // 3. Direct `.qm.zst` and `.qm.xz` file imports via CLI
    let zst_bytes = ruzstd::encoding::compress_to_vec(
        qm.as_bytes(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    let zst_file = tmp.path().join("sample.qm.zst");
    std::fs::write(&zst_file, &zst_bytes).unwrap();
    let g_zst = tmp.path().join("graph_zst");
    let out_zst = Command::new(CLI_BIN)
        .args(["import"])
        .arg(&zst_file)
        .arg(&g_zst)
        .output()
        .unwrap();
    assert!(
        out_zst.status.success(),
        "zst import failed: {}",
        String::from_utf8_lossy(&out_zst.stderr)
    );

    let mut xz_enc =
        lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(0)).unwrap();
    xz_enc.write_all(qm.as_bytes()).unwrap();
    let xz_bytes = xz_enc.finish().unwrap();
    let xz_file = tmp.path().join("sample.qm.xz");
    std::fs::write(&xz_file, &xz_bytes).unwrap();
    let g_xz = tmp.path().join("graph_xz");
    let out_xz = Command::new(CLI_BIN)
        .args(["import"])
        .arg(&xz_file)
        .arg(&g_xz)
        .output()
        .unwrap();
    assert!(
        out_xz.status.success(),
        "xz import failed: {}",
        String::from_utf8_lossy(&out_xz.stderr)
    );

    // 4. Piped `.qm.zst` over stdin (`tucodb import - <out>`)
    let g_stdin = tmp.path().join("graph_stdin");
    let mut child = Command::new(CLI_BIN)
        .args(["import", "-"])
        .arg(&g_stdin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&zst_bytes).unwrap();
    let out_stdin = child.wait_with_output().unwrap();
    assert!(
        out_stdin.status.success(),
        "stdin zst import failed: {}",
        String::from_utf8_lossy(&out_stdin.stderr)
    );

    // Query all five graphs via CLI and verify identical results
    for g in [&g_bz, &g_gz, &g_zst, &g_xz, &g_stdin] {
        let q = Command::new(CLI_BIN)
            .args(["query", "--csv"])
            .arg(g)
            .arg("MATCH (?a :Person)-[:Inspired]->(?b :Person) RETURN ?a.name, ?b.name")
            .output()
            .unwrap();
        assert!(q.status.success());
        let csv = String::from_utf8_lossy(&q.stdout);
        assert!(
            csv.contains("Ada Lovelace,Alan Turing"),
            "unexpected query output for {}: {csv}",
            g.display()
        );
    }
}

#[test]
fn test_cli_export_to_file_and_stdout_round_trip() {
    let tmp = tempdir().unwrap();
    let src_qm = tmp.path().join("src.qm");
    let src_graph = tmp.path().join("src_graph");
    fs::write(
        &src_qm,
        "Ada :Person name:\"Ada Lovelace\" score:1.0\n\
         Alan :Person name:\"Alan Turing\" born:date(\"1912-06-23\")\n\
         Ada -> Alan :Inspired year:1843\n",
    )
    .unwrap();

    let st = Command::new(CLI_BIN)
        .args(["import"])
        .arg(&src_qm)
        .arg(&src_graph)
        .status()
        .unwrap();
    assert!(st.success());

    // 1. Export to file
    let exported_file = tmp.path().join("exported.qm");
    let out_file = Command::new(CLI_BIN)
        .args(["export"])
        .arg(&src_graph)
        .arg(&exported_file)
        .output()
        .unwrap();
    assert!(
        out_file.status.success(),
        "export to file failed: {}",
        String::from_utf8_lossy(&out_file.stderr)
    );
    assert!(String::from_utf8_lossy(&out_file.stderr).contains("Exported 2 node(s) and 1 edge(s)"));

    // 2. Export to stdout
    let out_stdout = Command::new(CLI_BIN)
        .args(["export"])
        .arg(&src_graph)
        .output()
        .unwrap();
    assert!(
        out_stdout.status.success(),
        "export to stdout failed: {}",
        String::from_utf8_lossy(&out_stdout.stderr)
    );
    let stdout_qm = String::from_utf8(out_stdout.stdout).unwrap();
    assert_eq!(stdout_qm, fs::read_to_string(&exported_file).unwrap());

    // 3. Re-import exported file and verify identical query results
    let dst_graph = tmp.path().join("dst_graph");
    let reimport = Command::new(CLI_BIN)
        .args(["import"])
        .arg(&exported_file)
        .arg(&dst_graph)
        .output()
        .unwrap();
    assert!(
        reimport.status.success(),
        "re-import failed: {}",
        String::from_utf8_lossy(&reimport.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&reimport.stderr).contains("Warning:"),
        "unexpected parse warnings on exported .qm: {}",
        String::from_utf8_lossy(&reimport.stderr)
    );

    let q = Command::new(CLI_BIN)
        .args(["query", "--csv"])
        .arg(&dst_graph)
        .arg("MATCH (?a :Person)-[?e :Inspired]->(?b :Person) RETURN ?a.name, ?a.score, ?e.year, ?b.name, ?b.born")
        .output()
        .unwrap();
    assert!(q.status.success());
    let csv = String::from_utf8_lossy(&q.stdout).replace("\r\n", "\n");
    assert!(
        csv.contains("Ada Lovelace,1,1843,Alan Turing,\"date(\"\"1912-06-23\"\")\""),
        "csv: {csv}"
    );
}

#[test]
fn test_cli_single_file_arbitrary_names_and_magic_validation() {
    let tmp = tempdir().unwrap();
    let src_qm = tmp.path().join("src.qm");
    fs::write(&src_qm, "Ada :Person name:\"Ada\"\n").unwrap();

    // Arbitrary filenames (no extension, custom extension, .db) all work as single-file DBs.
    for fname in ["no_ext_graph", "custom.tuco", "standard.db"] {
        let db_file = tmp.path().join(fname);
        let imp = Command::new(CLI_BIN)
            .args(["import"])
            .arg(&src_qm)
            .arg(&db_file)
            .output()
            .unwrap();
        assert!(
            imp.status.success(),
            "import {fname} failed: {}",
            String::from_utf8_lossy(&imp.stderr)
        );
        assert!(
            db_file.is_file(),
            "{fname} should be a single file, not a directory"
        );

        let q = Command::new(CLI_BIN)
            .args(["query", "--csv"])
            .arg(&db_file)
            .arg("MATCH (?p :Person) RETURN ?p.name")
            .output()
            .unwrap();
        assert!(q.status.success(), "query {fname} failed");
        assert!(String::from_utf8_lossy(&q.stdout).contains("Ada"));

        let insp = Command::new(CLI_BIN)
            .args(["inspect", "--check"])
            .arg(&db_file)
            .output()
            .unwrap();
        assert!(insp.status.success(), "inspect {fname} failed");
    }

    // Passing a directory fails cleanly.
    let dir_target = tmp.path().join("a_folder");
    fs::create_dir_all(&dir_target).unwrap();
    for cmd in ["query", "inspect", "export"] {
        let mut c = Command::new(CLI_BIN);
        c.arg(cmd).arg(&dir_target);
        if cmd == "query" {
            c.arg("MATCH (?n) RETURN ?n");
        }
        let out = c.output().unwrap();
        assert!(!out.status.success(), "{cmd} should reject a directory");
        assert!(
            String::from_utf8_lossy(&out.stderr)
                .to_lowercase()
                .contains("directory"),
            "{cmd} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Passing a regular file with wrong magic number fails cleanly.
    let bad_file = tmp.path().join("not_a_db.db");
    fs::write(&bad_file, b"hello world, not tucodb").unwrap();
    let bad_q = Command::new(CLI_BIN)
        .args(["query", "--csv"])
        .arg(&bad_file)
        .arg("MATCH (?n) RETURN ?n")
        .output()
        .unwrap();
    assert!(!bad_q.status.success());
    assert!(
        String::from_utf8_lossy(&bad_q.stderr)
            .to_lowercase()
            .contains("magic"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_q.stderr)
    );
}

#[cfg(feature = "ui")]
#[test]
fn test_cli_ui_serves_embedded_admin_ui_in_process() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::process::Stdio;

    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("demo.db");
    {
        let db = tucodb::Database::create(&db_path).unwrap();
        db.execute(r#"INSERT (Ada :Person {name: "Ada"})"#).unwrap();
    }

    // Clear PATH so this test proves `tucodb ui` runs in-process without needing `tucodb-server`.
    let mut child = Command::new(CLI_BIN)
        .env("PATH", "")
        .args(["ui", "--no-browser", "--port", "0"])
        .arg(&db_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn tucodb ui");

    let stdout = child.stdout.take().expect("piped stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("failed to read banner");

    let ui_url = line
        .split_whitespace()
        .find(|t| t.starts_with("http://"))
        .unwrap_or_else(|| panic!("Expected UI URL in banner, got: '{line}'"))
        .to_string();
    assert!(ui_url.ends_with("/ui/"), "unexpected UI URL: {ui_url}");
    assert!(
        line.contains("(read-only)"),
        "expected read-only banner: {line}"
    );

    let addr = ui_url
        .trim_start_matches("http://")
        .trim_end_matches("/ui/");

    let http_get = |path: &str| -> String {
        let mut stream = TcpStream::connect(addr).expect("connect to in-process UI server");
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        resp
    };

    let ui_resp = http_get("/ui/");
    assert!(ui_resp.starts_with("HTTP/1.1 200 OK"), "ui_resp: {ui_resp}");
    assert!(ui_resp.contains("<!DOCTYPE html>") || ui_resp.contains("<html"));

    let js_resp = http_get("/ui/js/main.js");
    assert!(js_resp.starts_with("HTTP/1.1 200 OK"));

    let health_resp = http_get("/v1/health");
    assert!(health_resp.starts_with("HTTP/1.1 200 OK"));
    assert!(health_resp.contains(r#""read_only":true"#));

    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(feature = "mcp")]
#[test]
fn test_cli_mcp_runs_in_process_over_stdio() {
    use std::io::Write;
    use std::process::Stdio;

    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("mcp.db");
    tucodb::Database::create(&db_path).unwrap();

    let mut child = Command::new(CLI_BIN)
        .env("PATH", "")
        .args(["mcp"])
        .arg(&db_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn tucodb mcp");

    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"test","version":"0.1"}}}}}}"#
        )
        .unwrap();
    }

    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "tucodb mcp failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("tucodb-mcp"),
        "expected initialize response, got: {stdout}"
    );
}

#[test]
fn test_cli_query_multi_graph_flags_and_dir() {
    let tmp = tempdir().unwrap();
    let social_path = tmp.path().join("social.db");
    let fin_dir = tmp.path().join("org");
    std::fs::create_dir_all(&fin_dir).unwrap();
    let fin_path = fin_dir.join("finance.db");

    let social = tucodb::Database::create(&social_path).unwrap();
    social
        .execute(
            r#"INSERT (Ada :Person {name: "Ada Lovelace"}), (Alan :Person {name: "Alan Turing"}), (Ada)-[:Knows]->(Alan)"#,
        )
        .unwrap();
    drop(social);

    let fin = tucodb::Database::create(&fin_path).unwrap();
    fin.execute(
        r#"INSERT (Ada :Customer {tier: "gold"}), (Alan :Customer {tier: "silver"}), (Ada)-[:Paid {amount: 250}]->(Alan)"#,
    )
    .unwrap();
    drop(fin);

    // 1. Explicit `--graph name=path.db` flags with `--csv`
    let out = Command::new(CLI_BIN)
        .args([
            "query",
            "--graph",
            &format!("social={}", social_path.display()),
            "--graph",
            &format!("org/finance={}", fin_path.display()),
            "--csv",
            r#"MATCH GRAPH social { (?p :Person) }, GRAPH "org/finance" AS fin { (?p)-[?tx :Paid]->(?to) } RETURN ?p@social.name AS ?name, ?tx, ?p@fin.tier AS ?tier"#,
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cli --graph failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let csv = String::from_utf8_lossy(&out.stdout);
    assert!(csv.contains("Ada Lovelace"), "csv:\n{csv}");
    assert!(csv.contains("_e0@\"\"org/finance\"\""), "csv:\n{csv}");
    assert!(csv.contains("gold"), "csv:\n{csv}");

    // 2. Recursive `--dir` discovery + `--default social` + `--path-edges`
    let out_dir = Command::new(CLI_BIN)
        .args([
            "query",
            "--dir",
            tmp.path().to_str().unwrap(),
            "--default",
            "social",
            "--csv",
            "--path-edges",
            r#"MATCH (?p :Person), GRAPH "org/finance" { (?p)=[ANY SHORTEST ?path :Paid+]=>(?to) } RETURN ?p, ?path"#,
        ])
        .output()
        .unwrap();
    assert!(
        out_dir.status.success(),
        "cli --dir failed: {}",
        String::from_utf8_lossy(&out_dir.stderr)
    );
    let csv_dir = String::from_utf8_lossy(&out_dir.stdout);
    assert!(
        csv_dir.contains("(Ada)-[_e0@\"\"org/finance\"\" :Paid]->(Alan)"),
        "expected qualified path edge in CSV:\n{csv_dir}"
    );

    // 3. Cross-graph ETL write via `--dir`
    let out_etl = Command::new(CLI_BIN)
        .args([
            "query",
            "--dir",
            tmp.path().to_str().unwrap(),
            r#"USE social MATCH (?p :Person), GRAPH "org/finance" { (?p) WHERE ?p.tier == "gold" } SET ?p.vip = true"#,
        ])
        .output()
        .unwrap();
    assert!(
        out_etl.status.success(),
        "cli multi-graph ETL failed: {}",
        String::from_utf8_lossy(&out_etl.stderr)
    );
    let check_vip = Command::new(CLI_BIN)
        .args([
            "query",
            "--csv",
            social_path.to_str().unwrap(),
            "MATCH (?p :Person) WHERE ?p.vip == true RETURN ?p",
        ])
        .output()
        .unwrap();
    assert!(check_vip.status.success());
    assert!(String::from_utf8_lossy(&check_vip.stdout).contains("Ada"));
}
