//! Tests for Stage 1 cloud storage/compute separation foundations:
//! - Shared `BufferManager` across graphs with `unregister_graph` & `graph_id` slot recycling
//! - `DatabaseManager` LRU eviction, `unload()`, and `idle_ttl` background reaping
//! - Pluggable `GraphStore` hydrate / push / generation fencing / lease release / pod handoff
//! - Pluggable `AuthProvider` and MCP write-scope enforcement
#![cfg(feature = "server")]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value as JsonValue, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tucodb::server::{
    ApiError, AuthIdentity, AuthProvider, DatabaseManager, GraphStore, MultiDbOptions, PulledGraph,
    ServerConfig, TokenMetadata, TokenRole, start_server_with_auth,
};
use tucodb::storage::buffer_manager::BufferManager;
use tucodb::storage::page::PageId;
use tucodb::{Database, DatabaseConfig};

// ---------------------------------------------------------------------------
// Mock remote GraphStore simulating GCS (bytes + generation) + lease tracker
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RemoteObject {
    bytes: Vec<u8>,
    generation: u64,
}

#[derive(Debug, Default)]
struct MockStoreState {
    objects: HashMap<String, RemoteObject>,
    active_leases: HashSet<String>,
    list_prefixes: Vec<Option<String>>,
    pulls: usize,
    pushes: usize,
    releases: usize,
    deletes: usize,
}

#[derive(Debug, Default)]
struct MockGraphStore {
    state: Mutex<MockStoreState>,
}

impl MockGraphStore {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn stats(&self) -> (usize, usize, usize, usize) {
        let g = self.state.lock().unwrap();
        (g.pulls, g.pushes, g.releases, g.deletes)
    }

    fn has_lease(&self, name: &str) -> bool {
        self.state.lock().unwrap().active_leases.contains(name)
    }

    fn generation(&self, name: &str) -> Option<u64> {
        self.state
            .lock()
            .unwrap()
            .objects
            .get(name)
            .map(|o| o.generation)
    }

    /// Simulates another writer advancing the remote generation behind the pod's back.
    fn bump_generation(&self, name: &str) {
        let mut g = self.state.lock().unwrap();
        if let Some(obj) = g.objects.get_mut(name) {
            obj.generation += 1;
        }
    }

    fn take_list_prefixes(&self) -> Vec<Option<String>> {
        std::mem::take(&mut self.state.lock().unwrap().list_prefixes)
    }
}

impl GraphStore for MockGraphStore {
    fn list_graphs(&self) -> Result<Vec<String>, ApiError> {
        let g = self.state.lock().unwrap();
        Ok(g.objects.keys().cloned().collect())
    }

    fn list_graphs_with_prefix(&self, prefix: Option<&str>) -> Result<Vec<String>, ApiError> {
        let mut g = self.state.lock().unwrap();
        g.list_prefixes.push(prefix.map(str::to_string));
        Ok(g.objects
            .keys()
            .filter(|k| prefix.is_none_or(|p| k.starts_with(p)))
            .cloned()
            .collect())
    }

    fn exists(&self, name: &str) -> Result<bool, ApiError> {
        let g = self.state.lock().unwrap();
        Ok(g.objects.contains_key(name))
    }

    fn pull_graph(
        &self,
        name: &str,
        local_dest: &Path,
        read_only: bool,
    ) -> Result<Option<PulledGraph>, ApiError> {
        let mut g = self.state.lock().unwrap();
        let Some(obj) = g.objects.get(name).cloned() else {
            return Ok(None);
        };
        if !read_only {
            g.active_leases.insert(name.to_string());
        }
        g.pulls += 1;
        drop(g);

        fs::write(local_dest, &obj.bytes).map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(Some(PulledGraph {
            generation: Some(obj.generation.to_string()),
        }))
    }

    fn push_graph(
        &self,
        name: &str,
        local_src: &Path,
        expected_generation: Option<&str>,
    ) -> Result<Option<String>, ApiError> {
        let bytes = fs::read(local_src).map_err(|e| ApiError::internal(e.to_string()))?;
        let mut g = self.state.lock().unwrap();
        let current_gen = g.objects.get(name).map(|o| o.generation);
        let expected_u64 = expected_generation.map(|s| s.parse::<u64>().unwrap_or(u64::MAX));
        if current_gen != expected_u64 {
            return Err(ApiError::conflict(
                "GENERATION_MISMATCH",
                format!(
                    "Optimistic lock failed for '{name}': expected {expected_u64:?}, actual {current_gen:?}"
                ),
            ));
        }
        let next_gen = current_gen.unwrap_or(0) + 1;
        g.objects.insert(
            name.to_string(),
            RemoteObject {
                bytes,
                generation: next_gen,
            },
        );
        g.active_leases.insert(name.to_string());
        g.pushes += 1;
        Ok(Some(next_gen.to_string()))
    }

