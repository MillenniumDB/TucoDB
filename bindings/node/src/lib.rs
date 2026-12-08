#![deny(unsafe_code)]

mod errors;
mod table;
mod values;

use std::fs;
use std::io::{self, BufReader};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use napi::bindgen_prelude::{
    Array, AsyncTask, Float32Array, Float64Array, JsObjectValue, Object, Unknown,
};
use napi::{Env, Error, Result, Status, Task};
use napi_derive::napi;
use rust_db::catalog::tensor::{MAX_TENSOR_DIM, MIN_TENSOR_DIM};
use rust_db::{BulkImporter, Database, DatabaseConfig, ImportConfig, ImportSummary, Params};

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
) -> rust_db::Result<(ImportSummary, f64)> {
    if input_path.as_os_str() == "-" {
        return run_import_stdin(output_path, config);
    }
    let start = Instant::now();
    let content = fs::read_to_string(input_path)?;
    let mut importer = BulkImporter::new(config)?;
    let summary = importer.import_from_str(&content, output_path)?;
    Ok((summary, start.elapsed().as_secs_f64()))
}

fn run_import_stdin(
    output_path: &PathBuf,
    config: ImportConfig,
) -> rust_db::Result<(ImportSummary, f64)> {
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
        let idx = self.find_column(&name).ok_or_else(|| {
            Error::new(Status::InvalidArg, format!("Unknown column '{}'", name))
        })?;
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

fn run_resolved_query(
    db: &Database,
    mql: &str,
    params: &Params,
) -> rust_db::Result<ResolvedQueryOutput> {
    let result = db.query_with_params(mql, params)?;
    let columns: Arc<[String]> = Arc::from(result.columns());
    let catalog = db.catalog();
    let mut rows = Vec::with_capacity(result.len());
    for row in result.into_rows() {
        let raw_vals = row.into_values();
        let mut resolved = Vec::with_capacity(raw_vals.len());
        for val in raw_vals {
            resolved.push(ResolvedValue::from_engine_value(val, catalog)?);
        }
        rows.push(resolved);
    }
    Ok((columns, rows))
}

pub struct AsyncQueryTask {
    db: Arc<Database>,
    mql: String,
    params: Params,
}

impl Task for AsyncQueryTask {
    type Output = ResolvedQueryOutput;
    type JsValue = QueryResult;

    fn compute(&mut self) -> Result<Self::Output> {
        run_resolved_query(&self.db, &self.mql, &self.params).map_err(to_napi_err)
    }

    fn resolve(&mut self, _env: Env, (columns, rows): Self::Output) -> Result<Self::JsValue> {
        Ok(QueryResult { columns, rows })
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

    fn active_db(&self) -> Result<Arc<Database>> {
        self.inner
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| Error::new(Status::GenericFailure, "[ERR_RUST_DB_CLOSED] Database is closed"))
    }
}

#[napi]
impl JsDatabase {
    /// Opens an existing graph database folder (containing `graph.db`) or `.db` file.
    #[napi(factory)]
    pub fn open(path: String, options: Option<OpenOptions>) -> Result<Self> {
        Self::open_impl(path, options)
    }

    /// Synchronously executes an MQL read query, optionally with bound `$param` values.
    #[napi]
    pub fn query(&self, mql: String, params: Option<Object<'_>>) -> Result<QueryResult> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        let (columns, rows) =
            run_resolved_query(&db, &mql, &rust_params).map_err(to_napi_err)?;
        Ok(QueryResult { columns, rows })
    }

    /// Asynchronously executes an MQL read query on libuv's worker thread pool.
    #[napi]
    pub fn query_async(
        &self,
        mql: String,
        params: Option<Object<'_>>,
    ) -> Result<AsyncTask<AsyncQueryTask>> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(ref obj) => js_object_to_params(obj)?,
            None => Params::new(),
        };
        Ok(AsyncTask::new(AsyncQueryTask {
            db,
            mql,
            params: rust_params,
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

/// Opens an existing graph database folder (containing `graph.db`) or `.db` file.
#[napi]
pub fn open(path: String, options: Option<OpenOptions>) -> Result<JsDatabase> {
    JsDatabase::open_impl(path, options)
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
    let (summary, total_secs) =
        run_import_file(&PathBuf::from(input_path), &PathBuf::from(output_path), config)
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

/// Validates and constructs a 32-bit float tensor (`Float32Array`) for `$param` queries.
#[napi]
pub fn tensor_f32(values: Vec<f64>) -> Result<Float32Array> {
    if values.len() < MIN_TENSOR_DIM || values.len() > MAX_TENSOR_DIM {
        return Err(Error::new(
            Status::InvalidArg,
            format!(
                "Tensor dimension {} out of supported range ({}..={})",
                values.len(),
                MIN_TENSOR_DIM,
                MAX_TENSOR_DIM
            ),
        ));
    }
    let mut out = Vec::with_capacity(values.len());
    for (idx, v) in values.into_iter().enumerate() {
        let f = v as f32;
        if !f.is_finite() {
            return Err(Error::new(
                Status::InvalidArg,
                format!("Tensor contains non-finite value {} at index {}", v, idx),
            ));
        }
        out.push(f);
    }
    Ok(Float32Array::new(out))
}

/// Validates and constructs a 64-bit float tensor (`Float64Array`) for `$param` queries.
#[napi]
pub fn tensor_f64(values: Vec<f64>) -> Result<Float64Array> {
    if values.len() < MIN_TENSOR_DIM || values.len() > MAX_TENSOR_DIM {
        return Err(Error::new(
            Status::InvalidArg,
            format!(
                "Tensor dimension {} out of supported range ({}..={})",
                values.len(),
                MIN_TENSOR_DIM,
                MAX_TENSOR_DIM
            ),
        ));
    }
    if let Some((idx, v)) = values.iter().enumerate().find(|(_, v)| !v.is_finite()) {
        return Err(Error::new(
            Status::InvalidArg,
            format!("Tensor contains non-finite value {} at index {}", v, idx),
        ));
    }
    Ok(Float64Array::new(values))
}
