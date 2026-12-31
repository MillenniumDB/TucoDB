#![deny(unsafe_code)]

mod errors;
#[cfg(feature = "server")]
pub mod server;
mod table;
mod values;

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use napi::bindgen_prelude::{Array, AsyncTask, Buffer, JsObjectValue, Object, Unknown};
use napi::{Env, Error, Result, Status, Task};
use napi_derive::napi;
use tucodb::{
    BulkImporter, DEFAULT_IPC_BATCH_SIZE, Database, DatabaseConfig,
    DatabaseError as RustDatabaseError, DatabaseStats, ExplainReport, GraphCatalog, GraphWorkspace,
    ImportConfig, ImportSummary, IpcBatchBuffer, MutationSummary, OwnedWriteTransaction, Params,
    QueryResult as EngineQueryResult, RowStream as EngineRowStream,
    ValueResolver as CoreValueResolver, encode_ipc_batch_buffer,
};

use crate::errors::to_napi_err;
use crate::table::format_ascii_table;
use crate::values::{ResolvedValue, js_object_to_params};

fn column_key(col: &str, strip_prefix: bool) -> &str {
    if strip_prefix {
        col.strip_prefix('?').unwrap_or(col)
    } else {
        col
    }
}

/// Options accepted by `open(path, options?)` and `Database.open(path, options?)`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct OpenOptions {
    pub read_only: Option<bool>,
    pub buffer_pool_mb: Option<u32>,
    pub lock_file: Option<bool>,
}

/// Options accepted by `create()`, `openOrCreate()`, `Database.create()`, and `Database.openOrCreate()`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct CreateOptions {
    pub buffer_pool_mb: Option<u32>,
    pub lock_file: Option<bool>,
}

/// Options accepted by `Database.explain()` and `Database.explainAsync()`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct ExplainOptions {
    pub analyze: Option<bool>,
}

/// Counters summarizing the graph mutations performed by an MQL update statement.
#[napi(object, js_name = "MutationSummary")]
#[derive(Debug, Clone)]
pub struct JsMutationSummary {
    pub nodes_created: f64,
    pub nodes_deleted: f64,
    pub edges_created: f64,
    pub edges_deleted: f64,
    pub labels_added: f64,
    pub labels_removed: f64,
    pub properties_set: f64,
    pub properties_removed: f64,
    pub indexes_created: f64,
    pub indexes_dropped: f64,
    pub is_empty: bool,
}

impl JsMutationSummary {
    fn from_rust(summary: MutationSummary) -> Self {
        Self {
            nodes_created: summary.nodes_created as f64,
            nodes_deleted: summary.nodes_deleted as f64,
            edges_created: summary.edges_created as f64,
            edges_deleted: summary.edges_deleted as f64,
            labels_added: summary.labels_added as f64,
            labels_removed: summary.labels_removed as f64,
            properties_set: summary.properties_set as f64,
            properties_removed: summary.properties_removed as f64,
            indexes_created: summary.indexes_created as f64,
            indexes_dropped: summary.indexes_dropped as f64,
            is_empty: summary.is_empty(),
        }
    }
}

/// High-level catalog statistics snapshot returned by `Database.stats()`.
#[napi(object, js_name = "DatabaseStats")]
#[derive(Debug, Clone)]
pub struct JsDatabaseStats {
    pub node_count: f64,
    pub edge_count: f64,
    pub node_label_count: f64,
    pub node_key_count: f64,
    pub edge_key_count: f64,
    pub label_count: u32,
    pub key_count: u32,
    pub secondary_index_count: u32,
    pub page_count: u32,
}

impl JsDatabaseStats {
    fn from_rust(stats: DatabaseStats) -> Self {
        Self {
            node_count: stats.node_count as f64,
            edge_count: stats.edge_count as f64,
            node_label_count: stats.node_label_count as f64,
            node_key_count: stats.node_key_count as f64,
            edge_key_count: stats.edge_key_count as f64,
            label_count: stats.label_count as u32,
            key_count: stats.key_count as u32,
            secondary_index_count: stats.secondary_index_count as u32,
            page_count: stats.page_count,
        }
    }
}

/// Query plan and optional runtime profiling report returned by `Database.explain()`.
#[napi(object, js_name = "ExplainReport")]
#[derive(Debug, Clone)]
pub struct JsExplainReport {
    pub analyze: bool,
    pub parse_time_ms: f64,
    pub optimize_time_ms: f64,
    pub execution_time_ms: Option<f64>,
    pub total_time_ms: f64,
    pub result_rows: Option<f64>,
    pub total_vars: u32,
    pub named_vars: u32,
    pub anonymous_vars: u32,
    pub text: String,
}

impl JsExplainReport {
    fn from_rust(report: ExplainReport) -> Self {
        let total_time_ms = report.total_time().as_secs_f64() * 1000.0;
        let text = report.to_string();
        Self {
            analyze: report.analyze,
            parse_time_ms: report.parse_time.as_secs_f64() * 1000.0,
            optimize_time_ms: report.optimize_time.as_secs_f64() * 1000.0,
            execution_time_ms: report.execution_time.map(|d| d.as_secs_f64() * 1000.0),
            total_time_ms,
            result_rows: report.result_rows.map(|r| r as f64),
            total_vars: report.total_vars as u32,
            named_vars: report.named_vars as u32,
            anonymous_vars: report.anonymous_vars as u32,
            text,
        }
    }
}

/// Options accepted by `importFile`, `importFileAsync`, `importStdin`, and `importStdinAsync`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct ImportOptions {
    pub temp_dir: Option<String>,
    pub mem_limit_tuples: Option<u32>,
}

/// Summary returned by `importFile`, `importFileAsync`, `importStdin`, and `importStdinAsync`.
#[napi(object, js_name = "ImportSummary")]
#[derive(Debug, Clone)]
pub struct JsImportSummary {
    pub node_count: f64,
    pub edge_count: f64,
    pub node_label_count: f64,
    pub node_key_count: f64,
    pub edge_key_count: f64,
    pub total_pages: u32,
    pub parsing_errors: f64,
    pub error_messages: Vec<String>,
    pub total_secs: f64,
}

impl JsImportSummary {
    fn from_rust(summary: ImportSummary, total_secs: f64) -> Self {
        Self {
            node_count: summary.node_count as f64,
            edge_count: summary.edge_count as f64,
            node_label_count: summary.node_label_count as f64,
            node_key_count: summary.node_key_count as f64,
            edge_key_count: summary.edge_key_count as f64,
            total_pages: summary.total_pages,
            parsing_errors: summary.parsing_errors as f64,
            error_messages: summary.error_messages,
            total_secs,
        }
    }
}

fn to_import_config(options: Option<ImportOptions>) -> ImportConfig {
    let opts = options.unwrap_or_default();
    let default = ImportConfig::default();
    ImportConfig {
        temp_dir: opts.temp_dir.map(PathBuf::from),
        mem_limit_tuples: opts
            .mem_limit_tuples
            .map(|n| n as usize)
            .unwrap_or(default.mem_limit_tuples),
    }
}