    fn delete_graph(&self, name: &str) -> Result<(), ApiError> {
        let mut g = self.state.lock().unwrap();
        g.objects.remove(name);
        g.deletes += 1;
        Ok(())
    }

    fn release_lease(&self, name: &str) -> Result<(), ApiError> {
        let mut g = self.state.lock().unwrap();
        g.active_leases.remove(name);
        g.releases += 1;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Mock external AuthProvider (simulating JWT / gateway / Firestore auth)
// ---------------------------------------------------------------------------

struct MockJwtAuth;

impl AuthProvider for MockJwtAuth {
    fn is_auth_enabled(&self) -> bool {
        true
    }

    fn authenticate(&self, bearer: Option<&str>) -> Result<AuthIdentity, ApiError> {
        match bearer {
            Some("jwt-admin") => Ok(AuthIdentity::BootstrapAdmin),
            Some("jwt-reader-acme") => Ok(AuthIdentity::Scoped(TokenMetadata {
                id: "ext_ro".into(),
                label: "acme-reader".into(),
                role: TokenRole::ReadOnly,
                graphs: vec!["acme/*".into()],
                created_at_unix_secs: 0,
            })),
            Some("jwt-writer-acme") => Ok(AuthIdentity::Scoped(TokenMetadata {
                id: "ext_rw".into(),
                label: "acme-writer".into(),
                role: TokenRole::ReadWrite,
                graphs: vec!["acme/*".into()],
                created_at_unix_secs: 0,
            })),
            Some(_) => Err(ApiError::unauthorized("Invalid external JWT")),
            None => Err(ApiError::unauthorized("Missing bearer token")),
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal HTTP helper
// ---------------------------------------------------------------------------

async fn http_req(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&JsonValue>,
) -> (u16, String) {
    let payload = body
        .map(|b| serde_json::to_vec(b).unwrap())
        .unwrap_or_default();
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(tok) = token {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    req.push_str("Accept: application/json\r\n");
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n", payload.len()));
    stream.write_all(req.as_bytes()).await.unwrap();
    if !payload.is_empty() {
        stream.write_all(&payload).await.unwrap();
    }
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

fn ephemeral_cfg() -> ServerConfig {
    ServerConfig::default().with_bind_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
}

// ---------------------------------------------------------------------------
// 1. Shared BufferManager + unregister_graph + slot recycling + RowStream lease
// ---------------------------------------------------------------------------

#[test]
fn shared_buffer_manager_unregisters_and_recycles_graph_ids() {
    let dir = TempDir::new().unwrap();
    let shared_bm = BufferManager::with_page_count(128).unwrap();
    let cfg = DatabaseConfig::default();

    let p1 = dir.path().join("g1.db");
    let p2 = dir.path().join("g2.db");
    let p3 = dir.path().join("g3.db");

    let db1 =
        Database::create_with_buffer_manager(&p1, cfg.clone(), Arc::clone(&shared_bm)).unwrap();
    let db2 =
        Database::create_with_buffer_manager(&p2, cfg.clone(), Arc::clone(&shared_bm)).unwrap();
    let gid1 = db1.graph_id();
    let gid2 = db2.graph_id();
    assert_ne!(gid1, gid2);
    assert_eq!(shared_bm.active_graph_count(), 2);

    db1.execute("INSERT (A :Tag {v: 1})").unwrap();
    db2.execute("INSERT (B :Tag {v: 2})").unwrap();

    // Unregistering while Page 0 is still pinned by `db1`'s catalog must fail safely.
    assert!(shared_bm.unregister_graph(gid1).is_err());

    // Dropping db1 unregisters gid1, releases its OS file lock, and frees its slot.
    drop(db1);
    assert_eq!(shared_bm.active_graph_count(), 1);
    assert!(shared_bm.page_count(gid1).is_err());

    // Reopening p1 with a completely independent Database proves the OS file lock was released.
    {
        let exclusive = Database::open(&p1).unwrap();
        let rows = exclusive.query("MATCH (?n :Tag) RETURN ?n.v").unwrap();
        assert_eq!(rows.len(), 1);
    }

    // Creating a third graph reuses the recycled graph_id slot (`gid1`).
    let db3 =
        Database::create_with_buffer_manager(&p3, cfg.clone(), Arc::clone(&shared_bm)).unwrap();
    assert_eq!(db3.graph_id(), gid1);
    assert_eq!(shared_bm.active_graph_count(), 2);
    db3.execute("INSERT (C :Tag {v: 3})").unwrap();

    // Verify db2 was completely unaffected by db1 unload and slot reuse.
    let res2 = db2.query("MATCH (?n :Tag) RETURN ?n.v").unwrap();
    assert_eq!(res2.len(), 1);
    assert_eq!(res2.rows()[0].values()[0].to_string(), "2");

    // Verify a RowStream keeps the graph registered even if Database is dropped first.
    let mut stream = db3
        .query_stream("MATCH (?n :Tag) RETURN ?n.v", &Default::default())
        .unwrap();
    drop(db3);
    assert_eq!(shared_bm.active_graph_count(), 2);
    let first = stream.next().unwrap().unwrap();
    assert_eq!(first.values()[0].to_string(), "3");
    drop(stream);
    assert_eq!(shared_bm.active_graph_count(), 1);

    drop(db2);
    assert_eq!(shared_bm.active_graph_count(), 0);
    assert!(shared_bm.get_page(PageId::new(gid2, 0)).is_err());
}

// ---------------------------------------------------------------------------
// 2. DatabaseManager LRU eviction, explicit unload(), and idle_ttl
// ---------------------------------------------------------------------------

#[test]
fn db_manager_shared_pool_lru_and_unload() {
    let dir = TempDir::new().unwrap();
    let opts = MultiDbOptions::default()
        .with_shared_buffer_pool_bytes(4 * 1024 * 1024)
        .with_max_loaded_graphs(2)
        .with_create_default_graph(false);
    let mgr = DatabaseManager::multi_with_options(
        dir.path().to_path_buf(),
        DatabaseConfig::default(),
        opts,
    )
    .unwrap();
    let shared_bm = Arc::clone(mgr.shared_buffer_manager().expect("shared pool enabled"));

    {
        let a = mgr.create("a").unwrap();
        a.execute("INSERT (N :Node {k: \"a\"})").unwrap();
    }
    std::thread::sleep(Duration::from_millis(15));
    {
        let b = mgr.create("b").unwrap();
        b.execute("INSERT (N :Node {k: \"b\"})").unwrap();
    }
    assert_eq!(mgr.loaded_count(), 2);
    assert_eq!(shared_bm.active_graph_count(), 2);

    // Touch `a` so `b` becomes least-recently-used.
    std::thread::sleep(Duration::from_millis(15));
    {
        let _a = mgr.get("a").unwrap();
    }
    std::thread::sleep(Duration::from_millis(15));

    // Creating `c` exceeds cap=2 and evicts `b` (the LRU idle graph).
    {
        let c = mgr.create("c").unwrap();
        c.execute("INSERT (N :Node {k: \"c\"})").unwrap();
    }
    assert_eq!(mgr.loaded_count(), 2);
    assert_eq!(shared_bm.active_graph_count(), 2);

    let listed = mgr.list().unwrap();
    let b_entry = listed.iter().find(|e| e.name == "b").unwrap();
    assert!(!b_entry.loaded, "LRU graph 'b' should have been evicted");

    // Explicit unload fails with DATABASE_BUSY while a handle is held, then succeeds once dropped.
    let held_a = mgr.get("a").unwrap();
    let err = mgr.unload("a").unwrap_err();
    assert_eq!(err.code, "DATABASE_BUSY");
    drop(held_a);
    assert!(mgr.unload("a").unwrap());
    assert!(!mgr.unload("a").unwrap());

    // Local file is still durable without a remote GraphStore, so `get("b")` reopens cleanly.
    let b_reopened = mgr.get("b").unwrap();
    let rows = b_reopened.query("MATCH (?n :Node) RETURN ?n.k").unwrap();
    assert_eq!(rows.len(), 1);
}

// ---------------------------------------------------------------------------
// 3. Separated compute/storage across two simulated pods with MockGraphStore
// ---------------------------------------------------------------------------

#[tokio::test]
async fn separated_compute_and_storage_pod_handoff_and_fencing() {
    let store = MockGraphStore::new();

    // --- Pod 1: create graph, mutate via HTTP + /tx, then shut down ---
    let pod1_cache = TempDir::new().unwrap();
    let pod1_mgr = Arc::new(
        DatabaseManager::multi_with_options(
            pod1_cache.path().to_path_buf(),
            DatabaseConfig::default(),
            MultiDbOptions::default()
                .with_graph_store(Arc::clone(&store) as Arc<dyn GraphStore>)
                .with_create_default_graph(false),
        )
        .unwrap(),
    );
    let pod1 = start_server_with_auth(
        Arc::clone(&pod1_mgr),
        Arc::new(MockJwtAuth),
        ephemeral_cfg().with_mcp_allow_writes(true),
    )
    .await
    .unwrap();
    let addr1 = pod1.addr();

    // External AuthProvider rejects unauthenticated and returns 501 on /v1/tokens.
    let (status, _) = http_req(addr1, "GET", "/v1/dbs", None, None).await;
    assert_eq!(status, 401);
    let (status, _) = http_req(addr1, "GET", "/v1/tokens", Some("jwt-admin"), None).await;
    assert_eq!(status, 501);

    // Create acme/kb on Pod 1.
    let (status, body) = http_req(
        addr1,
        "POST",
        "/v1/dbs",
        Some("jwt-admin"),
        Some(&json!({ "namespace": "acme", "name": "kb" })),
    )
    .await;
    assert_eq!(status, 201, "body: {body}");
    assert_eq!(store.generation("acme/kb"), Some(1));
    assert!(store.has_lease("acme/kb"));

    // Write via HTTP execute -> triggers notify_write -> pushes generation 2 to MockGraphStore.
    let (status, body) = http_req(
        addr1,
        "POST",
        "/v1/dbs/acme/kb/execute",
        Some("jwt-writer-acme"),
        Some(&json!({ "mql": "INSERT (A :Doc {title: \"GraphRAG\"})" })),
    )
    .await;
    assert_eq!(status, 200, "body: {body}");
    assert_eq!(store.generation("acme/kb"), Some(2));

    // Write via MCP execute with read-only token must be rejected!
    #[cfg(feature = "mcp")]
    {
        let mcp_exec = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "execute",
                "arguments": {
                    "database": "acme/kb",
                    "mql": "INSERT (Bad :Doc {title: \"Unauthorized\"})"
                }
            }
        });
        let (status, body) = http_req(
            addr1,
            "POST",
            "/mcp",
            Some("jwt-reader-acme"),
            Some(&mcp_exec),
        )
        .await;
        assert_eq!(status, 200, "body: {body}");
        let parsed: JsonValue = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["result"]["isError"], true);
        assert!(
            parsed["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("not authorized to write"),
            "unexpected body: {body}"
        );

        // Writer token scoped to acme/* succeeds on acme/kb and syncs generation 3 to GraphStore.
        let mcp_exec_ok = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "execute",
                "arguments": {
                    "database": "acme/kb",
                    "mql": "INSERT (B :Doc {title: \"MCP\"})"
                }
            }
        });
        let (status, body) = http_req(
            addr1,
            "POST",
            "/mcp",
            Some("jwt-writer-acme"),
            Some(&mcp_exec_ok),
        )
        .await;
        assert_eq!(status, 200, "body: {body}");
        let parsed: JsonValue = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["result"]["isError"], false, "body: {body}");
        assert_eq!(store.generation("acme/kb"), Some(3));
    }

