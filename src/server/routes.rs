use std::io::{self, BufReader, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::query::logical::graph::{ScannedGraphs, scan_query_graphs};
use crate::query::parser::lexer::{Lexer, TokenKind};
use crate::{GraphWorkspace, Params, StatementKind, ValueResolver, query_uses_multi_graph_syntax};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::header::{
    ACCEPT, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS,
    ACCESS_CONTROL_ALLOW_ORIGIN, AUTHORIZATION, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE,
    ORIGIN,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue, json};
use tokio_stream::StreamExt;

use super::auth::{AuthIdentity, TokenMetadata, TokenRole, extract_bearer};
use super::codec::{
    DatabaseStatsDto, ExplainReportDto, ImportSummaryDto, MutationSummaryDto, OutputFormat,
    SchemaSummaryDto, decode_params, encode_resolved_value, format_csv_cell, write_csv_row,
};
use super::db_manager::{
    DEFAULT_DB_NAME, DatabaseEntry, ManagerMetrics, NamespaceEntry, join_db_name, split_namespace,
    validate_db_name,
};
use super::error::ApiError;
use super::state::AppState;
use super::stream::{
    spawn_csv_query_stream, spawn_ipc_query_stream, spawn_ndjson_query_stream,
    spawn_qm_export_stream, spawn_snapshot_stream, spawn_workspace_csv_stream,
    spawn_workspace_ipc_stream, spawn_workspace_ndjson_stream,
};

const PROTOCOL_VERSION: u32 = 1;
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Builds the complete `/v1` Axum router.
pub fn build_router(state: Arc<AppState>) -> Router {
    let json_limit = state.config.max_json_body_bytes;

    // Arbitrary nested graph paths (`/v1/dbs/{*rest}`) handle both JSON actions (bounded by
    // `max_json_body_bytes` in `read_json_body`) and streaming `.qm`/snapshot uploads (bounded by
    // `max_upload_bytes`), so Axum's global body limit is disabled on this wildcard route.
    let db_wildcard_routes = Router::new()
        .route(
            "/v1/dbs/{*rest}",
            get(dbs_get_dispatch)
                .post(dbs_post_dispatch)
                .delete(dbs_delete_dispatch),
        )
        .layer(DefaultBodyLimit::disable());

    let api_routes = Router::new()
        .route("/v1/health", get(health))
        .route("/v1/metrics", get(metrics))
        .route(
            "/v1/namespaces",
            get(list_namespaces).post(create_namespace),
        )
        .route("/v1/namespaces/{*name}", delete(delete_namespace))
        .route("/v1/dbs", get(list_databases).post(create_database))
        .route("/v1/tokens", get(list_tokens).post(mint_token))
        .route("/v1/tokens/{id}", delete(revoke_token))
        // Single-graph shorthand aliases (bound to `default`)
        .route("/v1/stats", get(default_stats))
        .route("/v1/schema", get(default_schema))
        .route("/v1/export", get(default_export_qm))
        .route("/v1/snapshot", get(default_export_snapshot))
        .route("/v1/query", post(default_query))
        .route("/v1/query/stream", post(default_query_stream))
        .route("/v1/execute", post(default_execute))
        .route("/v1/run", post(default_run))
        .route("/v1/tx", post(default_tx))
        .route("/v1/explain", post(default_explain))
        .route("/v1/flush", post(default_flush))
        .route("/v1/check-integrity", post(default_check_integrity))
        .layer(DefaultBodyLimit::max(json_limit));

    let router = Router::new().merge(api_routes).merge(db_wildcard_routes);
    #[cfg(feature = "ui")]
    let router = if state.config.serve_ui {
        router.merge(super::ui::router())
    } else {
        router
    };
    #[cfg(feature = "mcp")]
    let router = router.route("/mcp", post(mcp_endpoint));
    let router = if state.config.cors_origins.is_empty() {
        router
    } else {
        let cors_state = Arc::clone(&state);
        router.layer(middleware::from_fn_with_state(cors_state, cors_middleware))
    };
    // Outermost, so it also covers 404/405 responses and CORS preflights.
    router
        .layer(middleware::from_fn_with_state(json_limit, read_small_body))
        .with_state(state)
}

/// Reads a small request body completely before the request is routed.
///
/// Several handlers (`flush`, `check-integrity`, `DELETE` routes) and early error responses never
/// read the body. With `Connection: close`, closing a socket that still holds unread request
/// bytes makes the kernel send a TCP RST instead of a FIN, and a client that hasn't read the
/// response yet gets `ECONNRESET` and loses it. Reading the body first means the server never
/// closes with unread data. Only bodies with a `Content-Length` up to the JSON body limit are
/// read here; larger ones (imports, snapshot restores) are read by their handlers.
async fn read_small_body(State(limit): State<usize>, req: Request, next: Next) -> Response {
    let declared = req
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    let req = match declared {
        Some(len) if len > 0 && len <= limit => {
            let (parts, body) = req.into_parts();
            match axum::body::to_bytes(body, len).await {
                Ok(bytes) => Request::from_parts(parts, axum::body::Body::from(bytes)),
                Err(_) => {
                    return ApiError::bad_request(
                        "INVALID_INPUT",
                        "could not read the request body",
                    )
                    .into_response();
                }
            }
        }
        _ => req,
    };
    next.run(req).await
}

async fn cors_middleware(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let origin = req
        .headers()
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let allowed_origin = origin.as_deref().and_then(|orig| {
        if state.config.cors_origins.iter().any(|o| o == "*") {
            Some("*".to_string())
        } else if state.config.cors_origins.iter().any(|o| o == orig) {
            Some(orig.to_string())
        } else {
            None
        }
    });

    if req.method() == Method::OPTIONS {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        apply_cors_headers(resp.headers_mut(), allowed_origin.as_deref());
        return resp;
    }

    let mut resp = next.run(req).await;
    apply_cors_headers(resp.headers_mut(), allowed_origin.as_deref());
    resp
}

fn apply_cors_headers(headers: &mut HeaderMap, allowed_origin: Option<&str>) {
    if let Some(orig) = allowed_origin
        && let Ok(val) = HeaderValue::from_str(orig)
    {
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, val);
        headers.insert(
            ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
        );
        headers.insert(
            ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Accept, Authorization, Content-Type"),
        );
    }
}

fn authenticate_headers(state: &AppState, headers: &HeaderMap) -> Result<AuthIdentity, ApiError> {
    let auth_header = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok());
    state.auth.authenticate(extract_bearer(auth_header))
}

struct RequestCancelGuard {
    cancel_token: Arc<AtomicBool>,
    timer_handle: Option<tokio::task::JoinHandle<()>>,
    completed: bool,
}

impl Drop for RequestCancelGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.cancel_token.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.timer_handle.take() {
            handle.abort();
        }
    }
}

async fn run_blocking_with_timeout<T, F>(
    state: &AppState,
    timeout: Duration,
    work: F,
) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(Arc<AtomicBool>, Arc<AtomicBool>) -> Result<T, ApiError> + Send + 'static,
{
    let _permit = state.acquire_permit().await?;
    let cancel_token = state.new_cancel_token();
    let timed_out = Arc::new(AtomicBool::new(false));

    let timer_handle = {
        let cancel = Arc::clone(&cancel_token);
        let timed_out_flag = Arc::clone(&timed_out);
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            timed_out_flag.store(true, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
        })
    };

    // If the HTTP client disconnects, Axum drops this future; `RequestCancelGuard::drop`
    // immediately flips `cancel_token` so the blocking worker aborts instead of running to completion.
    let mut guard = RequestCancelGuard {
        cancel_token: Arc::clone(&cancel_token),
        timer_handle: Some(timer_handle),
        completed: false,
    };

    let worker_cancel = Arc::clone(&cancel_token);
    let worker_timed_out = Arc::clone(&timed_out);
    let result = tokio::task::spawn_blocking(move || work(worker_cancel, worker_timed_out)).await;
    guard.completed = true;
    drop(guard);

    match result {
        Ok(res) => res,
        Err(join_err) => Err(ApiError::internal(format!(
            "Worker task failed unexpectedly: {join_err}"
        ))),
    }
}

