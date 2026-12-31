//! Low-level `wasm-bindgen` bindings for TucoDB.
//!
//! Designed to run synchronously inside a Dedicated Web Worker (with either persistent OPFS
//! storage via [`WasmOpfsPool`] or ephemeral/snapshot storage via [`WasmMemFs`]), or directly
//! inside non-browser JS runtimes (Node.js, Deno, Bun, Cloudflare Workers).

mod clock;
mod errors;
mod opfs_sah_pool;
pub mod overlay_vfs;
mod table;
mod values;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use js_sys::{Array, Function, Object, Reflect, Uint8Array};
use tucodb::platform::time::Instant;
use tucodb::{
    BulkImporter, DEFAULT_IPC_BATCH_SIZE, Database, DatabaseConfig, DatabaseStats, ExplainReport,
    GraphCatalog, GraphWorkspace, ImportConfig, ImportSummary, InterruptHook, IpcBatchBuffer,
    IpcStreamWriter, MemFs, MutationSummary, OpenMode, OwnedWriteTransaction,
    QueryResult as EngineQueryResult, RowStream as EngineRowStream, StatementOutput,
    ValueResolver as CoreValueResolver, Vfs, encode_ipc_batch_buffer,
};
use wasm_bindgen::prelude::*;

/// Records of each of the six kinds that an OPFS import keeps in memory before it sorts them on
/// disk: at most some 70 MB in all.
const SORT_IN_MEMORY: usize = 500_000;

use crate::errors::{invalid_arg, io_err, make_coded_err, to_js_err};
use crate::opfs_sah_pool::{OpfsSahPoolBackend, OpfsSahPoolVfs};
use crate::table::format_ascii_table;
use crate::values::{JsOutput, ResolvedValue, ValueResolver, js_value_to_params};

const DEFAULT_BATCH_SIZE: u32 = 1024;

/// Automatically invoked when the WASM module is instantiated. Installs panic formatting and
/// wires JS `performance.now()` / `Date.now()` into `tucodb::platform::time`.
#[wasm_bindgen(start)]
pub fn init_wasm() {
    #[cfg(feature = "console_error_panic_hook")]
    console_error_panic_hook::set_once();
    clock::install_js_clock();
}

fn column_key(col: &str, strip_prefix: bool) -> &str {
    if strip_prefix {
        col.strip_prefix('?').unwrap_or(col)
    } else {
        col
    }
}

fn set_prop(obj: &Object, key: &str, val: JsValue) -> Result<(), JsValue> {
    Reflect::set(obj, &JsValue::from_str(key), &val)?;
    Ok(())
}

fn get_opt_bool(options: &JsValue, key: &str) -> Result<Option<bool>, JsValue> {
    if options.is_undefined() || options.is_null() {
        return Ok(None);
    }
    let val = Reflect::get(options, &JsValue::from_str(key))?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    val.as_bool()
        .map(Some)
        .ok_or_else(|| invalid_arg(format!("options.{} must be a boolean", key)))
}

fn get_opt_u32(options: &JsValue, key: &str) -> Result<Option<u32>, JsValue> {
    if options.is_undefined() || options.is_null() {
        return Ok(None);
    }
    let val = Reflect::get(options, &JsValue::from_str(key))?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    let Some(n) = val.as_f64() else {
        return Err(invalid_arg(format!("options.{} must be a number", key)));
    };
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > (u32::MAX as f64) {
        return Err(invalid_arg(format!(
            "options.{} must be a non-negative 32-bit integer",
            key
        )));
    }
    Ok(Some(n as u32))
}

fn build_db_config(
    vfs: Vfs,
    options: &JsValue,
    allow_read_only: bool,
) -> Result<DatabaseConfig, JsValue> {
    let mut cfg = DatabaseConfig::default().with_vfs(vfs);
    if !options.is_undefined() && !options.is_null() {
        if !options.is_object() {
            return Err(invalid_arg("options must be an object"));
        }
        if allow_read_only && let Some(ro) = get_opt_bool(options, "readOnly")? {
            cfg = cfg.with_read_only(ro);
        }
        if let Some(mb) = get_opt_u32(options, "bufferPoolMb")? {
            if mb == 0 {
                return Err(invalid_arg("options.bufferPoolMb must be >= 1"));
            }
            cfg = cfg.with_buffer_pool_mb(mb as usize);
        }
        if let Some(lock_file) = get_opt_bool(options, "lockFile")? {
            cfg = cfg.with_lock_file(lock_file);
        }
    }
    Ok(cfg)
}

/// Extracts an optional `SharedArrayBuffer`-backed `Int32Array` cancellation probe from
/// `options` (`{ cancelFlag?: Int32Array, cancelFlagIndex?: number }`).
///
/// When present on single-threaded `wasm32`, the returned [`InterruptHook`] polls
/// `Atomics.load(cancelFlag, idx) !== 0` every 1024 engine checks so the main thread can
/// interrupt a long-running query mid-scan via `Atomics.store(cancelFlag, idx, 1)`.
fn extract_interrupt_hook(options: &JsValue) -> Result<Option<InterruptHook>, JsValue> {
    if options.is_undefined() || options.is_null() {
        return Ok(None);
    }
    if !options.is_object() {
        return Err(invalid_arg("options must be an object"));
    }
    let flag_val = Reflect::get(options, &JsValue::from_str("cancelFlag"))?;
    if flag_val.is_undefined() || flag_val.is_null() {
        return Ok(None);
    }
    let idx = get_opt_u32(options, "cancelFlagIndex")?.unwrap_or(0);

    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    {
        use js_sys::{Atomics, Int32Array};
        use wasm_bindgen::JsCast;

        let arr: Int32Array = flag_val.dyn_into().map_err(|_| {
            invalid_arg("options.cancelFlag must be an Int32Array (e.g. over a SharedArrayBuffer)")
        })?;
        if idx >= arr.length() {
            return Err(invalid_arg(format!(
                "options.cancelFlagIndex {} out of bounds for Int32Array of length {}",
                idx,
                arr.length()
            )));
        }

        struct WorkerCancelFlag {
            arr: Int32Array,
            idx: u32,
        }
        // SAFETY: Compiled only on single-threaded wasm32 without atomics; only this Worker thread
        // ever invokes the hook.
        unsafe impl Send for WorkerCancelFlag {}
        unsafe impl Sync for WorkerCancelFlag {}

        let shared = WorkerCancelFlag { arr, idx };
        let hook: InterruptHook = Arc::new(move || {
            Atomics::load(&shared.arr, shared.idx)
                .map(|v| v != 0)
                .unwrap_or_else(|_| shared.arr.get_index(shared.idx) != 0)
        });
        Ok(Some(hook))
    }

    #[cfg(not(all(target_arch = "wasm32", not(target_feature = "atomics"))))]
    {
        let _ = (flag_val, idx);
        Ok(None)
    }
}

fn mutation_summary_to_js(summary: MutationSummary) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    set_prop(
        &obj,
        "nodesCreated",
        JsValue::from_f64(summary.nodes_created as f64),
    )?;
    set_prop(
        &obj,
        "nodesDeleted",
        JsValue::from_f64(summary.nodes_deleted as f64),
    )?;
    set_prop(
        &obj,
        "edgesCreated",
        JsValue::from_f64(summary.edges_created as f64),
    )?;
    set_prop(
        &obj,
        "edgesDeleted",
        JsValue::from_f64(summary.edges_deleted as f64),
    )?;
    set_prop(
        &obj,
        "labelsAdded",
        JsValue::from_f64(summary.labels_added as f64),
    )?;
    set_prop(
        &obj,
        "labelsRemoved",
        JsValue::from_f64(summary.labels_removed as f64),
    )?;
    set_prop(
        &obj,
        "propertiesSet",
        JsValue::from_f64(summary.properties_set as f64),
    )?;
    set_prop(
        &obj,
        "propertiesRemoved",
        JsValue::from_f64(summary.properties_removed as f64),
    )?;
    set_prop(
        &obj,
        "indexesCreated",
        JsValue::from_f64(summary.indexes_created as f64),
    )?;
    set_prop(
        &obj,
        "indexesDropped",
        JsValue::from_f64(summary.indexes_dropped as f64),
    )?;
    set_prop(&obj, "isEmpty", JsValue::from_bool(summary.is_empty()))?;
    Ok(obj.into())
}

