# Deploy TucoDB on GCP (Cloud Run + GCS)

A brief, complete guide to deploying a multi-tenant TucoDB server on **Google Cloud Run** backed by
**Google Cloud Storage (GCS)**, and creating, querying, updating, and backing up graphs.

- **1 GCS bucket** (Object Versioning enabled) stores every database as `graphs/<org>/<db>.db`.
- **1 Cloud Run service** (`tucodb-serve`, `min=0, max=1`, **$0 compute when idle**) hydrates graphs
  into `/tmp` RAM on demand and automatically snapshots writes back to GCS (`TUCODB_SYNC_ON_WRITE=true`).
- No Kubernetes, no separate builder job, and no load balancer required to get started.

> Looking for the full production architecture, cybersecurity threat model, always-on sizing, and
> day-2 SRE runbook? See [GCP Production Design](../dev/gcp_cloud_design.md).

---

## Prerequisites

- [Google Cloud CLI (`gcloud`)](https://cloud.google.com/sdk/docs/install) authenticated (`gcloud auth login`)
- Docker installed locally
- A GCP project with billing enabled
- A local clone of this repository (run commands below from the repo root)

---

## Part 1: Deploy to Cloud Run + GCS

### Step 1 — Set variables & enable GCP APIs

```bash
export PROJECT_ID="your-gcp-project-id"
export REGION="us-central1"                     # Keep GCS + Cloud Run in the SAME region ($0 egress)
export BUCKET="${PROJECT_ID}-tucodb-graphs"     # Must be globally unique
export REPO="tucodb"
export IMAGE="${REGION}-docker.pkg.dev/${PROJECT_ID}/${REPO}/tucodb-serve:latest"

gcloud config set project "${PROJECT_ID}"
gcloud services enable \
  run.googleapis.com \
  artifactregistry.googleapis.com \
  secretmanager.googleapis.com \
  storage.googleapis.com
```

### Step 2 — Create the versioned GCS bucket

Object Versioning automatically keeps prior snapshots whenever a database is updated, giving you
instant rollback.

```bash
gcloud storage buckets create "gs://${BUCKET}" \
  --location="${REGION}" \
  --uniform-bucket-level-access \
  --public-access-prevention

gcloud storage buckets update "gs://${BUCKET}" --versioning

# Optional: automatically prune archived snapshots beyond the 10 most recent per graph
cat <<'EOF' > /tmp/gcs-lifecycle.json
{
  "rule": [
    {
      "action": { "type": "Delete" },
      "condition": { "isLive": false, "numNewerVersions": 10 }
    }
  ]
}
EOF
gcloud storage buckets update "gs://${BUCKET}" --lifecycle-file=/tmp/gcs-lifecycle.json
rm /tmp/gcs-lifecycle.json
```

### Step 3 — Create the service account & admin secret

```bash
# Dedicated least-privilege service account for Cloud Run
gcloud iam service-accounts create tucodb-serve \
  --display-name="TucoDB Cloud Run Server"

# Grant read/write access ONLY to this bucket
gcloud storage buckets add-iam-policy-binding "gs://${BUCKET}" \
  --member="serviceAccount:tucodb-serve@${PROJECT_ID}.iam.gserviceaccount.com" \
  --role="roles/storage.objectUser"

# Generate and store an admin bearer token in Secret Manager (save this value!)
export ADMIN_TOKEN="$(openssl rand -hex 32)"
echo "ADMIN_TOKEN=${ADMIN_TOKEN}"

printf '%s' "${ADMIN_TOKEN}" | gcloud secrets create tucodb-admin-token --data-file=-
gcloud secrets add-iam-policy-binding tucodb-admin-token \
  --member="serviceAccount:tucodb-serve@${PROJECT_ID}.iam.gserviceaccount.com" \
  --role="roles/secretmanager.secretAccessor"
```

### Step 4 — Create the `cloud/serve/` wrapper crate (3 files)

Core `tucodb` is cloud-agnostic; `cloud/serve/` is a thin Rust wrapper that plugs GCS (`GraphStore`)
and bearer auth (`AuthProvider`) into `tucodb::server`. All 3 files work together to build **one**
container image:

```text
cloud/serve/
  Cargo.toml     # Wrapper crate importing `tucodb` as a library + `reqwest` for GCS HTTP API
  src/main.rs    # Entrypoint: GcsGraphStore, bearer auth, and SIGTERM graceful drain
  Dockerfile     # Compiles Cargo.toml + src/main.rs -> /usr/local/bin/tucodb-serve
```

Create the directory and the 3 files below:

```bash
mkdir -p cloud/serve/src
```

**1. `cloud/serve/Cargo.toml`:**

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

**2. `cloud/serve/Dockerfile`:**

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

**3. `cloud/serve/src/main.rs`:**

<details>
<summary>Click to expand full <code>cloud/serve/src/main.rs</code> (copy verbatim)</summary>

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
                ApiError::internal(format!(
                    "Failed opening snapshot '{}': {e}",
                    local_src.display()
                ))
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
        // Replace with signed JWT (JWKS) verification before exposing to untrusted tenants.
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
    let sync_on_write = env_bool("TUCODB_SYNC_ON_WRITE", true);
    let flush_on_shutdown = env_bool("TUCODB_FLUSH_ON_SHUTDOWN", true);
    let mcp_allow_writes = env_bool("TUCODB_MCP_ALLOW_WRITES", false);

    let pool_mb = env_u64("TUCODB_BUFFER_POOL_MB", 1024) as usize;
    let pool_shards = env_u64("TUCODB_BUFFER_POOL_SHARDS", 16) as usize;
    let max_graphs = env_u64("TUCODB_MAX_LOADED_GRAPHS", 100) as usize;
    let max_cache_mb = env_u64("TUCODB_MAX_CACHE_MB", 5120);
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

</details>

### Step 5 — Build & push the container image

```bash
gcloud artifacts repositories create "${REPO}" \
  --repository-format=docker \
  --location="${REGION}"

gcloud auth configure-docker "${REGION}-docker.pkg.dev" --quiet

docker build -f cloud/serve/Dockerfile -t "${IMAGE}" .
docker push "${IMAGE}"
```

### Step 6 — Deploy to Cloud Run & verify

```bash
gcloud run deploy tucodb-serve \
  --image="${IMAGE}" \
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
  --set-env-vars="TUCODB_GCS_BUCKET=${BUCKET},TUCODB_SYNC_ON_WRITE=true,TUCODB_FLUSH_ON_SHUTDOWN=true,TUCODB_MCP_ALLOW_WRITES=false,TUCODB_BUFFER_POOL_MB=1024,TUCODB_MAX_CACHE_MB=5120" \
  --set-secrets="TUCODB_ADMIN_TOKEN=tucodb-admin-token:latest"

# Capture the live HTTPS URL and check health
export SERVICE_URL="$(gcloud run services describe tucodb-serve --region="${REGION}" --format='value(status.url)')"
curl -s "${SERVICE_URL}/v1/health"
# {"status":"ok",...}
```

> **Why `--min-instances=0 --max-instances=1`?**
> `min=0` scales to zero after ~15 idle minutes ($0 idle compute). `max=1` guarantees a single
> writer so no distributed lock service is needed. Because `TUCODB_SYNC_ON_WRITE=true`, every
> create, import, update, and delete is pushed to GCS immediately before the response returns.
> *(Note: `--allow-unauthenticated` only lets requests reach the container—TucoDB still enforces
> `Authorization: Bearer ...` on every endpoint except `/v1/health`.)*

---

## Part 2: How to Use It

All requests below use `${SERVICE_URL}` and `${ADMIN_TOKEN}` from Part 1.
Namespaced database names like `acme/kb` are stored in GCS at `gs://${BUCKET}/graphs/acme/kb.db`.

> **Tokens:**
> - `${ADMIN_TOKEN}` can create, import, delete, query, and update any database.
> - With the starter `EnvAuthProvider` above, tenant tokens follow `ro:<org>:<secret>` (read-only on
>   `<org>/*`) and `rw:<org>:<secret>` (read/write on `<org>/*`). Replace `EnvAuthProvider` with
>   signed JWT verification before onboarding untrusted tenants.

### 1. Create a database

Choose whichever fits your data size:

**Option A — Create an empty database (populate later with `INSERT`):**

```bash
curl -s -X POST "${SERVICE_URL}/v1/dbs" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"name": "acme/kb"}'
```

**Option B — Bulk-import a `.qm` file directly over HTTP** (supports `.qm`, `.qm.zst`, `.qm.gz`, `.qm.bz2`, `.qm.xz`):

```bash
curl -s -X POST "${SERVICE_URL}/v1/dbs/acme/kb/import" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  --data-binary @knowledge.qm.zst
```

**Option C — Build locally and upload a `.db` file (best for large multi-GB datasets):**

```bash
# Build locally on your laptop/CI with the standard tucodb CLI
tucodb import knowledge.qm.zst kb.db

# Upload directly to GCS (or POST to ${SERVICE_URL}/v1/dbs/acme/kb/snapshot)
gcloud storage cp kb.db "gs://${BUCKET}/graphs/acme/kb.db"
```

### 2. List databases & inspect schema

```bash
# List databases (visible to the caller's token scope)
curl -s "${SERVICE_URL}/v1/dbs" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}"

# Inspect labels, edge types, properties, and indexes
curl -s "${SERVICE_URL}/v1/dbs/acme/kb/schema" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}"

# Node/edge counts and storage stats
curl -s "${SERVICE_URL}/v1/dbs/acme/kb/stats" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}"
```

### 3. Insert, update, delete data & create indexes

Every mutation commits in `/tmp` RAM, updates secondary indexes live, and pushes a new versioned
snapshot to GCS automatically.

**Single mutation (`INSERT`, `SET`, `REMOVE`, `DELETE`, or index DDL):**

```bash
# Insert nodes and an edge
curl -s -X POST "${SERVICE_URL}/v1/dbs/acme/kb/execute" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "mql": "INSERT (d1 :Document {title: \"Refund Policy\", body: \"Refunds within 30 days.\"}), (c1 :Topic {name: \"Billing\"}), (d1)-[:ABOUT]->(c1)"
  }'

# Update a property
curl -s -X POST "${SERVICE_URL}/v1/dbs/acme/kb/execute" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "mql": "MATCH (?d :Document) WHERE ?d.title == \"Refund Policy\" SET ?d.body = \"Refunds within 45 days.\""
  }'

# Delete a node (DETACH DELETE also removes its incident edges)
curl -s -X POST "${SERVICE_URL}/v1/dbs/acme/kb/execute" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "mql": "MATCH (?d :Document) WHERE ?d.title == \"Draft\" DETACH DELETE ?d"
  }'

# Create a BM25 full-text search index on the "body" property
curl -s -X POST "${SERVICE_URL}/v1/dbs/acme/kb/execute" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "mql": "CREATE BM25 INDEX \"doc_bm25\" WITH { property: \"body\" }"
  }'
```

**Atomic multi-statement transaction (`POST /tx`):**

```bash
curl -s -X POST "${SERVICE_URL}/v1/dbs/acme/kb/tx" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "statements": [
      {"mql": "INSERT (d2 :Document {title: \"SLA\", body: \"99.9% uptime\"})"},
      {"mql": "MATCH (?d :Document), (?t :Topic) WHERE ?d.title == \"SLA\" AND ?t.name == \"Billing\" INSERT (?d)-[:ABOUT]->(?t)"}
    ]
  }'
```

### 4. Query data

**Plain MQL → CSV (default) or JSON:**

```bash
# Returns RFC 4180 CSV by default
curl -s -X POST "${SERVICE_URL}/v1/dbs/acme/kb/query" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -H "Content-Type: text/plain" \
  -d 'MATCH (?d :Document)-[:ABOUT]->(?t :Topic) RETURN ?d.title, ?t.name'

# Add Accept: application/json for JSON output
curl -s -X POST "${SERVICE_URL}/v1/dbs/acme/kb/query" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -H "Content-Type: text/plain" \
  -H "Accept: application/json" \
  -d 'MATCH (?d :Document)-[:ABOUT]->(?t :Topic) RETURN ?d.title, ?t.name'
```

**Parameterized query (`$param`) — including BM25 / vector search:**

```bash
curl -s -X POST "${SERVICE_URL}/v1/dbs/acme/kb/query" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -H "Content-Type: application/json" \
  -H "Accept: application/json" \
  -d '{
    "mql": "MATCH (?d :Document) LET ?s = BM25_SCORE(?d, \"doc_bm25\", $q) WHERE ?s > 0 RETURN ?d.title, ?s ORDER BY ?s DESC LIMIT 5",
    "params": { "q": "refund policy" }
  }'
```

**Using the CLI or SDKs directly against Cloud Run:**

```bash
# Interactive or one-shot CLI query
tucodb query --url "${SERVICE_URL}" --db acme/kb --token "${ADMIN_TOKEN}" \
  'MATCH (?d :Document) RETURN ?d.title LIMIT 10'
```

*(Python `tucodb.connect(url, db="acme/kb", token=...)` and TypeScript `@tucodb/client` work identically. Interactive clients such as the Web UI also use `POST /v1/dbs/acme/kb/run`, which accepts any query, mutation, or `EXPLAIN` on one endpoint.)*

### 5. Connect the TucoDB Web UI (Optional)

You can browse, import, and query your Cloud Run databases from the local Web UI (`tucodb ui`):

```bash
# 1. Allow your local Web UI origin on Cloud Run
gcloud run services update tucodb-serve \
  --region="${REGION}" \
  --update-env-vars="TUCODB_CORS_ORIGINS=http://127.0.0.1:7688"

# 2. Launch the local Web UI (opens http://127.0.0.1:7688/ui/)
tucodb ui
```

In the Web UI, click **Connect to a server**, enter `${SERVICE_URL}`, and paste `${ADMIN_TOKEN}`
(or a tenant token).

> **Scale-to-zero note:** While a Web UI tab stays open, it polls `GET /v1/health` and `GET /v1/dbs`
> every 5 seconds, which keeps Cloud Run awake (preventing scale-to-zero) and triggers GCS list
> calls. Close or disconnect the tab when you are done to return to $0 idle compute.
> *(Alternatively, to serve the UI directly from Cloud Run at `${SERVICE_URL}/ui/` with no CORS
> setup, enable `features = ["server", "ui", "mcp"]` in `cloud/serve/Cargo.toml`, copy `build.rs`
> and `ui/` in `cloud/serve/Dockerfile`, and call `.with_serve_ui(true)`.)*

### 6. Use with AI Agents (MCP)

The same Cloud Run service exposes Streamable HTTP MCP at `${SERVICE_URL}/mcp` (read-only by default):

```bash
curl -s -X POST "${SERVICE_URL}/mcp" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -H "Content-Type: application/json" \
  -H "Accept: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}'
```

### 7. Download backups, roll back a mistake, or delete a database

**Download a local backup (`.db` binary requires `admin`; `.qm` text works with `read-only`):**

```bash
# Binary .db snapshot (admin token required)
curl -s -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -o kb-backup.db "${SERVICE_URL}/v1/dbs/acme/kb/snapshot"

# Portable .qm export (read-only or admin token)
curl -s -H "Authorization: Bearer ${ADMIN_TOKEN}" \
  -o kb-backup.qm "${SERVICE_URL}/v1/dbs/acme/kb/export"
```

**Roll back to a previous version (via GCS Object Versioning):**

```bash
# 1. List archived generations of the graph
gcloud storage ls -a "gs://${BUCKET}/graphs/acme/kb.db"

# 2. Restore a previous generation (server-side copy inside GCS)
gcloud storage cp \
  "gs://${BUCKET}/graphs/acme/kb.db#<PREVIOUS_GENERATION>" \
  "gs://${BUCKET}/graphs/acme/kb.db"

# 3. Recycle Cloud Run so /tmp clears and reloads the restored snapshot
gcloud run services update tucodb-serve \
  --region="${REGION}" \
  --update-env-vars="ROLLBACK_EPOCH=$(date +%s)"
```

**Delete a database (removes both `/tmp` cache and GCS object):**

```bash
curl -s -X DELETE "${SERVICE_URL}/v1/dbs/acme/kb" \
  -H "Authorization: Bearer ${ADMIN_TOKEN}"
```