// --- Request & Response DTOs ---

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
    protocol: u32,
    mode: &'static str,
    read_only: bool,
    auth_enabled: bool,
    ui_enabled: bool,
}

#[derive(Serialize)]
struct MetricsResponse {
    draining: bool,
    max_concurrent_queries: usize,
    available_concurrency_permits: usize,
    #[serde(flatten)]
    manager: ManagerMetrics,
}

#[derive(Serialize)]
struct ListNamespacesResponse {
    namespaces: Vec<NamespaceEntry>,
}

#[derive(Deserialize)]
struct ListNamespacesQuery {
    #[serde(default)]
    prefix: Option<String>,
}

#[derive(Deserialize)]
struct CreateNamespaceRequest {
    name: String,
}

#[derive(Deserialize)]
struct DeleteNamespaceQuery {
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
struct ListDatabasesQuery {
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default = "default_true")]
    recursive: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize)]
struct ListDatabasesResponse {
    databases: Vec<DatabaseEntry>,
}

#[derive(Deserialize)]
struct CreateDatabaseRequest {
    name: String,
    #[serde(default)]
    namespace: Option<String>,
}

#[derive(Deserialize)]
struct MintTokenRequest {
    label: String,
    role: TokenRole,
    #[serde(default)]
    graphs: Vec<String>,
}

#[derive(Serialize)]
struct ListTokensResponse {
    tokens: Vec<TokenMetadata>,
}

#[derive(Serialize)]
struct MintTokenResponse {
    #[serde(flatten)]
    metadata: TokenMetadata,
    token: String,
}

#[derive(Deserialize, Default)]
struct PlainQueryParams {
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    format: Option<OutputFormat>,
    #[serde(default)]
    batch_size: Option<usize>,
    #[serde(default)]
    analyze: Option<bool>,
}

#[derive(Deserialize)]
struct QueryRequest {
    mql: String,
    #[serde(default)]
    params: Option<Map<String, JsonValue>>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    format: OutputFormat,
    #[serde(default)]
    batch_size: Option<usize>,
}

#[derive(Deserialize)]
struct StreamQueryRequest {
    mql: String,
    #[serde(default)]
    params: Option<Map<String, JsonValue>>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default = "default_batch_size")]
    batch_size: usize,
    #[serde(default)]
    format: OutputFormat,
}

fn default_batch_size() -> usize {
    256
}

#[derive(Serialize)]
struct QueryResponse {
    columns: Vec<String>,
    rows: Vec<Vec<JsonValue>>,
    elapsed_ms: f64,
}

#[derive(Deserialize)]
struct ExecuteRequest {
    mql: String,
    #[serde(default)]
    params: Option<Map<String, JsonValue>>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Serialize)]
