use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, ORIGIN,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue, json};
use tucodb::ValueResolver;

use crate::auth::{AuthIdentity, TokenMetadata, TokenRole, extract_bearer};
use crate::codec::{
    DatabaseStatsDto, ExplainReportDto, ImportSummaryDto, MutationSummaryDto, OutputFormat,
    SchemaSummaryDto, decode_params, encode_resolved_value,
};
use crate::db_manager::{DEFAULT_DB_NAME, DatabaseEntry};
use crate::error::ApiError;
use crate::snapshot::export_snapshot_tar;
use crate::state::AppState;
use crate::stream::spawn_ndjson_query_stream;

const PROTOCOL_VERSION: u32 = 1;
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Builds the complete `/v1` Axum router.
pub fn build_router(state: Arc<AppState>) -> Router {
    let upload_limit = state.config.max_upload_bytes;
    let json_limit = state.config.max_json_body_bytes;

    let upload_routes = Router::new()
        .route("/v1/dbs/{name}/import", post(import_database))
        .route(
            "/v1/dbs/{name}/snapshot",
            get(export_snapshot).post(restore_snapshot),
        )
        .layer(DefaultBodyLimit::max(upload_limit));

    let api_routes = Router::new()
        .route("/v1/health", get(health))
        .route("/v1/dbs", get(list_databases).post(create_database))
        .route("/v1/dbs/{name}", delete(delete_database))
        .route("/v1/tokens", get(list_tokens).post(mint_token))
        .route("/v1/tokens/{id}", delete(revoke_token))
        // Per-graph routes
        .route("/v1/dbs/{name}/stats", get(db_stats))
        .route("/v1/dbs/{name}/schema", get(db_schema))
        .route("/v1/dbs/{name}/query", post(db_query))
        .route("/v1/dbs/{name}/query/stream", post(db_query_stream))
        .route("/v1/dbs/{name}/execute", post(db_execute))
        .route("/v1/dbs/{name}/tx", post(db_tx))
        .route("/v1/dbs/{name}/explain", post(db_explain))
        .route("/v1/dbs/{name}/flush", post(db_flush))
        .route("/v1/dbs/{name}/check-integrity", post(db_check_integrity))
        // Single-graph shorthand aliases (bound to `default`)
        .route("/v1/stats", get(default_stats))
        .route("/v1/schema", get(default_schema))
        .route("/v1/query", post(default_query))
        .route("/v1/query/stream", post(default_query_stream))
        .route("/v1/execute", post(default_execute))
        .route("/v1/tx", post(default_tx))
        .route("/v1/explain", post(default_explain))
        .route("/v1/flush", post(default_flush))
        .route("/v1/check-integrity", post(default_check_integrity))
        .layer(DefaultBodyLimit::max(json_limit));

    let router = Router::new().merge(api_routes).merge(upload_routes);
    #[cfg(feature = "ui")]
    let router = if state.config.serve_ui {
        router.merge(crate::ui::router())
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
            HeaderValue::from_static("Authorization, Content-Type"),
        );
    }
}

fn authenticate_headers(state: &AppState, headers: &HeaderMap) -> Result<AuthIdentity, ApiError> {
    let auth_header = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok());
    state.tokens.authenticate(extract_bearer(auth_header))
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
}

#[derive(Serialize)]
struct ListDatabasesResponse {
    databases: Vec<DatabaseEntry>,
}

#[derive(Deserialize)]
struct CreateDatabaseRequest {
    name: String,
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

#[derive(Deserialize)]
struct QueryRequest {
    mql: String,
    #[serde(default)]
    params: Option<Map<String, JsonValue>>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    format: OutputFormat,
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

// --- Server & Admin Handlers ---

async fn health(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: SERVER_VERSION,
        protocol: PROTOCOL_VERSION,
        mode: state.db_manager.mode_name(),
        read_only: state.db_manager.is_read_only(),
        auth_enabled: state.tokens.is_auth_enabled(),
    })
}

