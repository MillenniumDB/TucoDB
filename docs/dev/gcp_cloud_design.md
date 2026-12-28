# GCP Cloud Architecture Design: Immutable GraphRAG Service on TucoDB

This document specifies an end-to-end production architecture for running a multi-tenant GraphRAG
and MCP cloud service powered by TucoDB on Google Cloud Platform (GCP), separating compute from
storage with **Cloud Run Jobs**, **Cloud Run Services**, and **Google Cloud Storage (GCS)**.

It assumes an **immutable build-once / query-many** lifecycle (bulk import + index creation per
graph version, no concurrent live writes). Section 9 details the zero-rewrite evolution path if
live writes or >30 GiB single graphs are needed later.

---

## 1. Design Principles & Why This Model Fits TucoDB

1. **Immutable `.db` artifacts eliminate distributed-database complexity.**
   Each graph build produces a self-contained, versioned `.db` file containing all 14 B+Trees,
   strings, dense vectors (`tensor([...])`), Text tries, and BM25 indexes. Because served versions
   are strictly read-only, there are **no single-writer leases, no split-brain conflicts, no
   sticky routing, and no cross-instance cache invalidation**.
2. **Bulk-loaded graphs are maximally compact and fast.**
   `BulkImporter` builds all 14 B+Trees bottom-up at 100% leaf density with adjacent key order,
   minimizing `.db` download size from GCS and page misses at query time.
3. **Stateless serving with in-RAM `tmpfs` speed.**
   Cloud Run instances hydrate `.db` files on cache miss from same-region GCS into `/tmp`
   (which is memory-backed `tmpfs`), then execute MQL, BM25, vector, hybrid, and path queries at
   in-memory speed using TucoDB's sharded shared `BufferManager` and per-graph singleflight loader.
4. **Pay-per-use build, scale-to-N serving.**
   Heavy ingestion/indexing runs inside ephemeral **Cloud Run Jobs** ($0 when idle). Query and
   MCP traffic runs on stateless **Cloud Run Services** that autoscale horizontally from `0` (or
   `1`) to `N` instances.

---

## 2. High-Level Architecture

```mermaid
flowchart TD
    User["User / App / AI Agent (HTTP or MCP)"]
    Gateway["API Gateway / Control Plane (Cloud Run)\nAuth (JWT/API Key) · Version Pointer Lookup · Embeddings"]

    subgraph BuildPath["Build Path (On-Demand, Scales to $0)"]
        Job["Cloud Run Job: tucodb-builder\n1. Parse/chunk/embed -> .qm\n2. BulkImporter + CREATE BM25/TEXT INDEX\n3. check_integrity() + upload vN.db"]
    end

    subgraph Storage["Durable Storage (Same GCP Region)"]
        GCS[("Google Cloud Storage\ngs://bucket/graphs/org/graph/vN.db")]
        Meta[("Metadata Store (Firestore or Cloud SQL)\norg/graph -> active_version, build status, API keys")]
    end

    subgraph ServePath["Serve Path (Stateless, Autoscales 0..N)"]
        CR1["Cloud Run: tucodb-serve #1\nread_only=true · /tmp tmpfs cache\nSharded BufferManager · HTTP + /mcp"]
        CR2["Cloud Run: tucodb-serve #2\nread_only=true · /tmp tmpfs cache\nSharded BufferManager · HTTP + /mcp"]
    end

    User --> Gateway
    Gateway -- "Trigger build" --> Job
    Job -- "Write immutable vN.db\n(if-generation-match: 0)" --> GCS
    Job -- "Flip active_version = N" --> Meta
    Gateway -- "Resolve org/graph -> org/graph/vN" --> Meta
    Gateway -- "Query / Hybrid / MCP" --> CR1
    Gateway -- "Query / Hybrid / MCP" --> CR2
    CR1 -- "pull_graph() on miss" --> GCS
    CR2 -- "pull_graph() on miss" --> GCS
```

---

## 3. Storage Layout & Versioning on GCS

### 3.1 Bucket Configuration
- **Location:** Regional bucket in the **exact same region** as Cloud Run (e.g., `us-central1`).
  Same-region GCS → Cloud Run traffic has **$0 network egress** and achieves ~1–4 GB/s aggregate
  read bandwidth (a 100 MB `.db` hydrates in ~50–120 ms).