struct ExecuteResponse {
    summary: MutationSummaryDto,
    elapsed_ms: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum TxStatementMode {
    #[default]
    Execute,
    Query,
}

#[derive(Deserialize)]
struct TxStatementRequest {
    mql: String,
    #[serde(default)]
    params: Option<Map<String, JsonValue>>,
    #[serde(default)]
    mode: TxStatementMode,
}

#[derive(Deserialize)]
struct TxRequest {
    statements: Vec<TxStatementRequest>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    format: OutputFormat,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum TxStatementResult {
    Execute {
        summary: MutationSummaryDto,
    },
    Query {
        columns: Vec<String>,
        rows: Vec<Vec<JsonValue>>,
    },
}

#[derive(Serialize)]
struct TxResponse {
    results: Vec<TxStatementResult>,
    elapsed_ms: f64,
}

#[derive(Deserialize)]
struct ExplainRequest {
    mql: String,
    #[serde(default)]
    params: Option<Map<String, JsonValue>>,
    #[serde(default)]
    analyze: bool,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Serialize)]
struct ExplainResponse {
    text: String,
    report: ExplainReportDto,
}

// --- Wildcard `/v1/dbs/{*rest}` dispatchers for flat & nested graph paths ---

async fn read_json_body<T: DeserializeOwned>(body: Body, limit: usize) -> Result<T, ApiError> {
    let bytes = axum::body::to_bytes(body, limit).await.map_err(|_| {
        ApiError::payload_too_large(format!(
            "Request body exceeds maximum JSON limit of {limit} bytes"
        ))
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request("INVALID_JSON", format!("Invalid JSON body: {e}")))
}

enum BodyMode {
    Json,
    Plain,
    Auto,
}

fn body_mode(headers: &HeaderMap) -> BodyMode {
    let Some(raw) = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()) else {
        return BodyMode::Auto;
    };
    let media = raw.split(';').next().unwrap_or("").trim();
    if media.eq_ignore_ascii_case("application/json") || media.ends_with("+json") {
        BodyMode::Json
    } else if media.eq_ignore_ascii_case("text/plain")
        || media.eq_ignore_ascii_case("application/mql")
    {
        BodyMode::Plain
    } else {
        // E.g. curl's default `application/x-www-form-urlencoded` when `-d 'MATCH ...'` is used
        // without `-H "Content-Type: text/plain"`.
        BodyMode::Auto
    }
}

fn decode_utf8_body(bytes: &[u8]) -> Result<&str, ApiError> {
    std::str::from_utf8(bytes).map_err(|e| {
        ApiError::bad_request(
            "INVALID_UTF8",
            format!("Request body is not valid UTF-8: {e}"),
        )
    })
}

async fn read_body_for_mql_or_json<T: DeserializeOwned>(
    headers: &HeaderMap,
    body: Body,
    limit: usize,
) -> Result<Result<T, String>, ApiError> {
    let bytes = axum::body::to_bytes(body, limit).await.map_err(|_| {
        ApiError::payload_too_large(format!(
            "Request body exceeds maximum body limit of {limit} bytes"
        ))
    })?;
    match body_mode(headers) {
        BodyMode::Json => {
            let parsed = serde_json::from_slice(&bytes).map_err(|e| {
                ApiError::bad_request("INVALID_JSON", format!("Invalid JSON body: {e}"))
            })?;
            Ok(Ok(parsed))
        }
        BodyMode::Plain => Ok(Err(decode_utf8_body(&bytes)?.to_string())),
        BodyMode::Auto => {
            let text = decode_utf8_body(&bytes)?;
            if text.trim_start().starts_with('{') {
                let parsed = serde_json::from_slice(&bytes).map_err(|e| {
                    ApiError::bad_request("INVALID_JSON", format!("Invalid JSON body: {e}"))
                })?;
                Ok(Ok(parsed))
            } else {
                Ok(Err(text.to_string()))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryResponseFormat {
    Csv,
    Json,
    Ipc,
}

/// Negotiates the response format for `/query` and `/query/stream` from the `Accept` header.
///
/// RFC 4180 CSV is the default when `Accept` is absent or `*/*`. Clients can request
/// `Accept: application/vnd.tucodb.ipc` for the columnar binary TIPC protocol, or
/// `Accept: application/json` / `Accept: application/x-ndjson` for JSON/NDJSON.
fn negotiate_query_format(headers: &HeaderMap) -> QueryResponseFormat {
    let Some(raw) = headers.get(ACCEPT).and_then(|v| v.to_str().ok()) else {
        return QueryResponseFormat::Csv;
    };
    let mut csv_q: f32 = 0.0;
    let mut json_q: f32 = 0.0;
    let mut ipc_q: f32 = 0.0;
    for part in raw.split(',') {
        let mut pieces = part.split(';');
        let media = pieces.next().unwrap_or("").trim();
        let mut q: f32 = 1.0;
        for param in pieces {
            let trimmed = param.trim();
            if let Some(val) = trimmed
                .strip_prefix("q=")
                .or_else(|| trimmed.strip_prefix("Q="))
                && let Ok(parsed) = val.trim().parse::<f32>()
            {
                q = parsed;
            }
        }
        if media.eq_ignore_ascii_case("text/csv") {
            csv_q = csv_q.max(q);
        } else if media.eq_ignore_ascii_case("application/json")
            || media.eq_ignore_ascii_case("application/x-ndjson")
        {
            json_q = json_q.max(q);
        } else if media.eq_ignore_ascii_case(crate::IPC_MIME_TYPE) {
            ipc_q = ipc_q.max(q);
        }
    }
    if ipc_q > 0.0 && ipc_q > csv_q && ipc_q >= json_q {
        QueryResponseFormat::Ipc
    } else if json_q > 0.0 && json_q > csv_q {
        QueryResponseFormat::Json
    } else {
        QueryResponseFormat::Csv
    }
}

async fn parse_query_request(
    headers: &HeaderMap,
    opts: PlainQueryParams,
    body: Body,
    limit: usize,
) -> Result<QueryRequest, ApiError> {
    match read_body_for_mql_or_json::<QueryRequest>(headers, body, limit).await? {
        Ok(req) => Ok(req),
        Err(mql) => Ok(QueryRequest {
            mql,
            params: None,
            timeout_ms: opts.timeout_ms,
            format: opts.format.unwrap_or(OutputFormat::Plain),
            batch_size: opts.batch_size,
        }),
    }
}

async fn parse_stream_query_request(
    headers: &HeaderMap,
    opts: PlainQueryParams,
    body: Body,
    limit: usize,
) -> Result<StreamQueryRequest, ApiError> {
    match read_body_for_mql_or_json::<StreamQueryRequest>(headers, body, limit).await? {
        Ok(req) => Ok(req),
        Err(mql) => Ok(StreamQueryRequest {
            mql,
            params: None,
            timeout_ms: opts.timeout_ms,
            batch_size: opts.batch_size.unwrap_or_else(default_batch_size),
            format: opts.format.unwrap_or(OutputFormat::Plain),
        }),
    }
}

async fn parse_execute_request(
    headers: &HeaderMap,
    opts: PlainQueryParams,
    body: Body,
    limit: usize,
) -> Result<ExecuteRequest, ApiError> {
    match read_body_for_mql_or_json::<ExecuteRequest>(headers, body, limit).await? {
        Ok(req) => Ok(req),
        Err(mql) => Ok(ExecuteRequest {
            mql,
            params: None,
            timeout_ms: opts.timeout_ms,
        }),
    }
}

async fn parse_explain_request(
    headers: &HeaderMap,
    opts: PlainQueryParams,
    body: Body,
    limit: usize,
) -> Result<ExplainRequest, ApiError> {
    match read_body_for_mql_or_json::<ExplainRequest>(headers, body, limit).await? {
        Ok(req) => Ok(req),
        Err(mql) => Ok(ExplainRequest {
            mql,
            params: None,
            analyze: opts.analyze.unwrap_or(false),
            timeout_ms: opts.timeout_ms,
        }),
    }
}

/// Messages pumped from an HTTP upload body into the blocking bulk-import pipeline.
enum UploadMsg {
    Chunk(Bytes),
    Eof,
    Error(String),
}

/// Bounded-memory synchronous [`Read`] adapter fed by an async HTTP body stream.
///
/// Backpressure is enforced by the bounded `tokio::sync::mpsc::channel` capacity (~16 chunks),
/// so network receive, decompression, and `.qm` parsing run in a single streaming pipeline
/// without buffering the upload in RAM or copying it to a temporary file on disk.
struct UploadChannelReader {
    rx: tokio::sync::mpsc::Receiver<UploadMsg>,
    current: Bytes,
    pos: usize,
    eof: bool,
}

impl UploadChannelReader {
    fn new(rx: tokio::sync::mpsc::Receiver<UploadMsg>) -> Self {
        Self {
            rx,
            current: Bytes::new(),
            pos: 0,
            eof: false,
        }
    }
}

impl Read for UploadChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.pos < self.current.len() {
                let avail = self.current.len() - self.pos;
                let n = avail.min(buf.len());
                buf[..n].copy_from_slice(&self.current[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            if self.eof {
                return Ok(0);
            }
            match self.rx.blocking_recv() {
                Some(UploadMsg::Chunk(bytes)) => {
                    if !bytes.is_empty() {
                        self.current = bytes;
                        self.pos = 0;
                    }
                }
                Some(UploadMsg::Eof) => {
                    self.eof = true;
                    return Ok(0);
                }
                Some(UploadMsg::Error(msg)) => {
                    self.eof = true;
                    return Err(io::Error::other(msg));
                }
                None => {
                    self.eof = true;
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "Upload stream closed before EOF",
                    ));
                }
            }
        }
    }
}

async fn dbs_get_dispatch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let rest = raw.trim_start_matches('/');
    if let Some(name) = rest.strip_suffix("/stats") {
        Ok(handle_stats(state, headers, name.to_string())
            .await?
            .into_response())
    } else if let Some(name) = rest.strip_suffix("/schema") {
        Ok(handle_schema(state, headers, name.to_string())
            .await?
            .into_response())
    } else if let Some(name) = rest.strip_suffix("/export") {
        handle_export_qm(state, headers, name.to_string()).await
    } else if let Some(name) = rest.strip_suffix("/snapshot") {
        handle_export_snapshot(state, headers, name.to_string()).await
    } else {
        Err(ApiError::not_found(
            "NOT_FOUND",
            format!("Unknown GET route '/v1/dbs/{rest}'"),
        ))
    }
}

async fn dbs_post_dispatch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Query(opts): Query<PlainQueryParams>,
    body: Body,
) -> Result<Response, ApiError> {
    let rest = raw.trim_start_matches('/');
    let json_limit = state.config.max_json_body_bytes;

    if let Some(name) = rest.strip_suffix("/query/stream") {
        let req = parse_stream_query_request(&headers, opts, body, json_limit).await?;
        handle_query_stream(state, headers, name.to_string(), req).await
    } else if let Some(name) = rest.strip_suffix("/query") {
        let req = parse_query_request(&headers, opts, body, json_limit).await?;
        handle_query(state, headers, name.to_string(), req).await
    } else if let Some(name) = rest.strip_suffix("/execute") {
        let req = parse_execute_request(&headers, opts, body, json_limit).await?;
        Ok(handle_execute(state, headers, name.to_string(), req)
            .await?
            .into_response())
    } else if let Some(name) = rest.strip_suffix("/run") {
        let req = parse_stream_query_request(&headers, opts, body, json_limit).await?;
        handle_run(state, headers, name.to_string(), req).await
    } else if let Some(name) = rest.strip_suffix("/tx") {
        let req: TxRequest = read_json_body(body, json_limit).await?;
        Ok(handle_tx(state, headers, name.to_string(), req)
            .await?
            .into_response())
    } else if let Some(name) = rest.strip_suffix("/explain") {
        let req = parse_explain_request(&headers, opts, body, json_limit).await?;
        Ok(handle_explain(state, headers, name.to_string(), req)
            .await?
            .into_response())
    } else if let Some(name) = rest.strip_suffix("/flush") {
        Ok(handle_flush(state, headers, name.to_string())
            .await?
            .into_response())
    } else if let Some(name) = rest.strip_suffix("/check-integrity") {
        Ok(handle_check_integrity(state, headers, name.to_string())
            .await?
            .into_response())
    } else if let Some(name) = rest.strip_suffix("/import") {
        Ok(
            handle_import_database(state, headers, name.to_string(), body)
                .await?
                .into_response(),
        )
    } else if let Some(name) = rest.strip_suffix("/snapshot") {
        Ok(
            handle_restore_snapshot(state, headers, name.to_string(), body)
                .await?
                .into_response(),
        )
    } else {
        Err(ApiError::not_found(
            "NOT_FOUND",
            format!("Unknown POST route '/v1/dbs/{rest}'"),
        ))
    }
}

async fn dbs_delete_dispatch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Json<JsonValue>, ApiError> {
    let name = raw.trim_start_matches('/').to_string();
    delete_database(state, headers, name).await
}

// --- Server & Admin Handlers ---

async fn health(State(state): State<Arc<AppState>>) -> (StatusCode, Json<HealthResponse>) {
    let draining = state.is_draining();
    let status_code = if draining {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    (
        status_code,
        Json(HealthResponse {
            status: if draining { "draining" } else { "ok" },
            version: SERVER_VERSION,
            protocol: PROTOCOL_VERSION,
            mode: state.db_manager.mode_name(),
            read_only: state.db_manager.is_read_only(),
            auth_enabled: state.auth.is_auth_enabled(),
            ui_enabled: cfg!(feature = "ui") && state.config.serve_ui,
        }),
    )
}

async fn metrics(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<MetricsResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    Ok(Json(MetricsResponse {
        draining: state.is_draining(),
        max_concurrent_queries: state.config.max_concurrent_queries,
        available_concurrency_permits: state.available_concurrency_permits(),
        manager: state.db_manager.metrics(),
    }))
}

async fn list_namespaces(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ListNamespacesQuery>,
) -> Result<Json<ListNamespacesResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    let all = state.db_manager.list_namespaces()?;
    let prefix = query
        .prefix
        .as_deref()
        .map(|s| s.trim().trim_matches('/'))
        .filter(|s| !s.is_empty());
    let namespaces = all
        .into_iter()
        .filter(|entry| identity.can_see_namespace(&entry.name))
        .filter(|entry| match prefix {
            None => true,
            Some(p) => {
                entry.name == p
                    || entry
                        .name
                        .strip_prefix(p)
                        .is_some_and(|rest| rest.starts_with('/'))
            }
        })
        .collect();
    Ok(Json(ListNamespacesResponse { namespaces }))
}

async fn create_namespace(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateNamespaceRequest>,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let manager = Arc::clone(&state.db_manager);
    let name = req.name;
    let name_for_task = name.clone();
    run_blocking_with_timeout(&state, state.config.default_timeout, move |_, _| {
        manager.create_namespace(&name_for_task)
    })
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "name": name, "created": true })),
    ))
}

