//! Built-in Model Context Protocol (MCP) adapter (compiled only with the `mcp` feature).
//!
//! A thin JSON-RPC 2.0 layer exposing TucoDB tools (`list_databases`, `get_schema`, `query`,
//! `explain`, `bm25_search`, `hybrid_search`, and a gated `execute`) for GraphRAG / AI-agent
//! workflows. Read-only by default; `execute` is exposed only when `allow_writes` is set.
//!
//! Two transports share [`McpServer::handle`]: stdio (`tucodb mcp <db_file>`) and Streamable HTTP
//! (`POST /mcp` on `tucodb serve`, using scoped bearer tokens).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::{Params, ValueResolver};
use serde_json::{Map, Value as JsonValue, json};

use super::auth::AuthIdentity;
use super::codec::{OutputFormat, SchemaSummaryDto, decode_params, encode_resolved_value};
use super::db_manager::{DEFAULT_DB_NAME, DatabaseManager};

const SUPPORTED_PROTOCOLS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
const LATEST_PROTOCOL: &str = "2025-06-18";
const SERVER_NAME: &str = "tucodb-mcp";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Watchdog that flips a cancel token after a timeout and exits early when dropped.
struct TimeoutGuard {
    done: Arc<(Mutex<bool>, Condvar)>,
    timed_out: Arc<AtomicBool>,
}

impl TimeoutGuard {
    fn start(timeout: Duration, cancel: Arc<AtomicBool>) -> Self {
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let timed_out = Arc::new(AtomicBool::new(false));
        let d2 = Arc::clone(&done);
        let t2 = Arc::clone(&timed_out);
        let c2 = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let (lock, cvar) = &*d2;
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let (guard, res) = cvar
                .wait_timeout_while(guard, timeout, |d| !*d)
                .unwrap_or_else(|e| e.into_inner());
            if !*guard && res.timed_out() {
                t2.store(true, Ordering::Relaxed);
                c2.store(true, Ordering::Relaxed);
            }
        });
        Self { done, timed_out }
    }
}

impl Drop for TimeoutGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.done;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cvar.notify_one();
    }
}

/// Shared MCP tool server backing both transports.
pub struct McpServer {
    manager: Arc<DatabaseManager>,
    allow_writes: bool,
    default_timeout: Duration,
    max_timeout: Duration,
    max_result_rows: Option<usize>,
}

impl McpServer {
    pub fn new(
        manager: Arc<DatabaseManager>,
        allow_writes: bool,
        default_timeout: Duration,
        max_timeout: Duration,
    ) -> Self {
        Self {
            manager,
            allow_writes,
            default_timeout,
            max_timeout,
            max_result_rows: None,
        }
    }

    /// Configures an optional streaming row cap on `query` / search tool results. When a query
    /// yields more than `max_rows` rows, streaming stops immediately and `"truncated": true` is
    /// included in the returned JSON payload.
    pub fn with_max_result_rows(mut self, max_rows: Option<usize>) -> Self {
        self.max_result_rows = max_rows.map(|n| n.max(1));
        self
    }

    fn effective_timeout(&self, requested_ms: Option<u64>) -> Duration {
        let raw = requested_ms
            .map(Duration::from_millis)
            .unwrap_or(self.default_timeout);
        raw.clamp(Duration::from_millis(1), self.max_timeout)
    }

    /// Handles one JSON-RPC message. Returns the response, or `None` for notifications.
    /// Blocking: callers on an async runtime must offload to `spawn_blocking`.
    pub fn handle(&self, msg: &JsonValue, identity: &AuthIdentity) -> Option<JsonValue> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(JsonValue::as_str);

        let Some(method) = method else {
            // A response to a server-initiated request, or malformed; nothing to answer.
            return None;
        };