- **Access Control:** Uniform bucket-level access enabled; public access prevention enforced.
- **Lifecycle Rules:**
  - `staging/` prefix: auto-delete after 1 day (ephemeral `.qm` / raw upload inputs).
  - `graphs/` prefix: keep active + last `K` versions (e.g. delete non-active versions older than
    30 days via metadata cleanup job, preserving instant rollback).

### 3.2 Object Naming Convention (Zero-Invalidation Versioning)

Never overwrite a live `.db` object in place—version every build immutably:

```text
gs://<bucket>/
  staging/<org>/<job_id>/input.qm.zst
  graphs/<org>/<graph>/v1.db
  graphs/<org>/<graph>/v2.db
  graphs/<org>/<graph>/v2.meta.json    # optional build stats, schema summary, sha256
```

Map logical names (`<org>/<graph>`) to immutable versioned paths (`<org>/<graph>/v<N>`) in the
Control Plane / Metadata Store (Firestore or Cloud SQL):

| Logical Graph | Active Version | Path Passed to `tucodb-serve` | GCS Object |
| :--- | :---: | :--- | :--- |
| `acme/docs` | `v3` | `acme/docs/v3` | `gs://<bucket>/graphs/acme/docs/v3.db` |

**Why this eliminates cache invalidation:**
- Every Cloud Run instance treats `acme/docs/v3` as immutable forever.
- When `v4` finishes building and `active_version` flips from `v3` → `v4`, new requests route to
  `acme/docs/v4`, which hydrates cleanly on first access.
- Old `v3` caches on warm instances serve any in-flight requests cleanly and age out automatically
  via `idle_ttl`.
- Rollback is a single metadata update (`v4` → `v3`) taking milliseconds.

### 3.3 IAM Separation (Least Privilege)
- **`tucodb-builder` Service Account:** `roles/storage.objectUser` scoped to `staging/` and
  `graphs/` (uses conditional upload `if-generation-match: 0` so a bug can never overwrite an
  existing `v<N>.db`).
- **`tucodb-serve` Service Account:** `roles/storage.objectViewer` scoped **read-only** to
  `graphs/` (cannot modify or delete any object in GCS).

---

## 4. Build Path: Cloud Run Jobs (`tucodb-builder`)

Each graph creation or rebuild runs as an isolated **Cloud Run Job** execution:

### 4.1 Build Pipeline Steps
1. **Prepare data (`.qm` or streaming `BufRead`):**
   - Chunk documents, extract entities/relations/communities, compute dense embeddings, and emit
     a Quad Model stream (`.qm` or `.qm.zst`—TucoDB decompresses `.qm.zst`/`.qm.gz` inline during
     import).
2. **Bulk import into `/tmp/build.db`:**
   - Use `BulkImporter` (`Database::import_from_file` / `import_from_reader`) with
     `ImportConfig { temp_dir: Some("/tmp/spill"), .. }` for 100%-packed B+Trees.
3. **Create secondary indexes:**
   - Execute `CREATE TEXT INDEX ...` (fuzzy/prefix entity lookup) and `CREATE BM25 INDEX ...`
     with `backend: "blocks"`, `stopwords`, and `stemmer` (block-compressed postings are smaller
     and ~1.7× faster on large corpora).
4. **Verify & flush:**
   - Call `db.flush()?` and `db.check_integrity()?` (fail the job if any problem is reported), then
     drop `db` so the file is cleanly closed with no `-journal` file.
5. **Atomic upload to GCS:**
   - Upload `/tmp/build.db` to `gs://<bucket>/graphs/<org>/<graph>/v<N>.db` with
     `ifGenerationMatch=0` (fails if `v<N>.db` already exists).
6. **Publish version:**
   - Update metadata store (`active_version = N`, `size_bytes`, `node_count`, `edge_count`,
     `schema_summary`, `status = READY`).

### 4.2 Builder Job Sizing Guide