fn run_import_file(
    input_path: &PathBuf,
    output_path: &PathBuf,
    config: ImportConfig,
) -> tucodb::Result<(ImportSummary, f64)> {
    if input_path.as_os_str() == "-" {
        return run_import_stdin(output_path, config);
    }
    let start = Instant::now();
    let mut importer = BulkImporter::new(config)?;
    let summary = importer.import_from_file(input_path, output_path)?;
    Ok((summary, start.elapsed().as_secs_f64()))
}

fn run_import_stdin(
    output_path: &PathBuf,
    config: ImportConfig,
) -> tucodb::Result<(ImportSummary, f64)> {
    let start = Instant::now();
    let stdin = io::stdin();
    let mut reader = BufReader::with_capacity(4 * 1024 * 1024, stdin.lock());
    let mut importer = BulkImporter::new(config)?;
    let summary = importer.import_from_reader(&mut reader, output_path)?;
    Ok((summary, start.elapsed().as_secs_f64()))
}

pub struct AsyncImportTask {
    input_path: Option<PathBuf>,
    output_path: PathBuf,
    config: ImportConfig,
}

impl Task for AsyncImportTask {
    type Output = (ImportSummary, f64);
    type JsValue = JsImportSummary;

    fn compute(&mut self) -> Result<Self::Output> {
        let res = match &self.input_path {
            Some(path) => run_import_file(path, &self.output_path, self.config.clone()),
            None => run_import_stdin(&self.output_path, self.config.clone()),
        };
        res.map_err(to_napi_err)
    }

    fn resolve(&mut self, _env: Env, (summary, total_secs): Self::Output) -> Result<Self::JsValue> {
        Ok(JsImportSummary::from_rust(summary, total_secs))
    }
}

/// Options accepted by `Row.toObject()` and `QueryResult.toObjects()`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct ToObjectOptions {
    pub strip_prefix: Option<bool>,
}

/// A single materialized result row from an MQL query.
#[napi]
#[derive(Debug, Clone)]
pub struct Row {
    columns: Arc<[String]>,
    values: Arc<[ResolvedValue]>,
}

impl Row {
    fn resolve_index(&self, idx: i32) -> Result<usize> {
        let len = self.values.len() as i32;
        let resolved = if idx < 0 { len + idx } else { idx };
        if resolved < 0 || resolved >= len {
            return Err(Error::new(Status::InvalidArg, "Row index out of range"));
        }
        Ok(resolved as usize)
    }

    fn find_column(&self, name: &str) -> Option<usize> {
        let stripped = name.strip_prefix('?').unwrap_or(name);
        self.columns
            .iter()
            .position(|col| col == name || col.strip_prefix('?').unwrap_or(col) == stripped)
    }
}

#[napi]
impl Row {
    #[napi(getter)]
    pub fn columns(&self) -> Vec<String> {
        self.columns.to_vec()
    }

    #[napi(getter)]
    pub fn length(&self) -> u32 {
        self.values.len() as u32
    }

    /// Accesses a value by 0-based (or negative) column index.
    #[napi]
    pub fn at<'env>(&self, env: &'env Env, index: i32) -> Result<Unknown<'env>> {
        let i = self.resolve_index(index)?;
        self.values[i].to_js(env)
    }

    /// Accesses a value by column name (accepts with or without leading `?`).
    #[napi]
    pub fn get<'env>(&self, env: &'env Env, name: String) -> Result<Unknown<'env>> {
        let idx = self
            .find_column(&name)
            .ok_or_else(|| Error::new(Status::InvalidArg, format!("Unknown column '{}'", name)))?;
        self.values[idx].to_js(env)
    }

    /// Returns all cell values in projection order as a JS array.
    #[napi]
    pub fn values<'env>(&self, env: &'env Env) -> Result<Array<'env>> {
        let mut arr = env.create_array(self.values.len() as u32)?;
        for (i, val) in self.values.iter().enumerate() {
            arr.set(i as u32, val.to_js(env)?)?;
        }
        Ok(arr)
    }

    /// Converts this row into a plain JS object.
    ///
    /// By default (`stripPrefix: true`), leading `?` prefixes on variable names are stripped.
    #[napi]
    pub fn to_object<'env>(
        &self,
        env: &'env Env,
        options: Option<ToObjectOptions>,
    ) -> Result<Object<'env>> {
        let strip_prefix = options.and_then(|o| o.strip_prefix).unwrap_or(true);
        let mut obj = Object::new(env)?;
        for (col, val) in self.columns.iter().zip(self.values.iter()) {
            obj.set_named_property(column_key(col, strip_prefix), val.to_js(env)?)?;
        }
        Ok(obj)
    }

    #[napi]
    #[allow(clippy::inherent_to_string)]
    pub fn to_string(&self) -> String {
        let parts: Vec<String> = self
            .columns
            .iter()
            .zip(self.values.iter())
            .map(|(col, val)| format!("{}={}", col, val.format_cell()))
            .collect();
        format!("Row({})", parts.join(", "))
    }
}

/// Materialized result set returned by `Database.query()` and `Database.queryAsync()`.
#[napi]
#[derive(Debug, Clone)]
pub struct QueryResult {
    columns: Arc<[String]>,
    rows: Vec<Vec<ResolvedValue>>,
}

#[napi]
impl QueryResult {
    #[napi(getter)]
    pub fn columns(&self) -> Vec<String> {
        self.columns.to_vec()
    }

    #[napi(getter)]
    pub fn length(&self) -> u32 {
        self.rows.len() as u32
    }

    /// Returns the row at `index` (supports negative indexing).
    #[napi]
    pub fn at(&self, index: i32) -> Result<Row> {
        let len = self.rows.len() as i32;
        let resolved = if index < 0 { len + index } else { index };
        if resolved < 0 || resolved >= len {
            return Err(Error::new(
                Status::InvalidArg,
                "QueryResult index out of range",
            ));
        }
        Ok(Row {
            columns: Arc::clone(&self.columns),
            values: Arc::from(self.rows[resolved as usize].clone()),
        })
    }

    /// Returns all rows as an array of `Row` handles.
    #[napi]
    pub fn rows(&self) -> Vec<Row> {
        self.rows
            .iter()
            .map(|row| Row {
                columns: Arc::clone(&self.columns),
                values: Arc::from(row.clone()),
            })
            .collect()
    }

    /// Converts all rows into an array of plain JS objects.
    #[napi]
    pub fn to_objects<'env>(
        &self,
        env: &'env Env,
        options: Option<ToObjectOptions>,
    ) -> Result<Array<'env>> {
        let strip_prefix = options.and_then(|o| o.strip_prefix).unwrap_or(true);
        let mut arr = env.create_array(self.rows.len() as u32)?;
        for (idx, row) in self.rows.iter().enumerate() {
            let mut obj = Object::new(env)?;
            for (col, val) in self.columns.iter().zip(row.iter()) {
                obj.set_named_property(column_key(col, strip_prefix), val.to_js(env)?)?;
            }
            arr.set(idx as u32, obj)?;
        }
        Ok(arr)
    }

    /// Renders this result set as a formatted ASCII table.
    #[napi]
    #[allow(clippy::inherent_to_string)]
    pub fn to_string(&self) -> String {
        format_ascii_table(&self.columns, &self.rows)
    }
}