fn db_stats_to_js(stats: DatabaseStats) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    set_prop(
        &obj,
        "nodeCount",
        JsValue::from_f64(stats.node_count as f64),
    )?;
    set_prop(
        &obj,
        "edgeCount",
        JsValue::from_f64(stats.edge_count as f64),
    )?;
    set_prop(
        &obj,
        "nodeLabelCount",
        JsValue::from_f64(stats.node_label_count as f64),
    )?;
    set_prop(
        &obj,
        "nodeKeyCount",
        JsValue::from_f64(stats.node_key_count as f64),
    )?;
    set_prop(
        &obj,
        "edgeKeyCount",
        JsValue::from_f64(stats.edge_key_count as f64),
    )?;
    set_prop(
        &obj,
        "labelCount",
        JsValue::from_f64(stats.label_count as f64),
    )?;
    set_prop(&obj, "keyCount", JsValue::from_f64(stats.key_count as f64))?;
    set_prop(
        &obj,
        "secondaryIndexCount",
        JsValue::from_f64(stats.secondary_index_count as f64),
    )?;
    set_prop(
        &obj,
        "pageCount",
        JsValue::from_f64(stats.page_count as f64),
    )?;
    Ok(obj.into())
}

fn explain_report_to_js(report: ExplainReport) -> Result<JsValue, JsValue> {
    let total_time_ms = report.total_time().as_secs_f64() * 1000.0;
    let text = report.to_string();
    let obj = Object::new();
    set_prop(&obj, "analyze", JsValue::from_bool(report.analyze))?;
    set_prop(
        &obj,
        "parseTimeMs",
        JsValue::from_f64(report.parse_time.as_secs_f64() * 1000.0),
    )?;
    set_prop(
        &obj,
        "optimizeTimeMs",
        JsValue::from_f64(report.optimize_time.as_secs_f64() * 1000.0),
    )?;
    if let Some(exec) = report.execution_time {
        set_prop(
            &obj,
            "executionTimeMs",
            JsValue::from_f64(exec.as_secs_f64() * 1000.0),
        )?;
    }
    set_prop(&obj, "totalTimeMs", JsValue::from_f64(total_time_ms))?;
    if let Some(rows) = report.result_rows {
        set_prop(&obj, "resultRows", JsValue::from_f64(rows as f64))?;
    }
    set_prop(
        &obj,
        "totalVars",
        JsValue::from_f64(report.total_vars as f64),
    )?;
    set_prop(
        &obj,
        "namedVars",
        JsValue::from_f64(report.named_vars as f64),
    )?;
    set_prop(
        &obj,
        "anonymousVars",
        JsValue::from_f64(report.anonymous_vars as f64),
    )?;
    set_prop(&obj, "text", JsValue::from_str(&text))?;
    Ok(obj.into())
}

fn import_summary_to_js(summary: ImportSummary, total_secs: f64) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    set_prop(
        &obj,
        "nodeCount",
        JsValue::from_f64(summary.node_count as f64),
    )?;
    set_prop(
        &obj,
        "edgeCount",
        JsValue::from_f64(summary.edge_count as f64),
    )?;
    set_prop(
        &obj,
        "nodeLabelCount",
        JsValue::from_f64(summary.node_label_count as f64),
    )?;
    set_prop(
        &obj,
        "nodeKeyCount",
        JsValue::from_f64(summary.node_key_count as f64),
    )?;
    set_prop(
        &obj,
        "edgeKeyCount",
        JsValue::from_f64(summary.edge_key_count as f64),
    )?;
    set_prop(
        &obj,
        "totalPages",
        JsValue::from_f64(summary.total_pages as f64),
    )?;
    set_prop(
        &obj,
        "parsingErrors",
        JsValue::from_f64(summary.parsing_errors as f64),
    )?;
    let errs = Array::new_with_length(summary.error_messages.len() as u32);
    for (i, msg) in summary.error_messages.iter().enumerate() {
        errs.set(i as u32, JsValue::from_str(msg));
    }
    set_prop(&obj, "errorMessages", errs.into())?;
    set_prop(&obj, "totalSecs", JsValue::from_f64(total_secs))?;
    Ok(obj.into())
}

fn bundle_to_js(files: Vec<(String, Vec<u8>)>) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    for (name, bytes) in files {
        let arr = Uint8Array::from(bytes.as_slice());
        set_prop(&obj, &name, arr.into())?;
    }
    Ok(obj.into())
}

fn extract_bundle_entries(files: &JsValue) -> Result<Vec<(String, Vec<u8>)>, JsValue> {
    if !files.is_object() || files.is_null() || Array::is_array(files) {
        return Err(invalid_arg(
            "files must be a plain object mapping file names to Uint8Array",
        ));
    }
    let obj = Object::from(files.clone());
    let keys = Object::keys(&obj);
    let mut out = Vec::with_capacity(keys.length() as usize);
    for i in 0..keys.length() {
        let key_js = keys.get(i);
        let Some(name) = key_js.as_string() else {
            continue;
        };
        if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
            return Err(invalid_arg(format!(
                "Invalid bundle file name '{}': must be a plain file name",
                name
            )));
        }
        let val = Reflect::get(&obj, &key_js)?;
        let bytes = val
            .dyn_into::<Uint8Array>()
            .map_err(|_| invalid_arg(format!("Bundle entry '{}' must be a Uint8Array", name)))?
            .to_vec();
        out.push((name, bytes));
    }
    Ok(out)
}

fn resolve_engine_row(
    row: tucodb::Row,
    resolver: &mut ValueResolver<'_>,
) -> tucodb::Result<Vec<ResolvedValue>> {
    row.into_values()
        .into_iter()
        .map(|val| resolver.resolve(val))
        .collect()
}

fn resolve_engine_result(
    result: EngineQueryResult,
    catalog: &GraphCatalog,
) -> tucodb::Result<WasmQueryResult> {
    let columns: Arc<[String]> = Arc::from(result.columns());
    let mut resolver = ValueResolver::new(catalog);
    let mut rows = Vec::with_capacity(result.len());
    for row in result.into_rows() {
        rows.push(resolve_engine_row(row, &mut resolver)?);
    }
    Ok(WasmQueryResult { columns, rows })
}

fn row_values_to_js_array(values: &[ResolvedValue], output: JsOutput) -> Result<Array, JsValue> {
    let arr = Array::new_with_length(values.len() as u32);
    for (i, val) in values.iter().enumerate() {
        arr.set(i as u32, val.to_js(output)?);
    }
    Ok(arr)
}

// ---------------------------------------------------------------------------
// Virtual File System handles exposed to JS
// ---------------------------------------------------------------------------

/// Lean in-memory virtual file system for ephemeral databases and snapshot import/export.
#[wasm_bindgen]
pub struct WasmMemFs {
    fs: Arc<MemFs>,
}

#[wasm_bindgen]
impl WasmMemFs {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self { fs: MemFs::new() }
    }

    #[wasm_bindgen(js_name = "writeFile")]
    pub fn write_file(&self, path: &str, bytes: &[u8]) -> Result<(), JsValue> {
        self.fs
            .write_file(path, bytes.to_vec())
            .map_err(|e| io_err(e.to_string()))
    }

    #[wasm_bindgen(js_name = "readFile")]
    pub fn read_file(&self, path: &str) -> Result<Uint8Array, JsValue> {
        let data = self.fs.read_file(path).map_err(|e| io_err(e.to_string()))?;
        Ok(Uint8Array::from(data.as_slice()))
    }

    #[wasm_bindgen(js_name = "listFiles")]
    pub fn list_files(&self) -> Vec<String> {
        self.fs
            .list_files()
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    /// Snapshots all files in `dir` (e.g., `graph.db`) as a plain JS
    /// object `{ [fileName]: Uint8Array }`.
    #[wasm_bindgen(js_name = "snapshotDir")]
    pub fn snapshot_dir(&self, dir: &str) -> Result<JsValue, JsValue> {
        let files = self
            .fs
            .snapshot_dir(dir)
            .map_err(|e| io_err(e.to_string()))?;
        bundle_to_js(files)
    }

    /// Loads a `{ [fileName]: Uint8Array }` bundle into `dir`.
    #[wasm_bindgen(js_name = "loadDir")]
    pub fn load_dir(&self, dir: &str, files: &JsValue) -> Result<(), JsValue> {
        let entries = extract_bundle_entries(files)?;
        let dir_path = Path::new(dir);
        for (name, bytes) in entries {
            self.fs
                .write_file(dir_path.join(name), bytes)
                .map_err(|e| io_err(e.to_string()))?;
        }
        Ok(())
    }
}