async fn delete_namespace(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Query(query): Query<DeleteNamespaceQuery>,
) -> Result<Json<JsonValue>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let name = raw.trim_start_matches('/').to_string();
    let manager = Arc::clone(&state.db_manager);
    let name_for_task = name.clone();
    let force = query.force;
    let deleted_graphs =
        run_blocking_with_timeout(&state, state.config.default_timeout, move |_, _| {
            manager.delete_namespace(&name_for_task, force)
        })
        .await?;
    Ok(Json(json!({
        "name": name,
        "deleted": true,
        "deleted_graphs": deleted_graphs,
    })))
}

async fn list_databases(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ListDatabasesQuery>,
) -> Result<Json<ListDatabasesResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    let ns_filter = query
        .namespace
        .as_deref()
        .map(|s| s.trim().trim_matches('/'));
    let identity_prefix = identity.list_prefix_hint();
    let query_prefix = ns_filter.filter(|s| !s.is_empty()).map(|s| format!("{s}/"));
    // Pick the narrower prefix between the query's namespace filter and the token's scope hint
    // so remote GraphStore implementations avoid full-bucket scans.
    let list_prefix = match (query_prefix.as_deref(), identity_prefix.as_deref()) {
        (Some(qp), Some(ip)) => Some(if qp.len() >= ip.len() { qp } else { ip }),
        (Some(qp), None) => Some(qp),
        (None, Some(ip)) => Some(ip),
        (None, None) => None,
    };
    let all = state.db_manager.list_with_prefix(list_prefix)?;
    let recursive = query.recursive;
    let databases = all
        .into_iter()
        .filter(|entry| identity.can_read_graph(&entry.name))
        .filter(|entry| match ns_filter {
            None => true,
            Some("") => recursive || entry.namespace.is_empty(),
            Some(ns) => {
                if recursive {
                    entry.namespace == ns
                        || entry
                            .namespace
                            .strip_prefix(ns)
                            .is_some_and(|rest| rest.starts_with('/'))
                } else {
                    entry.namespace == ns
                }
            }
        })
        .collect();
    Ok(Json(ListDatabasesResponse { databases }))
}

async fn create_database(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateDatabaseRequest>,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let full_name = join_db_name(req.namespace.as_deref(), &req.name)?;
    let (ns, _) = split_namespace(&full_name);
    let ns_owned = ns.to_string();
    let manager = Arc::clone(&state.db_manager);
    let name_for_task = full_name.clone();
    run_blocking_with_timeout(&state, state.config.default_timeout, move |_, _| {
        manager.create(&name_for_task)?;
        Ok(())
    })
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "name": full_name, "namespace": ns_owned, "created": true })),
    ))
}

async fn delete_database(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
) -> Result<Json<JsonValue>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let manager = Arc::clone(&state.db_manager);
    let name_for_task = name.clone();
    run_blocking_with_timeout(&state, state.config.default_timeout, move |_, _| {
        manager.delete(&name_for_task)
    })
    .await?;
    Ok(Json(json!({ "name": name, "deleted": true })))
}

async fn handle_import_database(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    body: Body,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    if state.db_manager.is_read_only() {
        return Err(ApiError::forbidden(
            "READ_ONLY",
            "Server is running in read-only mode",
        ));
    }
    if !state.db_manager.is_multi() {
        return Err(ApiError::bad_request(
            "SINGLE_DB_MODE",
            "Database lifecycle operations require multi-database (--data-dir) mode",
        ));
    }
    validate_db_name(&name)?;

    let _permit = state.acquire_permit().await?;
    let limit = state.config.max_upload_bytes;
    let timeout = state.config.max_timeout;
    let (tx, rx) = tokio::sync::mpsc::channel::<UploadMsg>(16);

    let manager = Arc::clone(&state.db_manager);
    let name_for_task = name.clone();
    let import_task = tokio::task::spawn_blocking(move || {
        let mut reader = BufReader::with_capacity(256 * 1024, UploadChannelReader::new(rx));
        let s = manager.import_qm_from_reader(&name_for_task, &mut reader)?;
        Ok::<ImportSummaryDto, ApiError>(ImportSummaryDto::from(s))
    });

    let pipeline = async move {
        let mut stream = body.into_data_stream();
        let mut total: usize = 0;
        let mut upload_err: Option<ApiError> = None;

        while let Some(chunk_res) = stream.next().await {
            match chunk_res {
                Ok(chunk) => {
                    total = total.saturating_add(chunk.len());
                    if limit > 0 && total > limit {
                        let msg = format!("Upload exceeds maximum limit of {limit} bytes");
                        let _ = tx.send(UploadMsg::Error(msg.clone())).await;
                        upload_err = Some(ApiError::payload_too_large(msg));
                        break;
                    }
                    if tx.send(UploadMsg::Chunk(chunk)).await.is_err() {
                        // Importer finished or failed early (e.g. ALREADY_EXISTS); await its error.
                        break;
                    }
                }
                Err(e) => {
                    let msg = format!("Failed to read upload stream: {e}");
                    let _ = tx.send(UploadMsg::Error(msg.clone())).await;
                    upload_err = Some(ApiError::bad_request("UPLOAD_ERROR", msg));
                    break;
                }
            }
        }

        if upload_err.is_none() {
            let _ = tx.send(UploadMsg::Eof).await;
        }
        drop(tx);

        let import_res = import_task.await.map_err(|e| {
            ApiError::internal(format!("Import worker task failed unexpectedly: {e}"))
        })?;

        if let Some(err) = upload_err {
            return Err(err);
        }
        import_res
    };

    let summary = tokio::time::timeout(timeout, pipeline)
        .await
        .map_err(|_| ApiError::timeout("Import timed out"))??;

    let (ns, _) = split_namespace(&name);
    Ok((
        StatusCode::CREATED,
        Json(json!({ "name": name, "namespace": ns, "summary": summary })),
    ))
}

