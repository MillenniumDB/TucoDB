#![cfg(all(feature = "server", feature = "compressed-import"))]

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
use tucodb::server::{ServerConfig, start_server_multi, start_server_single};
use tucodb::{Database, DatabaseConfig};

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
    let mut hdrs: Vec<(&str, &str)> = vec![
        ("Accept", "application/json"),
        ("Content-Type", "application/json"),
    ];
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
    let db_path = dir.path().join("test.db");
    let db = Arc::new(Database::create(&db_path).unwrap());
    let srv = start_server_single(db, ephemeral_cfg()).await.unwrap();
    let addr = srv.addr();

    // 1. Health check
    let health = json_req(addr, "GET", "/v1/health", None, None).await;
    assert_eq!(health.status, 200);
    let hj = health.json();
    assert_eq!(hj["status"], "ok");
    assert_eq!(hj["mode"], "single");
    assert_eq!(hj["read_only"], false);
    let listed = json_req(addr, "GET", "/v1/dbs", None, None).await.json();
    assert_eq!(listed["databases"][0]["name"], "default");
    assert_eq!(listed["databases"][0]["file"], "test.db");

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
    let reopened = Database::open(&db_path).unwrap();
    assert_eq!(reopened.stats().unwrap().node_count, 2);
}

#[tokio::test]
async fn test_atomic_batch_tx_commits_and_rolls_back() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("test.db");
    let db = Arc::new(Database::create(&db_path).unwrap());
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
    let db_path = dir.path().join("test.db");
    let db = Arc::new(Database::create(&db_path).unwrap());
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
            "POST /v1/query/stream HTTP/1.1\r\nHost: {addr}\r\nAccept: application/x-ndjson\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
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
    for bad in [
        "../escape",
        "_server",
        "a//b",
        "/leading",
        "trailing/",
        "a/..",
        "a/_hidden",
        ".hidden",
        "",
    ] {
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

    // Consistent raw `graph.db` snapshot export of `g1` (with tensors + BM25 index) & restore into `g1_copy`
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
        Some("application/octet-stream")
    );
    assert_eq!(
        snap.headers.get("content-disposition").map(String::as_str),
        Some("attachment; filename=\"g1.db\"")
    );
    assert!(snap.body.starts_with(&tucodb::catalog::MAGIC_NUMBER));

    let restored = http_request(
        addr,
        "POST",
        "/v1/dbs/g1_copy/snapshot",
        &[
            ("Authorization", auth_hdr),
            ("Content-Type", "application/octet-stream"),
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
    let db_path = dir.path().join("ro.db");
    {
        let db = Database::create(&db_path).unwrap();
        db.execute(r#"INSERT (N1 :Person {name: "Ada"})"#).unwrap();
    }

    // 1. Non-loopback bind without auth fails fast
    let db = Arc::new(
        Database::open_with_config(&db_path, DatabaseConfig::default().with_read_only(true))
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
    let db_path = dir.path().join("test.db");
    let db = Arc::new(Database::create(&db_path).unwrap());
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
    let db_path = dir.path().join("test.db");
    let db = Arc::new(Database::create(&db_path).unwrap());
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

#[tokio::test]
async fn test_nested_namespaces_compressed_import_and_wildcard_tokens() {
    use bzip2::write::BzEncoder;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let data_dir = TempDir::new().unwrap();
    let srv = start_server_multi(
        data_dir.path().to_path_buf(),
        DatabaseConfig::default(),
        ephemeral_cfg().with_admin_token("adm-secret"),
    )
    .await
    .unwrap();
    let addr = srv.addr();

    // 0. Fresh multi-graph data dir already has the default (root) namespace's empty `default` graph.
    let root_default = json_req(
        addr,
        "GET",
        "/v1/dbs/default/stats",
        Some("adm-secret"),
        None,
    )
    .await;
    assert_eq!(root_default.status, 200, "{}", root_default.text());
    assert_eq!(root_default.json()["node_count"], 0);

    // 1. Explicitly create nested namespace `org/team` (auto-creates empty `org/default` and `org/team/default`)
    //    and a graph inside it via `{namespace, name}`.
    let mk_ns = json_req(
        addr,
        "POST",
        "/v1/namespaces",
        Some("adm-secret"),
        Some(json!({ "name": "org/team" })),
    )
    .await;
    assert_eq!(mk_ns.status, 201, "{}", mk_ns.text());

    // Both `org/default` and `org/team/default` exist and are empty.
    for auto_default in [
        "/v1/dbs/org/default/stats",
        "/v1/dbs/org/team/default/stats",
    ] {
        let st = json_req(addr, "GET", auto_default, Some("adm-secret"), None).await;
        assert_eq!(st.status, 200, "{auto_default}: {}", st.text());
        assert_eq!(st.json()["node_count"], 0);
    }

    let mk_db = json_req(
        addr,
        "POST",
        "/v1/dbs",
        Some("adm-secret"),
        Some(json!({ "namespace": "org/team", "name": "social" })),
    )
    .await;
    assert_eq!(mk_db.status, 201, "{}", mk_db.text());
    assert_eq!(mk_db.json()["name"], "org/team/social");
    assert_eq!(mk_db.json()["namespace"], "org/team");

    // 2. Execute + query on nested graph path `/v1/dbs/org/team/social/...`
    let ex = json_req(
        addr,
        "POST",
        "/v1/dbs/org/team/social/execute",
        Some("adm-secret"),
        Some(json!({ "mql": r#"INSERT (A :Person {name: "Ada"})"# })),
    )
    .await;
    assert_eq!(ex.status, 200, "{}", ex.text());

    let qr = json_req(
        addr,
        "POST",
        "/v1/dbs/org/team/social/query",
        Some("adm-secret"),
        Some(json!({ "mql": "MATCH (?p :Person) RETURN ?p.name" })),
    )
    .await;
    assert_eq!(qr.status, 200, "{}", qr.text());
    assert_eq!(qr.json()["rows"][0][0], "Ada");

    // 3. Stream-import `.qm.bz2` and `.qm.gz` directly into nested namespaces (auto-creating parents).
    let qm = "N1 :Doc title:\"Hello\"\nN2 :Doc title:\"World\"\nN1 -> N2 :LINKS\n";
    let mut bz = BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    bz.write_all(qm.as_bytes()).unwrap();
    let bz_bytes = bz.finish().unwrap();

    let mut gz = GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(qm.as_bytes()).unwrap();
    let gz_bytes = gz.finish().unwrap();

    let imp_bz = http_request(
        addr,
        "POST",
        "/v1/dbs/org/ml/docs_bz/import",
        &[
            ("Authorization", "Bearer adm-secret"),
            ("Content-Type", "application/x-bzip2"),
        ],
        &bz_bytes,
    )
    .await;
    assert_eq!(imp_bz.status, 201, "{}", imp_bz.text());
    assert_eq!(imp_bz.json()["name"], "org/ml/docs_bz");
    assert_eq!(imp_bz.json()["namespace"], "org/ml");
    assert_eq!(imp_bz.json()["summary"]["node_count"], 2);
    assert_eq!(imp_bz.json()["summary"]["edge_count"], 1);

    let imp_gz = http_request(
        addr,
        "POST",
        "/v1/dbs/org/ml/docs_gz/import",
        &[
            ("Authorization", "Bearer adm-secret"),
            ("Content-Type", "application/gzip"),
        ],
        &gz_bytes,
    )
    .await;
    assert_eq!(imp_gz.status, 201, "{}", imp_gz.text());
    assert_eq!(imp_gz.json()["summary"]["node_count"], 2);

    // Stream-import `.qm.zst` and `.qm.xz` through the bounded HTTP pipeline
    let zst_bytes = ruzstd::encoding::compress_to_vec(
        qm.as_bytes(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    let imp_zst = http_request(
        addr,
        "POST",
        "/v1/dbs/org/ml/docs_zst/import",
        &[
            ("Authorization", "Bearer adm-secret"),
            ("Content-Type", "application/zstd"),
        ],
        &zst_bytes,
    )
    .await;
    assert_eq!(imp_zst.status, 201, "{}", imp_zst.text());
    assert_eq!(imp_zst.json()["summary"]["node_count"], 2);

    let mut xz_enc =
        lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(0)).unwrap();
    xz_enc.write_all(qm.as_bytes()).unwrap();
    let xz_bytes = xz_enc.finish().unwrap();
    let imp_xz = http_request(
        addr,
        "POST",
        "/v1/dbs/org/ml/docs_xz/import",
        &[
            ("Authorization", "Bearer adm-secret"),
            ("Content-Type", "application/x-xz"),
        ],
        &xz_bytes,
    )
    .await;
    assert_eq!(imp_xz.status, 201, "{}", imp_xz.text());
    assert_eq!(imp_xz.json()["summary"]["node_count"], 2);

    // Also create a flat top-level graph.
    let mk_flat = json_req(
        addr,
        "POST",
        "/v1/dbs",
        Some("adm-secret"),
        Some(json!({ "name": "flat" })),
    )
    .await;
    assert_eq!(mk_flat.status, 201);

    // 4. Path collision guards: cannot create graph `org` (existing namespace) or `flat/child` (existing graph).
    assert_eq!(
        json_req(
            addr,
            "POST",
            "/v1/dbs",
            Some("adm-secret"),
            Some(json!({ "name": "org" }))
        )
        .await
        .status,
        409
    );
    assert_eq!(
        json_req(
            addr,
            "POST",
            "/v1/dbs",
            Some("adm-secret"),
            Some(json!({ "name": "flat/child" }))
        )
        .await
        .status,
        409
    );

    // 5. List namespaces & filtered databases (each namespace has its auto-created `default` graph).
    let ns_list = json_req(addr, "GET", "/v1/namespaces", Some("adm-secret"), None).await;
    assert_eq!(ns_list.status, 200);
    let namespaces = ns_list.json()["namespaces"].as_array().unwrap().clone();
    let ns_names: Vec<&str> = namespaces
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert_eq!(ns_names, vec!["org", "org/ml", "org/team"]);
    // org: org/default (1 direct) + org/team/{default,social} (2) + org/ml/{default,docs_bz,docs_gz,docs_zst,docs_xz} (5) = 8 total
    assert_eq!(namespaces[0]["graph_count"], 8);
    assert_eq!(namespaces[0]["direct_graph_count"], 1);
    assert_eq!(namespaces[1]["graph_count"], 5);
    assert_eq!(namespaces[1]["direct_graph_count"], 5);
    assert_eq!(namespaces[2]["graph_count"], 2);
    assert_eq!(namespaces[2]["direct_graph_count"], 2);

    let ml_dbs = json_req(
        addr,
        "GET",
        "/v1/dbs?namespace=org/ml",
        Some("adm-secret"),
        None,
    )
    .await;
    assert_eq!(ml_dbs.status, 200);
    assert_eq!(ml_dbs.json()["databases"].as_array().unwrap().len(), 5);

    let org_direct = json_req(
        addr,
        "GET",
        "/v1/dbs?namespace=org&recursive=false",
        Some("adm-secret"),
        None,
    )
    .await;
    assert_eq!(org_direct.json()["databases"].as_array().unwrap().len(), 1);
    assert_eq!(org_direct.json()["databases"][0]["name"], "org/default");

    // 6. Scoped token with namespace wildcard `org/ml/*` can read `org/ml/*` but not `org/team/social` or `flat`.
    let mint = json_req(
        addr,
        "POST",
        "/v1/tokens",
        Some("adm-secret"),
        Some(json!({
            "label": "ml-reader",
            "role": "read-only",
            "graphs": ["org/ml/*"]
        })),
    )
    .await;
    assert_eq!(mint.status, 201);
    let ml_tok = mint.json()["token"].as_str().unwrap().to_string();

    assert_eq!(
        json_req(
            addr,
            "GET",
            "/v1/dbs/org/ml/docs_bz/stats",
            Some(&ml_tok),
            None
        )
        .await
        .status,
        200
    );
    assert_eq!(
        json_req(
            addr,
            "GET",
            "/v1/dbs/org/team/social/stats",
            Some(&ml_tok),
            None
        )
        .await
        .status,
        403
    );
    assert_eq!(
        json_req(addr, "GET", "/v1/dbs/flat/stats", Some(&ml_tok), None)
            .await
            .status,
        403
    );

    let scoped_dbs = json_req(addr, "GET", "/v1/dbs", Some(&ml_tok), None).await;
    assert_eq!(scoped_dbs.json()["databases"].as_array().unwrap().len(), 5);

    let scoped_ns = json_req(addr, "GET", "/v1/namespaces", Some(&ml_tok), None).await;
    let scoped_ns_names: Vec<String> = scoped_ns.json()["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(scoped_ns_names, vec!["org", "org/ml"]);

    // 7. Snapshot export & restore across nested namespaces.
    let snap = http_request(
        addr,
        "GET",
        "/v1/dbs/org/team/social/snapshot",
        &[("Authorization", "Bearer adm-secret")],
        &[],
    )
    .await;
    assert_eq!(snap.status, 200);
    let restore = http_request(
        addr,
        "POST",
        "/v1/dbs/backups/2026/social_copy/snapshot",
        &[("Authorization", "Bearer adm-secret")],
        &snap.body,
    )
    .await;
    assert_eq!(restore.status, 201, "{}", restore.text());

    // 8. Delete non-empty namespace fails without ?force=true, succeeds with ?force=true.
    assert_eq!(
        json_req(
            addr,
            "DELETE",
            "/v1/namespaces/org/ml",
            Some("adm-secret"),
            None
        )
        .await
        .status,
        409
    );
    let del_ns = json_req(
        addr,
        "DELETE",
        "/v1/namespaces/org/ml?force=true",
        Some("adm-secret"),
        None,
    )
    .await;
    assert_eq!(del_ns.status, 200, "{}", del_ns.text());
    assert_eq!(del_ns.json()["deleted_graphs"], 5);

    srv.shutdown().await;
}

#[tokio::test]
async fn test_plain_mql_content_type_and_csv_accept() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("test.db");
    let db = Arc::new(Database::create(&db_path).unwrap());
    let srv = start_server_single(db, ephemeral_cfg()).await.unwrap();
    let addr = srv.addr();

    // 1. Plain MQL execute (Content-Type: text/plain) with embedded quotes & commas — no JSON escaping!
    let ins = http_request(
        addr,
        "POST",
        "/v1/execute",
        &[("Content-Type", "text/plain; charset=utf-8")],
        br#"INSERT (A :Person {name: "Lovelace, \"Ada\"", born: 1815}), (B :Person {name: "Alan"})"#,
    )
    .await;
    assert_eq!(ins.status, 200, "{}", ins.text());
    assert_eq!(ins.json()["summary"]["nodes_created"], 2);

    // 2. Plain MQL query with NO Accept header (or Accept: */*) defaults to RFC 4180 CSV!
    let q_default_csv = http_request(
        addr,
        "POST",
        "/v1/query",
        &[("Content-Type", "text/plain")],
        b"MATCH (?p :Person) RETURN ?p, ?p.name, ?p.born ORDER BY ?p.name",
    )
    .await;
    assert_eq!(q_default_csv.status, 200, "{}", q_default_csv.text());
    assert_eq!(
        q_default_csv
            .headers
            .get("content-type")
            .map(String::as_str),
        Some("text/csv; charset=utf-8")
    );
    assert_eq!(
        q_default_csv.text(),
        "?p,?p.name,?p.born\nB,Alan,\nA,\"Lovelace, \"\"Ada\"\"\",1815\n"
    );

    // 2b. Zero-header curl-style request (`Accept: */*`, `Content-Type: application/x-www-form-urlencoded`)
    let q_curl_default = http_request(
        addr,
        "POST",
        "/v1/query",
        &[
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("Accept", "*/*"),
        ],
        b"MATCH (?p :Person) RETURN ?p, ?p.name ORDER BY ?p.name",
    )
    .await;
    assert_eq!(q_curl_default.status, 200, "{}", q_curl_default.text());
    assert_eq!(
        q_curl_default.text(),
        "?p,?p.name\nB,Alan\nA,\"Lovelace, \"\"Ada\"\"\"\n"
    );

    // 3. Opt-in JSON via Accept: application/json with plain MQL body (defaults to plain JSON values)
    let q_plain_json = http_request(
        addr,
        "POST",
        "/v1/query",
        &[
            ("Content-Type", "application/mql"),
            ("Accept", "application/json"),
        ],
        b"MATCH (?p :Person) RETURN ?p, ?p.name, ?p.born ORDER BY ?p.name",
    )
    .await;
    assert_eq!(q_plain_json.status, 200, "{}", q_plain_json.text());
    assert_eq!(q_plain_json.json()["rows"][0][0], "B");
    assert_eq!(q_plain_json.json()["rows"][0][1], "Alan");
    assert_eq!(q_plain_json.json()["rows"][0][2], JsonValue::Null);

    // 4. JSON query with $params and no Accept header -> defaults to CSV!
    let q_json_csv = http_request(
        addr,
        "POST",
        "/v1/query",
        &[("Content-Type", "application/json")],
        br#"{"mql":"MATCH (?p :Person) WHERE ?p.born >= $y RETURN ?p.name, ?p.born","params":{"y":1800}}"#,
    )
    .await;
    assert_eq!(q_json_csv.status, 200, "{}", q_json_csv.text());
    assert_eq!(
        q_json_csv.text(),
        "?p.name,?p.born\n\"Lovelace, \"\"Ada\"\"\",1815\n"
    );

    // 5. Streaming CSV by default on /v1/query/stream (no Accept header needed)
    let stream_csv = http_request(
        addr,
        "POST",
        "/v1/query/stream?batch_size=1",
        &[("Content-Type", "text/plain")],
        b"MATCH (?p :Person) RETURN ?p, ?p.name ORDER BY ?p.name",
    )
    .await;
    assert_eq!(stream_csv.status, 200, "{}", stream_csv.text());
    assert_eq!(
        stream_csv.headers.get("content-type").map(String::as_str),
        Some("text/csv; charset=utf-8")
    );
    assert_eq!(
        stream_csv.text(),
        "?p,?p.name\nB,Alan\nA,\"Lovelace, \"\"Ada\"\"\"\n"
    );

    // 6. Plain MQL explain with ?analyze=true
    let exp = http_request(
        addr,
        "POST",
        "/v1/explain?analyze=true",
        &[("Content-Type", "text/plain")],
        b"MATCH (?p :Person) RETURN ?p.name",
    )
    .await;
    assert_eq!(exp.status, 200, "{}", exp.text());
    assert_eq!(exp.json()["report"]["analyze"], true);
    assert_eq!(exp.json()["report"]["result_rows"], 2);

    // 7. Accept quality negotiation: application/json wins when preferred over text/csv
    let q_no_csv = http_request(
        addr,
        "POST",
        "/v1/query",
        &[
            ("Content-Type", "text/plain"),
            ("Accept", "text/csv;q=0.5, application/json"),
        ],
        b"MATCH (?p :Person) RETURN ?p.name",
    )
    .await;
    assert_eq!(q_no_csv.status, 200);
    assert!(q_no_csv.json()["columns"].is_array());

    // 8. Single-graph shorthand /v1/export and /v1/snapshot
    let exp_qm = http_request(addr, "GET", "/v1/export", &[], &[]).await;
    assert_eq!(exp_qm.status, 200);
    assert_eq!(
        exp_qm.headers.get("content-type").map(String::as_str),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(
        exp_qm
            .headers
            .get("content-disposition")
            .map(String::as_str),
        Some("attachment; filename=\"default.qm\"")
    );
    let qm_text = exp_qm.text();
    assert!(qm_text.contains("Ada"), "exported qm: {qm_text}");
    assert!(qm_text.contains("Alan"), "exported qm: {qm_text}");

    let raw_snap = http_request(addr, "GET", "/v1/snapshot", &[], &[]).await;
    assert_eq!(raw_snap.status, 200);
    assert_eq!(
        raw_snap.headers.get("content-type").map(String::as_str),
        Some("application/octet-stream")
    );
    assert!(raw_snap.body.starts_with(&tucodb::catalog::MAGIC_NUMBER));

    srv.shutdown().await;
}

#[tokio::test]
async fn test_export_qm_and_raw_snapshot_and_legacy_tar_restore() {
    let tmp = TempDir::new().unwrap();
    let srv = start_server_multi(
        tmp.path().to_path_buf(),
        DatabaseConfig::default(),
        ephemeral_cfg().with_admin_token("adm-secret"),
    )
    .await
    .unwrap();
    let addr = srv.addr();
    let auth = ("Authorization", "Bearer adm-secret");

    // Import a graph under a nested namespace
    let qm_src = b"Ada :Person name:\"Ada\" score:1.5 vec:tensor([1.0, 2.0], FLOAT32)\n\
                   Alan :Person name:\"Alan\" born:date(\"1912-06-23\")\n\
                   Ada -> Alan :Inspired year:1843\n";
    let imp = http_request(
        addr,
        "POST",
        "/v1/dbs/org/lab/pioneers/import",
        &[auth, ("Content-Type", "text/plain")],
        qm_src,
    )
    .await;
    assert_eq!(imp.status, 201, "{}", imp.text());

    // Mint a scoped read-only token for `org/*`: should be allowed to export .qm, denied snapshot
    let mint = json_req(
        addr,
        "POST",
        "/v1/tokens",
        Some("adm-secret"),
        Some(json!({ "label": "ro-org", "role": "read-only", "graphs": ["org/*"] })),
    )
    .await;
    assert_eq!(mint.status, 201);
    let ro_tok = format!("Bearer {}", mint.json()["token"].as_str().unwrap());

    let ro_export = http_request(
        addr,
        "GET",
        "/v1/dbs/org/lab/pioneers/export",
        &[("Authorization", &ro_tok)],
        &[],
    )
    .await;
    assert_eq!(ro_export.status, 200, "{}", ro_export.text());
    assert_eq!(
        ro_export.headers.get("content-type").map(String::as_str),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(
        ro_export
            .headers
            .get("content-disposition")
            .map(String::as_str),
        Some("attachment; filename=\"pioneers.qm\"")
    );

    // Read-only token must still be forbidden from downloading binary snapshots
    let ro_snap = http_request(
        addr,
        "GET",
        "/v1/dbs/org/lab/pioneers/snapshot",
        &[("Authorization", &ro_tok)],
        &[],
    )
    .await;
    assert_eq!(ro_snap.status, 403);

    // Re-import the exported `.qm` into a new graph and verify identical query results
    let reimp = http_request(
        addr,
        "POST",
        "/v1/dbs/org/lab/pioneers_qm_copy/import",
        &[auth, ("Content-Type", "text/plain")],
        &ro_export.body,
    )
    .await;
    assert_eq!(reimp.status, 201, "{}", reimp.text());
    assert_eq!(reimp.json()["summary"]["parsing_errors"], 0);
    assert_eq!(reimp.json()["summary"]["node_count"], 2);
    assert_eq!(reimp.json()["summary"]["edge_count"], 1);

    let q_qm = http_request(
        addr,
        "POST",
        "/v1/dbs/org/lab/pioneers_qm_copy/query",
        &[auth, ("Content-Type", "text/plain")],
        b"MATCH (?a :Person)-[?e :Inspired]->(?b :Person) RETURN ?a.name, ?a.score, ?e.year, ?b.born",
    )
    .await;
    assert_eq!(q_qm.status, 200);
    assert!(
        q_qm.text().contains("Ada,1.5,1843,"),
        "csv: {}",
        q_qm.text()
    );

    // Download raw DB snapshot and verify it opens directly with ANY filename via Database::open!
    let snap = http_request(
        addr,
        "GET",
        "/v1/dbs/org/lab/pioneers/snapshot",
        &[auth],
        &[],
    )
    .await;
    assert_eq!(snap.status, 200);
    assert_eq!(
        snap.headers.get("content-disposition").map(String::as_str),
        Some("attachment; filename=\"pioneers.db\"")
    );
    let direct_file = tmp.path().join("any_custom_name");
    std::fs::write(&direct_file, &snap.body).unwrap();
    let direct_db = tucodb::Database::open(&direct_file).unwrap();
    assert_eq!(direct_db.stats().unwrap().node_count, 2);
    assert_eq!(direct_db.stats().unwrap().edge_count, 1);
    drop(direct_db);

    // Build a legacy .tar snapshot wrapping graph.db and verify POST .../snapshot restores it too
    let mut tar_buf = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut tar_buf);
        builder.sparse(false);
        let mut f = std::fs::File::open(&direct_file).unwrap();
        builder.append_file("graph.db", &mut f).unwrap();
        builder.finish().unwrap();
    }
    let tar_restore = http_request(
        addr,
        "POST",
        "/v1/dbs/org/lab/pioneers_legacy_tar/snapshot",
        &[auth, ("Content-Type", "application/x-tar")],
        &tar_buf,
    )
    .await;
    assert_eq!(tar_restore.status, 201, "{}", tar_restore.text());
    let tar_stats = json_req(
        addr,
        "GET",
        "/v1/dbs/org/lab/pioneers_legacy_tar/stats",
        Some("adm-secret"),
        None,
    )
    .await;
    assert_eq!(tar_stats.status, 200);
    assert_eq!(tar_stats.json()["node_count"], 2);
    assert_eq!(tar_stats.json()["edge_count"], 1);

    // Drop arbitrary-filename TucoDB files + an unrelated text file directly into data_dir
    // and verify magic-number discovery finds the TucoDB files and ignores the text file.
    std::fs::write(tmp.path().join("dropped_no_ext"), &snap.body).unwrap();
    std::fs::write(tmp.path().join("custom.tuco"), &snap.body).unwrap();
    std::fs::write(tmp.path().join("readme.txt"), b"not a database").unwrap();
    let listed = json_req(addr, "GET", "/v1/dbs", Some("adm-secret"), None).await;
    assert_eq!(listed.status, 200);
    let names: Vec<String> = listed.json()["databases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"dropped_no_ext".to_string()), "{names:?}");
    assert!(names.contains(&"custom.tuco".to_string()), "{names:?}");
    assert!(!names.contains(&"readme.txt".to_string()), "{names:?}");
    let q_custom = json_req(
        addr,
        "GET",
        "/v1/dbs/custom.tuco/stats",
        Some("adm-secret"),
        None,
    )
    .await;
    assert_eq!(q_custom.status, 200);
    assert_eq!(q_custom.json()["node_count"], 2);

    srv.shutdown().await;
}

#[tokio::test]
async fn test_query_and_stream_ipc_protocol() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create(tmp.path().join("ipc.db")).unwrap();
    // Seed richer types (tensors, decimals, dates, nulls) for IPC round-trip verification.
    db.execute(
        r#"INSERT
            (N1 :Item { name: "Alpha", rank: 10, score: 1.5, flag: true, vec: TENSOR([1.0, 2.0, 3.0], FLOAT32), dt: DATE("2025-01-15") }),
            (N2 :Item { name: "Beta", rank: 20, score: 2.5, flag: false, vec: TENSOR([4.0, 5.0, 6.0], FLOAT32) }),
            (N3 :Item { name: "Gamma", rank: 30, score: 3.5, flag: true, vec: TENSOR([7.0, 8.0, 9.0], FLOAT32) }),
            (N1)-[:NEXT { weight: 1.25 }]->(N2),
            (N2)-[:NEXT { weight: 2.75 }]->(N3)"#,
    )
    .unwrap();

    let srv = start_server_single(Arc::new(db), ephemeral_cfg())
        .await
        .unwrap();
    let addr = srv.addr();

    // 1. Unary POST /v1/query with Accept: application/vnd.tucodb.ipc (text/plain MQL body)
    let resp = http_request(
        addr,
        "POST",
        "/v1/query?batch_size=2",
        &[
            ("Content-Type", "text/plain"),
            ("Accept", tucodb::IPC_MIME_TYPE),
        ],
        b"MATCH (?n :Item) RETURN ?n, ?n.name, ?n.rank, ?n.score, ?n.flag, ?n.vec, ?n.dt ORDER BY ?n.rank",
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.text());
    assert_eq!(
        resp.headers.get("content-type").map(String::as_str),
        Some(tucodb::IPC_MIME_TYPE)
    );
    assert!(resp.body.starts_with(b"TIPC"));

    let decoded = tucodb::decode_ipc_stream(&resp.body).unwrap();
    assert!(decoded.error.is_none());
    assert_eq!(decoded.columns.len(), 7);
    assert_eq!(decoded.total_rows, 3);
    assert_eq!(decoded.batches.len(), 2); // batch_size=2 -> 2 + 1
    assert_eq!(
        decoded.batches[0].encodings,
        vec![
            tucodb::ColumnEncoding::Node,
            tucodb::ColumnEncoding::Utf8,
            tucodb::ColumnEncoding::Int64,
            tucodb::ColumnEncoding::Float64,
            tucodb::ColumnEncoding::Bool,
            tucodb::ColumnEncoding::FixedTensorF32,
            tucodb::ColumnEncoding::DateTime,
        ]
    );
    assert_eq!(
        decoded.batches[0].columns[1][0],
        tucodb::ResolvedValue::String("Alpha".into())
    );
    assert_eq!(
        decoded.batches[0].columns[2][0],
        tucodb::ResolvedValue::Int(10)
    );
    assert_eq!(
        decoded.batches[0].columns[6][1],
        tucodb::ResolvedValue::Null
    );
    assert_eq!(
        decoded.batches[1].columns[1][0],
        tucodb::ResolvedValue::String("Gamma".into())
    );

    // 2. Streaming POST /v1/query/stream with JSON body + params + Accept: application/vnd.tucodb.ipc
    let stream_body = serde_json::to_vec(&json!({
        "mql": "MATCH (?a :Item)-[?e :NEXT]->(?b :Item) WHERE ?a.rank >= $min RETURN ?a.name, ?e, ?b.name ORDER BY ?a.rank",
        "params": { "min": 10 },
        "batch_size": 1
    }))
    .unwrap();
    let stream_resp = http_request(
        addr,
        "POST",
        "/v1/query/stream",
        &[
            ("Content-Type", "application/json"),
            ("Accept", tucodb::IPC_MIME_TYPE),
        ],
        &stream_body,
    )
    .await;
    assert_eq!(stream_resp.status, 200, "{}", stream_resp.text());
    assert_eq!(
        stream_resp.headers.get("content-type").map(String::as_str),
        Some(tucodb::IPC_MIME_TYPE)
    );
    let streamed = tucodb::decode_ipc_stream(&stream_resp.body).unwrap();
    assert!(streamed.error.is_none());
    assert_eq!(streamed.total_rows, 2);
    assert_eq!(streamed.batches.len(), 2); // batch_size=1
    assert_eq!(
        streamed.batches[0].encodings,
        vec![
            tucodb::ColumnEncoding::Utf8,
            tucodb::ColumnEncoding::Edge,
            tucodb::ColumnEncoding::Utf8,
        ]
    );
    assert_eq!(
        streamed.batches[0].columns[0][0],
        tucodb::ResolvedValue::String("Alpha".into())
    );
    assert_eq!(
        streamed.batches[1].columns[2][0],
        tucodb::ResolvedValue::String("Gamma".into())
    );

    // 3. In-stream Error frame on invalid MQL sent to /v1/query/stream
    let err_resp = http_request(
        addr,
        "POST",
        "/v1/query/stream",
        &[
            ("Content-Type", "text/plain"),
            ("Accept", tucodb::IPC_MIME_TYPE),
        ],
        b"MATCH (broken syntax",
    )
    .await;
    assert_eq!(err_resp.status, 200);
    let err_decoded = tucodb::decode_ipc_stream(&err_resp.body).unwrap();
    assert!(
        err_decoded.error.is_some(),
        "expected in-stream Error frame"
    );

    // 4. Zero-row IPC unary and streaming responses
    let empty_unary = http_request(
        addr,
        "POST",
        "/v1/query",
        &[
            ("Content-Type", "text/plain"),
            ("Accept", tucodb::IPC_MIME_TYPE),
        ],
        b"MATCH (?n :Item) WHERE ?n.rank > 9999 RETURN ?n.name, ?n.rank",
    )
    .await;
    assert_eq!(empty_unary.status, 200);
    let empty_dec = tucodb::decode_ipc_stream(&empty_unary.body).unwrap();
    assert_eq!(empty_dec.columns, vec!["?n.name", "?n.rank"]);
    assert!(empty_dec.batches.is_empty());
    assert_eq!(empty_dec.total_rows, 0);

    let empty_stream = http_request(
        addr,
        "POST",
        "/v1/query/stream",
        &[
            ("Content-Type", "text/plain"),
            ("Accept", tucodb::IPC_MIME_TYPE),
        ],
        b"MATCH (?n :Item) WHERE ?n.rank > 9999 RETURN ?n.name, ?n.rank",
    )
    .await;
    assert_eq!(empty_stream.status, 200);
    let empty_sdec = tucodb::decode_ipc_stream(&empty_stream.body).unwrap();
    assert_eq!(empty_sdec.columns, vec!["?n.name", "?n.rank"]);
    assert!(empty_sdec.batches.is_empty());
    assert_eq!(empty_sdec.total_rows, 0);

    // 5. Accept quality-weight negotiation between CSV, JSON, and TIPC
    let ipc_wins = http_request(
        addr,
        "POST",
        "/v1/query",
        &[
            ("Content-Type", "text/plain"),
            (
                "Accept",
                "text/csv;q=0.5, application/json;q=0.8, application/vnd.tucodb.ipc",
            ),
        ],
        b"MATCH (?n :Item) RETURN ?n.name",
    )
    .await;
    assert_eq!(ipc_wins.status, 200);
    assert_eq!(
        ipc_wins.headers.get("content-type").map(String::as_str),
        Some(tucodb::IPC_MIME_TYPE)
    );

    let csv_wins = http_request(
        addr,
        "POST",
        "/v1/query",
        &[
            ("Content-Type", "text/plain"),
            ("Accept", "text/csv, application/vnd.tucodb.ipc;q=0.5"),
        ],
        b"MATCH (?n :Item) RETURN ?n.name",
    )
    .await;
    assert_eq!(csv_wins.status, 200);
    assert_eq!(
        csv_wins.headers.get("content-type").map(String::as_str),
        Some("text/csv; charset=utf-8")
    );

    srv.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_run_answers_any_statement_and_checks_its_role() {
    let tmp = TempDir::new().unwrap();
    let srv = start_server_multi(
        tmp.path().join("data"),
        DatabaseConfig::default(),
        ephemeral_cfg().with_admin_token("adm"),
    )
    .await
    .unwrap();
    let addr = srv.addr();
    let admin = [("Authorization", "Bearer adm")];
    let run = async |auth: &str, path: &str, mql: &str| {
        let headers = [
            ("Authorization", auth),
            ("Content-Type", "application/json"),
            ("Accept", tucodb::IPC_MIME_TYPE),
        ];
        let body = serde_json::to_vec(&json!({ "mql": mql })).unwrap();
        http_request(addr, "POST", path, &headers, &body).await
    };
    let created = http_request(
        addr,
        "POST",
        "/v1/dbs",
        &[admin[0], ("Content-Type", "application/json")],
        br#"{"name":"org/people"}"#,
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.text());
    let path = "/v1/dbs/org/people/run";

    let update = run(
        "Bearer adm",
        path,
        r#"INSERT (A :P {n: 1})-[:KNOWS]->(B :P {n: 2})"#,
    )
    .await;
    assert_eq!(update.status, 200, "{}", update.text());
    assert_eq!(update.json()["kind"], "update");
    assert_eq!(update.json()["summary"]["nodes_created"], 2);

    let rows = run(
        "Bearer adm",
        path,
        "MATCH (?p :P) RETURN ?p.n ORDER BY ?p.n",
    )
    .await;
    assert_eq!(rows.headers["content-type"], tucodb::IPC_MIME_TYPE);
    let decoded = tucodb::decode_ipc_stream(&rows.body).unwrap();
    assert_eq!(decoded.total_rows, 2);

    let explain = run(
        "Bearer adm",
        path,
        "EXPLAIN ANALYZE MATCH (?p :P) RETURN ?p",
    )
    .await;
    assert_eq!(explain.json()["kind"], "explain");
    assert_eq!(explain.json()["report"]["analyze"], true);

    let bad = run("Bearer adm", path, "MATCH (").await;
    assert_eq!(bad.status, 400);
    assert_eq!(bad.json()["error"]["code"], "PARSE_ERROR");

    // A read-only token can read and explain, but not write, not even through EXPLAIN ANALYZE.
    let minted = http_request(
        addr,
        "POST",
        "/v1/tokens",
        &[admin[0], ("Content-Type", "application/json")],
        br#"{"label":"r","role":"read-only","graphs":["org/*"]}"#,
    )
    .await
    .json();
    let reader = format!("Bearer {}", minted["token"].as_str().unwrap());
    assert_eq!(run(&reader, path, "MATCH (?p) RETURN ?p").await.status, 200);
    assert_eq!(run(&reader, path, "INSERT (C :P)").await.status, 403);
    run(&reader, path, "EXPLAIN ANALYZE INSERT (C :P)").await;
    let after = run(&reader, path, "MATCH (?p :P) RETURN ?p").await;
    assert_eq!(
        tucodb::decode_ipc_stream(&after.body).unwrap().total_rows,
        2
    );
    assert_eq!(run("Bearer nope", path, "RETURN 1").await.status, 401);
    srv.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_multi_graph_http_tipc_and_rbac() {
    let dir = TempDir::new().unwrap();
    let srv = start_server_multi(
        dir.path().join("data"),
        DatabaseConfig::default(),
        ephemeral_cfg().with_admin_token("adm"),
    )
    .await
    .unwrap();
    let addr = srv.addr();
    let admin = ("Authorization", "Bearer adm");

    // Create 3 graphs (`social`, `org/finance`, `hr`) with NO `default` DB.
    for (ns, name) in [(None, "social"), (Some("org"), "finance"), (None, "hr")] {
        let body = match ns {
            Some(n) => json!({ "namespace": n, "name": name }),
            None => json!({ "name": name }),
        };
        let r = http_request(
            addr,
            "POST",
            "/v1/dbs",
            &[admin, ("Content-Type", "application/json")],
            &serde_json::to_vec(&body).unwrap(),
        )
        .await;
        assert_eq!(r.status, 201, "{}", r.text());
    }

    // Seed social, org/finance, hr
    for (db_path, mql) in [
        (
            "/v1/dbs/social/execute",
            r#"INSERT (Ada :Person {name: "Ada Lovelace"}), (Alan :Person {name: "Alan Turing"}), (Ada)-[:Knows]->(Alan)"#,
        ),
        (
            "/v1/dbs/org/finance/execute",
            r#"INSERT (Ada :Customer {tier: "gold"}), (Alan :Customer {tier: "silver"}), (Ada)-[:Paid {amount: 250}]->(Alan)"#,
        ),
        (
            "/v1/dbs/hr/execute",
            r#"INSERT (Ada :Employee {dept: "R&D"})"#,
        ),
    ] {
        let r = http_request(
            addr,
            "POST",
            db_path,
            &[admin, ("Content-Type", "text/plain")],
            mql.as_bytes(),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.text());
    }

    // 1. Single-graph `USE social` on `/v1/query`: edge MUST NOT carry `"graph"` field!
    let single = http_request(
        addr,
        "POST",
        "/v1/query",
        &[
            admin,
            ("Content-Type", "application/json"),
            ("Accept", "application/json"),
        ],
        &serde_json::to_vec(&json!({
            "mql": "USE social MATCH (?a)-[?e :Knows]->(?b) RETURN ?e"
        }))
        .unwrap(),
    )
    .await;
    assert_eq!(single.status, 200, "{}", single.text());
    let single_edge = &single.json()["rows"][0][0];
    assert_eq!(single_edge["$t"], "edge");
    assert!(
        single_edge.get("graph").is_none(),
        "single-graph edge must omit graph: {single_edge}"
    );

    // 2. Multi-graph `POST /v1/query` typed JSON: edge MUST carry canonical `"graph": "org/finance"`!
    let multi_q = r#"USE social
        MATCH (?p :Person), GRAPH "org/finance" AS fin { (?p)-[?tx :Paid]->(?to) }
        RETURN ?p@social.name AS ?name, ?tx, ?p@fin.tier AS ?tier"#;
    let multi_json = http_request(
        addr,
        "POST",
        "/v1/query",
        &[
            admin,
            ("Content-Type", "application/json"),
            ("Accept", "application/json"),
        ],
        &serde_json::to_vec(&json!({ "mql": multi_q })).unwrap(),
    )
    .await;
    assert_eq!(multi_json.status, 200, "{}", multi_json.text());
    let mrow = &multi_json.json()["rows"][0];
    assert_eq!(mrow[0], "Ada Lovelace");
    assert_eq!(mrow[1]["$t"], "edge");
    assert_eq!(mrow[1]["graph"], "org/finance");
    assert_eq!(mrow[2], "gold");

    // 3. Multi-graph CSV formatting quotes namespaced edge graph (`_e0@"org/finance"`)
    let multi_csv = http_request(
        addr,
        "POST",
        "/v1/query",
        &[
            admin,
            ("Content-Type", "text/plain"),
            ("Accept", "text/csv"),
        ],
        multi_q.as_bytes(),
    )
    .await;
    assert_eq!(multi_csv.status, 200, "{}", multi_csv.text());
    assert!(
        multi_csv.text().contains("_e0@\"\"org/finance\"\""),
        "expected RFC4180-quoted namespaced edge in CSV: {}",
        multi_csv.text()
    );

    // 4. Server TIPC provenance + STREAM_FLAG_MULTI_GRAPH:
    // 4a. Single-graph `USE "org/finance"` sent to `/v1/dbs/social/query`: TIPC ALWAYS carries
    //     canonical graph provenance `"org/finance"` (so a multi-tab UI knows the true owning
    //     graph even though the tab's default was `social`), while `is_multi_graph()` is `false`
    //     so single-graph text formatting stays `_e0`!
    let single_use_tipc = http_request(
        addr,
        "POST",
        "/v1/dbs/social/query",
        &[
            admin,
            ("Content-Type", "text/plain"),
            ("Accept", tucodb::IPC_MIME_TYPE),
        ],
        br#"USE "org/finance" MATCH (?a)-[?e :Paid]->(?b) RETURN ?e"#,
    )
    .await;
    assert_eq!(single_use_tipc.status, 200, "{}", single_use_tipc.text());
    let single_dec = tucodb::decode_ipc_stream(&single_use_tipc.body).unwrap();
    assert!(!single_dec.is_multi_graph());
    assert_eq!(
        single_dec.batches[0].columns[0][0],
        tucodb::ResolvedValue::ScopedEdge {
            id: 0,
            graph: std::sync::Arc::from("org/finance"),
        }
    );

    // 4b. Plain single-graph query on `/v1/dbs/social/query/stream`: also carries graph `"social"`
    //     with `is_multi_graph() == false`!
    let single_plain_tipc = http_request(
        addr,
        "POST",
        "/v1/dbs/social/query/stream",
        &[
            admin,
            ("Content-Type", "text/plain"),
            ("Accept", tucodb::IPC_MIME_TYPE),
        ],
        b"MATCH (?a)-[?e :Knows]->(?b) RETURN ?e",
    )
    .await;
    assert_eq!(
        single_plain_tipc.status,
        200,
        "{}",
        single_plain_tipc.text()
    );
    let single_plain_dec = tucodb::decode_ipc_stream(&single_plain_tipc.body).unwrap();
    assert!(!single_plain_dec.is_multi_graph());
    assert_eq!(
        single_plain_dec.batches[0].columns[0][0],
        tucodb::ResolvedValue::ScopedEdge {
            id: 0,
            graph: std::sync::Arc::from("social"),
        }
    );

    // 4c. Multi-graph TIPC unary & streaming (`UNION` of edges from 2 graphs -> ColumnEncoding::Edge
    //     + COL_FLAG_HAS_GRAPH + STREAM_FLAG_MULTI_GRAPH = 1)
    let union_edges_q = r#"USE social MATCH (?a)-[?e :Knows]->(?b) RETURN ?e
        UNION
        USE "org/finance" MATCH (?a)-[?e :Paid]->(?b) RETURN ?e"#;
    for endpoint in ["/v1/query", "/v1/query/stream"] {
        let ipc_resp = http_request(
            addr,
            "POST",
            endpoint,
            &[
                admin,
                ("Content-Type", "text/plain"),
                ("Accept", tucodb::IPC_MIME_TYPE),
            ],
            union_edges_q.as_bytes(),
        )
        .await;
        assert_eq!(ipc_resp.status, 200, "{endpoint}: {}", ipc_resp.text());
        let decoded = tucodb::decode_ipc_stream(&ipc_resp.body).unwrap();
        assert!(decoded.error.is_none());
        assert!(decoded.is_multi_graph());
        assert_eq!(decoded.total_rows, 2);
        assert_eq!(
            decoded.batches[0].encodings,
            vec![tucodb::ColumnEncoding::Edge]
        );
        let rows = decoded.into_rows();
        let graphs: Vec<String> = rows
            .into_iter()
            .map(|r| match &r[0] {
                tucodb::ResolvedValue::ScopedEdge { graph, .. } => graph.to_string(),
                other => panic!("expected ScopedEdge, got {other:?}"),
            })
            .collect();
        assert!(graphs.contains(&"social".to_string()));
        assert!(graphs.contains(&"org/finance".to_string()));
    }

    // 5. Multi-graph EXPLAIN & cross-graph ETL execute via `/v1/run`
    let exp = http_request(
        addr,
        "POST",
        "/v1/explain",
        &[admin, ("Content-Type", "text/plain")],
        multi_q.as_bytes(),
    )
    .await;
    assert_eq!(exp.status, 200, "{}", exp.text());
    assert!(exp.json()["text"].as_str().unwrap().contains("GraphScope"));

    let etl = http_request(
        addr,
        "POST",
        "/v1/run",
        &[admin, ("Content-Type", "text/plain")],
        br#"USE social MATCH (?p :Person), GRAPH "org/finance" { (?p) WHERE ?p.tier == "gold" } SET ?p.vip = true"#,
    )
    .await;
    assert_eq!(etl.status, 200, "{}", etl.text());
    assert_eq!(etl.json()["kind"], "update");
    assert_eq!(etl.json()["summary"]["properties_set"], 1);

    // 6. RBAC: token scoped to `social` ONLY can read `social`, but gets 403 on `org/finance` and `$g = "hr"`.
    let tok_social = http_request(
        addr,
        "POST",
        "/v1/tokens",
        &[admin, ("Content-Type", "application/json")],
        br#"{"label":"social-only","role":"read-only","graphs":["social"]}"#,
    )
    .await
    .json();
    let bearer_social = format!("Bearer {}", tok_social["token"].as_str().unwrap());

    assert_eq!(
        http_request(
            addr,
            "POST",
            "/v1/query",
            &[
                ("Authorization", bearer_social.as_str()),
                ("Content-Type", "text/plain"),
            ],
            b"USE social MATCH (?p :Person) RETURN ?p",
        )
        .await
        .status,
        200
    );
    assert_eq!(
        http_request(
            addr,
            "POST",
            "/v1/query",
            &[
                ("Authorization", bearer_social.as_str()),
                ("Content-Type", "text/plain"),
            ],
            multi_q.as_bytes(),
        )
        .await
        .status,
        403
    );

    // Token scoped to `social` + `org/finance` read-only: can join them, CANNOT read `hr` via `$g`, CANNOT write!
    let tok_pair = http_request(
        addr,
        "POST",
        "/v1/tokens",
        &[admin, ("Content-Type", "application/json")],
        br#"{"label":"pair-ro","role":"read-only","graphs":["social","org/finance"]}"#,
    )
    .await
    .json();
    let bearer_pair = format!("Bearer {}", tok_pair["token"].as_str().unwrap());

    assert_eq!(
        http_request(
            addr,
            "POST",
            "/v1/query",
            &[
                ("Authorization", bearer_pair.as_str()),
                ("Content-Type", "text/plain"),
            ],
            multi_q.as_bytes(),
        )
        .await
        .status,
        200
    );
    assert_eq!(
        http_request(
            addr,
            "POST",
            "/v1/query",
            &[
                ("Authorization", bearer_pair.as_str()),
                ("Content-Type", "application/json"),
            ],
            &serde_json::to_vec(&json!({
                "mql": "USE social MATCH (?p :Person), GRAPH $g { (?p) } RETURN ?p",
                "params": { "g": "hr" }
            }))
            .unwrap(),
        )
        .await
        .status,
        403
    );
    assert_eq!(
        http_request(
            addr,
            "POST",
            "/v1/execute",
            &[
                ("Authorization", bearer_pair.as_str()),
                ("Content-Type", "text/plain"),
            ],
            br#"USE social MATCH (?p :Person), GRAPH "org/finance" { (?p) } SET ?p.x = 1"#,
        )
        .await
        .status,
        403
    );

    srv.shutdown().await;
}