impl Default for WasmMemFs {
    fn default() -> Self {
        Self::new()
    }
}

/// Persistent OPFS `FileSystemSyncAccessHandle` pool for Dedicated Web Workers.
#[wasm_bindgen]
pub struct WasmOpfsPool {
    pool: Arc<OpfsSahPoolVfs>,
}

#[wasm_bindgen]
impl WasmOpfsPool {
    /// Opens or creates an OPFS SAH pool inside `navigator.storage.getDirectory()`.
    /// Must be called from a Dedicated Web Worker.
    pub async fn open(
        pool_dir: Option<String>,
        capacity: Option<u32>,
    ) -> Result<WasmOpfsPool, JsValue> {
        let dir = pool_dir.unwrap_or_else(|| "tucodb".to_string());
        let cap = capacity.unwrap_or(16);
        let pool = OpfsSahPoolVfs::open(&dir, cap).await?;
        Ok(Self { pool })
    }

    /// Asynchronously ensures at least `minFree` unused handles are available in the pool.
    pub async fn replenish(&self, min_free: Option<u32>) -> Result<u32, JsValue> {
        self.pool.replenish(min_free.unwrap_or(4)).await
    }

    #[wasm_bindgen(getter)]
    pub fn capacity(&self) -> u32 {
        self.pool.capacity()
    }

    #[wasm_bindgen(getter, js_name = "freeCount")]
    pub fn free_count(&self) -> u32 {
        self.pool.free_count()
    }