    // Graceful shutdown of Pod 1 removes local NVMe cache file and releases the lease.
    pod1.shutdown().await;
    assert!(!store.has_lease("acme/kb"));
    assert!(!pod1_cache.path().join("acme").join("kb.db").exists());

    // --- Pod 2: brand new empty NVMe directory hydrates acme/kb from GraphStore on first query ---
    let pod2_cache = TempDir::new().unwrap();
    let pod2_mgr = Arc::new(
        DatabaseManager::multi_with_options(
            pod2_cache.path().to_path_buf(),
            DatabaseConfig::default(),
            MultiDbOptions::default()
                .with_graph_store(Arc::clone(&store) as Arc<dyn GraphStore>)
                .with_idle_ttl(Duration::from_millis(80))
                .with_create_default_graph(false),
        )
        .unwrap(),
    );
    let pod2 = start_server_with_auth(
        Arc::clone(&pod2_mgr),
        Arc::new(MockJwtAuth),
        ephemeral_cfg(),
    )
    .await
    .unwrap();
    let addr2 = pod2.addr();

    // `GET /v1/dbs` discovers `acme/kb` from remote storage even before hydration.
    let (status, body) = http_req(addr2, "GET", "/v1/dbs", Some("jwt-reader-acme"), None).await;
    assert_eq!(status, 200, "body: {body}");
    let listed: JsonValue = serde_json::from_str(&body).unwrap();
    let dbs = listed["databases"].as_array().unwrap();
    assert_eq!(dbs.len(), 1);
    assert_eq!(dbs[0]["name"], "acme/kb");
    assert_eq!(dbs[0]["loaded"], false);