async fn list_databases(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<ListDatabasesResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    let all = state.db_manager.list()?;
    let databases = all
        .into_iter()
        .filter(|entry| identity.can_read_graph(&entry.name))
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
    let manager = Arc::clone(&state.db_manager);
    let name = req.name;
    let name_for_task = name.clone();
    run_blocking_with_timeout(&state, state.config.default_timeout, move |_, _| {
        manager.create(&name_for_task)?;
        Ok(())
    })
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "name": name, "created": true })),
    ))
}

async fn delete_database(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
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

async fn import_database(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let manager = Arc::clone(&state.db_manager);
    let name_for_task = name.clone();
    let payload = body.to_vec();
    let summary = run_blocking_with_timeout(&state, state.config.max_timeout, move |_, _| {
        let s = manager.import_qm(&name_for_task, payload)?;
        Ok(ImportSummaryDto::from(s))
    })
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "name": name, "summary": summary })),
    ))
}

async fn export_snapshot(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let manager = Arc::clone(&state.db_manager);
    let tar_bytes = run_blocking_with_timeout(&state, state.config.max_timeout, move |_, _| {
        let db = manager.get(&name)?;
        let graph_dir = manager.graph_dir_for(&db);
        export_snapshot_tar(&db, &graph_dir)
    })
    .await?;

    let mut resp = (StatusCode::OK, tar_bytes).into_response();
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/x-tar"));
    Ok(resp)
}

async fn restore_snapshot(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let manager = Arc::clone(&state.db_manager);
    let name_for_task = name.clone();
    run_blocking_with_timeout(&state, state.config.max_timeout, move |_, _| {
        manager.restore_snapshot(&name_for_task, &body)?;
        Ok(())
    })
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "name": name, "restored": true })),
    ))
}

async fn list_tokens(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<ListTokensResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    Ok(Json(ListTokensResponse {
        tokens: state.tokens.list(),
    }))
}

async fn mint_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<MintTokenRequest>,
) -> Result<(StatusCode, Json<MintTokenResponse>), ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_admin()?;
    let (metadata, token) = state.tokens.mint(req.label, req.role, req.graphs)?;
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
    let revoked = state.tokens.revoke(&id)?;
    if !revoked {
        return Err(ApiError::not_found(
            "TOKEN_NOT_FOUND",
            format!("Token '{id}' does not exist"),
        ));
    }
    Ok(Json(json!({ "id": id, "revoked": true })))
}

// --- Per-Graph Handlers ---

async fn db_stats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<DatabaseStatsDto>, ApiError> {
    handle_stats(state, headers, name).await
}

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