    #[wasm_bindgen(js_name = "listFiles")]
    pub fn list_files(&self) -> Vec<String> {
        self.pool
            .list_files()
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    #[wasm_bindgen(js_name = "importFile")]
    pub fn import_file(&self, path: &str, bytes: &Uint8Array) -> Result<(), JsValue> {
        self.pool
            .import_file_js(Path::new(path), bytes)
            .map_err(|e| io_err(e.to_string()))
    }

    /// Streams a JS `Uint8Array` chunk directly into OPFS at `offset` with zero WASM linear memory
    /// allocation, enabling multi-gigabyte `graph.db` imports.
    #[wasm_bindgen(js_name = "importFileChunk")]
    pub fn import_file_chunk(
        &self,
        path: &str,
        offset: f64,
        chunk: &Uint8Array,
        create_truncate: bool,
    ) -> Result<(), JsValue> {
        if !offset.is_finite() || offset < 0.0 || offset.fract() != 0.0 {
            return Err(invalid_arg("offset must be a non-negative integer"));
        }
        self.pool
            .import_file_chunk(Path::new(path), offset as u64, chunk, create_truncate)
            .map_err(|e| io_err(e.to_string()))
    }

    #[wasm_bindgen(js_name = "flushFile")]
    pub fn flush_file(&self, path: &str) -> Result<(), JsValue> {
        self.pool
            .flush_file(Path::new(path))
            .map_err(|e| io_err(e.to_string()))
    }

    #[wasm_bindgen(js_name = "removeFile")]
    pub fn remove_file(&self, path: &str) -> Result<(), JsValue> {
        self.pool
            .remove_file(Path::new(path))
            .map_err(|e| io_err(e.to_string()))
    }

    #[wasm_bindgen(js_name = "loadDir")]
    pub fn load_dir(&self, dir: &str, files: &JsValue) -> Result<(), JsValue> {
        let entries = extract_bundle_entries(files)?;
        let dir_path = Path::new(dir);
        for (name, bytes) in entries {
            self.pool
                .import_file(&dir_path.join(name), &bytes)
                .map_err(|e| io_err(e.to_string()))?;
        }
        Ok(())
    }

    #[wasm_bindgen(js_name = "exportDir")]
    pub fn export_dir(&self, dir: &str) -> Result<JsValue, JsValue> {
        let files = self
            .pool
            .export_dir(Path::new(dir))
            .map_err(|e| io_err(e.to_string()))?;
        bundle_to_js(files)
    }

    /// Flushes and closes every OPFS `FileSystemSyncAccessHandle` in this pool.
    pub fn close(&self) {
        self.pool.close();
    }
}

// ---------------------------------------------------------------------------
// Query Results, Rows, and Streaming Iterators
// ---------------------------------------------------------------------------

/// A single materialized result row from an MQL query.
#[wasm_bindgen]
pub struct WasmRow {
    columns: Arc<[String]>,
    values: Arc<[ResolvedValue]>,
}

impl WasmRow {
    fn resolve_index(&self, idx: i32) -> Result<usize, JsValue> {
        let len = self.values.len() as i32;
        let resolved = if idx < 0 { len + idx } else { idx };
        if resolved < 0 || resolved >= len {
            return Err(invalid_arg("Row index out of range"));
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

#[wasm_bindgen]
impl WasmRow {
    #[wasm_bindgen(getter)]
    pub fn columns(&self) -> Vec<String> {
        self.columns.to_vec()
    }

    #[wasm_bindgen(getter)]
    pub fn length(&self) -> u32 {
        self.values.len() as u32
    }

    pub fn at(&self, index: i32) -> Result<JsValue, JsValue> {
        let i = self.resolve_index(index)?;
        self.values[i].to_js(JsOutput::Class)
    }

    pub fn get(&self, name: &str) -> Result<JsValue, JsValue> {
        let idx = self
            .find_column(name)
            .ok_or_else(|| invalid_arg(format!("Unknown column '{}'", name)))?;
        self.values[idx].to_js(JsOutput::Class)
    }

    pub fn values(&self) -> Result<Array, JsValue> {
        row_values_to_js_array(&self.values, JsOutput::Class)
    }

    #[wasm_bindgen(js_name = "toObject")]
    pub fn to_object(&self, strip_prefix: Option<bool>) -> Result<Object, JsValue> {
        let strip = strip_prefix.unwrap_or(true);
        let obj = Object::new();
        for (col, val) in self.columns.iter().zip(self.values.iter()) {
            set_prop(&obj, column_key(col, strip), val.to_js(JsOutput::Class)?)?;
        }
        Ok(obj)
    }

    #[wasm_bindgen(js_name = "toString")]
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

/// Materialized result set returned by `WasmDatabase.query()`.
#[wasm_bindgen]
pub struct WasmQueryResult {
    columns: Arc<[String]>,
    rows: Vec<Vec<ResolvedValue>>,
}

#[wasm_bindgen]
impl WasmQueryResult {
    #[wasm_bindgen(getter)]
    pub fn columns(&self) -> Vec<String> {
        self.columns.to_vec()
    }

    #[wasm_bindgen(getter)]
    pub fn length(&self) -> u32 {
        self.rows.len() as u32
    }

    pub fn at(&self, index: i32) -> Result<WasmRow, JsValue> {
        let len = self.rows.len() as i32;
        let resolved = if index < 0 { len + index } else { index };
        if resolved < 0 || resolved >= len {
            return Err(invalid_arg("QueryResult index out of range"));
        }
        Ok(WasmRow {
            columns: Arc::clone(&self.columns),
            values: Arc::from(self.rows[resolved as usize].clone()),
        })
    }

    pub fn rows(&self) -> Array {
        let arr = Array::new_with_length(self.rows.len() as u32);
        for (i, row) in self.rows.iter().enumerate() {
            let wasm_row = WasmRow {
                columns: Arc::clone(&self.columns),
                values: Arc::from(row.clone()),
            };
            arr.set(i as u32, JsValue::from(wasm_row));
        }
        arr
    }

    /// Returns all rows as a compact JS `Array<Array<QueryValue>>` for efficient Worker RPC transfer.
    /// Tensors and graph objects are in wire form (see [`JsOutput::Wire`]), not classes.
    #[wasm_bindgen(js_name = "toRawRows")]
    pub fn to_raw_rows(&self) -> Result<Array, JsValue> {
        let arr = Array::new_with_length(self.rows.len() as u32);
        for (i, row) in self.rows.iter().enumerate() {
            arr.set(
                i as u32,
                row_values_to_js_array(row, JsOutput::Wire)?.into(),
            );
        }
        Ok(arr)
    }

    #[wasm_bindgen(js_name = "toObjects")]
    pub fn to_objects(&self, strip_prefix: Option<bool>) -> Result<Array, JsValue> {
        let strip = strip_prefix.unwrap_or(true);
        let arr = Array::new_with_length(self.rows.len() as u32);
        for (idx, row) in self.rows.iter().enumerate() {
            let obj = Object::new();
            for (col, val) in self.columns.iter().zip(row.iter()) {
                set_prop(&obj, column_key(col, strip), val.to_js(JsOutput::Class)?)?;
            }
            arr.set(idx as u32, obj.into());
        }
        Ok(arr)
    }

    #[wasm_bindgen(js_name = "toString")]
    #[allow(clippy::inherent_to_string)]
    pub fn to_string(&self) -> String {
        format_ascii_table(&self.columns, &self.rows)
    }
}

struct StreamInner {
    stream: EngineRowStream,
    catalog: Arc<GraphCatalog>,
}

/// Lazy, cancellable streaming iterator over MQL query results returned by `WasmDatabase.queryStream()`.
#[wasm_bindgen]
pub struct WasmRowStream {
    columns: Arc<[String]>,
    cancel_flag: Arc<AtomicBool>,
    inner: Option<StreamInner>,
}

impl WasmRowStream {
    fn new(stream: EngineRowStream, cancel_flag: Arc<AtomicBool>, db: &Database) -> Self {
        Self {
            columns: Arc::from(stream.columns()),
            cancel_flag,
            inner: Some(StreamInner {
                stream,
                catalog: Arc::clone(db.catalog()),
            }),
        }
    }

    fn pull_batch_resolved(&mut self, max_rows: usize) -> Result<Vec<Vec<ResolvedValue>>, JsValue> {
        let Some(state) = self.inner.as_mut() else {
            return Ok(Vec::new());
        };

        let catalog = Arc::clone(&state.catalog);
        let mut resolver = ValueResolver::new(&catalog);
        let mut batch = Vec::with_capacity(max_rows.min(1024));
        let mut exhausted = false;
        for _ in 0..max_rows {
            match state.stream.next_row() {
                Ok(Some(row)) => match resolve_engine_row(row, &mut resolver) {
                    Ok(vals) => batch.push(vals),
                    Err(err) => {
                        self.inner = None;
                        return Err(to_js_err(err));
                    }
                },
                Ok(None) => {
                    exhausted = true;
                    break;
                }
                Err(err) => {
                    self.inner = None;
                    return Err(to_js_err(err));
                }
            }
        }
        if exhausted {
            self.inner = None;
        }
        Ok(batch)
    }
}

#[wasm_bindgen]
impl WasmRowStream {
    #[wasm_bindgen(getter)]
    pub fn columns(&self) -> Vec<String> {
        self.columns.to_vec()
    }

    #[wasm_bindgen(getter, js_name = "isClosed")]
    pub fn is_closed(&self) -> bool {
        self.inner.is_none()
    }

    #[wasm_bindgen(getter, js_name = "isCancelled")]
    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::Relaxed)
    }

    /// Pulls the next row, or returns `undefined` when exhausted.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<WasmRow>, JsValue> {
        let mut batch = self.pull_batch_resolved(1)?;
        Ok(batch.pop().map(|vals| WasmRow {
            columns: Arc::clone(&self.columns),
            values: Arc::from(vals),
        }))
    }

    /// Pulls up to `size` rows (default: 1024) as an array of [`WasmRow`] objects.
    #[wasm_bindgen(js_name = "nextBatch")]
    pub fn next_batch(&mut self, size: Option<u32>) -> Result<Array, JsValue> {
        let max_rows = size.unwrap_or(DEFAULT_BATCH_SIZE);
        if max_rows == 0 {
            return Err(invalid_arg("Batch size must be >= 1"));
        }
        let batch = self.pull_batch_resolved(max_rows as usize)?;
        let arr = Array::new_with_length(batch.len() as u32);
        for (i, vals) in batch.into_iter().enumerate() {
            let row = WasmRow {
                columns: Arc::clone(&self.columns),
                values: Arc::from(vals),
            };
            arr.set(i as u32, JsValue::from(row));
        }
        Ok(arr)
    }

    /// Pulls up to `size` rows (default: 1024) encoded as a standalone TIPC binary stream
    /// (`Uint8Array`), or returns `null` when the stream is exhausted.
    #[wasm_bindgen(js_name = "nextBatchIpc")]
    pub fn next_batch_ipc(&mut self, size: Option<u32>) -> Result<JsValue, JsValue> {
        let max_rows = size.unwrap_or(DEFAULT_BATCH_SIZE) as usize;
        if max_rows == 0 {
            return Err(invalid_arg("Batch size must be >= 1"));
        }
        let Some(state) = self.inner.as_mut() else {
            return Ok(JsValue::NULL);
        };
        let started = Instant::now();
        let catalog = Arc::clone(&state.catalog);
        let mut resolver = CoreValueResolver::new(&catalog);
        let mut batch = IpcBatchBuffer::new(self.columns.len(), max_rows);
        let mut exhausted = false;
        for _ in 0..max_rows {
            match state.stream.next_row() {
                Ok(Some(row)) => {
                    if let Err(err) = batch.push_row(row.into_values(), &mut resolver) {
                        self.inner = None;
                        return Err(to_js_err(err));
                    }
                }
                Ok(None) => {
                    exhausted = true;
                    break;
                }
                Err(err) => {
                    self.inner = None;
                    return Err(to_js_err(err));
                }
            }
        }
        if exhausted {
            self.inner = None;
        }
        if batch.is_empty() {
            return Ok(JsValue::NULL);
        }
        let bytes = encode_ipc_batch_buffer(
            &self.columns,
            &batch,
            started.elapsed().as_secs_f64() * 1000.0,
        )
        .map_err(to_js_err)?;
        Ok(Uint8Array::from(bytes.as_slice()).into())
    }

    /// Pulls up to `size` rows (default: 1024) as a compact JS `Array<Array<QueryValue>>` for
    /// Worker RPC streaming without intermediate `WasmRow` allocations. Tensors and graph objects are
    /// in wire form (see [`JsOutput::Wire`]), not classes.
    #[wasm_bindgen(js_name = "nextRawBatch")]
    pub fn next_raw_batch(&mut self, size: Option<u32>) -> Result<Array, JsValue> {
        let max_rows = size.unwrap_or(DEFAULT_BATCH_SIZE);
        if max_rows == 0 {
            return Err(invalid_arg("Batch size must be >= 1"));
        }
        let batch = self.pull_batch_resolved(max_rows as usize)?;
        let arr = Array::new_with_length(batch.len() as u32);
        for (i, vals) in batch.into_iter().enumerate() {
            arr.set(
                i as u32,
                row_values_to_js_array(&vals, JsOutput::Wire)?.into(),
            );
        }
        Ok(arr)
    }

    /// Collects all remaining rows into a materialized [`WasmQueryResult`].
    pub fn collect(&mut self) -> Result<WasmQueryResult, JsValue> {
        let Some(mut state) = self.inner.take() else {
            return Ok(WasmQueryResult {
                columns: Arc::clone(&self.columns),
                rows: Vec::new(),
            });
        };

        let mut resolver = ValueResolver::new(&state.catalog);
        let mut rows = Vec::new();
        loop {
            match state.stream.next_row() {
                Ok(Some(row)) => {
                    rows.push(resolve_engine_row(row, &mut resolver).map_err(to_js_err)?);
                }
                Ok(None) => break,
                Err(err) => return Err(to_js_err(err)),
            }
        }
        Ok(WasmQueryResult {
            columns: Arc::clone(&self.columns),
            rows,
        })
    }

    /// Signals cooperative cancellation to this stream.
    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
    }