        if method.starts_with("notifications/") {
            return None;
        }

        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.tools_list() })),
            "tools/call" => self.tools_call(&params, identity),
            other => Err(rpc_error(-32601, format!("Method not found: {other}"))),
        };

        let id = id?;
        Some(match result {
            Ok(value) => json!({ "jsonrpc": "2.0", "id": id, "result": value }),
            Err(err) => json!({ "jsonrpc": "2.0", "id": id, "error": err }),
        })
    }

    fn initialize(&self, params: &JsonValue) -> JsonValue {
        let requested = params
            .get("protocolVersion")
            .and_then(JsonValue::as_str)
            .unwrap_or(LATEST_PROTOCOL);
        let version = if SUPPORTED_PROTOCOLS.contains(&requested) {
            requested
        } else {
            LATEST_PROTOCOL
        };
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
        })
    }

    fn tools_list(&self) -> JsonValue {
        let mut tools = vec![
            tool(
                "list_databases",
                "List the graphs managed by this server and their load/read-only status.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            tool(
                "get_schema",
                "Return labels, property keys, tensor properties, and secondary indexes of a graph.",
                json!({
                    "type": "object",
                    "properties": { "database": { "type": "string", "description": "Graph name (default: 'default')." } },
                    "additionalProperties": false
                }),
            ),
            tool(
                "query",
                "Run a read-only MQL query and return columns and rows (plain JSON values).",
                json!({
                    "type": "object",
                    "properties": {
                        "mql": { "type": "string", "description": "MQL read query." },
                        "database": { "type": "string" },
                        "params": { "type": "object", "description": "Bound $param values." },
                        "timeout_ms": { "type": "integer", "minimum": 1 }
                    },
                    "required": ["mql"],
                    "additionalProperties": false
                }),
            ),
            tool(
                "explain",
                "Return the EXPLAIN (or EXPLAIN ANALYZE) plan for an MQL query.",
                json!({
                    "type": "object",
                    "properties": {
                        "mql": { "type": "string" },
                        "database": { "type": "string" },
                        "analyze": { "type": "boolean" }
                    },
                    "required": ["mql"],
                    "additionalProperties": false
                }),
            ),
            tool(
                "bm25_search",
                "Ranked full-text BM25 search over a sparse index. Returns matching objects and scores.",
                json!({
                    "type": "object",
                    "properties": {
                        "index": { "type": "string", "description": "BM25 index name." },
                        "query": { "type": "string", "description": "Search text." },
                        "limit": { "type": "integer", "minimum": 1 },
                        "label": { "type": "string", "description": "Optional node label filter." },
                        "database": { "type": "string" }
                    },
                    "required": ["index", "query"],
                    "additionalProperties": false
                }),
            ),
            tool(
                "hybrid_search",
                "Hybrid lexical + vector search fusing BM25 and dense nearest-neighbor results.",
                json!({
                    "type": "object",
                    "properties": {
                        "sparse_index": { "type": "string" },
                        "sparse_query": { "type": "string" },
                        "dense_property": { "type": "string", "description": "Tensor property name." },
                        "dense_query": { "type": "array", "items": { "type": "number" }, "description": "Query embedding." },
                        "dense_metric": { "type": "string", "enum": ["cosine", "l2", "l1", "dot"] },
                        "fusion": { "type": "string", "enum": ["rrf", "linear", "dbsf"] },
                        "limit": { "type": "integer", "minimum": 1 },
                        "label": { "type": "string" },
                        "database": { "type": "string" }
                    },
                    "required": ["sparse_index", "sparse_query", "dense_property", "dense_query"],
                    "additionalProperties": false
                }),
            ),
        ];
        if self.allow_writes {
            tools.push(tool(
                "execute",
                "Run an MQL mutation (INSERT/SET/REMOVE/DELETE/CREATE INDEX) in an auto-committed transaction.",
                json!({
                    "type": "object",
                    "properties": {
                        "mql": { "type": "string" },
                        "database": { "type": "string" },
                        "params": { "type": "object" },
                        "timeout_ms": { "type": "integer", "minimum": 1 }
                    },
                    "required": ["mql"],
                    "additionalProperties": false
                }),
            ));
        }
        JsonValue::Array(tools)
    }

    fn tools_call(
        &self,
        params: &JsonValue,
        identity: &AuthIdentity,
    ) -> Result<JsonValue, JsonValue> {
        let name = params
            .get("name")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| rpc_error(-32602, "tools/call requires 'name'"))?;
        let empty = Map::new();
        let args = params
            .get("arguments")
            .and_then(JsonValue::as_object)
            .unwrap_or(&empty);

        match self.call_tool(name, args, identity) {
            Ok(text) => {
                Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": false }))
            }
            Err(message) => {
                Ok(json!({ "content": [{ "type": "text", "text": message }], "isError": true }))
            }
        }
    }

    fn call_tool(
        &self,
        name: &str,
        args: &Map<String, JsonValue>,
        identity: &AuthIdentity,
    ) -> Result<String, String> {
        let db_name = args
            .get("database")
            .and_then(JsonValue::as_str)
            .unwrap_or(DEFAULT_DB_NAME);

        match name {
            "list_databases" => {
                let prefix_hint = identity.list_prefix_hint();
                let entries: Vec<_> = self
                    .manager
                    .list_with_prefix(prefix_hint.as_deref())
                    .map_err(|e| e.message)?
                    .into_iter()
                    .filter(|e| identity.can_read_graph(&e.name))
                    .collect();
                serde_json::to_string_pretty(&entries).map_err(|e| e.to_string())
            }
            "get_schema" => {
                self.require_read(identity, db_name)?;
                let db = self.manager.get(db_name).map_err(|e| e.message)?;
                let schema = db.schema_summary().map_err(|e| e.to_string())?;
                serde_json::to_string_pretty(&SchemaSummaryDto::from(schema))
                    .map_err(|e| e.to_string())
            }
            "query" => {
                self.require_read(identity, db_name)?;
                let mql = require_str(args, "mql")?;
                let params = decode_params(args.get("params").and_then(JsonValue::as_object))
                    .map_err(|e| e.message)?;
                let timeout =
                    self.effective_timeout(args.get("timeout_ms").and_then(JsonValue::as_u64));
                let db = self.manager.get(db_name).map_err(|e| e.message)?;
                let output = run_query(&db, mql, &params, timeout, self.max_result_rows)?;
                let payload = if output.truncated {
                    json!({ "columns": output.columns, "rows": output.rows, "truncated": true })
                } else {
                    json!({ "columns": output.columns, "rows": output.rows })
                };
                serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())
            }
            "explain" => {
                self.require_read(identity, db_name)?;
                let mql = require_str(args, "mql")?;
                let params = decode_params(args.get("params").and_then(JsonValue::as_object))
                    .map_err(|e| e.message)?;
                let analyze = args
                    .get("analyze")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let db = self.manager.get(db_name).map_err(|e| e.message)?;
                let report = db
                    .explain_with_params(mql, &params, analyze)
                    .map_err(|e| e.to_string())?;
                Ok(report.to_string())
            }
            "bm25_search" => {
                self.require_read(identity, db_name)?;
                let index = require_str(args, "index")?;
                let query = require_str(args, "query")?;
                let limit = args.get("limit").and_then(JsonValue::as_u64).unwrap_or(10);
                let mut mql = format!(
                    "CALL BM25_SEARCH({}, {}, {}) YIELD ?object, ?score RETURN ?object, ?score",
                    mql_string(index),
                    mql_string(query),
                    limit
                );
                if let Some(label) = args.get("label").and_then(JsonValue::as_str) {
                    mql = format!(
                        "CALL BM25_SEARCH({}, {}, {}, label={}) YIELD ?object, ?score RETURN ?object, ?score",
                        mql_string(index),
                        mql_string(query),
                        limit,
                        mql_string(label)
                    );
                }
                self.run_search(db_name, &mql, args)
            }
            "hybrid_search" => {
                self.require_read(identity, db_name)?;
                let sparse_index = require_str(args, "sparse_index")?;
                let sparse_query = require_str(args, "sparse_query")?;
                let dense_property = require_str(args, "dense_property")?;
                let dense_query = args
                    .get("dense_query")
                    .and_then(JsonValue::as_array)
                    .ok_or_else(|| "hybrid_search requires 'dense_query' array".to_string())?;
                let nums: Vec<String> = dense_query
                    .iter()
                    .map(|v| {
                        v.as_f64()
                            .map(|f| f.to_string())
                            .ok_or_else(|| "dense_query must be numbers".to_string())
                    })
                    .collect::<Result<_, _>>()?;
                let limit = args.get("limit").and_then(JsonValue::as_u64).unwrap_or(10);
                let metric = args
                    .get("dense_metric")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("cosine");
                let fusion = args
                    .get("fusion")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("rrf");
                let mut mql = format!(
                    "CALL HYBRID_SEARCH(sparse_index={}, sparse_query={}, dense_property={}, dense_query=tensor([{}]), dense_metric={}, fusion={}, limit={}) YIELD ?object, ?score RETURN ?object, ?score",
                    mql_string(sparse_index),
                    mql_string(sparse_query),
                    mql_string(dense_property),
                    nums.join(", "),
                    mql_string(metric),
                    mql_string(fusion),
                    limit
                );
                if let Some(label) = args.get("label").and_then(JsonValue::as_str) {
                    mql = format!(
                        "CALL HYBRID_SEARCH(sparse_index={}, sparse_query={}, dense_property={}, dense_query=tensor([{}]), dense_metric={}, fusion={}, limit={}, label={}) YIELD ?object, ?score RETURN ?object, ?score",
                        mql_string(sparse_index),
                        mql_string(sparse_query),
                        mql_string(dense_property),
                        nums.join(", "),
                        mql_string(metric),
                        mql_string(fusion),
                        limit,
                        mql_string(label)
                    );
                }
                self.run_search(db_name, &mql, args)
            }
            "execute" => {
                if !self.allow_writes {
                    return Err("Writes are disabled; restart with --allow-writes to enable the execute tool.".to_string());
                }
                if self.manager.is_read_only() {
                    return Err("Server is running in read-only mode.".to_string());
                }
                self.require_write(identity, db_name)?;
                let mql = require_str(args, "mql")?;
                let params = decode_params(args.get("params").and_then(JsonValue::as_object))
                    .map_err(|e| e.message)?;
                let timeout =
                    self.effective_timeout(args.get("timeout_ms").and_then(JsonValue::as_u64));
                let db = self.manager.get(db_name).map_err(|e| e.message)?;
                let cancel = Arc::new(AtomicBool::new(false));
                let guard = TimeoutGuard::start(timeout, Arc::clone(&cancel));
                let summary = db
                    .execute_with_cancel(mql, &params, cancel)
                    .map_err(|e| e.to_string())?;
                drop(guard);
                self.manager.notify_write(db_name).map_err(|e| e.message)?;
                serde_json::to_string_pretty(&super::codec::MutationSummaryDto::from(summary))
                    .map_err(|e| e.to_string())
            }
            other => Err(format!("Unknown tool: {other}")),
        }
    }

    fn run_search(
        &self,
        db_name: &str,
        mql: &str,
        args: &Map<String, JsonValue>,
    ) -> Result<String, String> {
        let timeout = self.effective_timeout(args.get("timeout_ms").and_then(JsonValue::as_u64));
        let db = self.manager.get(db_name).map_err(|e| e.message)?;
        let output = run_query(&db, mql, &Params::new(), timeout, self.max_result_rows)?;
        let payload = if output.truncated {
            json!({ "columns": output.columns, "rows": output.rows, "truncated": true })
        } else {
            json!({ "columns": output.columns, "rows": output.rows })
        };
        serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())
    }

    fn require_read(&self, identity: &AuthIdentity, db_name: &str) -> Result<(), String> {
        if identity.can_read_graph(db_name) {
            Ok(())
        } else {
            Err(format!(
                "Token is not authorized to read graph '{db_name}'."
            ))
        }
    }

    fn require_write(&self, identity: &AuthIdentity, db_name: &str) -> Result<(), String> {
        if identity.can_write_graph(db_name) {
            Ok(())
        } else {
            Err(format!(
                "Token is not authorized to write graph '{db_name}'."
            ))
        }
    }
}

