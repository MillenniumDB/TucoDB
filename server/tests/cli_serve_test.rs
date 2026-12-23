use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use tempfile::TempDir;
use tucodb::Database;

fn server_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tucodb-server"))
}

fn cli_bin() -> PathBuf {
    let srv = server_bin();
    let dir = srv.parent().expect("server binary has parent dir");
    let name = if cfg!(windows) {
        "tucodb.exe"
    } else {
        "tucodb"
    };
    let candidate = dir.join(name);
    assert!(
        candidate.is_file(),
        "Expected '{}' next to '{}'; build with `cargo build --bin tucodb` first",
        candidate.display(),
        srv.display()
    );
    candidate
}

struct RunningServer {
    child: Child,
    url: String,
}

impl RunningServer {
    fn spawn(args: &[&str]) -> Self {
        let mut child = Command::new(server_bin())
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn tucodb-server");

        let stdout = child.stdout.take().expect("captured stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .expect("failed to read startup line from tucodb-server");

        let url = line
            .split_whitespace()
            .find(|tok| tok.starts_with("http://"))
            .unwrap_or_else(|| panic!("Could not find URL in server startup banner: '{line}'"))
            .to_string();

        Self { child, url }
    }

    fn stop_gracefully(mut self) -> std::process::ExitStatus {
        #[cfg(unix)]
        {
            let pid = self.child.id().to_string();
            let _ = Command::new("kill").args(["-TERM", &pid]).status();
            self.child.wait().expect("failed to wait for server exit")
        }
        #[cfg(not(unix))]
        {
            let _ = self.child.kill();
            self.child.wait().expect("failed to wait for server exit")
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn test_cli_serve_single_db_remote_query_repl_and_clean_sigterm_unlock() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("my_graph");
    let db_str = db_path.to_str().unwrap();

    let srv = RunningServer::spawn(&["--port", "0", "--create-if-missing", db_str]);
    let cli = cli_bin();

    // 1. Remote INSERT via `tucodb query --url`
    let ins = Command::new(&cli)
        .args([
            "query",
            "--url",
            &srv.url,
            r#"INSERT (N1 :Person {name: "Ada", age: 36}), (N2 :Person {name: "Alan", age: 41})"#,
        ])
        .output()
        .unwrap();
    assert!(
        ins.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ins.stderr)
    );
    assert!(String::from_utf8_lossy(&ins.stdout).contains("nodes_created=2"));

    // 2. Remote CSV query
    let csv = Command::new(&cli)
        .args([
            "query",
            "--url",
            &srv.url,
            "--csv",
            "MATCH (?p :Person) ORDER BY ?p.age ASC RETURN ?p.name AS ?name, ?p.age AS ?age",
        ])
        .output()
        .unwrap();
    assert!(
        csv.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&csv.stderr)
    );
    let csv_out = String::from_utf8_lossy(&csv.stdout);
    assert_eq!(csv_out, "?name,?age\nAda,36\nAlan,41\n");

    // 3. Remote EXPLAIN
    let explain = Command::new(&cli)
        .args([
            "query",
            "--url",
            &srv.url,
            "EXPLAIN MATCH (?p :Person) RETURN ?p.name",
        ])
        .output()
        .unwrap();
    assert!(explain.status.success());
    assert!(String::from_utf8_lossy(&explain.stdout).contains("Physical Plan"));

    // 4. Remote interactive REPL piped over stdin
    let mut repl = Command::new(&cli)
        .args(["query", "--url", &srv.url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = repl.stdin.take().unwrap();
        writeln!(stdin, "MATCH (?p :Person) RETURN COUNT(*) AS ?n").unwrap();
        writeln!(stdin, "exit").unwrap();
    }
    let repl_out = repl.wait_with_output().unwrap();
    assert!(
        repl_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&repl_out.stderr)
    );
    let repl_stdout = String::from_utf8_lossy(&repl_out.stdout);
    assert!(repl_stdout.contains("TucoDB MQL Shell"));
    assert!(repl_stdout.contains("| 2"));

    // 5. Graceful SIGTERM releases the OS lock cleanly
    let _status = srv.stop_gracefully();
    #[cfg(unix)]
    assert!(
        _status.success(),
        "Expected clean exit 0 on SIGTERM, got {_status}"
    );

    let reopened = Database::open(&db_path).expect("Database lock must be released after SIGTERM");
    assert_eq!(reopened.stats().unwrap().node_count, 2);
}

#[test]
fn test_cli_serve_delegation_and_multi_db_token_query() {
    let data_dir = TempDir::new().unwrap();
    let g1_path = data_dir.path().join("alpha");
    {
        let db = Database::create(&g1_path).unwrap();
        db.execute(r#"INSERT (A1 :City {name: "Santiago"})"#)
            .unwrap();
    }

    let cli = cli_bin();

    // Verify `tucodb serve --help` delegates to sibling `tucodb-server`
    let help = Command::new(&cli)
        .args(["serve", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stderr).contains("--data-dir"));

    let srv = RunningServer::spawn(&[
        "--data-dir",
        data_dir.path().to_str().unwrap(),
        "--port",
        "0",
        "--admin-token",
        "cli-secret",
    ]);

    // Missing token fails with non-zero exit status
    let unauth = Command::new(&cli)
        .args([
            "query",
            "--url",
            &srv.url,
            "--db",
            "alpha",
            "MATCH (?c :City) RETURN ?c.name",
        ])
        .output()
        .unwrap();
    assert!(!unauth.status.success());
    assert!(String::from_utf8_lossy(&unauth.stderr).contains("UNAUTHORIZED"));

    // Valid token + --db succeeds
    let authed = Command::new(&cli)
        .args([
            "query",
            "--url",
            &srv.url,
            "--db",
            "alpha",
            "--token",
            "cli-secret",
            "--csv",
            "MATCH (?c :City) RETURN ?c.name AS ?city",
        ])
        .output()
        .unwrap();
    assert!(
        authed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&authed.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&authed.stdout), "?city\nSantiago\n");

    let _ = srv.stop_gracefully();
}

#[cfg(unix)]
#[test]
fn test_cli_remote_query_sigint_cancels_client_and_server_promptly() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("big_test");
    {
        let db = Database::create(&db_path).unwrap();
        let mut tx = db.begin_write().unwrap();
        for i in 0..80 {
            tx.execute(&format!(r#"INSERT (N{i} :T {{idx: {i}}})"#))
                .unwrap();
        }
        tx.commit().unwrap();
    }

    let srv = RunningServer::spawn(&["--port", "0", db_path.to_str().unwrap()]);
    let cli = cli_bin();

    // Launch a huge Cartesian query (40.96M rows) via `tucodb query --url`. CSV output is
    // flushed batch by batch, so its first line proves the query is streaming.
    let mut query_child = Command::new(&cli)
        .args([
            "query",
            "--url",
            &srv.url,
            "--csv",
            "MATCH (?a :T), (?b :T), (?c :T), (?d :T) RETURN ?a.idx",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Wait until rows are streaming: by then the CLI has installed its Ctrl+C handler. A fixed
    // sleep raced with process startup under load, and an early SIGINT killed the CLI before
    // the handler existed (no exit code 130).
    let mut stdout = BufReader::new(query_child.stdout.take().unwrap());
    let mut first_line = String::new();
    stdout.read_line(&mut first_line).unwrap();
    assert_eq!(first_line, "?a.idx\n", "query did not start streaming");
    // Keep draining stdout so the CLI never blocks on a full pipe.
    let drain = std::thread::spawn(move || std::io::copy(&mut stdout, &mut std::io::sink()));

    let start = std::time::Instant::now();
    let pid = query_child.id().to_string();
    let _ = Command::new("kill").args(["-INT", &pid]).status();

    let out = query_child.wait_with_output().unwrap();
    let cancel_elapsed = start.elapsed();
    let _ = drain.join();
    assert!(
        cancel_elapsed < std::time::Duration::from_secs(3),
        "Ctrl+C took too long ({cancel_elapsed:?})"
    );
    assert_eq!(
        out.status.code(),
        Some(130),
        "Expected exit 130 on SIGINT, got {:?}, stderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );

    // Server must have cancelled the abandoned stream and released its read permit promptly.
    let write_start = std::time::Instant::now();
    let ins = Command::new(&cli)
        .args([
            "query",
            "--url",
            &srv.url,
            r#"INSERT (AfterCtrlC :T {idx: 999})"#,
        ])
        .output()
        .unwrap();
    assert!(
        ins.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ins.stderr)
    );
    assert!(
        write_start.elapsed() < std::time::Duration::from_secs(3),
        "Server write stalled after client SIGINT"
    );

    let _ = srv.stop_gracefully();
}
