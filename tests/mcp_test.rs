//! MCP protocol tests (compiled only with the `mcp` feature). Run with:
//! `cargo test --test mcp_test`
#![cfg(feature = "mcp")]

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use serde_json::{Value as JsonValue, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tucodb::Database;
use tucodb::server::{ServerConfig, start_server_single};

const CREATE_INDEX: &str = r#"
CREATE BM25 INDEX "paper_bm25" WITH {
    property: "body", normalization: "nfkdCasefold", tokenization: "wsSplitPunc",
    stopwords: "en", k1: 1.2, b: 0.75
}
"#;

fn seed(db: &Database) {
    use tucodb::{Params, Tensor, Value};
    let papers = [
        (
            "P1",
            "graph database indexing",
            "the bm25 and sparse inverted postings",
            [1.0f32, 0.0, 0.0, 0.0],
        ),
        (
            "P2",
            "vector search",
            "dense embeddings and graphs",
            [0.0, 1.0, 0.0, 0.0],
        ),
        (
            "P3",
            "hybrid retrieval",
            "bm25 hybrid graph fusion",
            [1.0, 1.0, 0.0, 0.0],
        ),
    ];
    for (name, title, body, emb) in papers {
        let mut params = Params::new();
        params.insert("title", Value::string(title));
        params.insert("body", Value::string(body));
        params.insert("emb", Value::Tensor(Tensor::F32(emb.to_vec().into())));
        db.execute_with_params(
            &format!("INSERT ({name} :Paper :Published {{title:$title, body:$body, emb:$emb}})"),
            &params,
        )
        .unwrap();
    }
    db.execute(CREATE_INDEX).unwrap();
}

fn ephemeral_cfg() -> ServerConfig {
    ServerConfig::default().with_bind_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
}

async fn seeded_server() -> (TempDir, tucodb::server::ServerHandle) {
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("mcp.db")).unwrap();
    seed(&db);
    let srv = start_server_single(Arc::new(db), ephemeral_cfg())
        .await
        .unwrap();
    (dir, srv)
}