type ResolvedQueryOutput = (Arc<[String]>, Vec<Vec<ResolvedValue>>);

/// Lightweight watchdog that flips a shared `AtomicBool` cancel token if `timeout_ms` elapses,
/// and wakes/exits immediately when dropped before the deadline.
struct TimeoutGuard {
    done: Arc<(Mutex<bool>, Condvar)>,
    timed_out: Arc<AtomicBool>,
}

impl TimeoutGuard {
    fn start(timeout_ms: f64, cancel_token: Arc<AtomicBool>) -> Result<Self> {
        if !timeout_ms.is_finite() || timeout_ms < 0.0 {
            return Err(Error::new(
                Status::InvalidArg,
                "timeoutMs must be a finite non-negative number",
            ));
        }
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let timed_out = Arc::new(AtomicBool::new(false));
        if timeout_ms == 0.0 {
            timed_out.store(true, Ordering::Relaxed);
            cancel_token.store(true, Ordering::Relaxed);
            return Ok(Self { done, timed_out });
        }

        let duration = Duration::from_secs_f64(timeout_ms / 1000.0);
        let done_bg = Arc::clone(&done);
        let timed_out_bg = Arc::clone(&timed_out);
        std::thread::spawn(move || {
            let (lock, cvar) = &*done_bg;
            let guard = lock.lock().unwrap();
            let (guard, wait_res) = cvar.wait_timeout_while(guard, duration, |d| !*d).unwrap();
            if !*guard && wait_res.timed_out() {
                timed_out_bg.store(true, Ordering::Relaxed);
                cancel_token.store(true, Ordering::Relaxed);
            }
        });
        Ok(Self { done, timed_out })
    }

    fn did_timeout(&self) -> bool {
        self.timed_out.load(Ordering::Relaxed)
    }
}

impl Drop for TimeoutGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.done;
        let mut done = lock.lock().unwrap();
        *done = true;
        cvar.notify_one();
    }
}

fn map_cancel_napi_err(err: RustDatabaseError, timed_out: bool) -> Error {
    if matches!(err, RustDatabaseError::Interrupted) && timed_out {
        return Error::new(Status::Cancelled, "[ERR_TUCODB_TIMEOUT] Query timed out");
    }
    to_napi_err(err)
}

/// Thread-safe cooperative cancellation handle for MQL queries and updates.
#[napi(js_name = "CancelToken")]
#[derive(Debug, Clone)]
pub struct JsCancelToken {
    flag: Arc<AtomicBool>,
}

#[napi]
impl JsCancelToken {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Signals cancellation to any query, stream, or update sharing this token.
    #[napi]
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    #[napi(getter)]
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }
}

impl Default for JsCancelToken {
    fn default() -> Self {
        Self::new()
    }
}

fn resolve_engine_row(
    row: tucodb::Row,
    catalog: &GraphCatalog,
) -> tucodb::Result<Vec<ResolvedValue>> {
    let raw_vals = row.into_values();
    let mut resolved = Vec::with_capacity(raw_vals.len());
    for val in raw_vals {
        resolved.push(ResolvedValue::from_engine_value(val, catalog)?);
    }
    Ok(resolved)
}

fn resolve_engine_result(
    result: EngineQueryResult,
    catalog: &GraphCatalog,
) -> tucodb::Result<ResolvedQueryOutput> {
    let columns: Arc<[String]> = Arc::from(result.columns());
    let mut rows = Vec::with_capacity(result.len());
    for row in result.into_rows() {
        rows.push(resolve_engine_row(row, catalog)?);
    }
    Ok((columns, rows))
}

fn run_resolved_query(
    db: &Database,
    mql: &str,
    params: &Params,
    cancel_token: Arc<AtomicBool>,
) -> tucodb::Result<ResolvedQueryOutput> {
    let result = db.query_with_cancel(mql, params, cancel_token)?;
    resolve_engine_result(result, db.catalog())
}

pub struct AsyncQueryTask {
    db: Arc<Database>,
    mql: String,
    params: Params,
    cancel_flag: Arc<AtomicBool>,
    timeout_ms: Option<f64>,
}

impl Task for AsyncQueryTask {
    type Output = ResolvedQueryOutput;
    type JsValue = QueryResult;

    fn compute(&mut self) -> Result<Self::Output> {
        let timeout = match self.timeout_ms {
            Some(ms) => Some(TimeoutGuard::start(ms, Arc::clone(&self.cancel_flag))?),
            None => None,
        };
        let res = run_resolved_query(
            &self.db,
            &self.mql,
            &self.params,
            Arc::clone(&self.cancel_flag),
        );
        let timed_out = timeout.as_ref().is_some_and(TimeoutGuard::did_timeout);
        res.map_err(|err| map_cancel_napi_err(err, timed_out))
    }

    fn resolve(&mut self, _env: Env, (columns, rows): Self::Output) -> Result<Self::JsValue> {
        Ok(QueryResult { columns, rows })
    }
}

pub struct AsyncQueryIpcTask {
    db: Arc<Database>,
    mql: String,
    params: Params,
    batch_size: usize,
    cancel_flag: Arc<AtomicBool>,
    timeout_ms: Option<f64>,
}

impl Task for AsyncQueryIpcTask {
    type Output = Vec<u8>;
    type JsValue = Buffer;

    fn compute(&mut self) -> Result<Self::Output> {
        let timeout = match self.timeout_ms {
            Some(ms) => Some(TimeoutGuard::start(ms, Arc::clone(&self.cancel_flag))?),
            None => None,
        };
        let res = self.db.query_ipc_with_cancel(
            &self.mql,
            &self.params,
            self.batch_size,
            Arc::clone(&self.cancel_flag),
        );
        let timed_out = timeout.as_ref().is_some_and(TimeoutGuard::did_timeout);
        res.map_err(|err| map_cancel_napi_err(err, timed_out))
    }

    fn resolve(&mut self, _env: Env, bytes: Self::Output) -> Result<Self::JsValue> {
        Ok(Buffer::from(bytes))
    }
}

pub struct AsyncExecuteTask {
    db: Arc<Database>,
    mql: String,
    params: Params,
    cancel_flag: Arc<AtomicBool>,
    timeout_ms: Option<f64>,
}

impl Task for AsyncExecuteTask {
    type Output = MutationSummary;
    type JsValue = JsMutationSummary;