    /// Closes this stream immediately, releasing its read permit so writes can proceed.
    pub fn close(&mut self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        self.inner = None;
    }
}

// ---------------------------------------------------------------------------
// Explicit ACID Write Transaction
// ---------------------------------------------------------------------------

/// Exclusive ACID write transaction backed by TucoDB's page-level rollback journal.
/// Automatically rolls back if dropped without calling `commit()`.
#[wasm_bindgen]
pub struct WasmWriteTransaction {
    tx: Option<OwnedWriteTransaction>,
}

#[wasm_bindgen]
impl WasmWriteTransaction {
    #[wasm_bindgen(getter, js_name = "isActive")]
    pub fn is_active(&self) -> bool {
        self.tx.is_some()
    }

    pub fn execute(
        &mut self,
        mql: &str,
        params: JsValue,
        options: JsValue,
    ) -> Result<JsValue, JsValue> {
        let tx = self.tx.as_mut().ok_or_else(|| {
            make_coded_err(
                "ERR_TUCODB_QUERY",
                "Write transaction is already closed (committed or rolled back)",
            )
        })?;
        let parsed_params = js_value_to_params(&params, tx.catalog().graph_id)?;
        let hook = extract_interrupt_hook(&options)?;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let summary = tx
            .execute_with_cancel_and_hook(mql, &parsed_params, cancel_flag, hook)
            .map_err(to_js_err)?;
        mutation_summary_to_js(summary)
    }

    pub fn query(&self, mql: &str, params: JsValue) -> Result<WasmQueryResult, JsValue> {
        let tx = self.tx.as_ref().ok_or_else(|| {
            make_coded_err(
                "ERR_TUCODB_QUERY",
                "Write transaction is already closed (committed or rolled back)",
            )
        })?;
        let parsed_params = js_value_to_params(&params, tx.catalog().graph_id)?;
        let result = tx
            .query_with_params(mql, &parsed_params)
            .map_err(to_js_err)?;
        resolve_engine_result(result, tx.catalog()).map_err(to_js_err)
    }

    /// Like [`Self::query`], encoded in TIPC, as [`WasmDatabase::query_ipc`] does.
    #[wasm_bindgen(js_name = "queryIpc")]
    pub fn query_ipc(&self, mql: &str, params: JsValue) -> Result<Uint8Array, JsValue> {
        let tx = self.tx.as_ref().ok_or_else(|| {
            make_coded_err(
                "ERR_TUCODB_QUERY",
                "Write transaction is already closed (committed or rolled back)",
            )
        })?;
        let parsed_params = js_value_to_params(&params, tx.catalog().graph_id)?;
        let started = Instant::now();
        let result = tx
            .query_with_params(mql, &parsed_params)
            .map_err(to_js_err)?;
        let columns = result.columns().to_vec();
        let mut resolver = CoreValueResolver::new(tx.catalog());
        let mut writer = IpcStreamWriter::new(Vec::with_capacity(4096));
        writer.write_schema(&columns).map_err(to_js_err)?;
        let mut batch = IpcBatchBuffer::new(columns.len(), DEFAULT_IPC_BATCH_SIZE);
        let mut total_rows: u64 = 0;
        for row in result.into_rows() {
            batch
                .push_row(row.into_values(), &mut resolver)
                .map_err(to_js_err)?;
            total_rows += 1;
            if batch.num_rows() >= DEFAULT_IPC_BATCH_SIZE {
                writer.write_batch_buffer(&batch).map_err(to_js_err)?;
                batch.clear();
            }
        }
        if !batch.is_empty() {
            writer.write_batch_buffer(&batch).map_err(to_js_err)?;
        }
        writer
            .write_eos(total_rows, started.elapsed().as_secs_f64() * 1000.0)
            .map_err(to_js_err)?;
        Ok(Uint8Array::from(writer.into_inner().as_slice()))
    }

    pub fn commit(&mut self) -> Result<(), JsValue> {
        let tx = self.tx.take().ok_or_else(|| {
            make_coded_err(
                "ERR_TUCODB_QUERY",
                "Write transaction is already closed (committed or rolled back)",
            )
        })?;
        tx.commit().map_err(to_js_err)
    }

    pub fn rollback(&mut self) -> Result<(), JsValue> {
        let tx = self.tx.take().ok_or_else(|| {
            make_coded_err(
                "ERR_TUCODB_QUERY",
                "Write transaction is already closed (committed or rolled back)",
            )
        })?;
        tx.rollback().map_err(to_js_err)
    }
}

// ---------------------------------------------------------------------------
// Database Handle
// ---------------------------------------------------------------------------

/// Worker-side embedded property graph database handle.
#[wasm_bindgen]
pub struct WasmDatabase {
    path: String,
    read_only: bool,
    inner: Option<Arc<Database>>,
    vfs: Vfs,
    overlay: Option<Arc<crate::overlay_vfs::CowOverlayVfs>>,
}

impl WasmDatabase {
    fn open_with_vfs(
        path: &str,
        vfs: Vfs,
        options: &JsValue,
        overlay: Option<Arc<crate::overlay_vfs::CowOverlayVfs>>,
    ) -> Result<Self, JsValue> {
        let cfg = build_db_config(vfs.clone(), options, true)?;
        let read_only = cfg.read_only;
        let db = Database::open_with_config(path, cfg).map_err(to_js_err)?;
        Ok(Self {
            path: path.to_string(),
            read_only,
            inner: Some(Arc::new(db)),
            vfs,
            overlay,
        })
    }

    fn create_with_vfs(path: &str, vfs: Vfs, options: &JsValue) -> Result<Self, JsValue> {
        let cfg = build_db_config(vfs.clone(), options, false)?;
        let db = Database::create_with_config(path, cfg).map_err(to_js_err)?;
        Ok(Self {
            path: path.to_string(),
            read_only: false,
            inner: Some(Arc::new(db)),
            vfs,
            overlay: None,
        })
    }

    fn open_or_create_with_vfs(path: &str, vfs: Vfs, options: &JsValue) -> Result<Self, JsValue> {
        let cfg = build_db_config(vfs.clone(), options, false)?;
        let db = Database::open_or_create_with_config(path, cfg).map_err(to_js_err)?;
        Ok(Self {
            path: path.to_string(),
            read_only: false,
            inner: Some(Arc::new(db)),
            vfs,
            overlay: None,
        })
    }

    fn require_db(&self) -> Result<&Arc<Database>, JsValue> {
        self.inner
            .as_ref()
            .ok_or_else(|| make_coded_err("ERR_TUCODB_IO", "Database handle is closed"))
    }
}

#[wasm_bindgen]
impl WasmDatabase {
    #[wasm_bindgen(js_name = "openMemory")]
    pub fn open_memory(
        path: &str,
        mem_fs: &WasmMemFs,
        options: JsValue,
    ) -> Result<WasmDatabase, JsValue> {
        Self::open_with_vfs(path, Vfs::Memory(Arc::clone(&mem_fs.fs)), &options, None)
    }

    #[wasm_bindgen(js_name = "createMemory")]
    pub fn create_memory(
        path: &str,
        mem_fs: &WasmMemFs,
        options: JsValue,
    ) -> Result<WasmDatabase, JsValue> {
        Self::create_with_vfs(path, Vfs::Memory(Arc::clone(&mem_fs.fs)), &options)
    }

    #[wasm_bindgen(js_name = "openOrCreateMemory")]
    pub fn open_or_create_memory(
        path: &str,
        mem_fs: &WasmMemFs,
        options: JsValue,
    ) -> Result<WasmDatabase, JsValue> {
        Self::open_or_create_with_vfs(path, Vfs::Memory(Arc::clone(&mem_fs.fs)), &options)
    }