| Graph Size (`.db`) | Cloud Run Job CPU | Cloud Run Job RAM (`tmpfs`) | Expected Build Time |
| :--- | :---: | :---: | :--- |
| Small (< 100 MB) | 2 vCPU | 4 GiB | 1–5 s |
| Medium (100 MB – 2 GB) | 4 vCPU | 8–16 GiB | 5–45 s |
| Large (2 GB – 10 GB) | 8 vCPU | 32 GiB | 45 s – 4 min |

> **Spill space rule:** `BulkImporter` writes temporary external-sort spill runs alongside the output
> `.db` in `/tmp`. Budget Cloud Run Job RAM ≥ `3 × expected_db_size` (or switch to a Compute Engine
> / GKE batch job with Local NVMe SSD if a single `.db` exceeds ~10 GB).

---

## 5. Serve Path: Stateless Cloud Run Service (`tucodb-serve`)

### 5.1 Why NOT Cloud Run GCS FUSE Volumes
Cloud Run offers FUSE-mounted GCS buckets, but **do not mount GCS via `gcsfuse` for TucoDB `.db`
files**:
- Every 4 KB random B+Tree page miss over FUSE incurs remote HTTP latency (~20–50 ms per miss).
- Hydrating the immutable `.db` once into `/tmp` via TucoDB's `GraphStore::pull_graph` transfers
  it in one sequential high-throughput stream (~50–150 ms for 100 MB) and serves every subsequent
  query at pure memory speed (`~10–300 µs`).

### 5.2 Cloud Run Service Configuration

| Setting | Recommended Value | Rationale |
| :--- | :--- | :--- |
| **CPU** | 4–8 vCPU (CPU always allocated when `min-instances >= 1`) | Multi-threaded vector scans, concurrent hybrid search, parallel requests |
| **Memory** | 8 GiB or 16 GiB | Shared between `/tmp` (`tmpfs` `.db` cache), `BufferManager`, and query execution |
| **Concurrency** | 40–80 requests / instance | Match with `ServerConfig::with_max_concurrent_queries(cores * 2..4)` |
| **Min instances** | `0` (dev) / `1–2` (prod) | `min-instances >= 1` eliminates container cold starts and keeps hot graphs warm |
| **Max instances** | 10–100 | Stateless read-only scaling |
| **Request timeout** | 60 s | Exceeds `ServerConfig::max_timeout` (e.g., 30 s) so TucoDB cancels cleanly first |
| **Execution env** | Gen2 | Faster networking and full Linux syscall support |
| **HTTP/2** | Enabled | Better multiplexing for `/v1/query/stream` and `POST /mcp` |

### 5.3 Memory & `/tmp` (`tmpfs`) Budgeting Formula

On Cloud Run, `/tmp` is backed by **container RAM (`tmpfs`)**. Reading a page from `/tmp` on a
`BufferManager` miss is already an in-memory `memcpy`—so allocating a huge `BufferManager` pool
**double-buffers** the same bytes in RAM.

Use this split:
- **~70% of RAM → `/tmp` `.db` file cache** (bounded by `max_loaded_graphs` + `idle_ttl` + a
  `tmpfs` byte budget check in `GraphStore::pull_graph`)
- **~12–15% of RAM → `shared_buffer_pool_bytes`** (enough for pinned Page 0s, hot B+Tree directory
  pages, and active query working sets without duplicating cold leaf pages)
- **~15–18% of RAM → Rust runtime, Axum/Tokio buffers, CSR path caches, vector scan buffers**

**Worked Example (16 GiB Cloud Run Instance):**
- `shared_buffer_pool_bytes`: **2 GiB** (`with_shared_buffer_pool_shards(16)` → 16 × 128 MiB shards)
- `/tmp` `.db` cache budget: **~11 GiB** (e.g. `max_loaded_graphs(200)` for ~50 MB average graphs)
- `idle_ttl`: **10 minutes** (background reaper automatically calls `unload()`, releasing frames and
  deleting `/tmp/<graph>.db` so memory is reclaimed continuously)

---

## 6. TucoDB Rust Integration Blueprint

The serving binary embeds `tucodb::server` using the Stage 1 cloud traits already in the codebase:
- [`GraphStore`](../../src/server/storage.rs)
- [`MultiDbOptions`](../../src/server/db_manager.rs)
- [`AuthProvider`](../../src/server/auth.rs)
- [`start_server_with_auth`](../../src/server/mod.rs)