/// Minimal HTTP/1.1 POST returning (status, body). Handles Content-Length and chunked bodies.
async fn http_post(addr: SocketAddr, path: &str, body: &JsonValue) -> (u16, String) {
    let payload = serde_json::to_vec(body).unwrap();
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        payload.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.write_all(&payload).await.unwrap();
    stream.flush().await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = std::str::from_utf8(&raw[..end]).unwrap();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let body_bytes = &raw[end + 4..];
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if chunked {
        let mut out = Vec::new();
        let mut data = body_bytes;
        while let Some(crlf) = data.windows(2).position(|w| w == b"\r\n") {
            let size =
                usize::from_str_radix(std::str::from_utf8(&data[..crlf]).unwrap().trim(), 16)
                    .unwrap();
            if size == 0 {
                break;
            }
            data = &data[crlf + 2..];
            out.extend_from_slice(&data[..size]);
            data = &data[size + 2..];
        }
        out
    } else {
        body_bytes.to_vec()
    };
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn rpc(method: &str, params: JsonValue, id: u64) -> JsonValue {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

async fn call_tool(addr: SocketAddr, name: &str, args: JsonValue) -> JsonValue {
    let (status, body) = http_post(
        addr,
        "/mcp",
        &rpc("tools/call", json!({ "name": name, "arguments": args }), 1),
    )
    .await;
    assert_eq!(status, 200, "body: {body}");
    serde_json::from_str(&body).unwrap()
}

fn tool_text(resp: &JsonValue) -> String {
    resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn test_initialize_and_tools_list() {
    let (_dir, srv) = seeded_server().await;
    let addr = srv.addr();

    let (status, body) = http_post(
        addr,
        "/mcp",
        &rpc("initialize", json!({ "protocolVersion": "2025-06-18" }), 1),
    )
    .await;
    assert_eq!(status, 200);
    let resp: JsonValue = serde_json::from_str(&body).unwrap();
    assert_eq!(resp["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(resp["result"]["serverInfo"]["name"], "tucodb-mcp");
    assert!(resp["result"]["capabilities"]["tools"].is_object());

    let (status, body) = http_post(addr, "/mcp", &rpc("tools/list", json!({}), 2)).await;
    assert_eq!(status, 200);
    let resp: JsonValue = serde_json::from_str(&body).unwrap();
    let names: Vec<&str> = resp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for expected in [
        "list_databases",
        "get_schema",
        "query",
        "explain",
        "bm25_search",
        "hybrid_search",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
    assert!(
        !names.contains(&"execute"),
        "execute must be hidden without --allow-writes"
    );
    // Each tool advertises a JSON Schema.
    for t in resp["result"]["tools"].as_array().unwrap() {
        assert_eq!(t["inputSchema"]["type"], "object");
    }
    srv.shutdown().await;
}

#[tokio::test]
async fn test_query_schema_and_explain_tools() {
    let (_dir, srv) = seeded_server().await;
    let addr = srv.addr();

    let resp = call_tool(
        addr,
        "query",
        json!({ "mql": "MATCH (?p :Paper) RETURN ?p.title ORDER BY ?p.title" }),
    )
    .await;
    assert_eq!(resp["result"]["isError"], false, "{resp}");
    let parsed: JsonValue = serde_json::from_str(&tool_text(&resp)).unwrap();
    assert_eq!(parsed["rows"].as_array().unwrap().len(), 3);

    let resp = call_tool(addr, "get_schema", json!({})).await;
    let schema: JsonValue = serde_json::from_str(&tool_text(&resp)).unwrap();
    assert!(
        schema["labels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["name"] == "Paper")
    );

    let resp = call_tool(
        addr,
        "explain",
        json!({ "mql": "MATCH (?p :Paper) RETURN ?p.title" }),
    )
    .await;
    assert_eq!(resp["result"]["isError"], false);
    assert!(!tool_text(&resp).is_empty());

    let resp = call_tool(addr, "list_databases", json!({})).await;
    let dbs: JsonValue = serde_json::from_str(&tool_text(&resp)).unwrap();
    assert!(
        dbs.as_array()
            .unwrap()
            .iter()
            .any(|d| d["name"] == "default")
    );
    srv.shutdown().await;
}

#[tokio::test]
async fn test_bm25_and_hybrid_search_tools() {
    let (_dir, srv) = seeded_server().await;
    let addr = srv.addr();

    let resp = call_tool(
        addr,
        "bm25_search",
        json!({ "index": "paper_bm25", "query": "bm25 graph", "limit": 3 }),
    )
    .await;
    assert_eq!(resp["result"]["isError"], false, "{resp}");
    let parsed: JsonValue = serde_json::from_str(&tool_text(&resp)).unwrap();
    assert!(
        !parsed["rows"].as_array().unwrap().is_empty(),
        "bm25 returned no rows"
    );

    let resp = call_tool(
        addr,
        "hybrid_search",
        json!({
            "sparse_index": "paper_bm25", "sparse_query": "bm25 graph",
            "dense_property": "emb", "dense_query": [1.0, 0.0, 0.0, 0.0],
            "dense_metric": "cosine", "fusion": "rrf", "limit": 3
        }),
    )
    .await;
    assert_eq!(resp["result"]["isError"], false, "{resp}");
    let parsed: JsonValue = serde_json::from_str(&tool_text(&resp)).unwrap();
    assert!(
        !parsed["rows"].as_array().unwrap().is_empty(),
        "hybrid returned no rows"
    );
    srv.shutdown().await;
}

#[tokio::test]
async fn test_read_only_enforcement_and_allow_writes() {
    let (_dir, srv) = seeded_server().await;
    let addr = srv.addr();
    // execute is rejected when writes are disabled.
    let resp = call_tool(
        addr,
        "execute",
        json!({ "mql": "INSERT (X :Tmp {name:\"x\"})" }),
    )
    .await;
    assert_eq!(resp["result"]["isError"], true);
    assert!(tool_text(&resp).contains("Writes are disabled"));
    srv.shutdown().await;

    // With allow_writes, execute is listed and works.
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("rw.db")).unwrap();
    let cfg = ephemeral_cfg().with_mcp_allow_writes(true);
    let srv = start_server_single(Arc::new(db), cfg).await.unwrap();
    let addr = srv.addr();
    let (_, body) = http_post(addr, "/mcp", &rpc("tools/list", json!({}), 1)).await;
    let resp: JsonValue = serde_json::from_str(&body).unwrap();
    let names: Vec<&str> = resp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"execute"));
    let resp = call_tool(
        addr,
        "execute",
        json!({ "mql": "INSERT (X :Tmp {name:\"x\"})" }),
    )
    .await;
    assert_eq!(resp["result"]["isError"], false, "{resp}");
    let summary: JsonValue = serde_json::from_str(&tool_text(&resp)).unwrap();
    assert_eq!(summary["nodes_created"], 1);
    srv.shutdown().await;
}

#[tokio::test]
async fn test_query_timeout() {
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("timeout.db")).unwrap();
    let inserts: String = (0..1500)
        .map(|i| format!("(N{i} :Item {{idx:{i}}})"))
        .collect::<Vec<_>>()
        .join(",");
    db.execute(&format!("INSERT {inserts}")).unwrap();
    let srv = start_server_single(Arc::new(db), ephemeral_cfg())
        .await
        .unwrap();
    let addr = srv.addr();
    // 1500 x 1500 cross product cannot finish in 1 ms.
    let resp = call_tool(
        addr,
        "query",
        json!({ "mql": "MATCH (?a :Item), (?b :Item) RETURN ?a.idx, ?b.idx", "timeout_ms": 1 }),
    )
    .await;
    assert_eq!(resp["result"]["isError"], true);
    assert!(
        tool_text(&resp).to_lowercase().contains("timed out"),
        "{}",
        tool_text(&resp)
    );
    srv.shutdown().await;
}

#[tokio::test]
async fn test_stdio_transport() {
    use std::process::{Command, Stdio};
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("stdio.db");
    let db = Database::create(&db_path).unwrap();
    seed(&db);
    drop(db);

    let bin = env!("CARGO_BIN_EXE_tucodb");
    let mut child = Command::new(bin)
        .args(["mcp", db_path.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let init = rpc("initialize", json!({ "protocolVersion": "2024-11-05" }), 1);
    let call = rpc(
        "tools/call",
        json!({ "name": "query", "arguments": { "mql": "MATCH (?p :Paper) RETURN ?p.title" } }),
        2,
    );
    writeln!(stdin, "{init}").unwrap();
    writeln!(stdin, "{call}").unwrap();
    stdin.flush().unwrap();
    drop(stdin); // close stdin -> server exits after processing

    let mut stdout = child.stdout.take().unwrap();
    let mut out = String::new();
    stdout.read_to_string(&mut out).unwrap();
    let status = child.wait().unwrap();
    assert!(status.success());

    let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 2, "expected 2 responses, got: {out}");
    let init_resp: JsonValue = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(init_resp["result"]["protocolVersion"], "2024-11-05");
    let call_resp: JsonValue = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(call_resp["result"]["isError"], false);
    let parsed: JsonValue =
        serde_json::from_str(call_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["rows"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn test_mcp_execute_enforces_token_write_scope() {
    use tucodb::server::{DatabaseManager, TokenRole, TokenStore, start_server_with_parts};

    let dir = TempDir::new().unwrap();
    let mgr =
        Arc::new(DatabaseManager::multi(dir.path().to_path_buf(), Default::default()).unwrap());
    mgr.create("alpha").unwrap();
    mgr.create("beta").unwrap();

    let tokens = Arc::new(TokenStore::new(Some("admin-secret"), None).unwrap());
    let (_, ro_token) = tokens
        .mint("ro".into(), TokenRole::ReadOnly, vec!["alpha".into()])
        .unwrap();
    let (_, rw_token) = tokens
        .mint("rw".into(), TokenRole::ReadWrite, vec!["alpha".into()])
        .unwrap();

    let cfg = ephemeral_cfg().with_mcp_allow_writes(true);
    let srv = start_server_with_parts(mgr, tokens, cfg).await.unwrap();
    let addr = srv.addr();

    async fn post_mcp_with_auth(
        addr: SocketAddr,
        token: &str,
        body: &JsonValue,
    ) -> (u16, JsonValue) {
        let payload = serde_json::to_vec(body).unwrap();
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        stream.write_all(&payload).await.unwrap();
        stream.flush().await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = std::str::from_utf8(&raw[..end]).unwrap();
        let status: u16 = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let parsed = serde_json::from_slice(&raw[end + 4..]).unwrap();
        (status, parsed)
    }

    // Read-only token must be denied write access on alpha even when --allow-writes is enabled.
    let exec_alpha = rpc(
        "tools/call",
        json!({
            "name": "execute",
            "arguments": { "database": "alpha", "mql": "INSERT (X :T {v: 1})" }
        }),
        1,
    );
    let (status, resp) = post_mcp_with_auth(addr, &ro_token, &exec_alpha).await;
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], true);
    assert!(tool_text(&resp).contains("not authorized to write"));

    // Read-write token scoped to alpha succeeds on alpha, but is denied on beta.
    let (status, resp) = post_mcp_with_auth(addr, &rw_token, &exec_alpha).await;
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], false, "{resp}");

    let exec_beta = rpc(
        "tools/call",
        json!({
            "name": "execute",
            "arguments": { "database": "beta", "mql": "INSERT (Y :T {v: 2})" }
        }),
        2,
    );
    let (status, resp) = post_mcp_with_auth(addr, &rw_token, &exec_beta).await;
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], true);
    assert!(tool_text(&resp).contains("not authorized to write"));

    srv.shutdown().await;
}