    #[wasm_bindgen(js_name = "openOpfs")]
    pub fn open_opfs(
        path: &str,
        opfs_pool: &WasmOpfsPool,
        options: JsValue,
    ) -> Result<WasmDatabase, JsValue> {
        let vfs = Vfs::custom(OpfsSahPoolBackend::new(Arc::clone(&opfs_pool.pool)));
        Self::open_with_vfs(path, vfs, &options, None)
    }

    #[wasm_bindgen(js_name = "createOpfs")]
    pub fn create_opfs(
        path: &str,
        opfs_pool: &WasmOpfsPool,
        options: JsValue,
    ) -> Result<WasmDatabase, JsValue> {
        let vfs = Vfs::custom(OpfsSahPoolBackend::new(Arc::clone(&opfs_pool.pool)));
        Self::create_with_vfs(path, vfs, &options)
    }

    #[wasm_bindgen(js_name = "openOrCreateOpfs")]
    pub fn open_or_create_opfs(
        path: &str,
        opfs_pool: &WasmOpfsPool,
        options: JsValue,
    ) -> Result<WasmDatabase, JsValue> {
        let vfs = Vfs::custom(OpfsSahPoolBackend::new(Arc::clone(&opfs_pool.pool)));
        Self::open_or_create_with_vfs(path, vfs, &options)
    }

    /// Opens a browser `File` or `Blob` directly inside a Dedicated Web Worker via
    /// `FileReaderSync` with zero upfront copy into RAM or OPFS.
    ///
    /// - `options.readOnly = true`: pure zero-copy read-only access directly over the `Blob`.
    /// - `options.readOnly = false` (default): instant zero-copy reads paired with a 4 KB
    ///   page-level Copy-On-Write overlay supporting full ACID writes and rollback.
    #[wasm_bindgen(js_name = "openBlob")]
    pub fn open_blob(path: &str, blob: JsValue, options: JsValue) -> Result<WasmDatabase, JsValue> {
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        {
            use crate::overlay_vfs::{
                BlobReadOnlySource, ChunkedSource, CowOverlayBackend, CowOverlayVfs,
            };
            use wasm_bindgen::JsCast;

            let blob: web_sys::Blob = blob
                .dyn_into()
                .map_err(|_| invalid_arg("blob must be a browser File or Blob instance"))?;
            let read_only = get_opt_bool(&options, "readOnly")?.unwrap_or(false);
            let db_file = std::path::PathBuf::from(path);
            let source = ChunkedSource::new(BlobReadOnlySource::new(blob)?);
            let overlay = CowOverlayVfs::from_single_source(&db_file, source, !read_only);
            let vfs = Vfs::custom(CowOverlayBackend::new(Arc::clone(&overlay)));
            Self::open_with_vfs(path, vfs, &options, Some(overlay))
        }
        #[cfg(not(all(target_arch = "wasm32", not(target_feature = "atomics"))))]
        {
            let _ = (path, blob, options);
            Err(io_err(
                "openBlob is only supported on single-threaded wasm32 Web Workers",
            ))
        }
    }

    /// Opens a directory of browser `File`/`Blob` objects (`{ [fileName]: File | Blob }`, e.g.
    /// `graph.db`) directly inside a Dedicated Web
    /// Worker via `FileReaderSync` with zero upfront copy into RAM or OPFS.
    #[wasm_bindgen(js_name = "openBlobDir")]
    pub fn open_blob_dir(
        dir_path: &str,
        files: JsValue,
        options: JsValue,
    ) -> Result<WasmDatabase, JsValue> {
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        {
            use crate::overlay_vfs::{
                BlobReadOnlySource, ChunkedSource, CowOverlayBackend, CowOverlayVfs, ReadOnlySource,
            };
            use std::path::PathBuf;
            use wasm_bindgen::JsCast;

            if !files.is_object() || files.is_null() || Array::is_array(&files) {
                return Err(invalid_arg(
                    "files must be a plain object mapping file names to File or Blob instances",
                ));
            }
            let obj = Object::from(files);
            let keys = Object::keys(&obj);
            let base_dir = Path::new(dir_path);
            let mut sources: Vec<(PathBuf, Arc<dyn ReadOnlySource>)> =
                Vec::with_capacity(keys.length() as usize);
            for i in 0..keys.length() {
                let key_js = keys.get(i);
                let Some(name) = key_js.as_string() else {
                    continue;
                };
                if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
                    return Err(invalid_arg(format!(
                        "Invalid file name '{}': must be a plain file name",
                        name
                    )));
                }
                let val = Reflect::get(&obj, &key_js)?;
                let blob: web_sys::Blob = val.dyn_into().map_err(|_| {
                    invalid_arg(format!("Entry '{}' must be a File or Blob instance", name))
                })?;
                let src = ChunkedSource::new(BlobReadOnlySource::new(blob)?);
                sources.push((base_dir.join(name), src));
            }
            if sources.is_empty() {
                return Err(invalid_arg("files object must contain a database file"));
            }

            let target_file = sources[0].0.to_string_lossy().into_owned();
            let read_only = get_opt_bool(&options, "readOnly")?.unwrap_or(false);
            let overlay = CowOverlayVfs::from_sources(sources, !read_only);
            let vfs = Vfs::custom(CowOverlayBackend::new(Arc::clone(&overlay)));
            Self::open_with_vfs(&target_file, vfs, &options, Some(overlay))
        }
        #[cfg(not(all(target_arch = "wasm32", not(target_feature = "atomics"))))]
        {
            let _ = (dir_path, files, options);
            Err(io_err(
                "openBlobDir is only supported on single-threaded wasm32 Web Workers",
            ))
        }
    }

    /// Bulk-imports a Quad Model (`.qm`) string directly into `path` inside `mem_fs`.
    #[wasm_bindgen(js_name = "importQmMemory")]
    pub fn import_qm_memory(
        qm_text: &str,
        path: &str,
        mem_fs: &WasmMemFs,
    ) -> Result<JsValue, JsValue> {
        let start = Instant::now();
        let mut importer = BulkImporter::new_with_vfs(
            ImportConfig::default(),
            Vfs::Memory(Arc::clone(&mem_fs.fs)),
        )
        .map_err(to_js_err)?;
        let summary = importer.import_from_str(qm_text, path).map_err(to_js_err)?;
        import_summary_to_js(summary, start.elapsed().as_secs_f64())
    }

    /// Bulk-imports a Quad Model (`.qm`) string directly into `path` inside `opfs_pool`.
    #[wasm_bindgen(js_name = "importQmOpfs")]
    pub fn import_qm_opfs(
        qm_text: &str,
        path: &str,
        opfs_pool: &WasmOpfsPool,
    ) -> Result<JsValue, JsValue> {
        let start = Instant::now();
        let vfs = Vfs::custom(OpfsSahPoolBackend::new(Arc::clone(&opfs_pool.pool)));
        let mut importer =
            BulkImporter::new_with_vfs(ImportConfig::default(), vfs).map_err(to_js_err)?;
        let summary = importer.import_from_str(qm_text, path).map_err(to_js_err)?;
        import_summary_to_js(summary, start.elapsed().as_secs_f64())
    }

    /// Bulk-imports a `.qm` `File` or `Blob` (plain, gzip, bzip2, zstd or xz) into `path` inside
    /// `mem_fs`, reading it in pieces. Calls `on_progress(phase, done, total)`: `"read"` with
    /// bytes of the file, then `"build"` with parts of the database.
    #[wasm_bindgen(js_name = "importQmBlobMemory")]
    pub fn import_qm_blob_memory(
        blob: JsValue,
        path: &str,
        mem_fs: &WasmMemFs,
        on_progress: Function,
    ) -> Result<JsValue, JsValue> {
        let vfs = Vfs::Memory(Arc::clone(&mem_fs.fs));
        import_qm_blob(blob, path, vfs, ImportConfig::default(), on_progress)
    }