    // First query transparently hydrates acme/kb from MockGraphStore.
    let (status, body) = http_req(
        addr2,
        "POST",
        "/v1/dbs/acme/kb/query",
        Some("jwt-reader-acme"),
        Some(&json!({ "mql": "MATCH (?d :Doc) RETURN ?d.title ORDER BY ?d.title" })),
    )
    .await;
    assert_eq!(status, 200, "body: {body}");
    let qres: JsonValue = serde_json::from_str(&body).unwrap();
    let rows = qres["rows"].as_array().unwrap();
    #[cfg(feature = "mcp")]
    assert_eq!(rows.len(), 2);
    #[cfg(not(feature = "mcp"))]
    assert_eq!(rows.len(), 1);
    assert_eq!(pod2_mgr.loaded_count(), 1);
    assert!(store.has_lease("acme/kb"));

    // Optimistic concurrency fencing: if remote generation advances externally, push fails with 409.
    store.bump_generation("acme/kb");
    let (status, body) = http_req(
        addr2,
        "POST",
        "/v1/dbs/acme/kb/execute",
        Some("jwt-writer-acme"),
        Some(&json!({ "mql": "INSERT (C :Doc {title: \"Stale\"})" })),
    )
    .await;
    assert_eq!(status, 409, "expected generation conflict, got: {body}");