    fn compute(&mut self) -> Result<Self::Output> {
        let timeout = match self.timeout_ms {
            Some(ms) => Some(TimeoutGuard::start(ms, Arc::clone(&self.cancel_flag))?),
            None => None,
        };
        let res =
            self.db
                .execute_with_cancel(&self.mql, &self.params, Arc::clone(&self.cancel_flag));
        let timed_out = timeout.as_ref().is_some_and(TimeoutGuard::did_timeout);
        res.map_err(|err| map_cancel_napi_err(err, timed_out))
    }

    fn resolve(&mut self, _env: Env, summary: Self::Output) -> Result<Self::JsValue> {
        Ok(JsMutationSummary::from_rust(summary))
    }
}

struct StreamState {
    stream: EngineRowStream,
    catalog: Arc<GraphCatalog>,
    timeout: Option<TimeoutGuard>,
}

fn pull_stream_batch(
    inner: &Mutex<Option<StreamState>>,
    max_rows: usize,
) -> Result<Vec<Vec<ResolvedValue>>> {
    let mut guard = inner.lock().unwrap();
    let Some(state) = guard.as_mut() else {
        return Ok(Vec::new());
    };

    let mut batch = Vec::with_capacity(max_rows.min(1024));
    let mut exhausted = false;
    for _ in 0..max_rows {
        match state.stream.next_row() {
            Ok(Some(row)) => match resolve_engine_row(row, &state.catalog) {
                Ok(vals) => batch.push(vals),
                Err(err) => {
                    let timed_out = state
                        .timeout
                        .as_ref()
                        .is_some_and(TimeoutGuard::did_timeout);
                    *guard = None;
                    return Err(map_cancel_napi_err(err, timed_out));
                }
            },
            Ok(None) => {
                exhausted = true;
                break;
            }
            Err(err) => {
                let timed_out = state
                    .timeout
                    .as_ref()
                    .is_some_and(TimeoutGuard::did_timeout);
                *guard = None;
                return Err(map_cancel_napi_err(err, timed_out));
            }
        }
    }
    if exhausted {
        *guard = None;
    }
    Ok(batch)
}

fn collect_stream_remaining(inner: &Mutex<Option<StreamState>>) -> Result<Vec<Vec<ResolvedValue>>> {
    let mut guard = inner.lock().unwrap();
    let Some(mut state) = guard.take() else {
        return Ok(Vec::new());
    };

    let mut rows = Vec::new();
    loop {
        match state.stream.next_row() {
            Ok(Some(row)) => match resolve_engine_row(row, &state.catalog) {
                Ok(vals) => rows.push(vals),
                Err(err) => {
                    let timed_out = state
                        .timeout
                        .as_ref()
                        .is_some_and(TimeoutGuard::did_timeout);
                    return Err(map_cancel_napi_err(err, timed_out));
                }
            },
            Ok(None) => break,
            Err(err) => {
                let timed_out = state
                    .timeout
                    .as_ref()
                    .is_some_and(TimeoutGuard::did_timeout);
                return Err(map_cancel_napi_err(err, timed_out));
            }
        }
    }
    Ok(rows)
}

fn pull_stream_batch_ipc(
    columns: &[String],
    inner: &Mutex<Option<StreamState>>,
    max_rows: usize,
) -> Result<Option<Vec<u8>>> {
    let mut guard = inner.lock().unwrap();
    let Some(state) = guard.as_mut() else {
        return Ok(None);
    };

    let started = Instant::now();
    let mut resolver = CoreValueResolver::new(&state.catalog);
    let mut batch = IpcBatchBuffer::new(columns.len(), max_rows);
    let mut exhausted = false;
    for _ in 0..max_rows {
        match state.stream.next_row() {
            Ok(Some(row)) => {
                if let Err(err) = batch.push_row(row.into_values(), &mut resolver) {
                    let timed_out = state
                        .timeout
                        .as_ref()
                        .is_some_and(TimeoutGuard::did_timeout);
                    *guard = None;
                    return Err(map_cancel_napi_err(err, timed_out));
                }
            }
            Ok(None) => {
                exhausted = true;
                break;
            }
            Err(err) => {
                let timed_out = state
                    .timeout
                    .as_ref()
                    .is_some_and(TimeoutGuard::did_timeout);
                *guard = None;
                return Err(map_cancel_napi_err(err, timed_out));
            }
        }
    }
    if exhausted {
        *guard = None;
    }
    if batch.is_empty() {
        return Ok(None);
    }
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let bytes = encode_ipc_batch_buffer(columns, &batch, elapsed_ms).map_err(to_napi_err)?;
    Ok(Some(bytes))
}

pub struct AsyncStreamBatchIpcTask {
    columns: Arc<[String]>,
    inner: Arc<Mutex<Option<StreamState>>>,
    max_rows: usize,
}

impl Task for AsyncStreamBatchIpcTask {
    type Output = Option<Vec<u8>>;
    type JsValue = Option<Buffer>;

    fn compute(&mut self) -> Result<Self::Output> {
        pull_stream_batch_ipc(&self.columns, &self.inner, self.max_rows)
    }

    fn resolve(&mut self, _env: Env, bytes: Self::Output) -> Result<Self::JsValue> {
        Ok(bytes.map(Buffer::from))
    }
}

pub struct AsyncStreamBatchTask {
    columns: Arc<[String]>,
    inner: Arc<Mutex<Option<StreamState>>>,
    max_rows: usize,
}

impl Task for AsyncStreamBatchTask {
    type Output = Vec<Vec<ResolvedValue>>;
    type JsValue = Vec<Row>;

    fn compute(&mut self) -> Result<Self::Output> {
        pull_stream_batch(&self.inner, self.max_rows)
    }

    fn resolve(&mut self, _env: Env, batch: Self::Output) -> Result<Self::JsValue> {
        Ok(batch
            .into_iter()
            .map(|vals| Row {
                columns: Arc::clone(&self.columns),
                values: Arc::from(vals),
            })
            .collect())
    }
}

pub struct AsyncStreamNextTask {
    columns: Arc<[String]>,
    inner: Arc<Mutex<Option<StreamState>>>,
}

impl Task for AsyncStreamNextTask {
    type Output = Option<Vec<ResolvedValue>>;
    type JsValue = Option<Row>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(pull_stream_batch(&self.inner, 1)?.into_iter().next())
    }

    fn resolve(&mut self, _env: Env, row: Self::Output) -> Result<Self::JsValue> {
        Ok(row.map(|vals| Row {
            columns: Arc::clone(&self.columns),
            values: Arc::from(vals),
        }))
    }
}

pub struct AsyncStreamCollectTask {
    columns: Arc<[String]>,
    inner: Arc<Mutex<Option<StreamState>>>,
}

impl Task for AsyncStreamCollectTask {
    type Output = Vec<Vec<ResolvedValue>>;
    type JsValue = QueryResult;

    fn compute(&mut self) -> Result<Self::Output> {
        collect_stream_remaining(&self.inner)
    }