    /// Like `importQmBlobMemory`, into `opfs_pool`. What does not fit in memory while sorting goes
    /// to temporary files in the pool too: that takes up to 8 more free slots.
    #[wasm_bindgen(js_name = "importQmBlobOpfs")]
    pub fn import_qm_blob_opfs(
        blob: JsValue,
        path: &str,
        opfs_pool: &WasmOpfsPool,
        on_progress: Function,
    ) -> Result<JsValue, JsValue> {
        let vfs = Vfs::custom(OpfsSahPoolBackend::new(Arc::clone(&opfs_pool.pool)));
        let config = ImportConfig {
            temp_dir: Some("/.sort".into()),
            mem_limit_tuples: SORT_IN_MEMORY,
        };
        import_qm_blob(blob, path, vfs, config, on_progress)
    }

    #[wasm_bindgen(getter)]
    pub fn path(&self) -> String {
        self.path.clone()
    }

    #[wasm_bindgen(getter, js_name = "readOnly")]
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    #[wasm_bindgen(getter, js_name = "isClosed")]
    pub fn is_closed(&self) -> bool {
        self.inner.is_none()
    }

    /// Executes an MQL read query with optional `$param` bindings and optional cancellation options.
    pub fn query(
        &self,
        mql: &str,
        params: JsValue,
        options: JsValue,
    ) -> Result<WasmQueryResult, JsValue> {
        let db = self.require_db()?;
        let parsed_params = js_value_to_params(&params, db.catalog().graph_id)?;
        let hook = extract_interrupt_hook(&options)?;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let mut stream = db
            .query_stream_with_cancel(mql, &parsed_params, cancel_flag)
            .map_err(to_js_err)?;
        if hook.is_some() {
            stream.set_interrupt_hook(hook);
        }
        let result = stream.collect_all().map_err(to_js_err)?;
        resolve_engine_result(result, db.catalog()).map_err(to_js_err)
    }

    /// Executes an MQL read query and returns the result encoded in TucoDB's columnar binary IPC
    /// (TIPC) format as a single `Uint8Array` (zero per-cell JS allocations; transferable
    /// zero-copy across Web Worker boundaries).
    #[wasm_bindgen(js_name = "queryIpc")]
    pub fn query_ipc(
        &self,
        mql: &str,
        params: JsValue,
        options: JsValue,
    ) -> Result<Uint8Array, JsValue> {
        let db = self.require_db()?;
        let parsed_params = js_value_to_params(&params, db.catalog().graph_id)?;
        let hook = extract_interrupt_hook(&options)?;
        let batch_size = get_opt_u32(&options, "batchSize")?
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_IPC_BATCH_SIZE)
            .clamp(1, 65_536);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let mut stream = db
            .query_stream_with_cancel(mql, &parsed_params, cancel_flag)
            .map_err(to_js_err)?;
        if hook.is_some() {
            stream.set_interrupt_hook(hook);
        }

        let mut writer = IpcStreamWriter::new(Vec::with_capacity(4096));
        let num_cols = stream.columns().len();
        writer.write_schema(stream.columns()).map_err(to_js_err)?;

        let mut resolver = CoreValueResolver::new(db.catalog());
        let mut batch = IpcBatchBuffer::new(num_cols, batch_size);
        let mut total_rows: u64 = 0;

        while let Some(row) = stream.next_row().map_err(to_js_err)? {
            batch
                .push_row(row.into_values(), &mut resolver)
                .map_err(to_js_err)?;
            total_rows += 1;
            if batch.num_rows() >= batch_size {
                writer.write_batch_buffer(&batch).map_err(to_js_err)?;
                batch.clear();
            }
        }
        if !batch.is_empty() {
            writer.write_batch_buffer(&batch).map_err(to_js_err)?;
        }
        drop(stream);
        writer
            .write_eos(total_rows, started.elapsed().as_secs_f64() * 1000.0)
            .map_err(to_js_err)?;
        let bytes = writer.into_inner();
        Ok(Uint8Array::from(bytes.as_slice()))
    }

    /// Opens a lazy, cancellable [`WasmRowStream`] for batched iteration.
    #[wasm_bindgen(js_name = "queryStream")]
    pub fn query_stream(
        &self,
        mql: &str,
        params: JsValue,
        options: JsValue,
    ) -> Result<WasmRowStream, JsValue> {
        let db = self.require_db()?;
        let parsed_params = js_value_to_params(&params, db.catalog().graph_id)?;
        let hook = extract_interrupt_hook(&options)?;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let mut stream = db
            .query_stream_with_cancel(mql, &parsed_params, Arc::clone(&cancel_flag))
            .map_err(to_js_err)?;
        if hook.is_some() {
            stream.set_interrupt_hook(hook);
        }
        Ok(WasmRowStream::new(stream, cancel_flag, db))
    }

    /// Runs any MQL statement. Returns `{ kind: "rows", stream }` with a [`WasmRowStream`],
    /// `{ kind: "update", summary }` once the update is committed, or `{ kind: "explain", report }`.
    pub fn run(&self, mql: &str, params: JsValue, options: JsValue) -> Result<Object, JsValue> {
        let db = self.require_db()?;
        let parsed_params = js_value_to_params(&params, db.catalog().graph_id)?;
        let hook = extract_interrupt_hook(&options)?;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let output = db
            .execute_statement_with_cancel_and_hook(
                mql,
                &parsed_params,
                Arc::clone(&cancel_flag),
                hook,
            )
            .map_err(to_js_err)?;
        let (kind, key, value) = match output {
            StatementOutput::Query(stream) => {
                let stream = WasmRowStream::new(stream, cancel_flag, db);
                ("rows", "stream", stream.into())
            }
            StatementOutput::Update(summary) => {
                ("update", "summary", mutation_summary_to_js(summary)?)
            }
            StatementOutput::Explain(report) => {
                ("explain", "report", explain_report_to_js(*report)?)
            }
        };
        let obj = Object::new();
        set_prop(&obj, "kind", kind.into())?;
        set_prop(&obj, key, value)?;
        Ok(obj)
    }

    /// Executes an auto-committed MQL update statement (`INSERT`, `SET`, `REMOVE`, `DELETE`, DDL).
    pub fn execute(
        &self,
        mql: &str,
        params: JsValue,
        options: JsValue,
    ) -> Result<JsValue, JsValue> {
        let db = self.require_db()?;
        let parsed_params = js_value_to_params(&params, db.catalog().graph_id)?;
        let hook = extract_interrupt_hook(&options)?;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let summary = db
            .execute_with_cancel_and_hook(mql, &parsed_params, cancel_flag, hook)
            .map_err(to_js_err)?;
        mutation_summary_to_js(summary)
    }

    /// Begins an explicit ACID write transaction.
    #[wasm_bindgen(js_name = "beginWrite")]
    pub fn begin_write(&self) -> Result<WasmWriteTransaction, JsValue> {
        let db = self.require_db()?;
        let tx = db.begin_write_owned().map_err(to_js_err)?;
        Ok(WasmWriteTransaction { tx: Some(tx) })
    }

    /// Flushes catalog statistics and all dirty buffer pages to storage.
    pub fn flush(&self) -> Result<(), JsValue> {
        self.require_db()?.flush().map_err(to_js_err)
    }

    /// Returns a snapshot of catalog statistics.
    pub fn stats(&self) -> Result<JsValue, JsValue> {
        let stats = self.require_db()?.stats().map_err(to_js_err)?;
        db_stats_to_js(stats)
    }

    /// Checks on-disk database structure integrity. Returns an array of problems (empty when intact).
    #[wasm_bindgen(js_name = "checkIntegrity")]
    pub fn check_integrity(&self) -> Result<Vec<String>, JsValue> {
        self.require_db()?.check_integrity().map_err(to_js_err)
    }

    /// Generates an `EXPLAIN` or `EXPLAIN ANALYZE` report for an MQL query.
    pub fn explain(
        &self,
        mql: &str,
        params: JsValue,
        analyze: Option<bool>,
    ) -> Result<JsValue, JsValue> {
        let db = self.require_db()?;
        let parsed_params = js_value_to_params(&params, db.catalog().graph_id)?;
        let report = db
            .explain_with_params(mql, &parsed_params, analyze.unwrap_or(false))
            .map_err(to_js_err)?;
        explain_report_to_js(report)
    }

    /// Number of 4 KB pages modified in the Copy-On-Write overlay (0 when not using `openBlob`).
    #[wasm_bindgen(getter, js_name = "dirtyPageCount")]
    pub fn dirty_page_count(&self) -> u32 {
        self.overlay
            .as_ref()
            .map_or(0, |ov| ov.dirty_page_count() as u32)
    }

    /// Exports files from the Copy-On-Write overlay directory (for databases opened via `openBlob`).
    #[wasm_bindgen(js_name = "exportOverlayDir")]
    pub fn export_overlay_dir(&self, dir: &str) -> Result<JsValue, JsValue> {
        let Some(ov) = &self.overlay else {
            return Err(io_err("Database is not backed by a Copy-On-Write overlay"));
        };
        let files = ov
            .export_dir(Path::new(dir))
            .map_err(|e| io_err(e.to_string()))?;
        bundle_to_js(files)
    }

    /// Size in bytes of `file`, a file of this database's storage.
    #[wasm_bindgen(js_name = "fileSize")]
    pub fn file_size(&self, file: &str) -> Result<f64, JsValue> {
        self.require_db()?;
        self.vfs
            .open(Path::new(file), OpenMode::Read)
            .and_then(|f| f.len())
            .map(|n| n as f64)
            .map_err(|e| io_err(e.to_string()))
    }

    /// Reads `length` bytes of `file` at `offset`, so a database is exported in pieces and never has
    /// to fit in WASM memory. Call `flush()` first, and allow no write between pieces.
    #[wasm_bindgen(js_name = "readFileChunk")]
    pub fn read_file_chunk(
        &self,
        file: &str,
        offset: f64,
        length: u32,
    ) -> Result<Uint8Array, JsValue> {
        self.require_db()?;
        if !offset.is_finite() || offset < 0.0 || offset.fract() != 0.0 {
            return Err(invalid_arg("offset must be a non-negative integer"));
        }
        let mut buf = vec![0u8; length as usize];
        self.vfs
            .open(Path::new(file), OpenMode::Read)
            .and_then(|f| f.read_exact_at(&mut buf, offset as u64))
            .map_err(|e| io_err(e.to_string()))?;
        Ok(Uint8Array::from(buf.as_slice()))
    }

    /// Writes the graph as `.qm` text (UTF-8), calling `onChunk(Uint8Array)` with each piece.
    #[wasm_bindgen(js_name = "exportQm")]
    pub fn export_qm(&self, on_chunk: Function) -> Result<(), JsValue> {
        const CHUNK_BYTES: usize = 4 * 1024 * 1024;

        let mut writer = std::io::BufWriter::with_capacity(CHUNK_BYTES, ChunkWriter(on_chunk));
        self.require_db()?
            .export_qm_to_writer(&mut writer)
            .map_err(to_js_err)?;
        Ok(())
    }

    /// Closes this database handle and releases its VFS file handles/locks immediately.
    pub fn close(&mut self) {
        self.inner = None;
        self.overlay = None;
    }
}