struct McpQueryOutput {
    columns: Vec<String>,
    rows: Vec<Vec<JsonValue>>,
    truncated: bool,
}

fn run_query(
    db: &crate::Database,
    mql: &str,
    params: &Params,
    timeout: Duration,
    max_result_rows: Option<usize>,
) -> Result<McpQueryOutput, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let guard = TimeoutGuard::start(timeout, Arc::clone(&cancel));
    let stream_res = db.query_stream_with_cancel(mql, params, Arc::clone(&cancel));
    let mut stream = stream_res.map_err(|e| {
        if guard.timed_out.load(Ordering::Relaxed) {
            format!("Query timed out after {} ms", timeout.as_millis())
        } else {
            e.to_string()
        }
    })?;

    let columns = stream.columns().to_vec();
    let mut resolver = ValueResolver::new(db.catalog());
    let mut rows = Vec::new();
    let mut truncated = false;

    for row_res in &mut stream {
        let row = row_res.map_err(|e| {
            if guard.timed_out.load(Ordering::Relaxed) {
                format!("Query timed out after {} ms", timeout.as_millis())
            } else {
                e.to_string()
            }
        })?;
        if let Some(limit) = max_result_rows
            && rows.len() >= limit
        {
            truncated = true;
            break;
        }
        let resolved = resolver
            .resolve_vec(row.into_values())
            .map_err(|e| e.to_string())?;
        rows.push(
            resolved
                .iter()
                .map(|v| encode_resolved_value(v, OutputFormat::Plain))
                .collect(),
        );
    }
    drop(stream);
    drop(guard);
    Ok(McpQueryOutput {
        columns,
        rows,
        truncated,
    })
}

fn require_str<'a>(args: &'a Map<String, JsonValue>, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("Missing required string argument '{key}'"))
}

/// Renders a safe MQL double-quoted string literal.
fn mql_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn tool(name: &str, description: &str, input_schema: JsonValue) -> JsonValue {
    json!({ "name": name, "description": description, "inputSchema": input_schema })
}

fn rpc_error(code: i64, message: impl Into<String>) -> JsonValue {
    json!({ "code": code, "message": message.into() })
}

/// Runs the stdio MCP transport: newline-delimited JSON-RPC on stdin/stdout until EOF.
pub fn run_stdio(server: McpServer) -> std::io::Result<()> {
    use std::io::{BufRead, Write};
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let identity = AuthIdentity::Unauthenticated;
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: JsonValue = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let resp = json!({ "jsonrpc": "2.0", "id": JsonValue::Null, "error": { "code": -32700, "message": format!("Parse error: {e}") } });
                writeln!(out, "{resp}")?;
                out.flush()?;
                continue;
            }
        };
        if let Some(resp) = server.handle(&msg, &identity) {
            writeln!(out, "{resp}")?;
            out.flush()?;
        }
    }
    Ok(())
}