    // Background idle reaper automatically evicts idle graphs past `idle_ttl` and clears local cache.
    // Reset remote generation so the dirty graph can sync cleanly on idle eviction.
    let cur_gen = store.generation("acme/kb").unwrap();
    assert!(cur_gen >= 3);
    // Test idle eviction on a clean newly created graph.
    let (status, _) = http_req(
        addr2,
        "POST",
        "/v1/dbs",
        Some("jwt-admin"),
        Some(&json!({ "namespace": "acme", "name": "ephemeral" })),
    )
    .await;
    assert_eq!(status, 201);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        !store.has_lease("acme/ephemeral"),
        "idle reaper should have evicted acme/ephemeral and released its lease"
    );
    assert!(
        !pod2_cache.path().join("acme").join("ephemeral.db").exists(),
        "evicted remote-backed graph should reclaim local cache file"
    );

    // Deleting a remote-only (not locally loaded) graph removes it from remote store.
    let (status, body) = http_req(
        addr2,
        "DELETE",
        "/v1/dbs/acme/ephemeral",
        Some("jwt-admin"),
        None,
    )
    .await;
    assert_eq!(status, 200, "body: {body}");
    assert!(!store.exists("acme/ephemeral").unwrap());

    let (pulls, pushes, releases, deletes) = store.stats();
    assert!(pulls >= 1);
    assert!(pushes >= 2);
    assert!(releases >= 2);
    assert_eq!(deletes, 1);

    pod2.shutdown().await;
}