async fn default_export_qm(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    handle_export_qm(state, headers, DEFAULT_DB_NAME.to_string()).await
}

async fn handle_export_qm(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
) -> Result<Response, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_read(&name)?;
    let permit = state.acquire_permit().await?;
    let manager = Arc::clone(&state.db_manager);
    let name_for_lookup = name.clone();
    let db = tokio::task::spawn_blocking(move || manager.get(&name_for_lookup))
        .await
        .map_err(|e| ApiError::internal(format!("Task failed: {e}")))??;

    let cancel = Arc::new(AtomicBool::new(false));
    let body = spawn_qm_export_stream(db, state.config.max_timeout, cancel, permit);
    let (_, short) = split_namespace(&name);
    let mut resp = Response::new(body);
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    if let Ok(disp) = HeaderValue::from_str(&format!("attachment; filename=\"{short}.qm\"")) {
        resp.headers_mut().insert(CONTENT_DISPOSITION, disp);
    }
    Ok(resp)
}

async fn default_export_snapshot(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    handle_export_snapshot(state, headers, DEFAULT_DB_NAME.to_string()).await
}

async fn handle_export_snapshot(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
) -> Result<Response, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let permit = state.acquire_permit().await?;
    let manager = Arc::clone(&state.db_manager);
    let name_for_lookup = name.clone();
    let (db, graph_db_path) = tokio::task::spawn_blocking(move || {
        let db = manager.get(&name_for_lookup)?;
        if !db.config().read_only {
            db.flush()?;
        }
        let db_file = manager.db_file_for(&db);
        if !db_file.is_file() {
            return Err(ApiError::not_found(
                "DATABASE_NOT_FOUND",
                format!("Database file not found for '{name_for_lookup}'"),
            ));
        }
        Ok::<_, ApiError>((db, db_file))
    })
    .await
    .map_err(|e| ApiError::internal(format!("Task failed: {e}")))??;

    let cancel = Arc::new(AtomicBool::new(false));
    let body = spawn_snapshot_stream(db, graph_db_path, state.config.max_timeout, cancel, permit);
    let (_, short) = split_namespace(&name);
    let mut resp = Response::new(body);
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(disp) = HeaderValue::from_str(&format!("attachment; filename=\"{short}.db\"")) {
        resp.headers_mut().insert(CONTENT_DISPOSITION, disp);
    }
    Ok(resp)
}

async fn handle_restore_snapshot(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    body: Body,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    if state.db_manager.is_read_only() {
        return Err(ApiError::forbidden(
            "READ_ONLY",
            "Server is running in read-only mode",
        ));
    }
    if !state.db_manager.is_multi() {
        return Err(ApiError::bad_request(
            "SINGLE_DB_MODE",
            "Database lifecycle operations require multi-database (--data-dir) mode",
        ));
    }
    validate_db_name(&name)?;

    let _permit = state.acquire_permit().await?;
    let limit = state.config.max_upload_bytes;
    let timeout = state.config.max_timeout;
    let (tx, rx) = tokio::sync::mpsc::channel::<UploadMsg>(16);

    let manager = Arc::clone(&state.db_manager);
    let name_for_task = name.clone();
    let restore_task = tokio::task::spawn_blocking(move || {
        let mut reader = UploadChannelReader::new(rx);
        manager.restore_snapshot_from_reader(&name_for_task, &mut reader, limit as u64)?;
        Ok::<(), ApiError>(())
    });

    let pipeline = async move {
        let mut stream = body.into_data_stream();
        let mut total: usize = 0;
        let mut upload_err: Option<ApiError> = None;

        while let Some(chunk_res) = stream.next().await {
            match chunk_res {
                Ok(chunk) => {
                    total = total.saturating_add(chunk.len());
                    if limit > 0 && total > limit {
                        let msg = format!("Upload exceeds maximum limit of {limit} bytes");
                        let _ = tx.send(UploadMsg::Error(msg.clone())).await;
                        upload_err = Some(ApiError::payload_too_large(msg));
                        break;
                    }
                    if tx.send(UploadMsg::Chunk(chunk)).await.is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let msg = format!("Failed to read upload stream: {e}");
                    let _ = tx.send(UploadMsg::Error(msg.clone())).await;
                    upload_err = Some(ApiError::bad_request("UPLOAD_ERROR", msg));
                    break;
                }
            }
        }

        if upload_err.is_none() {
            let _ = tx.send(UploadMsg::Eof).await;
        }
        drop(tx);

        let restore_res = restore_task.await.map_err(|e| {
            ApiError::internal(format!("Snapshot restore worker failed unexpectedly: {e}"))
        })?;

        if let Some(err) = upload_err {
            return Err(err);
        }
        restore_res
    };

    tokio::time::timeout(timeout, pipeline)
        .await
        .map_err(|_| ApiError::timeout("Snapshot restore timed out"))??;

    let (ns, _) = split_namespace(&name);
    Ok((
        StatusCode::CREATED,
        Json(json!({ "name": name, "namespace": ns, "restored": true })),
    ))
}

async fn list_tokens(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<ListTokensResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    Ok(Json(ListTokensResponse {
        tokens: state.auth.list()?,
    }))
}

async fn mint_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<MintTokenRequest>,
) -> Result<(StatusCode, Json<MintTokenResponse>), ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let (metadata, token) = state.auth.mint(req.label, req.role, req.graphs)?;
    Ok((
        StatusCode::CREATED,
        Json(MintTokenResponse { metadata, token }),
    ))
}

async fn revoke_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<JsonValue>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let revoked = state.auth.revoke(&id)?;
    if !revoked {
        return Err(ApiError::not_found(
            "TOKEN_NOT_FOUND",
            format!("Token '{id}' does not exist"),
        ));
    }
    Ok(Json(json!({ "id": id, "revoked": true })))
}

// --- Per-Graph Handlers ---

async fn default_stats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<DatabaseStatsDto>, ApiError> {
    handle_stats(state, headers, DEFAULT_DB_NAME.to_string()).await
}

async fn handle_stats(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
) -> Result<Json<DatabaseStatsDto>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_read(&name)?;
    let manager = Arc::clone(&state.db_manager);
    let dto = run_blocking_with_timeout(&state, state.config.default_timeout, move |_, _| {
        let db = manager.get(&name)?;
        let stats = db.stats()?;
        Ok(DatabaseStatsDto::from(stats))
    })
    .await?;
    Ok(Json(dto))
}

async fn default_schema(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<SchemaSummaryDto>, ApiError> {
    handle_schema(state, headers, DEFAULT_DB_NAME.to_string()).await
}

async fn handle_schema(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
) -> Result<Json<SchemaSummaryDto>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_read(&name)?;
    let manager = Arc::clone(&state.db_manager);
    let dto = run_blocking_with_timeout(&state, state.config.default_timeout, move |_, _| {
        let db = manager.get(&name)?;
        let schema = db.schema_summary()?;
        Ok(SchemaSummaryDto::from(schema))
    })
    .await?;
    Ok(Json(dto))
}

