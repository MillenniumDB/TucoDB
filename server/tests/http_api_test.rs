use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value as JsonValue, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tucodb::{Database, DatabaseConfig};
use tucodb_server::{ServerConfig, start_server_multi, start_server_single};

struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn json(&self) -> JsonValue {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "Failed to parse JSON body (status {}): {e}\nBody: {}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Minimal HTTP/1.1 client over `TcpStream` (supports Content-Length and chunked transfer encoding).
async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body).await.unwrap();
    }
    stream.flush().await.unwrap();

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();

    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response missing header terminator");
    let header_str = std::str::from_utf8(&raw[..header_end]).unwrap();
    let mut lines = header_str.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();

    let mut resp_headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            resp_headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let raw_body = &raw[header_end + 4..];
    let body = if resp_headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        decode_chunked(raw_body)
    } else {
        raw_body.to_vec()
    };

    HttpResponse {
        status,
        headers: resp_headers,
        body,
    }
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(crlf) = data.windows(2).position(|w| w == b"\r\n") {
        let size_str = std::str::from_utf8(&data[..crlf]).unwrap().trim();
        let size_hex = size_str.split(';').next().unwrap();
        let size = usize::from_str_radix(size_hex, 16).unwrap();
        data = &data[crlf + 2..];
        if size == 0 {
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    out
}

async fn json_req(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<JsonValue>,
) -> HttpResponse {
    let bytes = body
        .map(|b| serde_json::to_vec(&b).unwrap())
        .unwrap_or_default();
    let auth_header;
    let mut hdrs: Vec<(&str, &str)> = vec![("Content-Type", "application/json")];
    if let Some(tok) = token {
        auth_header = format!("Bearer {tok}");
        hdrs.push(("Authorization", &auth_header));
    }
    http_request(addr, method, path, &hdrs, &bytes).await
}

fn ephemeral_cfg() -> ServerConfig {
    ServerConfig::default().with_bind_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
}

#[tokio::test]
async fn test_single_db_crud_typed_values_tensors_explain_and_shutdown_unlocks() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(Database::create(dir.path()).unwrap());
    let srv = start_server_single(db, ephemeral_cfg()).await.unwrap();
    let addr = srv.addr();

    // 1. Health check
    let health = json_req(addr, "GET", "/v1/health", None, None).await;
    assert_eq!(health.status, 200);
    let hj = health.json();
    assert_eq!(hj["status"], "ok");
    assert_eq!(hj["mode"], "single");
    assert_eq!(hj["read_only"], false);

    // 2. Execute with typed params: FLOAT32 tensor via b64, FLOAT64 tensor via values,
    //    Decimal, DateTime, huge i64, and a Dict containing a literal "$t" key.
    let f32_bytes: Vec<u8> = [1.0f32, 0.5, -0.25]
        .iter()
        .flat_map(|x| x.to_le_bytes())
        .collect();
    let f32_b64 = BASE64.encode(&f32_bytes);

    let exec = json_req(
        addr,
        "POST",
        "/v1/execute",
        None,
        Some(json!({
            "mql": r#"INSERT (N1 :Person {name: "Ada", emb32: $e32, emb64: $e64, price: $dec, born: $dt, big: $big, meta: $meta}),
                             (0xCAFE :HexNode),
                             (N1)-[:LINK]->(0xCAFE)"#,
            "params": {
                "e32": { "$t": "tensor", "dtype": "FLOAT32", "b64": f32_b64 },
                "e64": { "$t": "tensor", "dtype": "FLOAT64", "values": [2.0, 4.0] },
                "dec": { "$t": "dec", "v": "123.45" },
                "dt": { "$t": "dt", "kind": "date", "v": "1815-12-10" },
                "big": { "$t": "i64", "v": "9007199254740999" },
                "meta": { "$t": "dict", "v": { "$t": "not_a_tag", "ok": true } }
            }
        })),
    )
    .await;
    assert_eq!(exec.status, 200, "body: {}", exec.text());
    assert_eq!(exec.json()["summary"]["nodes_created"], 2);
    assert_eq!(exec.json()["summary"]["edges_created"], 1);

    // 3. Query in default `typed` format
    let q = json_req(
        addr,
        "POST",
        "/v1/query",
        None,
        Some(json!({
            "mql": "MATCH (?a :Person)=[ANY SHORTEST ?p :LINK+]=>(?b) RETURN ?a, ?a.emb32, ?a.emb64, ?a.price, ?a.born, ?a.big, ?a.meta, ?p"
        })),
    )
    .await;
    assert_eq!(q.status, 200, "body: {}", q.text());
    let qj = q.json();
    let row = &qj["rows"][0];
    assert_eq!(row[0]["$t"], "node");
    assert_eq!(row[0]["kind"], "string");
    assert_eq!(row[0]["v"], "N1");

    assert_eq!(row[1]["$t"], "tensor");
    assert_eq!(row[1]["dtype"], "FLOAT32");
    assert_eq!(row[1]["dim"], 3);
    assert_eq!(row[1]["b64"], f32_b64);

    assert_eq!(row[2]["$t"], "tensor");
    assert_eq!(row[2]["dtype"], "FLOAT64");
    assert_eq!(row[2]["dim"], 2);

    assert_eq!(row[3]["$t"], "dec");
    assert_eq!(row[3]["v"], "123.45");

    assert_eq!(row[4]["$t"], "dt");
    assert_eq!(row[4]["kind"], "date");
    assert_eq!(row[4]["v"], "1815-12-10");

    assert_eq!(row[5]["$t"], "i64");
    assert_eq!(row[5]["v"], "9007199254740999");

    assert_eq!(row[6]["$t"], "dict");
    assert_eq!(row[6]["v"]["$t"], "not_a_tag");
    assert_eq!(row[6]["v"]["ok"], true);

    assert_eq!(row[7]["$t"], "path");
    assert_eq!(row[7]["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(row[7]["nodes"][1]["kind"], "hex");
    assert_eq!(row[7]["steps"][0]["label"], "LINK");

    // 4. Query in `plain` format
    let q_plain = json_req(
        addr,
        "POST",
        "/v1/query",
        None,
        Some(json!({
            "mql": "MATCH (?a :Person) RETURN ?a, ?a.emb64",
            "format": "plain"
        })),
    )
    .await;
    assert_eq!(q_plain.status, 200);
    let pj = q_plain.json();
    assert_eq!(pj["rows"][0][0], "N1");
    assert_eq!(pj["rows"][0][1], json!([2.0, 4.0]));

    // 5. Stats, schema, explain, flush, check-integrity
    let stats = json_req(addr, "GET", "/v1/stats", None, None).await;
    assert_eq!(stats.status, 200);
    assert_eq!(stats.json()["node_count"], 2);

    let schema = json_req(addr, "GET", "/v1/schema", None, None).await;
    assert_eq!(schema.status, 200);
    let sj = schema.json();
    assert_eq!(sj["tensors"].as_array().unwrap().len(), 2);

    let explain = json_req(
        addr,
        "POST",
        "/v1/explain",
        None,
        Some(json!({ "mql": "MATCH (?p :Person) RETURN ?p.name", "analyze": true })),
    )
    .await;
    assert_eq!(explain.status, 200);
    assert!(
        explain.json()["text"]
            .as_str()
            .unwrap()
            .contains("Physical Plan")
    );
    assert_eq!(explain.json()["report"]["analyze"], true);

    let flush = json_req(addr, "POST", "/v1/flush", None, Some(json!({}))).await;
    assert_eq!(flush.status, 200);

    let integrity = json_req(addr, "POST", "/v1/check-integrity", None, Some(json!({}))).await;
    assert_eq!(integrity.status, 200);
    assert_eq!(integrity.json()["ok"], true);

    // 6. Graceful shutdown releases the OS file lock so Database::open succeeds immediately.
    srv.shutdown().await;
    let reopened = Database::open(dir.path()).unwrap();
    assert_eq!(reopened.stats().unwrap().node_count, 2);
}

#[tokio::test]
async fn test_atomic_batch_tx_commits_and_rolls_back() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(Database::create(dir.path()).unwrap());
    let srv = start_server_single(db, ephemeral_cfg()).await.unwrap();
    let addr = srv.addr();

    // Commit batch with read-your-own-writes query
    let ok_tx = json_req(
        addr,
        "POST",
        "/v1/tx",
        None,
        Some(json!({
            "statements": [
                { "mql": r#"INSERT (N1 :Person {name: "Ada"})"# },
                { "mql": r#"INSERT (N2 :Person {name: "Alan"}), (N1)-[:KNOWS]->(N2)"# },
                { "mql": "MATCH (?a)-[:KNOWS]->(?b) RETURN ?a.name, ?b.name", "mode": "query" }
            ]
        })),
    )
    .await;
    assert_eq!(ok_tx.status, 200, "body: {}", ok_tx.text());
    let tj = ok_tx.json();
    assert_eq!(tj["results"].as_array().unwrap().len(), 3);
    assert_eq!(tj["results"][2]["type"], "query");
    assert_eq!(tj["results"][2]["rows"][0], json!(["Ada", "Alan"]));

    // Failing second statement rolls back first statement atomically
    let bad_tx = json_req(
        addr,
        "POST",
        "/v1/tx",
        None,
        Some(json!({
            "statements": [
                { "mql": r#"INSERT (N3 :Person {name: "ShouldRollBack"})"# },
                { "mql": "THIS IS NOT VALID MQL" }
            ]
        })),
    )
    .await;
    assert_eq!(bad_tx.status, 400);
    assert_eq!(bad_tx.json()["error"]["code"], "PARSE_ERROR");

    let check = json_req(
        addr,
        "POST",
        "/v1/query",
        None,
        Some(json!({ "mql": "MATCH (?p :Person) RETURN ?p.name" })),
    )
    .await;
    assert_eq!(check.status, 200);
    assert_eq!(check.json()["rows"].as_array().unwrap().len(), 2);

    srv.shutdown().await;
}

#[tokio::test]
async fn test_ndjson_streaming_and_disconnect_releases_read_permit() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(Database::create(dir.path()).unwrap());
    // Insert 40 nodes so streaming spans multiple batches.
    {
        let mut tx = db.begin_write().unwrap();
        for i in 0..40 {
            tx.execute(&format!(r#"INSERT (N{i} :Item {{idx: {i}}})"#))
                .unwrap();
        }
        tx.commit().unwrap();
    }

    let srv = start_server_single(db, ephemeral_cfg()).await.unwrap();
    let addr = srv.addr();

    // 1. Full multi-batch NDJSON stream
    let resp = json_req(
        addr,
        "POST",
        "/v1/query/stream",
        None,
        Some(json!({
            "mql": "MATCH (?x :Item) ORDER BY ?x.idx ASC RETURN ?x.idx",
            "batch_size": 7
        })),
    )
    .await;
    assert_eq!(resp.status, 200);
    assert_eq!(
        resp.headers.get("content-type").map(String::as_str),
        Some("application/x-ndjson")
    );

    let frames: Vec<JsonValue> = resp
        .text()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(frames.first().unwrap()["type"], "meta");
    assert_eq!(frames.first().unwrap()["columns"], json!(["?x.idx"]));
    assert_eq!(frames.last().unwrap()["type"], "done");
    assert_eq!(frames.last().unwrap()["row_count"], 40);

    let mut collected = Vec::new();
    let mut batch_count = 0usize;
    for f in &frames {
        if f["type"] == "rows" {
            batch_count += 1;
            for r in f["rows"].as_array().unwrap() {
                collected.push(r[0].as_i64().unwrap());
            }
        }
    }
    assert!(batch_count >= 6);
    assert_eq!(collected, (0..40).collect::<Vec<i64>>());

    // 2. Parse error in stream emits terminal `error` frame cleanly
    let err_stream = json_req(
        addr,
        "POST",
        "/v1/query/stream",
        None,
        Some(json!({ "mql": "INVALID MQL" })),
    )
    .await;
    assert_eq!(err_stream.status, 200);
    let err_frame: JsonValue = serde_json::from_str(err_stream.text().trim()).unwrap();
    assert_eq!(err_frame["type"], "error");
    assert_eq!(err_frame["code"], "PARSE_ERROR");

    // 3. Abrupt client disconnect mid-stream (Cartesian product of 40x40x40 = 64,000 rows)
    //    must cancel the stream and release OwnedReadPermit so a write succeeds immediately.
    let body = serde_json::to_vec(&json!({
        "mql": "MATCH (?a :Item), (?b :Item), (?c :Item) RETURN ?a.idx, ?b.idx, ?c.idx",
        "batch_size": 1
    }))
    .unwrap();
    {
        let mut raw = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST /v1/query/stream HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        raw.write_all(req.as_bytes()).await.unwrap();
        raw.write_all(&body).await.unwrap();
        raw.flush().await.unwrap();

        // Read just the first chunk and drop the socket mid-stream.
        let mut peek = [0u8; 256];
        let n = raw.read(&mut peek).await.unwrap();
        assert!(n > 0);
    }

    // Subsequent write must succeed quickly without deadlocking on the abandoned stream.
    let write_res = tokio::time::timeout(
        Duration::from_secs(5),
        json_req(
            addr,
            "POST",
            "/v1/execute",
            None,
            Some(json!({ "mql": r#"INSERT (AfterDrop :Item {idx: 999})"# })),
        ),
    )
    .await
    .expect("Write stalled after streaming client disconnected");
    assert_eq!(write_res.status, 200);

    srv.shutdown().await;
}

#[tokio::test]
async fn test_multi_db_lifecycle_import_snapshot_and_scoped_tokens() {
    let data_dir = TempDir::new().unwrap();
    let cfg = ephemeral_cfg().with_admin_token("super-secret-admin");
    let srv = start_server_multi(
        data_dir.path().to_path_buf(),
        DatabaseConfig::default(),
        cfg,
    )
    .await
    .unwrap();
    let addr = srv.addr();

    // Missing auth rejected on protected routes, allowed on /v1/health
    assert_eq!(
        json_req(addr, "GET", "/v1/health", None, None).await.status,
        200
    );
    assert_eq!(
        json_req(addr, "GET", "/v1/dbs", None, None).await.status,
        401
    );
    assert_eq!(
        json_req(addr, "GET", "/v1/dbs", Some("wrong-token"), None)
            .await
            .status,
        401
    );

    // Invalid / path-traversal DB names rejected
    for bad in ["../escape", "_server", "a/b", ".hidden", ""] {
        let r = json_req(
            addr,
            "POST",
            "/v1/dbs",
            Some("super-secret-admin"),
            Some(json!({ "name": bad })),
        )
        .await;
        assert_eq!(r.status, 400, "bad name '{bad}' should be rejected");
    }

    // Create graph `g1` and insert data + tensor + BM25 index
    let created = json_req(
        addr,
        "POST",
        "/v1/dbs",
        Some("super-secret-admin"),
        Some(json!({ "name": "g1" })),
    )
    .await;
    assert_eq!(created.status, 201);

    let ins = json_req(
        addr,
        "POST",
        "/v1/dbs/g1/execute",
        Some("super-secret-admin"),
        Some(json!({
            "mql": r#"INSERT (N1 :Doc {text: "graph search", emb: $e})"#,
            "params": { "e": { "$t": "tensor", "dtype": "FLOAT32", "values": [1.0, 0.0, 0.0] } }
        })),
    )
    .await;
    assert_eq!(ins.status, 200, "body: {}", ins.text());

    let idx = json_req(
        addr,
        "POST",
        "/v1/dbs/g1/execute",
        Some("super-secret-admin"),
        Some(json!({ "mql": r#"CREATE BM25 INDEX "doc_bm25" WITH { property: "text" }"# })),
    )
    .await;
    assert_eq!(idx.status, 200, "body: {}", idx.text());

    // Bulk import `.qm` into `g2`
    let qm = b"A1 :Person name:\"Alice\"\nA2 :Person name:\"Bob\"\nA1->A2 :KNOWS\n";
    let auth_hdr = "Bearer super-secret-admin";
    let imp = http_request(
        addr,
        "POST",
        "/v1/dbs/g2/import",
        &[("Authorization", auth_hdr), ("Content-Type", "text/plain")],
        qm,
    )
    .await;
    assert_eq!(imp.status, 201, "body: {}", imp.text());
    assert_eq!(imp.json()["summary"]["node_count"], 2);
    assert_eq!(imp.json()["summary"]["edge_count"], 1);

    // Consistent snapshot export of `g1` (with tensors + BM25 index) & restore into `g1_copy`
    let snap = http_request(
        addr,
        "GET",
        "/v1/dbs/g1/snapshot",
        &[("Authorization", auth_hdr)],
        &[],
    )
    .await;
    assert_eq!(snap.status, 200);
    assert_eq!(
        snap.headers.get("content-type").map(String::as_str),
        Some("application/x-tar")
    );
    assert!(!snap.body.is_empty());

    let restored = http_request(
        addr,
        "POST",
        "/v1/dbs/g1_copy/snapshot",
        &[
            ("Authorization", auth_hdr),
            ("Content-Type", "application/x-tar"),
        ],
        &snap.body,
    )
    .await;
    assert_eq!(restored.status, 201, "body: {}", restored.text());

    let copy_schema = json_req(
        addr,
        "GET",
        "/v1/dbs/g1_copy/schema",
        Some("super-secret-admin"),
        None,
    )
    .await;
    assert_eq!(copy_schema.status, 200);
    let csj = copy_schema.json();
    assert_eq!(csj["stats"]["node_count"], 1);
    assert_eq!(csj["tensors"][0]["key_name"], "emb");
    assert_eq!(csj["secondary_indexes"][0]["name"], "doc_bm25");

    // Mint scoped `read-only` token for `g1` only
    let mint_ro = json_req(
        addr,
        "POST",
        "/v1/tokens",
        Some("super-secret-admin"),
        Some(json!({ "label": "reader-g1", "role": "read-only", "graphs": ["g1"] })),
    )
    .await;
    assert_eq!(mint_ro.status, 201);
    let ro_json = mint_ro.json();
    let ro_id = ro_json["id"].as_str().unwrap().to_string();
    let ro_secret = ro_json["token"].as_str().unwrap().to_string();

    // Read-only token can read g1, sees only g1 in /v1/dbs, cannot read g2, cannot write g1
    assert_eq!(
        json_req(addr, "GET", "/v1/dbs/g1/stats", Some(&ro_secret), None)
            .await
            .status,
        200
    );
    let ro_dbs = json_req(addr, "GET", "/v1/dbs", Some(&ro_secret), None)
        .await
        .json();
    assert_eq!(ro_dbs["databases"].as_array().unwrap().len(), 1);
    assert_eq!(ro_dbs["databases"][0]["name"], "g1");
    assert_eq!(
        json_req(addr, "GET", "/v1/dbs/g2/stats", Some(&ro_secret), None)
            .await
            .status,
        403
    );
    assert_eq!(
        json_req(
            addr,
            "POST",
            "/v1/dbs/g1/execute",
            Some(&ro_secret),
            Some(json!({ "mql": "INSERT (X :X)" }))
        )
        .await
        .status,
        403
    );

    // Mint scoped `read-write` token for `g2`
    let mint_rw = json_req(
        addr,
        "POST",
        "/v1/tokens",
        Some("super-secret-admin"),
        Some(json!({ "label": "writer-g2", "role": "read-write", "graphs": ["g2"] })),
    )
    .await;
    assert_eq!(mint_rw.status, 201);
    let rw_secret = mint_rw.json()["token"].as_str().unwrap().to_string();
    assert_eq!(
        json_req(
            addr,
            "POST",
            "/v1/dbs/g2/execute",
            Some(&rw_secret),
            Some(json!({ "mql": r#"INSERT (A3 :Person {name: "Carol"})"# }))
        )
        .await
        .status,
        200
    );
    assert_eq!(
        json_req(
            addr,
            "POST",
            "/v1/dbs/g1/execute",
            Some(&rw_secret),
            Some(json!({ "mql": "INSERT (X :X)" }))
        )
        .await
        .status,
        403
    );

    // Revoke read-only token -> immediately rejected
    let rev = json_req(
        addr,
        "DELETE",
        &format!("/v1/tokens/{ro_id}"),
        Some("super-secret-admin"),
        None,
    )
    .await;
    assert_eq!(rev.status, 200);
    assert_eq!(
        json_req(addr, "GET", "/v1/dbs/g1/stats", Some(&ro_secret), None)
            .await
            .status,
        401
    );

    // Delete `g1_copy`
    let del = json_req(
        addr,
        "DELETE",
        "/v1/dbs/g1_copy",
        Some("super-secret-admin"),
        None,
    )
    .await;
    assert_eq!(del.status, 200);
    assert_eq!(
        json_req(
            addr,
            "GET",
            "/v1/dbs/g1_copy/stats",
            Some("super-secret-admin"),
            None
        )
        .await
        .status,
        404
    );

    // Restart server and verify minted `rw_secret` persisted on disk
    srv.shutdown().await;
    let srv2 = start_server_multi(
        data_dir.path().to_path_buf(),
        DatabaseConfig::default(),
        ephemeral_cfg().with_admin_token("super-secret-admin"),
    )
    .await
    .unwrap();
    let stats_after_restart = json_req(
        srv2.addr(),
        "GET",
        "/v1/dbs/g2/stats",
        Some(&rw_secret),
        None,
    )
    .await;
    assert_eq!(stats_after_restart.status, 200);
    assert_eq!(stats_after_restart.json()["node_count"], 3);
    srv2.shutdown().await;
}

#[tokio::test]
async fn test_non_loopback_auth_guard_read_only_and_cors() {
    let dir = TempDir::new().unwrap();
    {
        let db = Database::create(dir.path()).unwrap();
        db.execute(r#"INSERT (N1 :Person {name: "Ada"})"#).unwrap();
    }

    // 1. Non-loopback bind without auth fails fast
    let db = Arc::new(
        Database::open_with_config(dir.path(), DatabaseConfig::default().with_read_only(true))
            .unwrap(),
    );
    let non_loopback_cfg = ServerConfig::default()
        .with_bind_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0));
    let err = start_server_single(Arc::clone(&db), non_loopback_cfg)
        .await
        .err()
        .expect("Non-loopback bind without auth must be rejected");
    assert_eq!(err.code, "AUTH_REQUIRED_FOR_NON_LOOPBACK");

    // 2. Read-only mode + CORS preflight
    let ro_cfg = ephemeral_cfg().with_cors_origins(vec!["http://localhost:5173".into()]);
    let srv = start_server_single(db, ro_cfg).await.unwrap();
    let addr = srv.addr();

    let preflight = http_request(
        addr,
        "OPTIONS",
        "/v1/query",
        &[("Origin", "http://localhost:5173")],
        &[],
    )
    .await;
    assert_eq!(preflight.status, 204);
    assert_eq!(
        preflight
            .headers
            .get("access-control-allow-origin")
            .map(String::as_str),
        Some("http://localhost:5173")
    );

    let read_ok = json_req(
        addr,
        "POST",
        "/v1/query",
        None,
        Some(json!({ "mql": "MATCH (?p :Person) RETURN ?p.name" })),
    )
    .await;
    assert_eq!(read_ok.status, 200);

    let write_denied = json_req(
        addr,
        "POST",
        "/v1/execute",
        None,
        Some(json!({ "mql": "INSERT (N2 :Person)" })),
    )
    .await;
    assert_eq!(write_denied.status, 403);
    assert_eq!(write_denied.json()["error"]["code"], "READ_ONLY");

    srv.shutdown().await;
}

#[tokio::test]
async fn test_query_timeout_enforced() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(Database::create(dir.path()).unwrap());
    {
        let mut tx = db.begin_write().unwrap();
        for i in 0..80 {
            tx.execute(&format!(r#"INSERT (N{i} :T {{idx: {i}}})"#))
                .unwrap();
        }
        tx.commit().unwrap();
    }

    let srv = start_server_single(db, ephemeral_cfg()).await.unwrap();
    // 80^4 = 40.96M Cartesian rows will always exceed a 1 ms timeout.
    let resp = json_req(
        srv.addr(),
        "POST",
        "/v1/query",
        None,
        Some(json!({
            "mql": "MATCH (?a :T), (?b :T), (?c :T), (?d :T) RETURN ?a.idx",
            "timeout_ms": 1
        })),
    )
    .await;
    assert_eq!(resp.status, 408, "body: {}", resp.text());
    assert_eq!(resp.json()["error"]["code"], "TIMEOUT");

    // Client disconnect on a heavy non-streaming `/v1/query` must also cancel the server worker
    // immediately (well before the 30s default timeout) so a subsequent write succeeds promptly.
    let body = serde_json::to_vec(&json!({
        "mql": "MATCH (?a :T), (?b :T), (?c :T), (?d :T) RETURN ?a.idx",
        "timeout_ms": 30000
    }))
    .unwrap();
    {
        let mut raw = TcpStream::connect(srv.addr()).await.unwrap();
        let req = format!(
            "POST /v1/query HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            srv.addr(),
            body.len()
        );
        raw.write_all(req.as_bytes()).await.unwrap();
        raw.write_all(&body).await.unwrap();
        raw.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let write_ok = tokio::time::timeout(
        Duration::from_secs(5),
        json_req(
            srv.addr(),
            "POST",
            "/v1/execute",
            None,
            Some(json!({ "mql": r#"INSERT (AfterDisconnect :T {idx: 999})"# })),
        ),
    )
    .await
    .expect("Write stalled after non-streaming client disconnected");
    assert_eq!(write_ok.status, 200);

    srv.shutdown().await;
}

/// Sends a JSON body to routes whose handlers never read it. The server must not close the
/// connection with unread request bytes: the kernel then answers with a TCP RST instead of a FIN,
/// throws away the response that hasn't been sent yet, and the client gets `ECONNRESET`. This was
/// the cause of rare failures in the test above. A large body makes the race certain: the server
/// can't have read all of it by the time it would close.
#[tokio::test]
async fn test_unread_request_body_does_not_reset_connection() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(Database::create(dir.path()).unwrap());
    let srv = start_server_single(db, ephemeral_cfg()).await.unwrap();
    let addr = srv.addr();

    // `{` + 512 KiB of spaces + `}`: valid JSON, well under the default JSON body limit.
    let body = format!("{{{}}}", " ".repeat(512 * 1024));
    for (path, expected) in [
        ("/v1/flush", 200),
        ("/v1/check-integrity", 200),
        ("/v1/no-such-route", 404),
    ] {
        for _ in 0..5 {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            let head = format!(
                "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).await.unwrap();
            // The write can fail if the server closed early; the read below decides.
            let _ = stream.write_all(body.as_bytes()).await;

            let mut raw = Vec::new();
            let read = stream.read_to_end(&mut raw).await;
            assert!(read.is_ok(), "POST {path}: connection reset: {read:?}");
            let text = String::from_utf8_lossy(&raw);
            let status_line = text.lines().next().unwrap_or_default();
            assert!(
                status_line.contains(&format!(" {expected} ")),
                "POST {path}: unexpected response {status_line:?}"
            );
        }
    }

    srv.shutdown().await;
}