### 6.1 Wiring `tucodb-serve`

```rust
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tucodb::DatabaseConfig;
use tucodb::server::{
    ApiError, AuthIdentity, AuthProvider, DatabaseManager, GraphStore, MultiDbOptions,
    PulledGraph, ServerConfig, TokenMetadata, TokenRole, start_server_with_auth,
};

#[derive(Debug)]
struct ReadOnlyGcsStore {
    bucket: String,
    // Your GCS HTTP/gRPC client (e.g. reqwest + GCP metadata server OAuth token)
}

impl GraphStore for ReadOnlyGcsStore {
    fn list_graphs(&self) -> Result<Vec<String>, ApiError> {
        // Query GCS objects under `graphs/` (or delegate listing to your Control Plane)
        Ok(vec![])
    }

    fn exists(&self, name: &str) -> Result<bool, ApiError> {
        // HEAD https://storage.googleapis.com/storage/v1/b/{bucket}/o/graphs%2F{name}.db
        let _ = (&self.bucket, name);
        Ok(false)
    }

    fn pull_graph(
        &self,
        name: &str,
        local_dest: &Path,
        _read_only: bool,
    ) -> Result<Option<PulledGraph>, ApiError> {
        // 1. Download `gs://{bucket}/graphs/{name}.db` to a temp sibling `{local_dest}.part`
        //    (never write partial bytes directly to `local_dest`).
        // 2. Rename `{local_dest}.part` -> `local_dest` atomically.
        // 3. Return `Ok(Some(PulledGraph { generation: Some(gcs_generation) }))` or `Ok(None)` on 404.
        let _ = (name, local_dest);
        todo!()
    }

    fn push_graph(&self, _: &str, _: &Path, _: Option<&str>) -> Result<Option<String>, ApiError> {
        Err(ApiError::forbidden("READ_ONLY", "Serving pod is read-only"))
    }

    fn delete_graph(&self, _: &str) -> Result<(), ApiError> {
        Err(ApiError::forbidden("READ_ONLY", "Serving pod is read-only"))
    }
}

struct CloudJwtAuth {
    // Public JWKS / shared HMAC / gateway identity verifier
}

impl AuthProvider for CloudJwtAuth {
    fn is_auth_enabled(&self) -> bool {
        true
    }

    fn authenticate(&self, bearer: Option<&str>) -> Result<AuthIdentity, ApiError> {
        let token = bearer.ok_or_else(|| ApiError::unauthorized("Missing bearer token"))?;
        // Verify JWT signature + exp + audience, extract tenant org & allowed graph prefixes:
        let org = verify_jwt_org(token)?;
        Ok(AuthIdentity::Scoped(TokenMetadata {
            id: format!("jwt_{org}"),
            label: org.clone(),
            role: TokenRole::ReadOnly,
            graphs: vec![format!("{org}/*")],
            created_at_unix_secs: 0,
        }))
    }
}