#[test]
fn deferred_sync_on_write_false_pushes_on_sync_and_unload() {
    let store = MockGraphStore::new();
    let cache = TempDir::new().unwrap();
    let mgr = DatabaseManager::multi_with_options(
        cache.path().to_path_buf(),
        DatabaseConfig::default(),
        MultiDbOptions::default()
            .with_graph_store(Arc::clone(&store) as Arc<dyn GraphStore>)
            .with_sync_on_write(false)
            .with_create_default_graph(false),
    )
    .unwrap();

    {
        let db = mgr.create("batch").unwrap();
        db.execute("INSERT (N1 :Item {x: 1})").unwrap();
        mgr.notify_write("batch").unwrap();
        db.execute("INSERT (N2 :Item {x: 2})").unwrap();
        mgr.notify_write("batch").unwrap();
    }
    // No remote push yet because sync_on_write is false.
    assert_eq!(store.generation("batch"), None);

    // Explicit sync_graph pushes once.
    mgr.sync_graph("batch").unwrap();
    assert_eq!(store.generation("batch"), Some(1));

    // Another dirty write followed by unload pushes generation 2 and removes local cache.
    {
        let db = mgr.get("batch").unwrap();
        db.execute("INSERT (N3 :Item {x: 3})").unwrap();
        mgr.notify_write("batch").unwrap();
    }
    assert!(mgr.unload("batch").unwrap());
    assert_eq!(store.generation("batch"), Some(2));
    assert!(!cache.path().join("batch.db").exists());
    assert!(!store.has_lease("batch"));
}