/// Multi-graph workspace mapping logical graph names to open `WasmDatabase` handles.
#[wasm_bindgen]
pub struct WasmWorkspace {
    inner: Arc<GraphWorkspace>,
}

#[wasm_bindgen]
impl WasmWorkspace {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(GraphWorkspace::new()),
        }
    }

    pub fn attach(&self, name: &str, db: &WasmDatabase) -> Result<(), JsValue> {
        let handle = Arc::clone(db.require_db()?);
        self.inner.attach(name, handle).map_err(to_js_err)
    }

    pub fn detach(&self, name: &str) -> bool {
        self.inner.detach(name).is_some()
    }

    #[wasm_bindgen(js_name = "setDefault")]
    pub fn set_default(&self, name: &str) -> Result<(), JsValue> {
        self.inner.set_default(name).map_err(to_js_err)
    }

    #[wasm_bindgen(js_name = "graphNames")]
    pub fn graph_names(&self) -> Array {
        let arr = Array::new();
        for name in self.inner.list() {
            arr.push(&JsValue::from_str(&name));
        }
        arr
    }

    pub fn query(&self, mql: &str, params: JsValue) -> Result<WasmQueryResult, JsValue> {
        let rust_params = js_value_to_params(&params, 0)?;
        let res = self
            .inner
            .query_with_params(mql, &rust_params)
            .map_err(to_js_err)?;
        let columns: Arc<[String]> = Arc::from(res.columns());
        let rows: Vec<Vec<ResolvedValue>> = res
            .into_rows()
            .into_iter()
            .map(|r| r.into_iter().map(ResolvedValue::from_core).collect())
            .collect();
        Ok(WasmQueryResult { columns, rows })
    }

    #[wasm_bindgen(js_name = "queryIpc")]
    pub fn query_ipc(
        &self,
        mql: &str,
        params: JsValue,
        batch_size: Option<u32>,
    ) -> Result<Uint8Array, JsValue> {
        let rust_params = js_value_to_params(&params, 0)?;
        let bsize = batch_size
            .map(|b| b as usize)
            .unwrap_or(DEFAULT_IPC_BATCH_SIZE);
        let bytes = self
            .inner
            .query_ipc_with_params_and_cancel(
                mql,
                &rust_params,
                bsize,
                Arc::new(AtomicBool::new(false)),
            )
            .map_err(to_js_err)?;
        Ok(Uint8Array::from(bytes.as_slice()))
    }

    pub fn execute(&self, mql: &str, params: JsValue) -> Result<JsValue, JsValue> {
        let rust_params = js_value_to_params(&params, 0)?;
        let summary = self
            .inner
            .execute_with_params(mql, &rust_params)
            .map_err(to_js_err)?;
        mutation_summary_to_js(summary)
    }

    pub fn explain(
        &self,
        mql: &str,
        params: JsValue,
        analyze: Option<bool>,
    ) -> Result<JsValue, JsValue> {
        let rust_params = js_value_to_params(&params, 0)?;
        let report = self
            .inner
            .explain_with_params(mql, &rust_params, analyze.unwrap_or(false))
            .map_err(to_js_err)?;
        explain_report_to_js(report)
    }
}

impl Default for WasmWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

/// Hands what is written to a JS function, as `Uint8Array`s of their own.
struct ChunkWriter(Function);

impl std::io::Write for ChunkWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .call1(&JsValue::NULL, &Uint8Array::from(bytes))
            .map_err(|_| std::io::Error::other("onChunk failed"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
fn import_qm_blob(
    blob: JsValue,
    path: &str,
    vfs: Vfs,
    config: ImportConfig,
    on_progress: Function,
) -> Result<JsValue, JsValue> {
    use crate::overlay_vfs::{BlobReader, WorkerLocal};
    use wasm_bindgen::JsCast;

    const READ_BYTES: usize = 4 * 1024 * 1024;

    let blob: web_sys::Blob = blob
        .dyn_into()
        .map_err(|_| invalid_arg("the file must be a browser File or Blob instance"))?;
    let start = Instant::now();
    let report = move |phase: &str, done: f64, total: f64| {
        let _ = on_progress.call3(&JsValue::NULL, &phase.into(), &done.into(), &total.into());
    };
    let mut importer = BulkImporter::new_with_vfs(config, vfs).map_err(to_js_err)?;
    let on_tree = WorkerLocal(report.clone());
    importer.on_tree_built(move |built| {
        let on_tree = &on_tree; // the whole wrapper, not only the closure in it
        (on_tree.0)("build", built as f64, tucodb::IMPORT_TREES as f64)
    });
    let reader = BlobReader::new(blob, move |done, total| {
        report("read", done as f64, total as f64)
    })?;
    let mut reader = std::io::BufReader::with_capacity(READ_BYTES, reader);
    let summary = importer
        .import_from_reader(&mut reader, path)
        .map_err(to_js_err)?;
    import_summary_to_js(summary, start.elapsed().as_secs_f64())
}

#[cfg(not(all(target_arch = "wasm32", not(target_feature = "atomics"))))]
fn import_qm_blob(
    _blob: JsValue,
    _path: &str,
    _vfs: Vfs,
    _config: ImportConfig,
    _on_progress: Function,
) -> Result<JsValue, JsValue> {
    Err(io_err(
        "importing a Blob is only supported on single-threaded wasm32 Web Workers",
    ))
}