    fn resolve(&mut self, _env: Env, rows: Self::Output) -> Result<Self::JsValue> {
        Ok(QueryResult {
            columns: Arc::clone(&self.columns),
            rows,
        })
    }
}

/// Lazy, cancellable streaming iterator over MQL query results returned by `Database.queryStream()`.
#[napi(js_name = "RowStream")]
pub struct JsRowStream {
    columns: Arc<[String]>,
    cancel_flag: Arc<AtomicBool>,
    inner: Arc<Mutex<Option<StreamState>>>,
}

#[napi]
impl JsRowStream {
    #[napi(getter)]
    pub fn columns(&self) -> Vec<String> {
        self.columns.to_vec()
    }

    #[napi(getter)]
    pub fn is_closed(&self) -> bool {
        self.inner.lock().unwrap().is_none()
    }

    #[napi(getter)]
    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::Relaxed)
    }

    /// Signals cancellation to this stream (lock-free, safe to call while an async pull is in flight).
    #[napi]
    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
    }

    /// Closes this stream and releases underlying iterator resources and any timeout watchdog.
    #[napi]
    pub fn close(&self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        *self.inner.lock().unwrap() = None;
    }

    /// Synchronously pulls the next row, or `null` when exhausted.
    #[napi]
    pub fn next(&self) -> Result<Option<Row>> {
        let mut batch = pull_stream_batch(&self.inner, 1)?;
        Ok(batch.pop().map(|vals| Row {
            columns: Arc::clone(&self.columns),
            values: Arc::from(vals),
        }))
    }

    /// Synchronously pulls up to `size` rows (default: 1024).
    #[napi]
    pub fn next_batch(&self, size: Option<u32>) -> Result<Vec<Row>> {
        let max_rows = size.unwrap_or(1024) as usize;
        if max_rows == 0 {
            return Err(Error::new(Status::InvalidArg, "size must be >= 1"));
        }
        let batch = pull_stream_batch(&self.inner, max_rows)?;
        Ok(batch
            .into_iter()
            .map(|vals| Row {
                columns: Arc::clone(&self.columns),
                values: Arc::from(vals),
            })
            .collect())
    }

    /// Synchronously pulls up to `size` rows (default: 1024) encoded as a standalone TIPC binary
    /// buffer (`Buffer`), or `null` when exhausted.
    #[napi]
    pub fn next_batch_ipc(&self, size: Option<u32>) -> Result<Option<Buffer>> {
        let max_rows = size.unwrap_or(1024) as usize;
        if max_rows == 0 {
            return Err(Error::new(Status::InvalidArg, "size must be >= 1"));
        }
        Ok(pull_stream_batch_ipc(&self.columns, &self.inner, max_rows)?.map(Buffer::from))
    }

    /// Asynchronously pulls up to `size` rows (default: 1024) on libuv's worker pool, encoded as
    /// a standalone TIPC binary buffer (`Buffer`), or `null` when exhausted.
    #[napi]
    pub fn next_batch_ipc_async(
        &self,
        size: Option<u32>,
    ) -> Result<AsyncTask<AsyncStreamBatchIpcTask>> {
        let max_rows = size.unwrap_or(1024) as usize;
        if max_rows == 0 {
            return Err(Error::new(Status::InvalidArg, "size must be >= 1"));
        }
        Ok(AsyncTask::new(AsyncStreamBatchIpcTask {
            columns: Arc::clone(&self.columns),
            inner: Arc::clone(&self.inner),
            max_rows,
        }))
    }

    /// Asynchronously pulls the next row on libuv's worker thread pool, or `null` when exhausted.
    #[napi]
    pub fn next_async(&self) -> AsyncTask<AsyncStreamNextTask> {
        AsyncTask::new(AsyncStreamNextTask {
            columns: Arc::clone(&self.columns),
            inner: Arc::clone(&self.inner),
        })
    }

    /// Asynchronously pulls up to `size` rows (default: 1024) on libuv's worker thread pool.
    #[napi]
    pub fn next_batch_async(&self, size: Option<u32>) -> Result<AsyncTask<AsyncStreamBatchTask>> {
        let max_rows = size.unwrap_or(1024) as usize;
        if max_rows == 0 {
            return Err(Error::new(Status::InvalidArg, "size must be >= 1"));
        }
        Ok(AsyncTask::new(AsyncStreamBatchTask {
            columns: Arc::clone(&self.columns),
            inner: Arc::clone(&self.inner),
            max_rows,
        }))
    }

    /// Synchronously collects all remaining rows into a `QueryResult`.
    #[napi]
    pub fn collect(&self) -> Result<QueryResult> {
        let rows = collect_stream_remaining(&self.inner)?;
        Ok(QueryResult {
            columns: Arc::clone(&self.columns),
            rows,
        })
    }

    /// Asynchronously collects all remaining rows into a `QueryResult` on libuv's worker pool.
    #[napi]
    pub fn collect_async(&self) -> AsyncTask<AsyncStreamCollectTask> {
        AsyncTask::new(AsyncStreamCollectTask {
            columns: Arc::clone(&self.columns),
            inner: Arc::clone(&self.inner),
        })
    }
}

pub struct AsyncExplainTask {
    db: Arc<Database>,
    mql: String,
    params: Params,
    analyze: bool,
}

impl Task for AsyncExplainTask {
    type Output = ExplainReport;
    type JsValue = JsExplainReport;

    fn compute(&mut self) -> Result<Self::Output> {
        self.db
            .explain_with_params(&self.mql, &self.params, self.analyze)
            .map_err(to_napi_err)
    }

    fn resolve(&mut self, _env: Env, report: Self::Output) -> Result<Self::JsValue> {
        Ok(JsExplainReport::from_rust(report))
    }
}

/// Exclusive ACID write transaction handle returned by `Database.beginWrite()`.
///
/// Automatically rolls back if disposed or garbage-collected without calling `commit()`.
#[napi(js_name = "WriteTransaction")]
pub struct JsWriteTransaction {
    inner: Option<OwnedWriteTransaction>,
}

#[napi]
impl JsWriteTransaction {
    /// Executes an MQL update statement inside this transaction without committing yet.
    #[napi]
    pub fn execute(
        &mut self,
        mql: String,
        params: Option<Object<'_>>,
    ) -> Result<JsMutationSummary> {
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        let tx = self.inner.as_mut().ok_or_else(|| {
            Error::new(
                Status::GenericFailure,
                "[ERR_TUCODB_TX_CLOSED] Transaction is no longer active",
            )
        })?;
        let summary = tx
            .execute_with_params(&mql, &rust_params)
            .map_err(to_napi_err)?;
        Ok(JsMutationSummary::from_rust(summary))
    }

    /// Executes an MQL read query inside this open transaction (supports read-your-own-writes).
    #[napi]
    pub fn query(&self, mql: String, params: Option<Object<'_>>) -> Result<QueryResult> {
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        let tx = self.inner.as_ref().ok_or_else(|| {
            Error::new(
                Status::GenericFailure,
                "[ERR_TUCODB_TX_CLOSED] Transaction is no longer active",
            )
        })?;
        let result = tx
            .query_with_params(&mql, &rust_params)
            .map_err(to_napi_err)?;
        let (columns, rows) = resolve_engine_result(result, tx.catalog()).map_err(to_napi_err)?;
        Ok(QueryResult { columns, rows })
    }

