# GCP Production Design & Operations Guide: TucoDB GraphRAG Service

This document describes the production architecture, security model, infrastructure setup, and
day-2 operations runbook for running a multi-tenant **TucoDB** GraphRAG and MCP service on
**Google Cloud Platform (GCP)** using **Cloud Run** and **Google Cloud Storage (GCS)**.

> **Executive Summary (1-Minute Overview)**
> - **What it is:** A multi-tenant property graph + BM25 + vector + MCP database service where each
>   customer graph is stored as a single self-contained `.db` file in GCS and queried/updated in
>   RAM (`tmpfs`) on Cloud Run.
> - **Workload model:** Fast initial bulk imports (ephemeral Cloud Run Jobs), infrequent
>   non-concurrent live updates (`INSERT`/`SET`/`DELETE`), and explicit versioned GCS snapshots for
>   rollback. **Crash durability between snapshots is intentionally not required**—if a container
>   crashes unexpectedly, it restarts cleanly from the last GCS snapshot.
> - **Two deployment profiles:**
>   - **Scale-to-Zero Serverless (`min=0, max=1`, request billing):** **\$0 compute on idle days**
>     (~\$1–\$15/month at low/moderate traffic), ~300–600 ms cold start for a 100 MB graph,
>     `sync_on_write=true` so infrequent updates are snapshotted immediately before scale-to-zero.
>   - **Always-On (`min=1, max=1`, CPU always allocated):** 0 ms cold start and ~2–3 ms local
>     writes (`sync_on_write=false`, snapshot on `POST /flush`), ~\$150–\$270/month. *(For steady
>     24/7 traffic or >20 GB of hot graphs, compare with a single NVMe VPS in [§6.1](#61-cost-comparison-scale-to-zero-cloud-run-vs-always-on-vs-vps).)*
> - **Why this design:** Zero Kubernetes, zero external lease/cache databases, \$0 intra-region
>   egress, and ~15k–25k QPS per instance.

## 1. Architecture & Data Flows

### 1.1 System Topology

Compute is completely decoupled from durable storage. **GCS** is the durable snapshot store
(source of truth); **Cloud Run** holds ephemeral compute instances with an in-memory `/tmp`
(`tmpfs`) working cache.

```mermaid
flowchart TD
    subgraph External["Untrusted Zone (Clients & AI Agents)"]
        Client["Web App / API Client / MCP Agent"]
    end

    subgraph Edge["GCP Edge & Perimeter"]
        LB["Cloud Load Balancing + Cloud Armor WAF\n(TLS 1.3 Termination · Rate Limiting)"]
    end

    subgraph Compute["GCP Compute (Single Region, e.g. us-central1)"]
        Job["Cloud Run Job: tucodb-builder\n(On-demand, scales to $0)\nBulk import .qm + build BM25/Text indexes"]
        Serve["Cloud Run Service: tucodb-serve\n(min=1, max=1 · 4 vCPU · 16 GiB RAM)\nread_only=false · sync_on_write=false\n/tmp tmpfs cache · 16-shard BufferManager\nHTTP /v1/* + POST /mcp"]
        Sched["Cloud Scheduler (Optional)\nPeriodic POST /flush checkpoints"]
    end

    subgraph Storage["GCP Durable Storage (Same Region, $0 Egress)"]
        GCS[("Google Cloud Storage\nObject Versioning ENABLED\ngs://bucket/graphs/org/graph.db\n+ archived generations #gen1, #gen2")]
        SM["Secret Manager\nAdmin & JWT Signing Secrets"]
    end

    Client -- "HTTPS + Bearer Token" --> LB
    LB --> Serve
    Sched -- "Scheduled snapshot" --> Serve
    Job -- "Upload initial .db" --> GCS
    Serve -- "Hydrate on cache miss (pull_graph)" --> GCS
    Serve -- "Snapshot on POST /flush (push_graph)" --> GCS
    Serve -- "Fetch secret at startup" --> SM
```

### 1.2 Key Request Lifecycles

```mermaid
sequenceDiagram
    participant App as App / AI Agent
    participant CR as tucodb-serve (Cloud Run)
    participant Tmp as /tmp tmpfs Cache
    participant GCS as GCS (Versioned Bucket)

    Note over App,GCS: 1. Cold Read (First request after boot or eviction)
    App->>CR: POST /v1/dbs/acme/kb/query (Bearer ro:acme)
    CR->>Tmp: Lookup acme/kb (cache miss, singleflight lock)
    CR->>GCS: GET graphs/acme/kb.db (atomic .part download)
    GCS-->>CR: 200 OK + x-goog-generation G1 (~50-150 ms / 100 MB)
    CR->>Tmp: Rename to /tmp/tucodb/acme/kb.db and open
    CR-->>App: Query results (~10-300 us on subsequent reads)

    Note over App,GCS: 2. Infrequent Live Update
    App->>CR: POST /v1/dbs/acme/kb/execute (Bearer rw:acme)
    CR->>Tmp: ACID commit + live BM25/Text/Vector update (~2-3 ms)
    alt Option A - Scale-to-Zero (sync_on_write=true)
        CR->>GCS: Auto-push graphs/acme/kb.db?ifGenerationMatch=G1
        GCS-->>CR: 200 OK + generation G2 (G1 auto-archived)
        CR-->>App: 200 OK (snapshotted to GCS before scale-to-zero)
    else Option B - Always-On (sync_on_write=false)
        CR-->>App: 200 OK (dirty in /tmp RAM, GCS untouched)
    end

    Note over App,GCS: 3. Explicit Snapshot (Option B checkpoint)
    App->>CR: POST /v1/dbs/acme/kb/flush (Bearer rw:acme)
    CR->>GCS: POST graphs/acme/kb.db?ifGenerationMatch=G1
    GCS-->>CR: 200 OK + generation G2 (G1 auto-archived as backup)
    CR-->>App: 200 OK (snapshot persisted)
```

### 1.3 Consistency, Durability, RPO & RTO Summary

| Property | Behavior in This Design |
| :--- | :--- |
| **Writer concurrency** | Single writer enforced by Cloud Run `--max-instances=1` + TucoDB's per-graph `RwGate`. No distributed lock service (Firestore/Redis) required. |
| **Read consistency** | Strong **read-your-writes** (reads and writes hit the same Cloud Run instance and `/tmp` cache). |
| **Local transaction ACID** | Full local atomicity: failed `POST /tx` batches or constraint errors (`NodeHasEdges`) roll back cleanly via TucoDB's page-level rollback journal. |
| **Crash durability (RPO)** | **Time since last `POST /flush` snapshot** (0 data loss right after `/flush`; unsnapshotted edits in `/tmp` are discarded if the container crashes). |
| **Recovery time (RTO)** | **~5–15 seconds** (Cloud Run container restart) + **~50–150 ms per 100 MB** to re-hydrate a graph from same-region GCS. |
| **Rollback time** | **< 30 seconds** (server-side GCS generation copy + Cloud Run instance recycle). |
| **Why not `gcsfuse`?** | GCS FUSE lacks atomic 4 KB `pwrite`, POSIX `flock`, and adds 20–50 ms per B+Tree page miss. Hydrating into `/tmp` (`tmpfs`) via `GraphStore` runs at full RAM speed. |

### 1.4 GCS Storage Layout & Versioning

```text
gs://<bucket>/
  staging/<org>/<graph>/<job_id>/data.qm.zst     # Ephemeral import input (auto-deleted after 1 day)
  staging/<org>/<graph>/<job_id>/indexes.mql     # Optional index DDL (auto-deleted after 1 day)
  graphs/<org>/<graph>.db                        # Current live snapshot (latest GCS generation)
  graphs/<org>/<graph>.db#<gen_old_1>            # Automatically archived prior snapshot
  graphs/<org>/<graph>.db#<gen_old_2>            # Older archived snapshot (keep last 10)
```

---

## 2. Cybersecurity & Threat Model

This section provides the security controls required for architecture and InfoSec review.

### 2.1 Trust Boundaries & Network Posture

| Control | Recommended Production Configuration |
| :--- | :--- |
| **Ingress** | Place `tucodb-serve` behind **External HTTPS Load Balancer + Cloud Armor (WAF / DDoS / IP rate limiting)** and configure Cloud Run with `--ingress=internal-and-cloud-load-balancing` (or `--ingress=internal` if only called by an internal BFF/API gateway). |
| **Egress** | `tucodb-serve` requires **only** outbound HTTPS to Google APIs (`storage.googleapis.com` via Private Google Access) and link-local GCE Metadata (`169.254.169.254`). No general internet egress is needed; optionally attach a VPC connector / Direct VPC Egress with firewall rules denying non-Google egress. |
| **Encryption in transit** | TLS 1.2+/1.3 enforced end-to-end on Cloud Run ingress and GCS API calls (`reqwest` with `rustls-tls`). |
| **Encryption at rest** | GCS encrypts all `.db` files with Google-managed AES-256 (optionally upgrade to **CMEK via Cloud KMS** on the bucket with zero code changes). Local `/tmp` lives strictly in ephemeral container RAM (`tmpfs`) and disappears on container termination. |
| **Bucket hardening** | `--uniform-bucket-level-access` and `--public-access-prevention` enabled; no ACLs, no public URLs. |

### 2.2 GCP IAM Least-Privilege Matrix

Zero static service-account JSON key files are used anywhere. Both containers authenticate to GCS
via short-lived Workload Identity OAuth tokens minted by the GCE Metadata Server.

| Principal | GCP Role | Resource Scope | Allowed Actions |
| :--- | :--- | :--- | :--- |
| `tucodb-builder@<proj>.iam.gserviceaccount.com` | `roles/storage.objectUser` | Bucket `gs://<bucket>` | Read `staging/*`, upload initial `graphs/*.db` |
| `tucodb-serve@<proj>.iam.gserviceaccount.com` | `roles/storage.objectUser` | Bucket `gs://<bucket>` | Read `graphs/*.db`, upload snapshots on `/flush` |
| `tucodb-serve@<proj>.iam.gserviceaccount.com` | `roles/secretmanager.secretAccessor` | Secret `tucodb-admin-token` (and JWT public key/secret) | Read auth config at startup |
| `tucodb-reader@...` *(optional future read replicas)* | `roles/storage.objectViewer` | Bucket `gs://<bucket>` | Strictly read-only access to `graphs/*.db` |

> **InfoSec note on deletion safety:** Because **GCS Object Versioning** is enabled, even if an
> object is overwritten or soft-deleted via `storage.objectUser`, previous generations remain
> recoverable until the lifecycle rule expires them. For stricter immutability, grant
> `tucodb-serve` a custom role without `storage.objects.delete` if tenant graph deletion is handled
> solely by an admin control plane.

### 2.3 Application AuthN / AuthZ & Multi-Tenant Isolation

* **Storage-level tenant isolation:** Every tenant/workspace graph is a **physically separate
  `.db` file** (`graphs/<org>/<graph>.db`). There is no shared table where a missing `WHERE`
  clause could leak another tenant's rows.
* **GDPR / Right-to-be-Forgotten:** Deleting a tenant's graph removes one `.db` file (and its
  archived GCS generations) cleanly—no scrubbing shared indexes.
* **Pluggable Auth (`AuthProvider`):** Replace the demo `EnvAuthProvider` in Appendix B with
  cryptographically verified JWTs (RS256/ES256 via JWKS or HMAC) mapping claims to
  `AuthIdentity::Scoped(TokenMetadata { role, graphs: ["<org>/*"] })`.
* **Prefix-scoped listing:** `GET /v1/dbs` and MCP `list_databases` extract the tenant prefix
  (`"acme/"`) from `AuthIdentity::list_prefix_hint()` and push it directly to GCS
  (`prefix=graphs/acme/`), preventing both cross-tenant discovery and full-bucket scans.

#### Endpoint Authorization Matrix

| Endpoint / Tool | `Unauthenticated` | `ReadOnly` (`org/*`) | `ReadWrite` (`org/*`) | `Admin` |
| :--- | :---: | :---: | :---: | :---: |
| `GET /v1/health` | Allow (probe only) | Allow | Allow | Allow |
| `POST /v1/dbs/{org}/{g}/query`, `/query/stream`, `/explain`, `GET /stats`, `/schema`, `/export` | Deny (401) | Allow (own `org/*`) | Allow (own `org/*`) | Allow |
| `POST /v1/dbs/{org}/{g}/run` *(used by Web UI)* | Deny (401) | Query / `EXPLAIN` only (own `org/*`) | Query, `EXPLAIN` & mutations (own `org/*`) | Allow |
| `POST /v1/dbs/{org}/{g}/execute`, `/tx`, `/flush` | Deny (401) | Deny (403) | Allow (own `org/*`) | Allow |
| `POST /v1/dbs`, `DELETE /v1/dbs/*`, `POST /import`, `GET`/`POST /snapshot`, `/namespaces`, `/check-integrity`, `GET /v1/metrics` | Deny (401) | Deny (403) | Deny (403) | Allow |
| `POST /mcp` (`list_databases`, `get_schema`, `query`, `explain`, `bm25_search`, `hybrid_search`) | Deny (401) | Allow (own `org/*`) | Allow (own `org/*`) | Allow |
| `POST /mcp` (`execute`) | Deny (401) | Deny (even if enabled) | Allow **only if** `TUCODB_MCP_ALLOW_WRITES=true` | Allow **only if** `TUCODB_MCP_ALLOW_WRITES=true` |

### 2.4 AI / MCP Threat Controls (Prompt Injection & Resource Exhaustion)

| Threat | Control Enforced in TucoDB |
| :--- | :--- |
| **Prompt injection attempts data mutation/deletion** | `TUCODB_MCP_ALLOW_WRITES=false` hides and rejects the MCP `execute` tool completely. Even if enabled for write agents, MCP `execute` strictly checks `identity.can_write_graph(db_name)`. |
| **Prompt injection attempts cross-tenant read** | Every MCP tool enforces `identity.can_read_graph(db_name)` before opening or hydrating any graph. |
| **LLM Cartesian-join memory exhaustion (`MATCH (?a), (?b)`)** | Streaming row caps (`TUCODB_MCP_MAX_RESULT_ROWS=500`, `TUCODB_MAX_RESULT_ROWS=10000`) stop execution immediately without buffering unbounded rows (MCP returns `"truncated": true`; HTTP returns `413`). |
| **Slow / adversarial regex or path query CPU DoS** | Per-request cooperative cancellation (`default_timeout=10s`, `max_timeout=30s`), concurrency semaphore (`max_concurrent_queries`), and RPQ automaton state cap (262,144 states). |
| **Container breakout / filesystem tampering** | Both containers run as non-root (`uid 10001`), minimal `debian:bookworm-slim`, no shell needed in `tucodb-serve`, MQL has zero filesystem/network/exec functions. |

---

## 3. Infrastructure Sizing & GCP Provisioning

### 3.1 Sizing & Memory (`tmpfs`) Budgeting

> **Critical Cloud Run Rule:** On Cloud Run, `/tmp` is **memory-backed `tmpfs`** (it counts
> directly against your container's RAM limit). Reading a page from `/tmp` on a buffer miss is
> already an in-memory `memcpy`, so keep `BufferManager` modest (10–15% of RAM) to avoid
> double-buffering and reserve ~65% of RAM for `/tmp` `.db` files.

#### Serve Service (`tucodb-serve`) Sizing Table

| Container RAM | `TUCODB_BUFFER_POOL_MB` (16 shards) | `TUCODB_MAX_CACHE_MB` (`/tmp` budget) | `TUCODB_MAX_LOADED_GRAPHS` | `TUCODB_IDLE_TTL_SECS` |
| :---: | :---: | :---: | :---: | :---: |
| 4 GiB | 512 MB | 2,560 MB (2.5 GiB) | 50 | 900 (15 min) |
| 8 GiB | 1,024 MB | 5,120 MB (5.0 GiB) | 100 | 900 (15 min) |
| **16 GiB (Recommended)** | **2,048 MB** | **10,752 MB (10.5 GiB)** | **200** | **900 (15 min)** |
| 32 GiB | 4,096 MB | 21,504 MB (21.0 GiB) | 400 | 1800 (30 min) |

#### Builder Job (`tucodb-builder`) Sizing Table

| Output `.db` Size | Cloud Run Job CPU | Cloud Run Job RAM (`tmpfs`) | Typical Import Time |
| :--- | :---: | :---: | :---: |
| Small (< 100 MB) | 2 vCPU | 4 GiB | 1–5 s |
| Medium (100 MB – 2 GB) | 4 vCPU | 8–16 GiB | 5–45 s |
| Large (2 GB – 10 GB) | 8 vCPU | 32 GiB | 45 s – 4 min |

*(Budget Builder Job RAM ≥ `3 × expected_db_size` to accommodate `.qm` download + external-sort
spill files in `/tmp/spill` + output `.db`.)*

### 3.2 Environment Variable Reference (`tucodb-serve`)

| Variable | Default | Description |
| :--- | :---: | :--- |
| `TUCODB_GCS_BUCKET` | *(required)* | GCS bucket storing `graphs/<org>/<graph>.db` |
| `TUCODB_ADMIN_TOKEN` | *(required)* | Admin bearer secret (mounted from Secret Manager) |
| `PORT` | `8080` | HTTP listen port (automatically injected by Cloud Run) |
| `TUCODB_READ_ONLY` | `false` | Set `true` only on dedicated read-replica services |
| `TUCODB_SYNC_ON_WRITE` | `false` | `false` = fast local writes (snapshot on `/flush`); `true` = upload GCS on every write |
| `TUCODB_FLUSH_ON_SHUTDOWN` | `false` | `false` = restarts discard unsnapshotted edits (clean rollback); `true` = push dirty graphs on SIGTERM |
| `TUCODB_MCP_ALLOW_WRITES` | `false` | Keep `false` to prevent LLM write access over `/mcp` |
| `TUCODB_BUFFER_POOL_MB` | `2048` | Total RAM across shared `BufferManager` shards (~10–15% of container RAM) |
| `TUCODB_BUFFER_POOL_SHARDS` | `16` | Independent pool shards (eliminates cross-tenant mutex contention) |
| `TUCODB_MAX_CACHE_MB` | `10752` | Byte cap on loaded `.db` files in `/tmp` (~65% of container RAM; LRU evicts above this) |
| `TUCODB_MAX_LOADED_GRAPHS` | `200` | Count cap on simultaneously open graphs (LRU evicts oldest idle graphs) |
| `TUCODB_IDLE_TTL_SECS` | `900` | Unload idle graphs after N seconds (pushes dirty graphs to GCS before deleting `/tmp` copy) |
| `TUCODB_MAX_RESULT_ROWS` | `10000` | Max rows for buffered HTTP `/v1/query` (`413` if exceeded); streaming `/query/stream` and `/run` are bounded by query timeout |
| `TUCODB_MCP_MAX_RESULT_ROWS` | `500` | Max rows for MCP `query` tool (stops streaming and returns `"truncated": true`) |
| `TUCODB_MAX_TIMEOUT_SECS` | `55` | Upper cap on per-request `timeout_ms` (set just below Cloud Run's `60s` request timeout; used by Web UI DDL/index builds) |
| `TUCODB_CORS_ORIGINS` | *(empty)* | Comma-separated allowed browser origins (e.g. `http://127.0.0.1:7688` or your hosted Web UI URL) for connecting the TucoDB Web UI |

> **Web UI + Cloud Run Note:** You can connect the TucoDB Web UI to `tucodb-serve` either from a
> local/hosted UI by setting `TUCODB_CORS_ORIGINS`, or on the same origin at `<SERVICE_URL>/ui/`
> by enabling the `"ui"` Cargo feature (copying `build.rs` and `ui/` in `cloud/serve/Dockerfile`
> and calling `.with_serve_ui(true)`). **Note for Option A (Scale-to-Zero):** while a Web UI tab
> stays open, `ui/js/servers.js` polls `GET /v1/health` and `GET /v1/dbs` every 5 seconds, which
> prevents Cloud Run from scaling to zero and triggers GCS list calls until the tab is closed.

### 3.3 Step-by-Step GCP Provisioning

Run these commands once per environment (`dev`, `staging`, `prod`) from Bash or Cloud Shell:

```bash
# 1. Configure project & region (keep GCS and Cloud Run in the SAME region for $0 egress)
export PROJECT_ID="your-gcp-project-id"
export REGION="us-central1"
export BUCKET="${PROJECT_ID}-tucodb-graphs"
export AR_REPO="tucodb"
export IMAGE_PREFIX="${REGION}-docker.pkg.dev/${PROJECT_ID}/${AR_REPO}"

gcloud config set project "${PROJECT_ID}"
gcloud config set run/region "${REGION}"

# 2. Enable GCP APIs
gcloud services enable \
  run.googleapis.com \
  artifactregistry.googleapis.com \
  storage.googleapis.com \
  secretmanager.googleapis.com \
  cloudbuild.googleapis.com

# 3. Create Artifact Registry Docker repository
gcloud artifacts repositories create "${AR_REPO}" \
  --repository-format=docker \
  --location="${REGION}" \
  --description="TucoDB builder and serving images"

gcloud auth configure-docker "${REGION}-docker.pkg.dev"

# 4. Create hardened regional GCS bucket with Object Versioning + lifecycle rules
gcloud storage buckets create "gs://${BUCKET}" \
  --location="${REGION}" \
  --default-storage-class=STANDARD \
  --uniform-bucket-level-access \
  --public-access-prevention

gcloud storage buckets update "gs://${BUCKET}" --versioning

cat > /tmp/gcs-lifecycle.json <<'EOF'
{
  "rule": [
    {
      "action": { "type": "Delete" },
      "condition": { "age": 1, "matchesPrefix": ["staging/"] }
    },
    {
      "action": { "type": "Delete" },
      "condition": { "isLive": false, "numNewerVersions": 10, "matchesPrefix": ["graphs/"] }
    }
  ]
}
EOF
gcloud storage buckets update "gs://${BUCKET}" --lifecycle-file=/tmp/gcs-lifecycle.json

# 5. Create least-privilege Service Accounts & Admin Secret
gcloud iam service-accounts create tucodb-builder --display-name="TucoDB Graph Builder Job"
gcloud iam service-accounts create tucodb-serve   --display-name="TucoDB Query & Snapshot Server"

gcloud storage buckets add-iam-policy-binding "gs://${BUCKET}" \
  --member="serviceAccount:tucodb-builder@${PROJECT_ID}.iam.gserviceaccount.com" \
  --role="roles/storage.objectUser"

gcloud storage buckets add-iam-policy-binding "gs://${BUCKET}" \
  --member="serviceAccount:tucodb-serve@${PROJECT_ID}.iam.gserviceaccount.com" \
  --role="roles/storage.objectUser"

printf '%s' "$(openssl rand -hex 32)" | \
  gcloud secrets create tucodb-admin-token --data-file=-

gcloud secrets add-iam-policy-binding tucodb-admin-token \
  --member="serviceAccount:tucodb-serve@${PROJECT_ID}.iam.gserviceaccount.com" \
  --role="roles/secretmanager.secretAccessor"
```

### 3.4 Build Images & Deploy Cloud Run Job + Service

Place the files from [Appendix A](#appendix-a-builder-job-artifacts-cloudbuilder) (`cloud/builder/`)
and [Appendix B](#appendix-b-server-artifacts-cloudserve) (`cloud/serve/`) into the repository,
then build and deploy:

```bash
# Build & push both container images (from TucoDB repo root)
docker build -f cloud/builder/Dockerfile -t "${IMAGE_PREFIX}/tucodb-builder:latest" .
docker push "${IMAGE_PREFIX}/tucodb-builder:latest"

docker build -f cloud/serve/Dockerfile -t "${IMAGE_PREFIX}/tucodb-serve:latest" .
docker push "${IMAGE_PREFIX}/tucodb-serve:latest"

# Register Cloud Run Job (bulk import + index build)
gcloud run jobs create tucodb-builder \
  --image="${IMAGE_PREFIX}/tucodb-builder:latest" \
  --region="${REGION}" \
  --service-account="tucodb-builder@${PROJECT_ID}.iam.gserviceaccount.com" \
  --cpu=4 \
  --memory=16Gi \
  --task-timeout=15m \
  --max-retries=1 \
  --set-env-vars="GCS_BUCKET=${BUCKET}"

# Option A (Recommended for launch / intermittent traffic): True Scale-to-Zero ($0 idle compute)
# - Uses request-based billing (--cpu-throttling) and --min-instances=0
# - Sets TUCODB_SYNC_ON_WRITE=true so infrequent updates are snapshotted to GCS immediately
#   before Cloud Run scales to zero after ~15 idle minutes
# - Uses Cloud Run's built-in HTTPS URL directly (avoids ~$18/mo fixed Cloud LB fee)
gcloud run deploy tucodb-serve \
  --image="${IMAGE_PREFIX}/tucodb-serve:latest" \
  --region="${REGION}" \
  --service-account="tucodb-serve@${PROJECT_ID}.iam.gserviceaccount.com" \
  --execution-environment=gen2 \
  --cpu=4 \
  --memory=8Gi \
  --concurrency=80 \
  --min-instances=0 \
  --max-instances=1 \
  --cpu-throttling \
  --timeout=60s \
  --use-http2 \
  --allow-unauthenticated \
  --set-env-vars="TUCODB_GCS_BUCKET=${BUCKET},TUCODB_READ_ONLY=false,TUCODB_SYNC_ON_WRITE=true,TUCODB_FLUSH_ON_SHUTDOWN=true,TUCODB_MCP_ALLOW_WRITES=false,TUCODB_BUFFER_POOL_MB=1024,TUCODB_BUFFER_POOL_SHARDS=16,TUCODB_MAX_LOADED_GRAPHS=100,TUCODB_MAX_CACHE_MB=5120,TUCODB_MAX_RESULT_ROWS=10000,TUCODB_MCP_MAX_RESULT_ROWS=500" \
  --set-secrets="TUCODB_ADMIN_TOKEN=tucodb-admin-token:latest"

# Option B (Steady 24/7 traffic, 0 ms cold start): Always-On Single-Writer Instance (min=1, max=1)
# - Keeps TUCODB_SYNC_ON_WRITE=false for ~2-3 ms local writes; snapshot explicitly via POST /flush
# - Pair with External HTTPS Load Balancer + Cloud Armor (--ingress=internal-and-cloud-load-balancing)
# gcloud run deploy tucodb-serve \
#   --image="${IMAGE_PREFIX}/tucodb-serve:latest" \
#   --region="${REGION}" \
#   --service-account="tucodb-serve@${PROJECT_ID}.iam.gserviceaccount.com" \
#   --execution-environment=gen2 \
#   --cpu=4 \
#   --memory=16Gi \
#   --concurrency=80 \
#   --min-instances=1 \
#   --max-instances=1 \
#   --timeout=60s \
#   --use-http2 \
#   --no-cpu-throttling \
#   --ingress=internal-and-cloud-load-balancing \
#   --allow-unauthenticated \
#   --set-env-vars="TUCODB_GCS_BUCKET=${BUCKET},TUCODB_READ_ONLY=false,TUCODB_SYNC_ON_WRITE=false,TUCODB_FLUSH_ON_SHUTDOWN=false,TUCODB_MCP_ALLOW_WRITES=false,TUCODB_BUFFER_POOL_MB=2048,TUCODB_BUFFER_POOL_SHARDS=16,TUCODB_MAX_LOADED_GRAPHS=200,TUCODB_MAX_CACHE_MB=10752,TUCODB_IDLE_TTL_SECS=900,TUCODB_MAX_RESULT_ROWS=10000,TUCODB_MCP_MAX_RESULT_ROWS=500" \
#   --set-secrets="TUCODB_ADMIN_TOKEN=tucodb-admin-token:latest"
```

> **Scale-to-Zero Notes (Option A):**
> - **Cold start budget:** Native Rust boot (~150–350 ms) + same-region GCS download (~40 ms for
>   20 MB, ~150 ms for 100 MB) + Page 0 open (< 1 ms) = **~300–600 ms total** once per ~15-minute
>   idle window (negligible next to a 2–10 s LLM call); warm requests run in < 1 ms.
> - **Background idle timers:** Under `--cpu-throttling`, background Tokio tasks pause between
>   requests. That is fine because Cloud Run itself evicts the entire container after ~15 idle
>   minutes, while `TUCODB_MAX_CACHE_MB` still enforces `/tmp` byte limits during active requests.
> - **Why `TUCODB_SYNC_ON_WRITE=true`:** Because Cloud Run scales idle containers to zero
>   automatically, pushing each infrequent write straight to GCS (~150–500 ms) ensures zero data
>   loss and creates a new archived GCS snapshot generation on every write. *(Keep
>   `TUCODB_SYNC_ON_WRITE=false` only if you batch writes and always finish with `POST /flush`.)*

---

## 4. Day-2 Operations Runbook

### 4.1 Health Probes & Zero-Downtime Deploys
* **Probe path:** `GET /v1/health` (unauthenticated).
  - Returns `200 OK` (`{"status": "ok", ...}`) while serving.
  - Immediately flips to `503 Service Unavailable` (`{"status": "draining", ...}`) as soon as
    `SIGTERM` is received and `ServerHandle::shutdown()` begins draining in-flight requests.
* **Before deploying a new revision:** If you have unsnapshotted updates in `/tmp` that you want to
  preserve across the deploy, call `POST /v1/dbs/{name}/flush` for active graphs first (or deploy
  with `TUCODB_FLUSH_ON_SHUTDOWN=true` when you know current in-memory state is healthy).

### 4.2 Monitoring & Alerting Thresholds

Scrape `GET /v1/metrics` (admin bearer token required) and combine with Cloud Run built-in metrics:

| Signal | Source | Warning | Critical | Action |
| :--- | :--- | :---: | :---: | :--- |
| Container memory utilization | Cloud Run metric | > 75% | > 85% | Lower `TUCODB_MAX_CACHE_MB` or scale container RAM (`16Gi` → `32Gi`) |
| `cached_bytes / max_cache_bytes` | `GET /v1/metrics` | > 85% | > 95% | Verify `evictions` is advancing; check for stuck long-lived queries holding handles |
| `hydration_errors` / `remote_push_errors` | `GET /v1/metrics` | > 0 in 5m | > 3 in 5m | Check GCS IAM permissions, network/Private Google Access, or `409 GENERATION_MISMATCH` |
| `available_concurrency_permits == 0` | `GET /v1/metrics` | > 10 s | > 30 s | Inspect slow queries (`EXPLAIN ANALYZE`), raise CPU or add `tucodb-reader` replicas |
| Query 408 / 413 error rate | Cloud Run logs | > 1% | > 5% | Tune LLM prompts to add `LIMIT` / index lookups |

### 4.3 Standard Operating Procedure: Snapshots & Incident Rollback

**Take an on-demand snapshot (e.g., after an update batch or before a risky migration):**
```bash
curl -fsS -X POST "${SERVE_URL}/v1/dbs/acme/kb/flush" \
  -H "Authorization: Bearer rw:acme:demo"
```

**List all archived snapshot generations in GCS (newest at bottom):**
```bash
gcloud storage ls -a -l "gs://${BUCKET}/graphs/acme/kb.db"
```

**Roll back a graph to a previous known-good snapshot (`<GOOD_GEN>`):**
```bash
# 1. Server-side copy inside GCS (instant, zero download/upload)
export GOOD_GEN="1735492800123456"
gcloud storage cp \
  "gs://${BUCKET}/graphs/acme/kb.db#${GOOD_GEN}" \
  "gs://${BUCKET}/graphs/acme/kb.db"

# 2. Recycle Cloud Run instance so /tmp clears and re-hydrates the restored snapshot
#    (Ensure TUCODB_FLUSH_ON_SHUTDOWN=false so bad in-memory state is NOT pushed on exit)
gcloud run services update tucodb-serve \
  --region="${REGION}" \
  --update-env-vars="ROLLBACK_EPOCH=$(date +%s)"

# 3. Smoke-test restored data
curl -fsS -X POST "${SERVE_URL}/v1/dbs/acme/kb/query" \
  -H "Authorization: Bearer ro:acme:demo" \
  -H "Content-Type: text/plain" \
  -d 'MATCH (?n) RETURN COUNT(*) AS ?nodes'
```

### 4.4 Failure Mode & Mitigation Matrix

| Failure Scenario | Automatic Protection / Recovery |
| :--- | :--- |
| Container crash (`SIGKILL` / OOM) between snapshots | Unsnapshotted `/tmp` writes are discarded; fresh Cloud Run instance automatically hydrates the last GCS snapshot on next request. |
| Bad update batch corrupts application data | Restore prior GCS generation (`#<GOOD_GEN>`) and recycle container (§4.3). |
| Interrupted GCS download | `pull_graph` writes to `.db.part` and atomically renames; `Database::open` validates Page 0 magic bytes and deletes corrupt files on failure. |
| Transient GCS 5xx on pull or `/flush` | `GcsGraphStore` retries 3× with exponential backoff; failed `/flush` returns HTTP 500 while keeping local `/tmp` data intact for retry. |
| Idle graph evicted while dirty | `unload_graph` flushes and pushes to GCS before deleting `/tmp` file, so routine LRU/`idle_ttl` eviction never silently drops recent updates (and prior generations stay archived in GCS). |
| Burst of cold queries for same graph | Per-graph singleflight in `DatabaseManager::get` coalesces concurrent cold misses into 1 GCS download; unrelated warm tenants experience ~20–30 µs p99 with zero stalls. |

### 4.5 Pre-Production Sign-Off Checklist

**Architecture**
- [ ] Single-writer assumption confirmed (infrequent updates; never 2 concurrent writers on one graph).
- [ ] RPO (last `/flush` snapshot) and RTO (~10–15 s restart + hydration) approved by product owners.

**Cybersecurity**
- [ ] Demo `EnvAuthProvider` replaced with verified signed JWT authentication (`ro` / `rw` / `admin` claims).
- [ ] Cloud Armor WAF + `--ingress=internal-and-cloud-load-balancing` configured.
- [ ] `TUCODB_MCP_ALLOW_WRITES=false` confirmed for Q&A agents; bucket has Uniform Access + Public Access Prevention.
- [ ] `TUCODB_MAX_RESULT_ROWS` and `TUCODB_MCP_MAX_RESULT_ROWS` set.

**DevOps / SRE**
- [ ] GCS bucket and Cloud Run live in the **same GCP region** (`$0` egress) with `--versioning` + lifecycle policy active.
- [ ] `tucodb-serve` deployed with `--min-instances=1 --max-instances=1` and `TUCODB_MAX_CACHE_MB` ≤ 65% of RAM.
- [ ] Cloud Monitoring alerts wired to `/v1/metrics` + Cloud Run memory/5xx metrics.
- [ ] Snapshot + rollback SOP (§4.3) tested end-to-end in staging before prod launch.

---

## 5. End-to-End Walkthrough: Import, Update, Snapshot & MCP

### 5.1 Initial Bulk Import (via `tucodb-builder` Cloud Run Job)

Create `sample.qm` (nodes, edges, text, and dense vectors) and `indexes.mql`:

```text
// sample.qm
doc_1 :Document title:"Auth Architecture" source_url:"https://wiki.acme.test/auth"
chk_1 :Chunk text:"AuthService issues short-lived JWT tokens signed by KMS and verified by BillingAPI." embedding:tensor([0.92, 0.14, 0.05, 0.01])
chk_2 :Chunk text:"BillingAPI stores invoice ledgers in BillingDB and enforces rate limits." embedding:tensor([0.11, 0.95, 0.08, 0.02])
ent_auth :Entity name:"AuthService" type:"Service" description:"Central JWT authentication and token issuer" embedding:tensor([0.95, 0.10, 0.02, 0.01])
ent_billing :Entity name:"BillingAPI" type:"Service" description:"Invoice processing API and quota enforcement" embedding:tensor([0.15, 0.94, 0.06, 0.02])
ent_db :Entity name:"BillingDB" type:"Database" description:"Primary relational store for billing ledgers" embedding:tensor([0.05, 0.82, 0.55, 0.01])

chk_1 -> doc_1 :PART_OF
chk_2 -> doc_1 :PART_OF
chk_1 -> ent_auth :MENTIONS
chk_1 -> ent_billing :MENTIONS
chk_2 -> ent_billing :MENTIONS
chk_2 -> ent_db :MENTIONS
ent_billing -> ent_auth :DEPENDS_ON relation:"verifies JWT tokens via" evidence:"BillingAPI validates incoming bearer tokens against AuthService keys"
ent_billing -> ent_db :DEPENDS_ON relation:"writes ledgers to" evidence:"BillingAPI persists invoices in BillingDB"
```

```mql
// indexes.mql
CREATE TEXT INDEX "entity_name_idx" WITH { property: "name", target: "node" };
CREATE BM25 INDEX "chunk_bm25" WITH { property: "text", stopwords: "en", stemmer: "en", backend: "blocks" };
CREATE BM25 INDEX "entity_bm25" WITH { property: "description", stopwords: "en", stemmer: "en", backend: "blocks" };
CREATE BM25 INDEX "edge_evidence_bm25" WITH { property: "evidence", target: "edge", stopwords: "en", stemmer: "en", backend: "blocks" };
```

Upload to GCS staging and trigger the build job:

```bash
zstd -f sample.qm -o sample.qm.zst
export JOB_ID="$(date +%Y%m%d-%H%M%S)"
gcloud storage cp sample.qm.zst "gs://${BUCKET}/staging/acme/kb/${JOB_ID}/sample.qm.zst"
gcloud storage cp indexes.mql   "gs://${BUCKET}/staging/acme/kb/${JOB_ID}/indexes.mql"

gcloud run jobs execute tucodb-builder \
  --region="${REGION}" \
  --wait \
  --update-env-vars="INPUT_QM_URI=gs://${BUCKET}/staging/acme/kb/${JOB_ID}/sample.qm.zst,INDEXES_MQL_URI=gs://${BUCKET}/staging/acme/kb/${JOB_ID}/indexes.mql,GRAPH_PATH=acme/kb"
```

### 5.2 Live Updates, Snapshotting, Querying & MCP

```bash
export SERVE_URL="$(gcloud run services describe tucodb-serve --region="${REGION}" --format='value(status.url)')"
export ADMIN_TOKEN="$(gcloud secrets versions access latest --secret=tucodb-admin-token)"

# 1. Live update (commits in /tmp in ~2-3 ms; BM25/Text/Vector indexes update automatically)
curl -fsS -X POST "${SERVE_URL}/v1/dbs/acme/kb/execute" \
  -H "Authorization: Bearer rw:acme:demo" \
  -H "Content-Type: application/json" \
  -d '{
    "mql": "INSERT (ent_cache :Entity { name: \"RedisCache\", type: \"Cache\", description: \"Session and rate-limit cache\", embedding: $v }), (ent_billing)-[:DEPENDS_ON { relation: \"caches quotas in\", evidence: \"BillingAPI stores rate-limit counters in RedisCache\" }]->(ent_cache)",
    "params": { "v": { "$t": "tensor", "dtype": "FLOAT32", "values": [0.20, 0.88, 0.15, 0.05] } }
  }'

# 2. Take an explicit GCS snapshot (archives the previous generation automatically)
curl -fsS -X POST "${SERVE_URL}/v1/dbs/acme/kb/flush" \
  -H "Authorization: Bearer rw:acme:demo"

# 3. Hybrid BM25 + vector search + 1-hop graph expansion & document citations
curl -fsS -X POST "${SERVE_URL}/v1/dbs/acme/kb/query" \
  -H "Authorization: Bearer ro:acme:demo" \
  -H "Content-Type: application/json" \
  -H "Accept: application/json" \
  -d '{
    "mql": "CALL HYBRID_SEARCH(sparse_index=\"entity_bm25\", sparse_query=\"JWT authentication\", dense_property=\"embedding\", dense_query=$qvec, limit=3, label=\"Entity\") YIELD ?object AS ?ent, ?score OPTIONAL { (?other :Entity)-[?r :DEPENDS_ON]->(?ent) } OPTIONAL { (?c :Chunk)-[:MENTIONS]->(?ent), (?c)-[:PART_OF]->(?d :Document) } RETURN ?ent.name, ?r.relation, ?other.name, ?c.text, ?d.source_url, ?score",
    "params": { "qvec": { "$t": "tensor", "dtype": "FLOAT32", "values": [0.9, 0.1, 0.0, 0.0] } }
  }'

# 4. MCP Streamable HTTP (`POST /mcp`)
curl -fsS -X POST "${SERVE_URL}/mcp" \
  -H "Authorization: Bearer ro:acme:demo" \
  -H "Content-Type: application/json" \
  -d '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "tools/call",
    "params": {
      "name": "bm25_search",
      "arguments": { "database": "acme/kb", "index": "chunk_bm25", "query": "JWT tokens", "limit": 5 }
    }
  }'

# 5. Live telemetry (admin only)
curl -fsS -H "Authorization: Bearer ${ADMIN_TOKEN}" "${SERVE_URL}/v1/metrics"
```

*(Note: After large batches of updates/deletes, run `REINDEX "chunk_bm25"` via `/execute` to
restore tight BM25 MaxScore pruning bounds.)*

---

## 6. Cost Profile & Scaling Roadmap

### 6.1 Cost Comparison: Scale-to-Zero Cloud Run vs. Always-On vs. VPS

| Deployment Option | Idle Day Cost | Low/Moderate Traffic (10k q/day) | Heavy 24/7 Traffic | Cold Start (100 MB graph) | Local Storage |
| :--- | :---: | :---: | :---: | :---: | :--- |
| **Cloud Run Scale-to-Zero** (`min=0, max=1`, 4 vCPU / 8 GiB, request billing) + GCS | **\$0 compute** (+\$0.02/GB-mo GCS) | **~\$2–\$15/mo** | ~\$150–\$270/mo | ~300–600 ms *(once per ~15m idle)* | `/tmp` RAM (5 GiB) |
| **Cloud Run Always-On** (`min=1, max=1`, 4 vCPU / 16 GiB, `--no-cpu-throttling`) + GCS | ~\$9/day (~\$270/mo) | ~\$270/mo | ~\$270/mo | 0 ms | `/tmp` RAM (10.5 GiB) |
| **Single VPS with Local NVMe** (e.g. Hetzner 8 vCPU/16–32 GB/240 GB NVMe, or GCE `e2-standard-4`) + GCS backups | ~\$0.50–\$3.50/day | **\$15–\$105/mo** | **\$15–\$105/mo** | 0 ms | **240+ GB real NVMe** |

*Notes:*
- **Same-region GCS ↔ Cloud Run egress:** **\$0** (and GCS Standard storage is \$0.02/GB-month:
  200 GB live + 300 GB archived snapshots = **~\$10/month**).
- **Cloud Run Jobs (`tucodb-builder`):** ~\$1–\$2/month for 500 builds × 20 s on 4 vCPU / 8 GiB.
- **Load Balancer fixed fee:** An External HTTPS Load Balancer adds ~\$18/month even at zero
  traffic; omit it in Scale-to-Zero mode if minimizing idle cost is the top priority.
- **Keep `.db` uncompressed in GCS for GraphRAG:** Dense `FLOAT32` embeddings barely compress
  (~1.05×–1.15×) and compressing `.db` in GCS saves **zero** `/tmp` RAM on Cloud Run. To shrink
  both GCS and `/tmp` RAM, use `FLOAT32` (not `FLOAT64`), leaner embedding dimensions (512–768),
  BM25 `backend: "blocks"`, and periodic `tucodb compact`.

**Rule of thumb for choosing:**
- Start with **Cloud Run Scale-to-Zero (`min=0, max=1`, `sync_on_write=true`) + GCS** when
  traffic is bursty, early-stage, or has idle days (**\$0 compute when idle**, zero server ops).
- Switch to a **Single NVMe VPS + GCS snapshot backups** if you have steady 24/7 traffic or
  >20 GB of hot graphs where always-on Cloud Run RAM becomes more expensive than a dedicated VM.

### 6.2 Quantitative Triggers for Future Scaling (Zero-Rewrite Path)

| Trigger | Upgrade Step | Code Impact |
| :--- | :--- | :--- |
| Read/MCP QPS saturates 1 instance (> 15k–25k QPS or > 8 vCPU) | Deploy `tucodb-reader` Cloud Run service using the **same image** with `TUCODB_READ_ONLY=true`, `min=1, max=20`, read-only SA (`storage.objectViewer`). | Zero code changes |
| Single-graph `/flush` snapshot uploads become slow (graphs > 5 GB) | Add Stage 2 dirty-page delta shipping (upload compressed 4 KB delta segments to GCS on commit) + `Database::apply_delta_pages`. | Additive `BufferManager` hook |
| Single graph exceeds 20–30 GB (Cloud Run `tmpfs` limit) | Move `tucodb-serve` to **GKE with Local NVMe SSD** (same image, change `/tmp/tucodb` → `/mnt/nvme`) and/or demand-paged 4 MB chunked GCS `VfsBackend` + HNSW/IVF ANN indexes. | Config change (GKE) or custom `VfsBackend` |
| Per-tenant rollback needed without restarting container for other tenants | Add `DatabaseManager::discard_local(name)` + admin `POST /v1/dbs/{name}/reload` (~30 lines). | Small server addition |

---

## Appendix A: Builder Job Artifacts (`cloud/builder/`)

These two files work together to build **one container image (`tucodb-builder`)** for the on-demand
Cloud Run Job. Unlike the serving image in Appendix B, the builder needs **no custom Rust code**—it
compiles the standard `tucodb` CLI and wraps it with a shell script:

```text
cloud/builder/
  build_graph.sh   # Container ENTRYPOINT: downloads .qm, runs `tucodb import` + DDL + `inspect --check`, uploads .db
  Dockerfile       # Compiles the standard `tucodb` CLI binary and installs `build_graph.sh` on top of gcloud CLI
```

### `cloud/builder/build_graph.sh`

```bash
#!/usr/bin/env bash
set -euo pipefail

: "${GCS_BUCKET:?GCS_BUCKET is required}"
: "${INPUT_QM_URI:?INPUT_QM_URI is required}"
: "${GRAPH_PATH:?GRAPH_PATH is required}"

WORK_DIR="/tmp/build"
SPILL_DIR="/tmp/spill"
DB_FILE="${WORK_DIR}/graph.db"
DEST_URI="gs://${GCS_BUCKET}/graphs/${GRAPH_PATH}.db"

rm -rf "${WORK_DIR}" "${SPILL_DIR}"
mkdir -p "${WORK_DIR}" "${SPILL_DIR}"

echo "[1/4] Downloading & bulk-importing ${INPUT_QM_URI} -> ${DB_FILE}"
LOCAL_QM="${WORK_DIR}/$(basename "${INPUT_QM_URI}")"
gcloud storage cp "${INPUT_QM_URI}" "${LOCAL_QM}"

tucodb import \
  --temp-dir "${SPILL_DIR}" \
  --mem-limit "${MEM_LIMIT_TUPLES:-2000000}" \
  "${LOCAL_QM}" \
  "${DB_FILE}"
rm -rf "${LOCAL_QM}" "${SPILL_DIR}"

if [[ -n "${INDEXES_MQL_URI:-}" ]]; then
  echo "[2/4] Applying secondary index DDL from ${INDEXES_MQL_URI}"
  LOCAL_DDL="${WORK_DIR}/indexes.mql"
  gcloud storage cp "${INDEXES_MQL_URI}" "${LOCAL_DDL}"

  python3 - "${DB_FILE}" "${LOCAL_DDL}" <<'PY'
import subprocess, sys
db_file, ddl_path = sys.argv[1], sys.argv[2]
raw = open(ddl_path, "r", encoding="utf-8").read()
for stmt in raw.split(";"):
    lines = [l for l in stmt.splitlines() if not l.lstrip().startswith("//")]
    clean = "\n".join(lines).strip()
    if not clean:
        continue
    print(f"Running DDL: {clean.splitlines()[0]}...")
    subprocess.run(["tucodb", "query", db_file, clean], check=True)
PY
fi

echo "[3/4] Running full structural integrity check"
tucodb inspect --check "${DB_FILE}"
if [[ -f "${DB_FILE}-journal" ]]; then
  echo "ERROR: unexpected rollback journal remaining next to ${DB_FILE}" >&2
  exit 1
fi

echo "[4/4] Uploading ${DB_FILE} -> ${DEST_URI}"
if [[ "${ALLOW_OVERWRITE:-false}" == "true" ]]; then
  gcloud storage cp "${DB_FILE}" "${DEST_URI}"
else
  gcloud storage cp --if-generation-match=0 "${DB_FILE}" "${DEST_URI}"
fi
echo "DONE: published ${DEST_URI} ($(du -h "${DB_FILE}" | cut -f1))"
```

### `cloud/builder/Dockerfile`

```dockerfile
# syntax=docker/dockerfile:1
FROM rust:1.89-slim-bookworm AS tucodb-build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY benches ./benches
COPY scripts ./scripts
COPY bindings/python/Cargo.toml ./bindings/python/Cargo.toml
COPY bindings/node/Cargo.toml ./bindings/node/Cargo.toml
COPY bindings/wasm/Cargo.toml ./bindings/wasm/Cargo.toml
RUN mkdir -p bindings/python/src bindings/node/src bindings/wasm/src \
    && touch bindings/python/src/lib.rs bindings/node/src/lib.rs bindings/wasm/src/lib.rs \
    && cargo build --release --locked --no-default-features --features embedded --bin tucodb

FROM gcr.io/google.com/cloudsdktool/google-cloud-cli:slim
RUN apt-get update && apt-get install -y --no-install-recommends python3 && rm -rf /var/lib/apt/lists/*
COPY --from=tucodb-build /src/target/release/tucodb /usr/local/bin/tucodb
COPY cloud/builder/build_graph.sh /usr/local/bin/build_graph.sh
RUN chmod +x /usr/local/bin/build_graph.sh

ENTRYPOINT ["/usr/local/bin/build_graph.sh"]
```

---

## Appendix B: Server Artifacts (`cloud/serve/`)

> **How these 3 files fit together (one server, not separate launch modes):**
> The core `tucodb` binary is intentionally cloud-agnostic—it does not bundle a GCS client or your
> application's JWT/tenant auth logic. Instead, `tucodb` exposes `GraphStore` and `AuthProvider` as
> Rust library traits.
>
> `cloud/serve/` is therefore a **single thin Rust wrapper crate** (`tucodb-cloud-serve`) packaged
> by `cloud/serve/Dockerfile` into the `tucodb-serve` Cloud Run container image:
>
> ```text
> cloud/serve/
>   Cargo.toml     # Wrapper crate manifest: imports `tucodb` as a library + `reqwest` for GCS HTTP API
>   src/main.rs    # Binary source code: implements GcsGraphStore, AuthProvider, and SIGTERM drain
>   Dockerfile     # Compiles Cargo.toml + src/main.rs -> /usr/local/bin/tucodb-serve & runs it on port 8080
> ```
>
> In short: **`Cargo.toml` + `src/main.rs` are the server's source code**, and **`Dockerfile` is
> what compiles and launches that binary** on Cloud Run (via `cargo build --release --manifest-path
> cloud/serve/Cargo.toml`, copying the resulting binary to `/usr/local/bin/tucodb-serve`).

### `cloud/serve/Cargo.toml`

```toml
[package]
name = "tucodb-cloud-serve"
version = "0.1.0"
edition = "2024"

[dependencies]
reqwest = { version = "0.12", default-features = false, features = ["blocking", "json", "rustls-tls"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread", "signal"] }
tucodb = { path = "../..", default-features = false, features = ["server", "mcp"] }
```

### `cloud/serve/Dockerfile`

```dockerfile
# syntax=docker/dockerfile:1
FROM rust:1.89-slim-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY benches ./benches
COPY scripts ./scripts
COPY bindings/python/Cargo.toml ./bindings/python/Cargo.toml
COPY bindings/node/Cargo.toml ./bindings/node/Cargo.toml
COPY bindings/wasm/Cargo.toml ./bindings/wasm/Cargo.toml
COPY cloud/serve ./cloud/serve
RUN mkdir -p bindings/python/src bindings/node/src bindings/wasm/src \
    && touch bindings/python/src/lib.rs bindings/node/src/lib.rs bindings/wasm/src/lib.rs \
    && cargo build --release --manifest-path cloud/serve/Cargo.toml

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --shell /usr/sbin/nologin tucodb
COPY --from=builder /src/cloud/serve/target/release/tucodb-cloud-serve /usr/local/bin/tucodb-serve

USER tucodb
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/tucodb-serve"]
```

### `cloud/serve/src/main.rs`

```rust
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde::Deserialize;
use tucodb::DatabaseConfig;
use tucodb::server::{
    ApiError, AuthIdentity, AuthProvider, DatabaseManager, GraphStore, MultiDbOptions,
    PulledGraph, ServerConfig, TokenMetadata, TokenRole, start_server_with_auth,
};

#[derive(Deserialize)]
struct MetadataToken {
    access_token: String,
    expires_in: u64,
}

#[derive(Debug)]
struct CachedToken {
    bearer: String,
    expires_at: Instant,
}

#[derive(Debug)]
struct GcsGraphStore {
    bucket: String,
    prefix: String,
    client: Client,
    token: Mutex<Option<CachedToken>>,
}

impl GcsGraphStore {
    fn new(bucket: String) -> Self {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(180))
            .build()
            .expect("HTTP client");
        Self {
            bucket,
            prefix: "graphs/".to_string(),
            client,
            token: Mutex::new(None),
        }
    }

    fn access_token(&self) -> Result<String, ApiError> {
        {
            let guard = self.token.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tok) = guard.as_ref()
                && Instant::now() + Duration::from_secs(60) < tok.expires_at
            {
                return Ok(tok.bearer.clone());
            }
        }
        if let Ok(static_tok) = std::env::var("TUCODB_GCS_BEARER")
            && !static_tok.is_empty()
        {
            return Ok(static_tok);
        }
        let resp = self
            .client
            .get("http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token")
            .header("Metadata-Flavor", "Google")
            .send()
            .map_err(|e| ApiError::internal(format!("Metadata server token request failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(ApiError::internal(format!(
                "Metadata server returned HTTP {}",
                resp.status()
            )));
        }
        let parsed: MetadataToken = resp
            .json()
            .map_err(|e| ApiError::internal(format!("Invalid metadata token JSON: {e}")))?;
        let expires_at = Instant::now() + Duration::from_secs(parsed.expires_in);
        let bearer = parsed.access_token.clone();
        *self.token.lock().unwrap_or_else(|e| e.into_inner()) = Some(CachedToken {
            bearer: parsed.access_token,
            expires_at,
        });
        Ok(bearer)
    }

    fn object_name(&self, logical: &str) -> String {
        format!("{}{logical}.db", self.prefix)
    }

    fn encode_component(s: &str) -> String {
        s.replace('%', "%25").replace('/', "%2F")
    }
}

#[derive(Deserialize)]
struct GcsListResponse {
    #[serde(default)]
    items: Vec<GcsObjectItem>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct GcsObjectItem {
    name: String,
}

#[derive(Deserialize)]
struct GcsUploadResponse {
    generation: Option<String>,
}

impl GraphStore for GcsGraphStore {
    fn list_graphs(&self) -> Result<Vec<String>, ApiError> {
        self.list_graphs_with_prefix(None)
    }

    fn list_graphs_with_prefix(&self, prefix: Option<&str>) -> Result<Vec<String>, ApiError> {
        let token = self.access_token()?;
        let gcs_prefix = match prefix.filter(|p| !p.is_empty()) {
            Some(p) => format!("{}{p}", self.prefix),
            None => self.prefix.clone(),
        };
        let mut out = Vec::new();
        let mut page_token: Option<String> = None;

        loop {
            let mut req = self
                .client
                .get(format!(
                    "https://storage.googleapis.com/storage/v1/b/{}/o",
                    self.bucket
                ))
                .bearer_auth(&token)
                .query(&[
                    ("prefix", gcs_prefix.as_str()),
                    ("fields", "items(name),nextPageToken"),
                ]);
            if let Some(ref pt) = page_token {
                req = req.query(&[("pageToken", pt.as_str())]);
            }
            let resp = req
                .send()
                .map_err(|e| ApiError::internal(format!("GCS list failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(ApiError::internal(format!(
                    "GCS list returned HTTP {}",
                    resp.status()
                )));
            }
            let body: GcsListResponse = resp
                .json()
                .map_err(|e| ApiError::internal(format!("GCS list parse failed: {e}")))?;
            for item in body.items {
                if let Some(logical) = item
                    .name
                    .strip_prefix(&self.prefix)
                    .and_then(|s| s.strip_suffix(".db"))
                {
                    out.push(logical.to_string());
                }
            }
            match body.next_page_token {
                Some(next) if !next.is_empty() => page_token = Some(next),
                _ => break,
            }
        }
        Ok(out)
    }

    fn exists(&self, name: &str) -> Result<bool, ApiError> {
        let token = self.access_token()?;
        let obj = Self::encode_component(&self.object_name(name));
        let resp = self
            .client
            .get(format!(
                "https://storage.googleapis.com/storage/v1/b/{}/o/{obj}?fields=name",
                self.bucket
            ))
            .bearer_auth(&token)
            .send()
            .map_err(|e| ApiError::internal(format!("GCS exists failed: {e}")))?;
        match resp.status() {
            StatusCode::OK => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            other => Err(ApiError::internal(format!("GCS exists returned HTTP {other}"))),
        }
    }

    fn pull_graph(
        &self,
        name: &str,
        local_dest: &Path,
        _read_only: bool,
    ) -> Result<Option<PulledGraph>, ApiError> {
        let token = self.access_token()?;
        let obj = Self::encode_component(&self.object_name(name));
        let url = format!(
            "https://storage.googleapis.com/storage/v1/b/{}/o/{obj}?alt=media",
            self.bucket
        );

        let mut last_err = None;
        for attempt in 0..3u64 {
            match self.client.get(&url).bearer_auth(&token).send() {
                Ok(mut resp) if resp.status() == StatusCode::OK => {
                    let generation = resp
                        .headers()
                        .get("x-goog-generation")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let tmp_path = local_dest.with_extension("db.part");
                    let copy_res = (|| -> io::Result<()> {
                        let mut file = File::create(&tmp_path)?;
                        io::copy(&mut resp, &mut file)?;
                        file.sync_all()?;
                        fs::rename(&tmp_path, local_dest)?;
                        Ok(())
                    })();
                    if let Err(e) = copy_res {
                        let _ = fs::remove_file(&tmp_path);
                        return Err(ApiError::internal(format!(
                            "Failed writing hydrated graph '{name}': {e}"
                        )));
                    }
                    return Ok(Some(PulledGraph { generation }));
                }
                Ok(resp) if resp.status() == StatusCode::NOT_FOUND => return Ok(None),
                Ok(resp) if resp.status().is_server_error() => {
                    last_err = Some(format!("GCS returned HTTP {}", resp.status()));
                }
                Ok(resp) => {
                    return Err(ApiError::internal(format!(
                        "GCS download failed with HTTP {}",
                        resp.status()
                    )));
                }
                Err(e) => last_err = Some(e.to_string()),
            }
            std::thread::sleep(Duration::from_millis(100 * (1 << attempt)));
        }

        Err(ApiError::internal(format!(
            "GCS download for '{name}' failed after retries: {}",
            last_err.unwrap_or_default()
        )))
    }

    fn push_graph(
        &self,
        name: &str,
        local_src: &Path,
        expected_generation: Option<&str>,
    ) -> Result<Option<String>, ApiError> {
        let token = self.access_token()?;
        let obj = self.object_name(name);
        let url = format!(
            "https://storage.googleapis.com/upload/storage/v1/b/{}/o",
            self.bucket
        );

        let mut last_err = None;
        for attempt in 0..3u64 {
            let file = File::open(local_src).map_err(|e| {
                ApiError::internal(format!("Failed opening snapshot '{}': {e}", local_src.display()))
            })?;
            let mut req = self
                .client
                .post(&url)
                .bearer_auth(&token)
                .header("Content-Type", "application/octet-stream")
                .query(&[
                    ("uploadType", "media"),
                    ("name", obj.as_str()),
                    ("fields", "generation"),
                ]);
            if let Some(gen_match) = expected_generation {
                req = req.query(&[("ifGenerationMatch", gen_match)]);
            } else {
                req = req.query(&[("ifGenerationMatch", "0")]);
            }

            match req.body(file).send() {
                Ok(resp) if resp.status().is_success() => {
                    let parsed: GcsUploadResponse = resp.json().map_err(|e| {
                        ApiError::internal(format!("Failed parsing GCS upload response: {e}"))
                    })?;
                    return Ok(parsed.generation);
                }
                Ok(resp) if resp.status() == StatusCode::PRECONDITION_FAILED => {
                    return Err(ApiError::conflict(
                        "GENERATION_MISMATCH",
                        format!("GCS generation precondition failed for '{name}'"),
                    ));
                }
                Ok(resp) if resp.status().is_server_error() => {
                    last_err = Some(format!("GCS upload returned HTTP {}", resp.status()));
                }
                Ok(resp) => {
                    return Err(ApiError::internal(format!(
                        "GCS upload failed with HTTP {}",
                        resp.status()
                    )));
                }
                Err(e) => last_err = Some(e.to_string()),
            }
            std::thread::sleep(Duration::from_millis(150 * (1 << attempt)));
        }

        Err(ApiError::internal(format!(
            "GCS snapshot upload for '{name}' failed after retries: {}",
            last_err.unwrap_or_default()
        )))
    }

    fn delete_graph(&self, name: &str) -> Result<(), ApiError> {
        let token = self.access_token()?;
        let obj = Self::encode_component(&self.object_name(name));
        let resp = self
            .client
            .delete(format!(
                "https://storage.googleapis.com/storage/v1/b/{}/o/{obj}",
                self.bucket
            ))
            .bearer_auth(&token)
            .send()
            .map_err(|e| ApiError::internal(format!("GCS delete failed: {e}")))?;
        match resp.status() {
            StatusCode::NO_CONTENT | StatusCode::OK | StatusCode::NOT_FOUND => Ok(()),
            other => Err(ApiError::internal(format!("GCS delete returned HTTP {other}"))),
        }
    }
}

struct EnvAuthProvider {
    admin_token: String,
}

impl AuthProvider for EnvAuthProvider {
    fn is_auth_enabled(&self) -> bool {
        true
    }

    fn authenticate(&self, bearer: Option<&str>) -> Result<AuthIdentity, ApiError> {
        let tok = bearer.ok_or_else(|| ApiError::unauthorized("Missing bearer token"))?;
        if tok == self.admin_token {
            return Ok(AuthIdentity::BootstrapAdmin);
        }
        // Replace with signed JWT verification (RS256/ES256 JWKS) in production.
        let mut parts = tok.splitn(3, ':');
        if let (Some(role_str), Some(org), Some(_secret)) = (parts.next(), parts.next(), parts.next())
            && !org.is_empty()
        {
            let role = match role_str {
                "ro" => TokenRole::ReadOnly,
                "rw" => TokenRole::ReadWrite,
                _ => return Err(ApiError::unauthorized("Invalid token role")),
            };
            return Ok(AuthIdentity::Scoped(TokenMetadata {
                id: format!("{role_str}_{org}"),
                label: org.to_string(),
                role,
                graphs: vec![format!("{org}/*")],
                created_at_unix_secs: 0,
            }));
        }
        Err(ApiError::unauthorized("Invalid bearer token"))
    }
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn env_bool(key: &str, default: bool) -> bool {
    std::env::var(key)
        .ok()
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(default)
}

#[tokio::main]
async fn main() {
    let bucket = std::env::var("TUCODB_GCS_BUCKET").expect("TUCODB_GCS_BUCKET is required");
    let admin_token = std::env::var("TUCODB_ADMIN_TOKEN").expect("TUCODB_ADMIN_TOKEN is required");
    let port = env_u64("PORT", 8080) as u16;

    let read_only = env_bool("TUCODB_READ_ONLY", false);
    let sync_on_write = env_bool("TUCODB_SYNC_ON_WRITE", false);
    let flush_on_shutdown = env_bool("TUCODB_FLUSH_ON_SHUTDOWN", false);
    let mcp_allow_writes = env_bool("TUCODB_MCP_ALLOW_WRITES", false);

    let pool_mb = env_u64("TUCODB_BUFFER_POOL_MB", 2048) as usize;
    let pool_shards = env_u64("TUCODB_BUFFER_POOL_SHARDS", 16) as usize;
    let max_graphs = env_u64("TUCODB_MAX_LOADED_GRAPHS", 200) as usize;
    let max_cache_mb = env_u64("TUCODB_MAX_CACHE_MB", 10752);
    let idle_ttl_secs = env_u64("TUCODB_IDLE_TTL_SECS", 900);
    let max_rows = env_u64("TUCODB_MAX_RESULT_ROWS", 10_000) as usize;
    let mcp_max_rows = env_u64("TUCODB_MCP_MAX_RESULT_ROWS", 500) as usize;
    let max_timeout_secs = env_u64("TUCODB_MAX_TIMEOUT_SECS", 55);
    let cors_origins: Vec<String> = std::env::var("TUCODB_CORS_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();

    let db_config = DatabaseConfig::default()
        .with_read_only(read_only)
        .with_lock_file(!read_only);

    let store: Arc<dyn GraphStore> = Arc::new(GcsGraphStore::new(bucket));
    let options = MultiDbOptions::default()
        .with_shared_buffer_pool_bytes(pool_mb * 1024 * 1024)
        .with_shared_buffer_pool_shards(pool_shards)
        .with_max_loaded_graphs(max_graphs)
        .with_max_cache_bytes(max_cache_mb * 1024 * 1024)
        .with_idle_ttl(Duration::from_secs(idle_ttl_secs))
        .with_graph_store(store)
        .with_sync_on_write(sync_on_write)
        .with_create_default_graph(false);

    let manager = Arc::new(
        DatabaseManager::multi_with_options(PathBuf::from("/tmp/tucodb"), db_config, options)
            .expect("failed to initialize DatabaseManager"),
    );

    let server_cfg = ServerConfig::default()
        .with_bind_addr(([0, 0, 0, 0], port).into())
        .with_default_timeout(Duration::from_secs(10))
        .with_max_timeout(Duration::from_secs(max_timeout_secs))
        .with_max_result_rows(max_rows)
        .with_mcp_max_result_rows(mcp_max_rows)
        .with_mcp_allow_writes(mcp_allow_writes)
        .with_cors_origins(cors_origins)
        .with_flush_on_shutdown(flush_on_shutdown);

    let auth: Arc<dyn AuthProvider> = Arc::new(EnvAuthProvider { admin_token });
    let handle = start_server_with_auth(manager, auth, server_cfg)
        .await
        .expect("failed to start TucoDB server");
    println!(
        "tucodb-serve listening on {} (read_only={read_only}, sync_on_write={sync_on_write})",
        handle.url()
    );

    wait_for_shutdown_signal().await;
    println!("SIGTERM received; draining in-flight requests...");
    handle.shutdown().await;
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
```