pub async fn run_cloud_run_server() -> Result<(), ApiError> {
    let db_config = DatabaseConfig::default()
        .with_read_only(true)
        .with_lock_file(false); // No cross-process writers inside an immutable container

    let store: Arc<dyn GraphStore> = Arc::new(ReadOnlyGcsStore {
        bucket: std::env::var("TUCODB_GCS_BUCKET").expect("TUCODB_GCS_BUCKET required"),
    });

    let options = MultiDbOptions::default()
        .with_shared_buffer_pool_bytes(2 * 1024 * 1024 * 1024) // 2 GiB across 16 shards
        .with_shared_buffer_pool_shards(16)
        .with_max_loaded_graphs(200)
        .with_max_cache_bytes(11 * 1024 * 1024 * 1024) // 11 GiB /tmp tmpfs cap
        .with_idle_ttl(Duration::from_secs(600))
        .with_graph_store(store)
        .with_create_default_graph(false);

    let manager = Arc::new(DatabaseManager::multi_with_options(
        PathBuf::from("/tmp/tucodb"),
        db_config,
        options,
    )?);

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);

    let server_cfg = ServerConfig::default()
        .with_bind_addr(([0, 0, 0, 0], port).into())
        .with_default_timeout(Duration::from_secs(10))
        .with_max_timeout(Duration::from_secs(30))
        .with_max_result_rows(10_000)      // Bounding HTTP /v1/query memory
        .with_mcp_max_result_rows(500)     // Bounding MCP LLM tool payloads (`truncated: true`)
        .with_mcp_allow_writes(false)      // Read-only Q&A / MCP surface
        .with_flush_on_shutdown(false);

    let handle = start_server_with_auth(manager, Arc::new(CloudJwtAuth {}), server_cfg).await?;

    // Wait for SIGTERM from Cloud Run and drain cleanly
    tokio::signal::ctrl_c().await.ok();
    handle.shutdown().await;
    Ok(())
}
```

### 6.2 How TucoDB's Concurrency Protects Multi-Tenant Latency
- **Per-graph singleflight:** If 20 concurrent requests arrive for cold graph `acme/docs/v4`,
  `DatabaseManager::get` coalesces them into **one** `pull_graph` call while all other already-warm
  tenants continue serving at ~15–30 µs with zero lock stalls.
- **Sharded `BufferManager` + lock-free miss reads:** Up to 16 independent buffer-pool shards
  prevent cross-tenant mutex contention, and cache misses release `BufferManager::state` during
  disk/tmpfs reads.
- **Background idle reaper:** `start_server_with_auth` automatically spawns an idle reaper when
  `idle_ttl` is set, calling `evict_idle()` periodically and deleting evicted `/tmp/<graph>.db`
  files.

---

## 7. GraphRAG & MCP Product Layer

### 7.1 Recommended Graph Schema
- **Nodes:** `:Document`, `:Chunk { text, embedding }`, `:Entity { name, type, description, embedding }`, `:Community { title, summary, embedding }`
- **Edges:** `(:Chunk)-[:PART_OF]->(:Document)`, `(:Chunk)-[:MENTIONS]->(:Entity)`, `(:Entity)-[:RELATES_TO { relation, evidence, embedding }]->(:Entity)`, `(:Entity)-[:IN_COMMUNITY]->(:Community)`
- **Indexes:** `TEXT INDEX` on `:Entity.name`; `BM25 INDEX` (`backend: "blocks"`) on `:Chunk.text`, `:Entity.description`, `:Community.summary`, and optionally `:RELATES_TO.evidence` (`target: "edge"`).

### 7.2 Solving Query Embeddings for MCP Clients
TucoDB's built-in `POST /mcp` exposes `bm25_search`, `hybrid_search`, `query`, `get_schema`,
`list_databases`, and `explain`. Because `hybrid_search` requires a numeric `dense_query` vector:
- **Zero-embedding mode (direct to `tucodb-serve /mcp`):** Agents call `get_schema`,
  `bm25_search`, and `query` (combining `CALL BM25_SEARCH` / `CALL TEXT_SEARCH` with multi-hop
  `MATCH` and `ANY SHORTEST` path queries).
- **Hybrid semantic + graph mode (recommended product MCP facade):** Put a thin stateless
  **GraphRAG MCP Gateway** on Cloud Run in front of `tucodb-serve`:
  1. Accepts high-level domain tools (`get_grounded_context(question, token_budget)`,
     `trace_connection(entity_a, entity_b)`, `global_summary(topic)`).
  2. Resolves `org/graph` → active version `org/graph/v<N>`.
  3. Embeds `question` via Vertex AI / OpenAI / local ONNX embedding model.
  4. Sends a single parameterized MQL query (`CALL HYBRID_SEARCH(...)` + `OPTIONAL` neighborhood +
     backing `:Chunk`/`:Document` citations) to `tucodb-serve`.
  5. Deduplicates and trims passages to `token_budget` before returning to the LLM.

---

## 8. Security, Observability & Failure Modes

### 8.1 Security & Isolation
- **Tenant isolation:** Every customer graph is a separate `.db` file; `AuthIdentity::Scoped`
  enforces `"<org>/*"` wildcard boundaries on both `/v1/dbs/*` and `POST /mcp`.
- **Prompt-injection safety:** `tucodb-serve` runs with `read_only = true`, `mcp_allow_writes = false`,
  and read-only GCS IAM—an LLM cannot mutate data or escape its namespace.
- **Query DoS protection:** Enforce `default_timeout = 10s`, `max_timeout = 30s`, and
  `max_concurrent_queries` so expensive adversarial MQL queries cancel cleanly.

### 8.2 Key Metrics & Health Checks
- **Startup / Liveness Probe:** `GET /v1/health` (unauthenticated, returns `200 OK` while serving
  and switches immediately to `503 Service Unavailable` with `"status": "draining"` once
  `ServerHandle::shutdown()` begins draining).
- **Admin Metrics Endpoint:** `GET /v1/metrics` (requires an admin token) or programmatic
  `DatabaseManager::metrics()` exposes:
  - `loaded_graphs` & `cached_bytes` (actual `/tmp` `.db` bytes vs. `max_cache_bytes`)
  - `hydrations`, `hydration_errors`, `evictions`, `remote_pushes`, `remote_push_errors`
  - `buffer_pool` (`page_hits`, `page_misses`, `evictions`, `dirty_flushes` aggregated across all
    shared shards)
  - `draining`, `max_concurrent_queries`, `available_concurrency_permits`
- **Prefix-scoped listing:** Override `GraphStore::list_graphs_with_prefix(prefix)` in your GCS
  backend so tenant-scoped `GET /v1/dbs` and MCP `list_databases` calls pass `prefix=graphs/<org>/`
  to GCS instead of listing the whole bucket.

### 8.3 Failure Modes & Handling

| Failure Scenario | Built-in Protection |
| :--- | :--- |
| Partial / interrupted GCS download | `pull_graph` downloads to `{dest}.part` and atomically renames; `Database::open` validates Page 0 magic bytes and removes corrupt cache files on error. |
| Transient GCS 5xx / network blip | Retry `pull_graph` with bounded exponential backoff (e.g., 3 retries, 100/250/500 ms). |
| `/tmp` approaching RAM limit | Set conservative `max_loaded_graphs` + `idle_ttl`; optionally track total cached bytes in `GraphStore` and proactively `unload()` LRU graphs before pulling a large `.db`. |
| Bad graph build (`v<N+1>` fails or has bad data) | Builder runs `check_integrity()` before upload; metadata pointer only flips after upload succeeds; rollback to `v<N>` is instant. |
| Burst of cold requests for same graph | Per-graph singleflight in `DatabaseManager::get` ensures exactly 1 GCS download per instance. |

---

## 9. Cost Profile & Future Evolution Path

### 9.1 Rough Monthly Cost (Regional `us-central1`)
- **GCS Storage:** $0.02 / GB-month (1,000 customer graphs × 200 MB = 200 GB → **~$4/month**).
- **Cloud Run Jobs (Builds):** Pay only for active build seconds (e.g., 500 builds/month × 20 s on
  4 vCPU / 8 GiB → **~$1–$2/month**).
- **Cloud Run Service (Serve):**
  - Dev / low traffic (`min-instances = 0`): **~$0–$15/month**.
  - Always-warm prod (`min-instances = 1`, 4 vCPU / 16 GiB, autoscales on spikes): **~$150–$250/month**
    serving thousands of tenants and 15k–25k+ QPS per instance.

### 9.2 Zero-Rewrite Scaling Roadmap (Only If Needed Later)
Because your application depends only on TucoDB's `GraphStore` and `AuthProvider` traits:

1. **Need live incremental updates later (small/medium graphs):**
   - Deploy a separate **`tucodb-writer` Cloud Run Service** (`max-instances = 1`, writable,
     `sync_on_write = true`, GCS `if-generation-match` fencing) while keeping `tucodb-serve`
     horizontally scaled for reads.
2. **Need live updates on multi-GB graphs (5–50 GB):**
   - Add Stage 2 dirty-page delta shipping (`Vfs::Custom` or `BufferManager` commit hook uploading
     compressed 4 KB delta segments to GCS) + `Database::apply_delta_pages` on read replicas.
3. **Need single graphs larger than 20–30 GB (exceeding Cloud Run `tmpfs`):**
   - Move `tucodb-serve` to **GKE with Local NVMe SSD** (same container image, just change
     `data_dir` from `/tmp/tucodb` to `/mnt/nvme`), and/or implement Stage 3 demand-paged 2–4 MB
     chunked GCS `VfsBackend` alongside approximate vector indexing (HNSW/IVF).