    /// Atomically commits all mutations performed in this transaction to disk.
    #[napi]
    pub fn commit(&mut self) -> Result<()> {
        let tx = self.inner.take().ok_or_else(|| {
            Error::new(
                Status::GenericFailure,
                "[ERR_TUCODB_TX_CLOSED] Transaction is no longer active",
            )
        })?;
        tx.commit().map_err(to_napi_err)
    }

    /// Explicitly rolls back all mutations performed in this transaction.
    #[napi]
    pub fn rollback(&mut self) -> Result<()> {
        let tx = self.inner.take().ok_or_else(|| {
            Error::new(
                Status::GenericFailure,
                "[ERR_TUCODB_TX_CLOSED] Transaction is no longer active",
            )
        })?;
        tx.rollback().map_err(to_napi_err)
    }

    #[napi(getter)]
    pub fn is_active(&self) -> bool {
        self.inner.is_some()
    }
}

/// Embedded property graph database handle.
#[napi(js_name = "Database")]
pub struct JsDatabase {
    path: PathBuf,
    read_only: bool,
    inner: Option<Arc<Database>>,
}

impl JsDatabase {
    #[cfg(feature = "server")]
    pub(crate) fn shared_handle(&self) -> Result<Arc<Database>> {
        self.inner.as_ref().map(Arc::clone).ok_or_else(|| {
            Error::new(
                Status::GenericFailure,
                "[ERR_TUCODB_CLOSED] Database handle is closed",
            )
        })
    }

    #[cfg(feature = "server")]
    pub(crate) fn is_read_only_inner(&self) -> bool {
        self.read_only
    }

    fn open_impl(path: String, options: Option<OpenOptions>) -> Result<Self> {
        let opts = options.unwrap_or_default();
        let read_only = opts.read_only.unwrap_or(false);
        let buffer_pool_mb = opts.buffer_pool_mb.unwrap_or(64) as usize;
        let lock_file = opts.lock_file.unwrap_or(true);

        let config = DatabaseConfig::default()
            .with_buffer_pool_mb(buffer_pool_mb)
            .with_read_only(read_only)
            .with_lock_file(lock_file);

        let db_path = PathBuf::from(&path);
        let db = Database::open_with_config(&db_path, config).map_err(to_napi_err)?;

        Ok(Self {
            path: db_path,
            read_only,
            inner: Some(Arc::new(db)),
        })
    }

    fn create_impl(path: String, options: Option<CreateOptions>) -> Result<Self> {
        let opts = options.unwrap_or_default();
        let buffer_pool_mb = opts.buffer_pool_mb.unwrap_or(64) as usize;
        let lock_file = opts.lock_file.unwrap_or(true);

        let config = DatabaseConfig::default()
            .with_buffer_pool_mb(buffer_pool_mb)
            .with_read_only(false)
            .with_lock_file(lock_file);

        let db_path = PathBuf::from(&path);
        let db = Database::create_with_config(&db_path, config).map_err(to_napi_err)?;

        Ok(Self {
            path: db_path,
            read_only: false,
            inner: Some(Arc::new(db)),
        })
    }

    fn open_or_create_impl(path: String, options: Option<CreateOptions>) -> Result<Self> {
        let opts = options.unwrap_or_default();
        let buffer_pool_mb = opts.buffer_pool_mb.unwrap_or(64) as usize;
        let lock_file = opts.lock_file.unwrap_or(true);

        let config = DatabaseConfig::default()
            .with_buffer_pool_mb(buffer_pool_mb)
            .with_read_only(false)
            .with_lock_file(lock_file);

        let db_path = PathBuf::from(&path);
        let db = Database::open_or_create_with_config(&db_path, config).map_err(to_napi_err)?;

        Ok(Self {
            path: db_path,
            read_only: false,
            inner: Some(Arc::new(db)),
        })
    }

    fn active_db(&self) -> Result<Arc<Database>> {
        self.inner.as_ref().map(Arc::clone).ok_or_else(|| {
            Error::new(
                Status::GenericFailure,
                "[ERR_TUCODB_CLOSED] Database is closed",
            )
        })
    }
}

#[napi]
impl JsDatabase {
    /// Opens an existing single-file database (any filename; magic number verified).
    #[napi(factory)]
    pub fn open(path: String, options: Option<OpenOptions>) -> Result<Self> {
        Self::open_impl(path, options)
    }

    /// Creates and initializes a brand-new empty graph database folder or `.db` file.
    ///
    /// Fails if a non-empty database already exists at `path`.
    #[napi(factory)]
    pub fn create(path: String, options: Option<CreateOptions>) -> Result<Self> {
        Self::create_impl(path, options)
    }

    /// Opens an existing graph database at `path`, or creates a new empty one if it does not exist.
    #[napi(factory)]
    pub fn open_or_create(path: String, options: Option<CreateOptions>) -> Result<Self> {
        Self::open_or_create_impl(path, options)
    }

    /// Synchronously executes an MQL read query, optionally with bound `$param` values,
    /// `timeoutMs`, and/or a cooperative `CancelToken`.
    #[napi]
    pub fn query(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        timeout_ms: Option<f64>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<QueryResult> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        let cancel_flag = match cancel_token {
            Some(tok) => Arc::clone(&tok.flag),
            None => Arc::new(AtomicBool::new(false)),
        };
        let timeout = match timeout_ms {
            Some(ms) => Some(TimeoutGuard::start(ms, Arc::clone(&cancel_flag))?),
            None => None,
        };
        let res = run_resolved_query(&db, &mql, &rust_params, cancel_flag);
        let timed_out = timeout.as_ref().is_some_and(TimeoutGuard::did_timeout);
        let (columns, rows) = res.map_err(|err| map_cancel_napi_err(err, timed_out))?;
        Ok(QueryResult { columns, rows })
    }

    /// Asynchronously executes an MQL read query on libuv's worker thread pool.
    #[napi]
    pub fn query_async(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        timeout_ms: Option<f64>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<AsyncTask<AsyncQueryTask>> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        if let Some(ms) = timeout_ms
            && (!ms.is_finite() || ms < 0.0)
        {
            return Err(Error::new(
                Status::InvalidArg,
                "timeoutMs must be a finite non-negative number",
            ));
        }
        let cancel_flag = match cancel_token {
            Some(tok) => Arc::clone(&tok.flag),
            None => Arc::new(AtomicBool::new(false)),
        };
        Ok(AsyncTask::new(AsyncQueryTask {
            db,
            mql,
            params: rust_params,
            cancel_flag,
            timeout_ms,
        }))
    }