/// Detects multi-graph MQL syntax (`USE`, `GRAPH { ... }`, `@graph`), enforces RBAC across every
/// referenced graph before opening any database, and builds an ephemeral [`GraphWorkspace`].
///
/// Returns `Ok(None)` for ordinary single-graph statements so single-graph routes keep their
/// zero-overhead fast path.
async fn prepare_multi_graph_workspace(
    state: &Arc<AppState>,
    identity: &AuthIdentity,
    default_db_name: &str,
    mql: &str,
    params: &Params,
    require_write: bool,
) -> Result<Option<(Arc<GraphWorkspace>, ScannedGraphs)>, ApiError> {
    if !query_uses_multi_graph_syntax(mql) {
        return Ok(None);
    }

    let scanned = scan_query_graphs(mql, params, Some(default_db_name))
        .map_err(|e| ApiError::bad_request("PARSE_ERROR", e))?;

    // Pre-execution RBAC: verify read permission on EVERY referenced graph and write permission
    // on the single write target (when executing a write statement).
    for g in &scanned.read_graphs {
        identity.require_read(g)?;
    }
    if require_write {
        if state.db_manager.is_read_only() {
            return Err(ApiError::forbidden(
                "READ_ONLY",
                "Server is running in read-only mode",
            ));
        }
        let write_target = scanned.write_graph.as_deref().ok_or_else(|| {
            ApiError::bad_request(
                "QUERY_EXECUTION",
                "Execute endpoint requires an update statement (INSERT/SET/REMOVE/DELETE/DDL)",
            )
        })?;
        identity.require_write(write_target)?;
    }

    let mut graph_names = scanned.read_graphs.clone();
    if let Some(ref wg) = scanned.write_graph
        && !graph_names.iter().any(|n| n == wg)
    {
        graph_names.push(wg.clone());
    }
    graph_names.sort();
    graph_names.dedup();

    let manager = Arc::clone(&state.db_manager);
    let default_owned = default_db_name.to_string();
    let ws = run_blocking_with_timeout(state, state.config.default_timeout, move |_, _| {
        let ws = GraphWorkspace::new();
        for g in &graph_names {
            let db = manager.get(g)?;
            ws.attach(g, db).map_err(|e| ApiError::from_db(e, false))?;
        }
        if graph_names.iter().any(|n| n == &default_owned) {
            ws.set_default(&default_owned)
                .map_err(|e| ApiError::from_db(e, false))?;
        }
        Ok(Arc::new(ws))
    })
    .await?;

    Ok(Some((ws, scanned)))
}

async fn default_query(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(opts): Query<PlainQueryParams>,
    body: Body,
) -> Result<Response, ApiError> {
    let req = parse_query_request(&headers, opts, body, state.config.max_json_body_bytes).await?;
    handle_query(state, headers, DEFAULT_DB_NAME.to_string(), req).await
}

async fn handle_query(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    req: QueryRequest,
) -> Result<Response, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    let resp_fmt = negotiate_query_format(&headers);
    let params = decode_params(req.params.as_ref())?;
    let timeout = state.effective_timeout(req.timeout_ms);
    let format = req.format;
    let batch_size = req.batch_size.unwrap_or(crate::DEFAULT_IPC_BATCH_SIZE);
    let mql = req.mql;

    if let Some((ws, _)) =
        prepare_multi_graph_workspace(&state, &identity, &name, &mql, &params, false).await?
    {
        if resp_fmt == QueryResponseFormat::Ipc {
            let bytes = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
                ws.query_ipc_with_params_and_cancel(&mql, &params, batch_size, cancel)
                    .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))
            })
            .await?;
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static(crate::IPC_MIME_TYPE));
            return Ok(resp);
        }

        let max_rows = state.config.max_result_rows;
        if resp_fmt == QueryResponseFormat::Csv {
            let csv = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
                let res = ws
                    .query_with_params_and_cancel(&mql, &params, cancel)
                    .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
                if let Some(limit) = max_rows
                    && res.len() > limit
                {
                    return Err(ApiError::payload_too_large(format!(
                        "Query result exceeded maximum limit of {limit} rows; add LIMIT or use /query/stream"
                    )));
                }
                let mut out = String::new();
                write_csv_row(&mut out, res.columns());
                for row in res.into_rows() {
                    let cells: Vec<String> = row.iter().map(format_csv_cell).collect();
                    write_csv_row(&mut out, &cells);
                }
                Ok(out)
            })
            .await?;
            let mut resp = (StatusCode::OK, csv).into_response();
            resp.headers_mut().insert(
                CONTENT_TYPE,
                HeaderValue::from_static("text/csv; charset=utf-8"),
            );
            return Ok(resp);
        }

        let resp = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
            let started = Instant::now();
            let res = ws
                .query_with_params_and_cancel(&mql, &params, cancel)
                .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
            if let Some(limit) = max_rows
                && res.len() > limit
            {
                return Err(ApiError::payload_too_large(format!(
                    "Query result exceeded maximum limit of {limit} rows; add LIMIT or use /query/stream"
                )));
            }
            let columns = res.columns().to_vec();
            let rows: Vec<Vec<JsonValue>> = res
                .into_rows()
                .into_iter()
                .map(|r| {
                    r.iter()
                        .map(|v| encode_resolved_value(v, format))
                        .collect()
                })
                .collect();
            Ok(QueryResponse {
                columns,
                rows,
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            })
        })
        .await?;
        return Ok(Json(resp).into_response());
    }

    identity.require_read(&name)?;
    let manager = Arc::clone(&state.db_manager);

    if resp_fmt == QueryResponseFormat::Ipc {
        let bytes = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
            let db = manager.get(&name)?;
            db.query_ipc_with_graph_name_and_cancel(&mql, &params, batch_size, Some(&name), cancel)
                .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))
        })
        .await?;

        let mut resp = (StatusCode::OK, bytes).into_response();
        resp.headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(crate::IPC_MIME_TYPE));
        return Ok(resp);
    }

    if resp_fmt == QueryResponseFormat::Csv {
        let max_rows = state.config.max_result_rows;
        let csv = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
            let db = manager.get(&name)?;
            let mut stream = db
                .query_stream_with_cancel(&mql, &params, Arc::clone(&cancel))
                .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;

            let mut out = String::new();
            write_csv_row(&mut out, stream.columns());
            let mut resolver = ValueResolver::new(db.catalog());
            for (row_count, row_res) in (&mut stream).enumerate() {
                if (row_count & 0xFF) == 0 && cancel.load(Ordering::Relaxed) {
                    return Err(if timed_out.load(Ordering::Relaxed) {
                        ApiError::timeout("Query timed out")
                    } else {
                        ApiError::cancelled("Query cancelled")
                    });
                }
                let row = row_res
                    .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
                if let Some(limit) = max_rows
                    && row_count >= limit
                {
                    return Err(ApiError::payload_too_large(format!(
                        "Query result exceeded maximum limit of {limit} rows; add LIMIT or use /query/stream"
                    )));
                }
                let resolved = resolver
                    .resolve_vec(row.into_values())
                    .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
                let cells: Vec<String> = resolved.iter().map(format_csv_cell).collect();
                write_csv_row(&mut out, &cells);
            }
            Ok(out)
        })
        .await?;

        let mut resp = (StatusCode::OK, csv).into_response();
        resp.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/csv; charset=utf-8"),
        );
        return Ok(resp);
    }

    let max_rows = state.config.max_result_rows;
    let resp = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
        let started = Instant::now();
        let db = manager.get(&name)?;
        let mut stream = db
            .query_stream_with_cancel(&mql, &params, Arc::clone(&cancel))
            .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;

        let columns = stream.columns().to_vec();
        let mut resolver = ValueResolver::new(db.catalog());
        let mut rows = Vec::new();
        for (idx, row_res) in (&mut stream).enumerate() {
            if (idx & 0xFF) == 0 && cancel.load(Ordering::Relaxed) {
                return Err(if timed_out.load(Ordering::Relaxed) {
                    ApiError::timeout("Query timed out")
                } else {
                    ApiError::cancelled("Query cancelled")
                });
            }
            let row =
                row_res.map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
            if let Some(limit) = max_rows
                && rows.len() >= limit
            {
                return Err(ApiError::payload_too_large(format!(
                    "Query result exceeded maximum limit of {limit} rows; add LIMIT or use /query/stream"
                )));
            }
            let resolved = resolver
                .resolve_vec(row.into_values())
                .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
            rows.push(
                resolved
                    .iter()
                    .map(|v| encode_resolved_value(v, format))
                    .collect(),
            );
        }
        Ok(QueryResponse {
            columns,
            rows,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    })
    .await?;

    Ok(Json(resp).into_response())
}