#[test]
fn singleflight_deduplicates_concurrent_cold_hydrations() {
    use std::sync::Barrier;

    #[derive(Debug)]
    struct DelayedPullStore {
        inner: Arc<MockGraphStore>,
        delay: Duration,
    }

    impl GraphStore for DelayedPullStore {
        fn list_graphs(&self) -> Result<Vec<String>, ApiError> {
            self.inner.list_graphs()
        }

        fn exists(&self, name: &str) -> Result<bool, ApiError> {
            self.inner.exists(name)
        }

        fn pull_graph(
            &self,
            name: &str,
            local_dest: &Path,
            read_only: bool,
        ) -> Result<Option<PulledGraph>, ApiError> {
            std::thread::sleep(self.delay);
            self.inner.pull_graph(name, local_dest, read_only)
        }

        fn push_graph(
            &self,
            name: &str,
            local_src: &Path,
            expected_generation: Option<&str>,
        ) -> Result<Option<String>, ApiError> {
            self.inner.push_graph(name, local_src, expected_generation)
        }

        fn delete_graph(&self, name: &str) -> Result<(), ApiError> {
            self.inner.delete_graph(name)
        }

        fn release_lease(&self, name: &str) -> Result<(), ApiError> {
            self.inner.release_lease(name)
        }
    }

    let inner = MockGraphStore::new();
    let seed_dir = TempDir::new().unwrap();
    {
        let seed_mgr = DatabaseManager::multi_with_options(
            seed_dir.path().to_path_buf(),
            DatabaseConfig::default(),
            MultiDbOptions::default()
                .with_graph_store(Arc::clone(&inner) as Arc<dyn GraphStore>)
                .with_create_default_graph(false),
        )
        .unwrap();
        let db = seed_mgr.create("acme/shared").unwrap();
        db.execute("INSERT (S :Item {v: 42})").unwrap();
        seed_mgr.notify_write("acme/shared").unwrap();
        drop(db);
        seed_mgr.shutdown_all();
    }

    let delayed: Arc<dyn GraphStore> = Arc::new(DelayedPullStore {
        inner: Arc::clone(&inner),
        delay: Duration::from_millis(40),
    });
    let pod_dir = TempDir::new().unwrap();
    let mgr = Arc::new(
        DatabaseManager::multi_with_options(
            pod_dir.path().to_path_buf(),
            DatabaseConfig::default(),
            MultiDbOptions::default()
                .with_graph_store(delayed)
                .with_create_default_graph(false),
        )
        .unwrap(),
    );

    let threads = 8;
    let barrier = Arc::new(Barrier::new(threads));
    let mut handles = Vec::new();
    for _ in 0..threads {
        let mgr = Arc::clone(&mgr);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let db = mgr.get("acme/shared").unwrap();
            let res = db.query("MATCH (?n :Item) RETURN ?n.v").unwrap();
            assert_eq!(res.len(), 1);
            assert_eq!(res.rows()[0].values()[0].to_string(), "42");
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let (pulls, _, _, _) = inner.stats();
    assert_eq!(
        pulls, 1,
        "concurrent cold get() calls must coalesce into a single remote pull_graph()"
    );
}

// ---------------------------------------------------------------------------
// 4. Production safeguards: max_cache_bytes, prefix listing, row caps,
//    draining health check (503), and GET /v1/metrics
// ---------------------------------------------------------------------------

#[test]
fn byte_budget_evicts_lru_graphs_and_tracks_metrics() {
    let store = MockGraphStore::new();
    let seed_dir = TempDir::new().unwrap();
    let single_graph_bytes = {
        let seed_mgr = DatabaseManager::multi_with_options(
            seed_dir.path().to_path_buf(),
            DatabaseConfig::default(),
            MultiDbOptions::default()
                .with_graph_store(Arc::clone(&store) as Arc<dyn GraphStore>)
                .with_create_default_graph(false),
        )
        .unwrap();
        let mut size = 0u64;
        for name in ["g1", "g2", "g3"] {
            let db = seed_mgr.create(name).unwrap();
            db.execute("INSERT (A :Item {v: 1}), (B :Item {v: 2})")
                .unwrap();
            seed_mgr.notify_write(name).unwrap();
            size = fs::metadata(db.path()).unwrap().len();
            drop(db);
        }
        seed_mgr.shutdown_all();
        size
    };
    assert!(single_graph_bytes > 0);

    // Budget allows at most 1 graph by bytes (1.5x single graph), while max_loaded_graphs is high.
    let cache_dir = TempDir::new().unwrap();
    let mgr = DatabaseManager::multi_with_options(
        cache_dir.path().to_path_buf(),
        DatabaseConfig::default()
            .with_read_only(true)
            .with_lock_file(false),
        MultiDbOptions::default()
            .with_graph_store(Arc::clone(&store) as Arc<dyn GraphStore>)
            .with_max_loaded_graphs(100)
            .with_max_cache_bytes(single_graph_bytes + single_graph_bytes / 2)
            .with_create_default_graph(false),
    )
    .unwrap();

    {
        let _g1 = mgr.get("g1").unwrap();
    }
    std::thread::sleep(Duration::from_millis(15));
    {
        let _g2 = mgr.get("g2").unwrap();
    }
    std::thread::sleep(Duration::from_millis(15));
    {
        let _g3 = mgr.get("g3").unwrap();
    }

    let m = mgr.metrics();
    assert_eq!(m.loaded_graphs, 1);
    assert!(m.cached_bytes <= single_graph_bytes + single_graph_bytes / 2);
    assert_eq!(m.hydrations, 3);
    assert_eq!(m.evictions, 2);
    assert!(!cache_dir.path().join("g1.db").exists());
    assert!(!cache_dir.path().join("g2.db").exists());
    assert!(cache_dir.path().join("g3.db").exists());

    // Read-only shutdown also cleans up cached local files when backed by GraphStore.
    mgr.shutdown_all_with_flush(false);
    assert!(!cache_dir.path().join("g3.db").exists());
}

#[tokio::test]
async fn production_safeguards_prefix_listing_row_caps_metrics_and_draining_health() {
    let store = MockGraphStore::new();
    let seed_dir = TempDir::new().unwrap();
    {
        let seed_mgr = DatabaseManager::multi_with_options(
            seed_dir.path().to_path_buf(),
            DatabaseConfig::default(),
            MultiDbOptions::default()
                .with_graph_store(Arc::clone(&store) as Arc<dyn GraphStore>)
                .with_create_default_graph(false),
        )
        .unwrap();
        let db = seed_mgr.create("acme/kb").unwrap();
        let mut tx = db.begin_write().unwrap();
        for i in 0..10 {
            tx.execute(&format!("INSERT (N{i} :Row {{i: {i}}})"))
                .unwrap();
        }
        tx.commit().unwrap();
        seed_mgr.notify_write("acme/kb").unwrap();
        drop(db);

        let other = seed_mgr.create("other/secret").unwrap();
        drop(other);
        seed_mgr.shutdown_all();
    }
    let _ = store.take_list_prefixes();

    let serve_dir = TempDir::new().unwrap();
    let mgr = Arc::new(
        DatabaseManager::multi_with_options(
            serve_dir.path().to_path_buf(),
            DatabaseConfig::default()
                .with_read_only(true)
                .with_lock_file(false),
            MultiDbOptions::default()
                .with_graph_store(Arc::clone(&store) as Arc<dyn GraphStore>)
                .with_create_default_graph(false),
        )
        .unwrap(),
    );
    let srv = start_server_with_auth(
        Arc::clone(&mgr),
        Arc::new(MockJwtAuth),
        ephemeral_cfg()
            .with_max_result_rows(5)
            .with_mcp_max_result_rows(3),
    )
    .await
    .unwrap();
    let addr = srv.addr();

    // 1. Prefix pushdown on GET /v1/dbs for a scoped tenant token (`acme/*` -> prefix `Some("acme/")`).
    let (status, body) = http_req(addr, "GET", "/v1/dbs", Some("jwt-reader-acme"), None).await;
    assert_eq!(status, 200, "body: {body}");
    let listed: JsonValue = serde_json::from_str(&body).unwrap();
    assert_eq!(listed["databases"].as_array().unwrap().len(), 1);
    assert_eq!(listed["databases"][0]["name"], "acme/kb");
    assert_eq!(store.take_list_prefixes(), vec![Some("acme/".to_string())]);

    // 2. HTTP /v1/query enforces max_result_rows=5: LIMIT 5 passes, unbounded 10 rows -> 413.
    let (status, body) = http_req(
        addr,
        "POST",
        "/v1/dbs/acme/kb/query",
        Some("jwt-reader-acme"),
        Some(&json!({ "mql": "MATCH (?n :Row) RETURN ?n.i ORDER BY ?n.i LIMIT 5" })),
    )
    .await;
    assert_eq!(status, 200, "body: {body}");
    let ok_res: JsonValue = serde_json::from_str(&body).unwrap();
    assert_eq!(ok_res["rows"].as_array().unwrap().len(), 5);

    let (status, body) = http_req(
        addr,
        "POST",
        "/v1/dbs/acme/kb/query",
        Some("jwt-reader-acme"),
        Some(&json!({ "mql": "MATCH (?n :Row) RETURN ?n.i" })),
    )
    .await;
    assert_eq!(status, 413, "expected 413 PAYLOAD_TOO_LARGE, got: {body}");

    // 3. MCP query enforces mcp_max_result_rows=3 with `"truncated": true` and prefix pushdown on list_databases.
    #[cfg(feature = "mcp")]
    {
        let list_call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "list_databases", "arguments": {} }
        });
        let (status, body) = http_req(
            addr,
            "POST",
            "/mcp",
            Some("jwt-reader-acme"),
            Some(&list_call),
        )
        .await;
        assert_eq!(status, 200, "body: {body}");
        assert_eq!(store.take_list_prefixes(), vec![Some("acme/".to_string())]);

        let q_call = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "query",
                "arguments": { "database": "acme/kb", "mql": "MATCH (?n :Row) RETURN ?n.i" }
            }
        });
        let (status, body) =
            http_req(addr, "POST", "/mcp", Some("jwt-reader-acme"), Some(&q_call)).await;
        assert_eq!(status, 200, "body: {body}");
        let rpc: JsonValue = serde_json::from_str(&body).unwrap();
        assert_eq!(rpc["result"]["isError"], false);
        let tool_json: JsonValue =
            serde_json::from_str(rpc["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(tool_json["rows"].as_array().unwrap().len(), 3);
        assert_eq!(tool_json["truncated"], true);
    }

    // 4. GET /v1/metrics requires admin and reports cache/hydration/buffer-pool telemetry.
    let (status, _) = http_req(addr, "GET", "/v1/metrics", Some("jwt-reader-acme"), None).await;
    assert_eq!(status, 403);
    let (status, body) = http_req(addr, "GET", "/v1/metrics", Some("jwt-admin"), None).await;
    assert_eq!(status, 200, "body: {body}");
    let metrics: JsonValue = serde_json::from_str(&body).unwrap();
    assert_eq!(metrics["draining"], false);
    assert_eq!(metrics["loaded_graphs"], 1);
    assert_eq!(metrics["hydrations"], 1);
    assert!(metrics["cached_bytes"].as_u64().unwrap() > 0);
    assert!(metrics["buffer_pool"]["page_hits"].as_u64().is_some());

    // 5. Draining flag causes GET /v1/health to return 503 with status="draining".
    let (status, body) = http_req(addr, "GET", "/v1/health", None, None).await;
    assert_eq!(status, 200, "body: {body}");
    srv.state().mark_draining();
    let (status, body) = http_req(addr, "GET", "/v1/health", None, None).await;
    assert_eq!(status, 503, "body: {body}");
    let h: JsonValue = serde_json::from_str(&body).unwrap();
    assert_eq!(h["status"], "draining");

    srv.shutdown().await;
}