    /// Synchronously executes an MQL read query and returns TIPC columnar binary bytes (`Buffer`)
    /// with zero per-cell JS object creation. Decode with `decodeIpcStream(buf)`.
    #[napi]
    pub fn query_ipc(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        batch_size: Option<u32>,
        timeout_ms: Option<f64>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<Buffer> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        let cancel_flag = match cancel_token {
            Some(tok) => Arc::clone(&tok.flag),
            None => Arc::new(AtomicBool::new(false)),
        };
        let timeout = match timeout_ms {
            Some(ms) => Some(TimeoutGuard::start(ms, Arc::clone(&cancel_flag))?),
            None => None,
        };
        let bs = batch_size
            .map(|n| n as usize)
            .unwrap_or(tucodb::DEFAULT_IPC_BATCH_SIZE);
        let res = db.query_ipc_with_cancel(&mql, &rust_params, bs, cancel_flag);
        let timed_out = timeout.as_ref().is_some_and(TimeoutGuard::did_timeout);
        let bytes = res.map_err(|err| map_cancel_napi_err(err, timed_out))?;
        Ok(Buffer::from(bytes))
    }

    /// Asynchronously executes an MQL read query on libuv's worker pool and resolves to TIPC
    /// columnar binary bytes (`Buffer`).
    #[napi]
    pub fn query_ipc_async(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        batch_size: Option<u32>,
        timeout_ms: Option<f64>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<AsyncTask<AsyncQueryIpcTask>> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        if let Some(ms) = timeout_ms
            && (!ms.is_finite() || ms < 0.0)
        {
            return Err(Error::new(
                Status::InvalidArg,
                "timeoutMs must be a finite non-negative number",
            ));
        }
        let cancel_flag = match cancel_token {
            Some(tok) => Arc::clone(&tok.flag),
            None => Arc::new(AtomicBool::new(false)),
        };
        let bs = batch_size
            .map(|n| n as usize)
            .unwrap_or(tucodb::DEFAULT_IPC_BATCH_SIZE);
        Ok(AsyncTask::new(AsyncQueryIpcTask {
            db,
            mql,
            params: rust_params,
            batch_size: bs,
            cancel_flag,
            timeout_ms,
        }))
    }

    /// Opens a lazy, cancellable `RowStream` for an MQL read query.
    #[napi]
    pub fn query_stream(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        timeout_ms: Option<f64>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<JsRowStream> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        let cancel_flag = match cancel_token {
            Some(tok) => Arc::clone(&tok.flag),
            None => Arc::new(AtomicBool::new(false)),
        };
        let timeout = match timeout_ms {
            Some(ms) => Some(TimeoutGuard::start(ms, Arc::clone(&cancel_flag))?),
            None => None,
        };
        let stream = db
            .query_stream_with_cancel(&mql, &rust_params, Arc::clone(&cancel_flag))
            .map_err(|err| {
                let timed_out = timeout.as_ref().is_some_and(TimeoutGuard::did_timeout);
                map_cancel_napi_err(err, timed_out)
            })?;
        let columns: Arc<[String]> = Arc::from(stream.columns());
        let catalog = Arc::clone(db.catalog());
        Ok(JsRowStream {
            columns,
            cancel_flag,
            inner: Arc::new(Mutex::new(Some(StreamState {
                stream,
                catalog,
                timeout,
            }))),
        })
    }

    /// Synchronously executes an MQL update statement (`INSERT`, `SET`, `REMOVE`, `[DETACH] DELETE`,
    /// `CREATE/DROP TEXT|BM25 INDEX`) inside an auto-committed atomic write transaction.
    #[napi]
    pub fn execute(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        timeout_ms: Option<f64>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<JsMutationSummary> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        let cancel_flag = match cancel_token {
            Some(tok) => Arc::clone(&tok.flag),
            None => Arc::new(AtomicBool::new(false)),
        };
        let timeout = match timeout_ms {
            Some(ms) => Some(TimeoutGuard::start(ms, Arc::clone(&cancel_flag))?),
            None => None,
        };
        let res = db.execute_with_cancel(&mql, &rust_params, cancel_flag);
        let timed_out = timeout.as_ref().is_some_and(TimeoutGuard::did_timeout);
        let summary = res.map_err(|err| map_cancel_napi_err(err, timed_out))?;
        Ok(JsMutationSummary::from_rust(summary))
    }

    /// Asynchronously executes an MQL update statement on libuv's worker thread pool.
    #[napi]
    pub fn execute_async(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        timeout_ms: Option<f64>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<AsyncTask<AsyncExecuteTask>> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        if let Some(ms) = timeout_ms
            && (!ms.is_finite() || ms < 0.0)
        {
            return Err(Error::new(
                Status::InvalidArg,
                "timeoutMs must be a finite non-negative number",
            ));
        }
        let cancel_flag = match cancel_token {
            Some(tok) => Arc::clone(&tok.flag),
            None => Arc::new(AtomicBool::new(false)),
        };
        Ok(AsyncTask::new(AsyncExecuteTask {
            db,
            mql,
            params: rust_params,
            cancel_flag,
            timeout_ms,
        }))
    }

    /// Begins an explicit ACID write transaction backed by the page-level rollback journal.
    #[napi]
    pub fn begin_write(&self) -> Result<JsWriteTransaction> {
        let db = self.active_db()?;
        let tx = db.begin_write_owned().map_err(to_napi_err)?;
        Ok(JsWriteTransaction { inner: Some(tx) })
    }

    /// Persists catalog statistics/metadata and flushes all dirty buffer pages to disk.
    #[napi]
    pub fn flush(&self) -> Result<()> {
        let db = self.active_db()?;
        db.flush().map_err(to_napi_err)
    }

    /// Returns a snapshot of catalog statistics (node/edge/property/index/page counts).
    #[napi]
    pub fn stats(&self) -> Result<JsDatabaseStats> {
        let db = self.active_db()?;
        let stats = db.stats().map_err(to_napi_err)?;
        Ok(JsDatabaseStats::from_rust(stats))
    }

    /// Checks the on-disk structure of the database (B+Trees, paired trees, stats, page
    /// ownership, free list, search indexes, and tensor extents). Returns an array of problems
    /// found (empty when intact).
    #[napi]
    pub fn check_integrity(&self) -> Result<Vec<String>> {
        let db = self.active_db()?;
        db.check_integrity().map_err(to_napi_err)
    }