async fn default_query_stream(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(opts): Query<PlainQueryParams>,
    body: Body,
) -> Result<Response, ApiError> {
    let req =
        parse_stream_query_request(&headers, opts, body, state.config.max_json_body_bytes).await?;
    handle_query_stream(state, headers, DEFAULT_DB_NAME.to_string(), req).await
}

async fn handle_query_stream(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    req: StreamQueryRequest,
) -> Result<Response, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    let resp_fmt = negotiate_query_format(&headers);
    let params = decode_params(req.params.as_ref())?;
    let timeout = state.effective_timeout(req.timeout_ms);

    if let Some((ws, _)) =
        prepare_multi_graph_workspace(&state, &identity, &name, &req.mql, &params, false).await?
    {
        let permit = state.acquire_permit().await?;
        let cancel_token = state.new_cancel_token();
        let (body, content_type) = match resp_fmt {
            QueryResponseFormat::Ipc => (
                spawn_workspace_ipc_stream(
                    ws,
                    req.mql,
                    params,
                    req.batch_size,
                    timeout,
                    cancel_token,
                    permit,
                ),
                HeaderValue::from_static(crate::IPC_MIME_TYPE),
            ),
            QueryResponseFormat::Csv => (
                spawn_workspace_csv_stream(
                    ws,
                    req.mql,
                    params,
                    req.batch_size,
                    timeout,
                    cancel_token,
                    permit,
                ),
                HeaderValue::from_static("text/csv; charset=utf-8"),
            ),
            QueryResponseFormat::Json => (
                spawn_workspace_ndjson_stream(
                    ws,
                    req.mql,
                    params,
                    req.format,
                    req.batch_size,
                    timeout,
                    cancel_token,
                    permit,
                ),
                HeaderValue::from_static("application/x-ndjson"),
            ),
        };
        let mut resp = Response::new(body);
        resp.headers_mut().insert(CONTENT_TYPE, content_type);
        return Ok(resp);
    }

    identity.require_read(&name)?;

    // Resolve the database handle up front so 404/validation errors return proper HTTP status codes
    // before streaming headers are committed.
    let manager = Arc::clone(&state.db_manager);
    let lookup_name = name.clone();
    let db = run_blocking_with_timeout(&state, state.config.default_timeout, move |_, _| {
        manager.get(&lookup_name)
    })
    .await?;

    let permit = state.acquire_permit().await?;
    let cancel_token = state.new_cancel_token();
    let (body, content_type) = match resp_fmt {
        QueryResponseFormat::Ipc => (
            spawn_ipc_query_stream(
                db,
                name,
                req.mql,
                params,
                req.batch_size,
                timeout,
                cancel_token,
                permit,
            ),
            HeaderValue::from_static(crate::IPC_MIME_TYPE),
        ),
        QueryResponseFormat::Csv => (
            spawn_csv_query_stream(
                db,
                req.mql,
                params,
                req.batch_size,
                timeout,
                cancel_token,
                permit,
            ),
            HeaderValue::from_static("text/csv; charset=utf-8"),
        ),
        QueryResponseFormat::Json => (
            spawn_ndjson_query_stream(
                db,
                req.mql,
                params,
                req.format,
                req.batch_size,
                timeout,
                cancel_token,
                permit,
            ),
            HeaderValue::from_static("application/x-ndjson"),
        ),
    };

    let mut resp = Response::new(body);
    resp.headers_mut().insert(CONTENT_TYPE, content_type);
    Ok(resp)
}

async fn default_execute(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(opts): Query<PlainQueryParams>,
    body: Body,
) -> Result<Json<ExecuteResponse>, ApiError> {
    let req = parse_execute_request(&headers, opts, body, state.config.max_json_body_bytes).await?;
    handle_execute(state, headers, DEFAULT_DB_NAME.to_string(), req).await
}

async fn handle_execute(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    req: ExecuteRequest,
) -> Result<Json<ExecuteResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    let params = decode_params(req.params.as_ref())?;
    let timeout = state.effective_timeout(req.timeout_ms);
    let mql = req.mql;

    if let Some((ws, scanned)) =
        prepare_multi_graph_workspace(&state, &identity, &name, &mql, &params, true).await?
    {
        let write_target = scanned.write_graph.unwrap_or_else(|| name.clone());
        let manager = Arc::clone(&state.db_manager);
        let resp = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
            let started = Instant::now();
            let summary = ws
                .execute_with_params_and_cancel(&mql, &params, cancel)
                .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
            manager.notify_write(&write_target)?;
            Ok(ExecuteResponse {
                summary: MutationSummaryDto::from(summary),
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            })
        })
        .await?;
        return Ok(Json(resp));
    }

    identity.require_write(&name)?;
    if state.db_manager.is_read_only() {
        return Err(ApiError::forbidden(
            "READ_ONLY",
            "Server is running in read-only mode",
        ));
    }
    let manager = Arc::clone(&state.db_manager);

    let resp = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
        let started = Instant::now();
        let db = manager.get(&name)?;
        let summary = db
            .execute_with_cancel(&mql, &params, cancel)
            .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
        manager.notify_write(&name)?;
        Ok(ExecuteResponse {
            summary: MutationSummaryDto::from(summary),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    })
    .await?;

    Ok(Json(resp))
}

async fn default_run(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(opts): Query<PlainQueryParams>,
    body: Body,
) -> Result<Response, ApiError> {
    let req =
        parse_stream_query_request(&headers, opts, body, state.config.max_json_body_bytes).await?;
    handle_run(state, headers, DEFAULT_DB_NAME.to_string(), req).await
}

/// Runs any statement, for clients that don't know what it is (such as a query editor).
///
/// Rows are answered like `/query/stream`, in the format the `Accept` header asks for. An update or
/// an `EXPLAIN` is answered in JSON, with a `kind`. The statement needs the same role as at its own
/// endpoint.
async fn handle_run(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    req: StreamQueryRequest,
) -> Result<Response, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    let params = decode_params(req.params.as_ref())?;
    let kind = if query_uses_multi_graph_syntax(&req.mql) {
        let tokens = Lexer::new(&req.mql)
            .tokenize()
            .map_err(|e| ApiError::bad_request("PARSE_ERROR", e))?;
        if matches!(
            tokens.first().map(|t| &t.kind),
            Some(TokenKind::Ident(s)) if s.eq_ignore_ascii_case("EXPLAIN")
        ) {
            StatementKind::Explain
        } else {
            let scanned = scan_query_graphs(&req.mql, &params, Some(&name))
                .map_err(|e| ApiError::bad_request("PARSE_ERROR", e))?;
            if scanned.write_graph.is_some() {
                StatementKind::Update
            } else {
                StatementKind::Query
            }
        }
    } else {
        identity.require_read(&name)?;
        let manager = Arc::clone(&state.db_manager);
        let (mql, db_name) = (req.mql.clone(), name.clone());
        let timeout = state.effective_timeout(req.timeout_ms);
        run_blocking_with_timeout(&state, timeout, move |_, _| {
            Ok(manager.get(&db_name)?.statement_kind(&mql, &params)?)
        })
        .await?
    };

    match kind {
        StatementKind::Query => handle_query_stream(state, headers, name, req).await,
        StatementKind::Update => {
            let req = ExecuteRequest {
                mql: req.mql,
                params: req.params,
                timeout_ms: req.timeout_ms,
            };
            let Json(done) = handle_execute(state, headers, name, req).await?;
            Ok(Json(json!({
                "kind": "update",
                "summary": done.summary,
                "elapsed_ms": done.elapsed_ms,
            }))
            .into_response())
        }
        StatementKind::Explain => {
            let req = ExplainRequest {
                mql: req.mql,
                params: req.params,
                analyze: false, // `EXPLAIN ANALYZE` says so itself
                timeout_ms: req.timeout_ms,
            };
            let Json(done) = handle_explain(state, headers, name, req).await?;
            Ok(Json(json!({
                "kind": "explain",
                "text": done.text,
                "report": done.report,
            }))
            .into_response())
        }
    }
}