async fn db_schema(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<SchemaSummaryDto>, ApiError> {
    handle_schema(state, headers, name).await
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

async fn db_query(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<QueryRequest>,
) -> Result<Json<QueryResponse>, ApiError> {
    handle_query(state, headers, name, req).await
}

async fn default_query(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<QueryRequest>,
) -> Result<Json<QueryResponse>, ApiError> {
    handle_query(state, headers, DEFAULT_DB_NAME.to_string(), req).await
}

async fn handle_query(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    req: QueryRequest,
) -> Result<Json<QueryResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_read(&name)?;
    let params = decode_params(req.params.as_ref())?;
    let timeout = state.effective_timeout(req.timeout_ms);
    let format = req.format;
    let mql = req.mql;
    let manager = Arc::clone(&state.db_manager);

    let resp = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
        let started = Instant::now();
        let db = manager.get(&name)?;
        let result = db
            .query_with_cancel(&mql, &params, Arc::clone(&cancel))
            .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;

        let columns = result.columns().to_vec();
        let mut resolver = ValueResolver::new(db.catalog());
        let mut rows = Vec::with_capacity(result.len());
        for (idx, row) in result.into_rows().into_iter().enumerate() {
            if (idx & 0xFF) == 0 && cancel.load(Ordering::Relaxed) {
                return Err(if timed_out.load(Ordering::Relaxed) {
                    ApiError::timeout("Query timed out")
                } else {
                    ApiError::cancelled("Query cancelled")
                });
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

    Ok(Json(resp))
}

async fn db_query_stream(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<StreamQueryRequest>,
) -> Result<Response, ApiError> {
    handle_query_stream(state, headers, name, req).await
}

async fn default_query_stream(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<StreamQueryRequest>,
) -> Result<Response, ApiError> {
    handle_query_stream(state, headers, DEFAULT_DB_NAME.to_string(), req).await
}

async fn handle_query_stream(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    req: StreamQueryRequest,
) -> Result<Response, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_read(&name)?;
    let params = decode_params(req.params.as_ref())?;
    let timeout = state.effective_timeout(req.timeout_ms);

    // Resolve the database handle up front so 404/validation errors return proper HTTP status codes
    // before streaming headers are committed.
    let manager = Arc::clone(&state.db_manager);
    let db = run_blocking_with_timeout(&state, state.config.default_timeout, move |_, _| {
        manager.get(&name)
    })
    .await?;

    let permit = state.acquire_permit().await?;
    let cancel_token = state.new_cancel_token();
    let body = spawn_ndjson_query_stream(
        db,
        req.mql,
        params,
        req.format,
        req.batch_size,
        timeout,
        cancel_token,
        permit,
    );

    let mut resp = Response::new(body);
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    Ok(resp)
}

async fn db_execute(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<ExecuteRequest>,
) -> Result<Json<ExecuteResponse>, ApiError> {
    handle_execute(state, headers, name, req).await
}

async fn default_execute(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ExecuteRequest>,
) -> Result<Json<ExecuteResponse>, ApiError> {
    handle_execute(state, headers, DEFAULT_DB_NAME.to_string(), req).await
}

async fn handle_execute(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    req: ExecuteRequest,
) -> Result<Json<ExecuteResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_write(&name)?;
    if state.db_manager.is_read_only() {
        return Err(ApiError::forbidden(
            "READ_ONLY",
            "Server is running in read-only mode",
        ));
    }
    let params = decode_params(req.params.as_ref())?;
    let timeout = state.effective_timeout(req.timeout_ms);
    let mql = req.mql;
    let manager = Arc::clone(&state.db_manager);

    let resp = run_blocking_with_timeout(&state, timeout, move |cancel, timed_out| {
        let started = Instant::now();
        let db = manager.get(&name)?;
        let summary = db
            .execute_with_cancel(&mql, &params, cancel)
            .map_err(|e| ApiError::from_db(e, timed_out.load(Ordering::Relaxed)))?;
        Ok(ExecuteResponse {
            summary: MutationSummaryDto::from(summary),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    })
    .await?;

    Ok(Json(resp))
}

async fn db_tx(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<TxRequest>,
) -> Result<Json<TxResponse>, ApiError> {
    handle_tx(state, headers, name, req).await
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

        Ok(TxResponse {
            results,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    })
    .await?;

    Ok(Json(resp))
}

async fn db_explain(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<ExplainRequest>,
) -> Result<Json<ExplainResponse>, ApiError> {
    handle_explain(state, headers, name, req).await
}

async fn default_explain(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ExplainRequest>,
) -> Result<Json<ExplainResponse>, ApiError> {
    handle_explain(state, headers, DEFAULT_DB_NAME.to_string(), req).await
}

async fn handle_explain(
    state: Arc<AppState>,
    headers: HeaderMap,
    name: String,
    req: ExplainRequest,
) -> Result<Json<ExplainResponse>, ApiError> {
    let identity = authenticate_headers(&state, &headers)?;
    identity.require_read(&name)?;
    let params = decode_params(req.params.as_ref())?;
    let timeout = state.effective_timeout(req.timeout_ms);
    let mql = req.mql;
    let analyze = req.analyze;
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

async fn db_flush(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<JsonValue>, ApiError> {
    handle_flush(state, headers, name).await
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
        Ok(())
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

async fn db_check_integrity(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<JsonValue>, ApiError> {
    handle_check_integrity(state, headers, name).await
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
    let is_initialize = body.get("method").and_then(JsonValue::as_str) == Some("initialize");

    let resp = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let server =
            crate::mcp::McpServer::new(manager, allow_writes, default_timeout, max_timeout);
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