    /// Generates an `EXPLAIN` or `EXPLAIN ANALYZE` report for an MQL query.
    #[napi]
    pub fn explain(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        options: Option<ExplainOptions>,
    ) -> Result<JsExplainReport> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        let analyze = options.and_then(|o| o.analyze).unwrap_or(false);
        let report = db
            .explain_with_params(&mql, &rust_params, analyze)
            .map_err(to_napi_err)?;
        Ok(JsExplainReport::from_rust(report))
    }

    /// Asynchronously generates an `EXPLAIN` or `EXPLAIN ANALYZE` report on libuv's worker pool.
    #[napi]
    pub fn explain_async(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        options: Option<ExplainOptions>,
    ) -> Result<AsyncTask<AsyncExplainTask>> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        let analyze = options.and_then(|o| o.analyze).unwrap_or(false);
        Ok(AsyncTask::new(AsyncExplainTask {
            db,
            mql,
            params: rust_params,
            analyze,
        }))
    }

    /// Closes the database handle and immediately releases its OS file lock.
    #[napi]
    pub fn close(&mut self) {
        self.inner = None;
    }

    #[napi(getter)]
    pub fn path(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    #[napi(getter)]
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    #[napi(getter)]
    pub fn is_closed(&self) -> bool {
        self.inner.is_none()
    }
}

/// Multi-graph workspace mapping logical graph names to open `Database` handles.
#[napi(js_name = "Workspace")]
pub struct JsWorkspace {
    inner: Arc<GraphWorkspace>,
}

#[napi]
impl JsWorkspace {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(GraphWorkspace::new()),
        }
    }

    #[napi]
    pub fn attach(&self, name: String, db: &JsDatabase) -> Result<()> {
        let handle = db.active_db()?;
        self.inner.attach(&name, handle).map_err(to_napi_err)
    }

    #[napi]
    pub fn detach(&self, name: String) -> bool {
        self.inner.detach(&name).is_some()
    }

    #[napi]
    pub fn set_default(&self, name: String) -> Result<()> {
        self.inner.set_default(&name).map_err(to_napi_err)
    }

    #[napi]
    pub fn graph_names(&self) -> Vec<String> {
        self.inner.list()
    }

    #[napi]
    pub fn query(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<QueryResult> {
        let rust_params = match params {
            Some(obj) => js_object_to_params(&obj)?,
            None => Params::new(),
        };
        let cancel = cancel_token
            .map(|t| Arc::clone(&t.flag))
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let res = self
            .inner
            .query_with_params_and_cancel(&mql, &rust_params, cancel)
            .map_err(to_napi_err)?;
        let columns: Arc<[String]> = Arc::from(res.columns());
        let rows: Vec<Vec<ResolvedValue>> = res
            .into_rows()
            .into_iter()
            .map(|r| r.into_iter().map(ResolvedValue::from_core).collect())
            .collect();
        Ok(QueryResult { columns, rows })
    }

    #[napi]
    pub fn query_ipc(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        batch_size: Option<u32>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<Buffer> {
        let rust_params = match params {
            Some(obj) => js_object_to_params(&obj)?,
            None => Params::new(),
        };
        let cancel = cancel_token
            .map(|t| Arc::clone(&t.flag))
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let bsize = batch_size
            .map(|b| b as usize)
            .unwrap_or(DEFAULT_IPC_BATCH_SIZE);
        let bytes = self
            .inner
            .query_ipc_with_params_and_cancel(&mql, &rust_params, bsize, cancel)
            .map_err(to_napi_err)?;
        Ok(Buffer::from(bytes))
    }

    #[napi]
    pub fn execute(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<JsMutationSummary> {
        let rust_params = match params {
            Some(obj) => js_object_to_params(&obj)?,
            None => Params::new(),
        };
        let cancel = cancel_token
            .map(|t| Arc::clone(&t.flag))
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let summary = self
            .inner
            .execute_with_params_and_cancel(&mql, &rust_params, cancel)
            .map_err(to_napi_err)?;
        Ok(JsMutationSummary::from_rust(summary))
    }

    #[napi]
    pub fn explain(
        &self,
        mql: String,
        params: Option<Object<'_>>,
        options: Option<ExplainOptions>,
        cancel_token: Option<&JsCancelToken>,
    ) -> Result<JsExplainReport> {
        let rust_params = match params {
            Some(obj) => js_object_to_params(&obj)?,
            None => Params::new(),
        };
        let analyze = options.and_then(|o| o.analyze).unwrap_or(false);
        let cancel = cancel_token
            .map(|t| Arc::clone(&t.flag))
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let report = self
            .inner
            .explain_with_params_and_cancel(&mql, &rust_params, analyze, cancel)
            .map_err(to_napi_err)?;
        Ok(JsExplainReport::from_rust(report))
    }
}

impl Default for JsWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

/// Opens an existing single-file database (any filename; magic number verified).
#[napi]
pub fn open(path: String, options: Option<OpenOptions>) -> Result<JsDatabase> {
    JsDatabase::open_impl(path, options)
}

/// Creates and initializes a brand-new empty graph database folder or `.db` file.
#[napi]
pub fn create(path: String, options: Option<CreateOptions>) -> Result<JsDatabase> {
    JsDatabase::create_impl(path, options)
}

/// Opens an existing graph database at `path`, or creates a new empty one if it does not exist.
#[napi]
pub fn open_or_create(path: String, options: Option<CreateOptions>) -> Result<JsDatabase> {
    JsDatabase::open_or_create_impl(path, options)
}

/// Synchronously bulk-imports a Quad Model (`.qm`) file into `outputPath`.
///
/// Passing `"-"` as `inputPath` streams from standard input (`stdin`).
#[napi]
pub fn import_file(
    input_path: String,
    output_path: String,
    options: Option<ImportOptions>,
) -> Result<JsImportSummary> {
    let config = to_import_config(options);
    let (summary, total_secs) = run_import_file(
        &PathBuf::from(input_path),
        &PathBuf::from(output_path),
        config,
    )
    .map_err(to_napi_err)?;
    Ok(JsImportSummary::from_rust(summary, total_secs))
}

/// Asynchronously bulk-imports a Quad Model (`.qm`) file into `outputPath` on libuv's worker pool.
///
/// Passing `"-"` as `inputPath` streams from standard input (`stdin`).
#[napi]
pub fn import_file_async(
    input_path: String,
    output_path: String,
    options: Option<ImportOptions>,
) -> AsyncTask<AsyncImportTask> {
    AsyncTask::new(AsyncImportTask {
        input_path: Some(PathBuf::from(input_path)),
        output_path: PathBuf::from(output_path),
        config: to_import_config(options),
    })
}

/// Synchronously streams a Quad Model (`.qm`) graph from `stdin` into `outputPath` in 4 MB chunks.
#[napi]
pub fn import_stdin(
    output_path: String,
    options: Option<ImportOptions>,
) -> Result<JsImportSummary> {
    let config = to_import_config(options);
    let (summary, total_secs) =
        run_import_stdin(&PathBuf::from(output_path), config).map_err(to_napi_err)?;
    Ok(JsImportSummary::from_rust(summary, total_secs))
}

/// Asynchronously streams a Quad Model (`.qm`) graph from `stdin` into `outputPath` on libuv's worker pool.
#[napi]
pub fn import_stdin_async(
    output_path: String,
    options: Option<ImportOptions>,
) -> AsyncTask<AsyncImportTask> {
    AsyncTask::new(AsyncImportTask {
        input_path: None,
        output_path: PathBuf::from(output_path),
        config: to_import_config(options),
    })
}