async fn default_tx(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<TxRequest>,
) -> Result<Json<TxResponse>, ApiError> {
    handle_tx(state, headers, DEFAULT_DB_NAME.to_string(), req).await
}

async fn handle_tx(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    req: TxRequest,
) -> Result<Json<TxResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_write(&name)?;
    if state.db_manager.is_read_only() {
        return Err(ApiError::forbidden(
            "READ_ONLY",
            "Server is running in read-only mode",
        ));
    }

    let mut prepared = Vec::with_capacity(req.statements.len());
    for stmt in req.statements {
        let params = decode_params(stmt.params.as_ref())?;
        prepared.push((stmt.mode, stmt.mql, params));
    }

    let timeout = state.effective_timeout(req.timeout_ms);
    let format = req.format;
    let manager = Arc::clone(&state.db_manager);

    let resp = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
        let started = Instant::now();
        let db = manager.get(&name)?;
        let mut tx = db
            .begin_write()
            .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;

        let mut results = Vec::with_capacity(prepared.len());
        for (mode, mql, params) in prepared {
            if cancel.load(Ordering::Relaxed) {
                let err = if timed_out.load(Ordering::Relaxed) {
                    ApiError::timeout("Transaction timed out")
                } else {
                    ApiError::cancelled("Transaction cancelled")
                };
                // Dropping `tx` without commit rolls back atomically.
                return Err(err);
            }
            match mode {
                TxStatementMode::Execute => {
                    let summary = tx
                        .execute_with_cancel(&mql, &params, Arc::clone(&cancel))
                        .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
                    results.push(TxStatementResult::Execute {
                        summary: MutationSummaryDto::from(summary),
                    });
                }
                TxStatementMode::Query => {
                    let res = tx
                        .query_with_params(&mql, &params)
                        .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
                    let columns = res.columns().to_vec();
                    let mut resolver = ValueResolver::new(db.catalog());
                    let mut rows = Vec::with_capacity(res.len());
                    for row in res.into_rows() {
                        let resolved = resolver
                            .resolve_vec(row.into_values())
                            .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
                        rows.push(
                            resolved
                                .iter()
                                .map(|v| encode_resolved_value(v, format))
                                .collect(),
                        );
                    }
                    results.push(TxStatementResult::Query { columns, rows });
                }
            }
        }

        tx.commit()
            .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
        manager.notify_write(&name)?;

        Ok(TxResponse {
            results,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    })
    .await?;

    Ok(Json(resp))
}

async fn default_explain(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(opts): Query<PlainQueryParams>,
    body: Body,
) -> Result<Json<ExplainResponse>, ApiError> {
    let req = parse_explain_request(&headers, opts, body, state.config.max_json_body_bytes).await?;
    handle_explain(state, headers, DEFAULT_DB_NAME.to_string(), req).await
}

async fn handle_explain(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    req: ExplainRequest,
) -> Result<Json<ExplainResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    let params = decode_params(req.params.as_ref())?;
    let timeout = state.effective_timeout(req.timeout_ms);
    let mql = req.mql;
    let analyze = req.analyze;

    if let Some((ws, _)) =
        prepare_multi_graph_workspace(&state, &identity, &name, &mql, &params, false).await?
    {
        let report_dto = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
            let report = ws
                .explain_with_params_and_cancel(&mql, &params, analyze, cancel)
                .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
            Ok(ExplainReportDto::from(report))
        })
        .await?;
        return Ok(Json(ExplainResponse {
            text: report_dto.text.clone(),
            report: report_dto,
        }));
    }

    identity.require_read(&name)?;
    let manager = Arc::clone(&state.db_manager);

    let report_dto = run_blocking_with_timeout(&state, timeout, move |_, timed_out| {
        let db = manager.get(&name)?;
        let report = db
            .explain_with_params(&mql, &params, analyze)
            .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
        Ok(ExplainReportDto::from(report))
    })
    .await?;

    Ok(Json(ExplainResponse {
        text: report_dto.text.clone(),
        report: report_dto,
    }))
}

async fn default_flush(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<JsonValue>, ApiError> {
    handle_flush(state, headers, DEFAULT_DB_NAME.to_string()).await
}

async fn handle_flush(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
) -> Result<Json<JsonValue>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_write(&name)?;
    if state.db_manager.is_read_only() {
        return Err(ApiError::forbidden(
            "READ_ONLY",
            "Server is running in read-only mode",
        ));
    }
    let manager = Arc::clone(&state.db_manager);
    run_blocking_with_timeout(&state, state.config.default_timeout, move |_, _| {
        let db = manager.get(&name)?;
        db.flush()?;
        manager.sync_graph(&name)?;
        Ok(())
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

async fn default_check_integrity(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<JsonValue>, ApiError> {
    handle_check_integrity(state, headers, DEFAULT_DB_NAME.to_string()).await
}

async fn handle_check_integrity(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
) -> Result<Json<JsonValue>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let manager = Arc::clone(&state.db_manager);
    let problems = run_blocking_with_timeout(&state, state.config.max_timeout, move |_, _| {
        let db = manager.get(&name)?;
        Ok(db.check_integrity()?)
    })
    .await?;
    let ok = problems.is_empty();
    Ok(Json(json!({ "ok": ok, "problems": problems })))
}

// --- MCP Streamable HTTP transport (`mcp` feature) ---

#[cfg(feature = "mcp")]
fn new_session_id() -> String {
    let mut bytes = [0u8; 16];
    let _ = getrandom::fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(feature = "mcp")]
async fn mcp_endpoint(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<JsonValue>,
) -> Result<Response, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    let permit = state.acquire_permit().await?;
    let manager = Arc::clone(&state.db_manager);
    let allow_writes = state.config.mcp_allow_writes;
    let default_timeout = state.config.default_timeout;
    let max_timeout = state.config.max_timeout;
    let max_result_rows = state.config.effective_mcp_max_result_rows();
    let is_initialize = body.get("method").and_then(JsonValue::as_str) == Some("initialize");

    let resp = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let server =
            super::mcp::McpServer::new(manager, allow_writes, default_timeout, max_timeout)
                .with_max_result_rows(max_result_rows);
        server.handle(&body, &identity)
    })
    .await
    .map_err(|e| ApiError::internal(format!("MCP task failed: {e}")))?;

    match resp {
        Some(value) => {
            let mut response = Json(value).into_response();
            if is_initialize && let Ok(h) = HeaderValue::from_str(&new_session_id()) {
                response.headers_mut().insert("Mcp-Session-Id", h);
            }
            Ok(response)
        }
        None => Ok(StatusCode::ACCEPTED.into_response()),
    }
}
