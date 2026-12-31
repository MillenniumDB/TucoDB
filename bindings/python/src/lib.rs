mod errors;
mod table;
mod values;

#[cfg(feature = "server")]
mod server;

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use pyo3::exceptions::{PyIndexError, PyKeyError, PyTimeoutError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyAny, PyBytes, PyDict, PyList};
use tucodb::{
    BulkImporter, DEFAULT_IPC_BATCH_SIZE, Database, DatabaseConfig,
    DatabaseError as RustDatabaseError, DatabaseStats, ExplainReport, GraphCatalog, GraphWorkspace,
    ImportConfig, ImportSummary, IpcBatchBuffer, MutationSummary, OwnedWriteTransaction, Params,
    QueryResult, RowStream as EngineRowStream, ValueResolver as CoreValueResolver,
    encode_ipc_batch_buffer,
};

use crate::errors::{DatabaseError, QueryCancelledError, register_exceptions, to_py_err};
use crate::table::format_ascii_table;
use crate::values::{PyTensor, ResolvedValue, py_dict_to_params};

fn column_key(col: &str, strip_prefix: bool) -> &str {
    if strip_prefix {
        col.strip_prefix('?').unwrap_or(col)
    } else {
        col
    }
}

/// A single materialized result row from an MQL query.
#[pyclass(name = "Row", frozen)]
#[derive(Debug, Clone)]
pub struct PyRow {
    columns: Arc<[String]>,
    values: Arc<[ResolvedValue]>,
}

impl PyRow {
    fn resolve_index(&self, idx: isize) -> PyResult<usize> {
        let len = self.values.len() as isize;
        let resolved = if idx < 0 { len + idx } else { idx };
        if resolved < 0 || resolved >= len {
            return Err(PyIndexError::new_err("Row index out of range"));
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

#[pymethods]
impl PyRow {
    #[getter]
    fn columns(&self) -> Vec<String> {
        self.columns.to_vec()
    }

    fn __len__(&self) -> usize {
        self.values.len()
    }

    fn __getitem__(&self, py: Python<'_>, key: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        if let Ok(idx) = key.extract::<isize>() {
            let i = self.resolve_index(idx)?;
            return self.values[i].to_py(py);
        }
        if let Ok(name) = key.extract::<&str>() {
            let idx = self
                .find_column(name)
                .ok_or_else(|| PyKeyError::new_err(format!("Unknown column '{}'", name)))?;
            return self.values[idx].to_py(py);
        }
        Err(PyTypeError::new_err(
            "Row indices must be integers or column name strings",
        ))
    }

    fn __iter__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let mut items = Vec::with_capacity(self.values.len());
        for v in self.values.iter() {
            items.push(v.to_py(py)?);
        }
        let list = PyList::new(py, items)?;
        Ok(list.call_method0("__iter__")?.unbind())
    }

    /// Converts this row to a Python `dict`.
    ///
    /// By default (`strip_prefix=True`), leading `?` prefixes on variable names are stripped.
    #[pyo3(signature = (*, strip_prefix=true))]
    fn to_dict(&self, py: Python<'_>, strip_prefix: bool) -> PyResult<Py<PyDict>> {
        let dict = PyDict::new(py);
        for (col, val) in self.columns.iter().zip(self.values.iter()) {
            dict.set_item(column_key(col, strip_prefix), val.to_py(py)?)?;
        }
        Ok(dict.unbind())
    }

    fn __str__(&self) -> String {
        let parts: Vec<String> = self
            .columns
            .iter()
            .zip(self.values.iter())
            .map(|(col, val)| format!("{}={}", col, val.format_cell()))
            .collect();
        format!("Row({})", parts.join(", "))
    }

    fn __repr__(&self) -> String {
        self.__str__()
    }
}

/// Materialized result set returned by `Database.query()`.
#[pyclass(name = "QueryResult", frozen)]
#[derive(Debug, Clone)]
pub struct PyQueryResult {
    columns: Arc<[String]>,
    rows: Vec<Vec<ResolvedValue>>,
}

#[pymethods]
impl PyQueryResult {
    #[getter]
    fn columns(&self) -> Vec<String> {
        self.columns.to_vec()
    }

    fn __len__(&self) -> usize {
        self.rows.len()
    }

    fn __getitem__(&self, idx: isize) -> PyResult<PyRow> {
        let len = self.rows.len() as isize;
        let resolved = if idx < 0 { len + idx } else { idx };
        if resolved < 0 || resolved >= len {
            return Err(PyIndexError::new_err("QueryResult index out of range"));
        }
        Ok(PyRow {
            columns: Arc::clone(&self.columns),
            values: Arc::from(self.rows[resolved as usize].clone()),
        })
    }

    fn __iter__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let mut py_rows = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            py_rows.push(Py::new(
                py,
                PyRow {
                    columns: Arc::clone(&self.columns),
                    values: Arc::from(row.clone()),
                },
            )?);
        }
        let list = PyList::new(py, py_rows)?;
        Ok(list.call_method0("__iter__")?.unbind())
    }

    /// Converts all rows into a `list[dict[str, Any]]`.
    #[pyo3(signature = (*, strip_prefix=true))]
    fn to_dicts(&self, py: Python<'_>, strip_prefix: bool) -> PyResult<Py<PyList>> {
        let list = PyList::empty(py);
        for row in &self.rows {
            let dict = PyDict::new(py);
            for (col, val) in self.columns.iter().zip(row.iter()) {
                dict.set_item(column_key(col, strip_prefix), val.to_py(py)?)?;
            }
            list.append(dict)?;
        }
        Ok(list.unbind())
    }

    fn __str__(&self) -> String {
        format_ascii_table(&self.columns, &self.rows)
    }

    fn __repr__(&self) -> String {
        format!(
            "QueryResult(columns={:?}, rows={})",
            self.columns.as_ref(),
            self.rows.len()
        )
    }
}

type ResolvedQueryOutput = (Arc<[String]>, Vec<Vec<ResolvedValue>>);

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

fn resolve_query_result(
    result: QueryResult,
    catalog: &GraphCatalog,
) -> tucodb::Result<ResolvedQueryOutput> {
    let columns: Arc<[String]> = Arc::from(result.columns());
    let mut rows = Vec::with_capacity(result.len());
    for row in result.into_rows() {
        rows.push(resolve_engine_row(row, catalog)?);
    }
    Ok((columns, rows))
}

/// Lightweight watchdog that flips a shared `AtomicBool` cancel token if `timeout_ms` elapses,
/// and wakes/exits immediately when dropped before the deadline.
struct TimeoutGuard {
    done: Arc<(Mutex<bool>, Condvar)>,
    timed_out: Arc<AtomicBool>,
}

impl TimeoutGuard {
    fn start(timeout_ms: f64, cancel_token: Arc<AtomicBool>) -> PyResult<Self> {
        if !timeout_ms.is_finite() || timeout_ms < 0.0 {
            return Err(PyValueError::new_err(
                "timeout_ms must be a finite non-negative number",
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

fn map_cancel_err(py: Python<'_>, err: RustDatabaseError, timed_out: bool) -> PyErr {
    if matches!(err, RustDatabaseError::Interrupted) {
        if timed_out {
            return PyTimeoutError::new_err("Query timed out");
        }
        if let Err(sig_err) = py.check_signals() {
            return sig_err;
        }
        return QueryCancelledError::new_err("Query cancelled");
    }
    to_py_err(err)
}

/// Thread-safe cooperative cancellation handle for MQL queries and updates.
#[pyclass(name = "CancelToken")]
#[derive(Debug, Clone)]
pub struct PyCancelToken {
    flag: Arc<AtomicBool>,
}

impl PyCancelToken {
    fn from_arc(flag: Arc<AtomicBool>) -> Self {
        Self { flag }
    }
}

#[pymethods]
impl PyCancelToken {
    #[new]
    fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Signals cancellation to any query or update sharing this token.
    fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    #[getter]
    fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }

    fn __repr__(&self) -> String {
        format!("CancelToken(cancelled={})", self.is_cancelled())
    }
}

struct PyStreamInner {
    stream: EngineRowStream,
    catalog: Arc<GraphCatalog>,
    timeout: Option<TimeoutGuard>,
}

/// Lazy streaming iterator over MQL query rows returned by `Database.query_stream()`.
///
/// Pulls rows on demand without materializing the entire result set in memory, checks Python
/// signals (`KeyboardInterrupt`), and supports cooperative cancellation and context-manager cleanup.
#[pyclass(name = "RowStream")]
pub struct PyRowStream {
    columns: Arc<[String]>,
    cancel_flag: Arc<AtomicBool>,
    inner: Mutex<Option<PyStreamInner>>,
}

#[pymethods]
impl PyRowStream {
    #[getter]
    fn columns(&self) -> Vec<String> {
        self.columns.to_vec()
    }

    #[getter]
    fn is_closed(&self) -> bool {
        self.inner.lock().unwrap().is_none()
    }

    #[getter]
    fn cancel_token(&self) -> PyCancelToken {
        PyCancelToken::from_arc(Arc::clone(&self.cancel_flag))
    }

    /// Signals cancellation to this stream (safe to call from another thread or via `cancel_token`).
    fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
    }

    /// Closes the stream and immediately releases underlying iterator resources and any timer.
    fn close(&self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        *self.inner.lock().unwrap() = None;
    }

    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__(&self, py: Python<'_>) -> PyResult<Option<PyRow>> {
        py.check_signals()?;
        let Some(mut state) = self.inner.lock().unwrap().take() else {
            return Ok(None);
        };

        let (state, step) = py.detach(move || {
            let res = match state.stream.next_row() {
                Ok(Some(row)) => resolve_engine_row(row, &state.catalog).map(Some),
                Ok(None) => Ok(None),
                Err(e) => Err(e),
            };
            (state, res)
        });

        let timed_out = state
            .timeout
            .as_ref()
            .is_some_and(TimeoutGuard::did_timeout);

        match step {
            Ok(Some(vals)) => {
                *self.inner.lock().unwrap() = Some(state);
                Ok(Some(PyRow {
                    columns: Arc::clone(&self.columns),
                    values: Arc::from(vals),
                }))
            }
            Ok(None) => Ok(None),
            Err(err) => Err(map_cancel_err(py, err, timed_out)),
        }
    }

    /// Pulls up to `size` rows in a single GIL release for high-throughput streaming.
    #[pyo3(signature = (size=1024))]
    fn fetch_many(&self, py: Python<'_>, size: usize) -> PyResult<Vec<PyRow>> {
        if size == 0 {
            return Err(PyValueError::new_err("size must be >= 1"));
        }
        py.check_signals()?;
        let Some(mut state) = self.inner.lock().unwrap().take() else {
            return Ok(Vec::new());
        };

        let (state, batch_res) = py.detach(move || {
            let mut batch = Vec::with_capacity(size.min(1024));
            let mut exhausted = false;
            for _ in 0..size {
                match state.stream.next_row() {
                    Ok(Some(row)) => match resolve_engine_row(row, &state.catalog) {
                        Ok(vals) => batch.push(vals),
                        Err(e) => return (state, Err(e)),
                    },
                    Ok(None) => {
                        exhausted = true;
                        break;
                    }
                    Err(e) => return (state, Err(e)),
                }
            }
            (state, Ok((batch, exhausted)))
        });

        let timed_out = state
            .timeout
            .as_ref()
            .is_some_and(TimeoutGuard::did_timeout);

        match batch_res {
            Ok((batch, exhausted)) => {
                if !exhausted {
                    *self.inner.lock().unwrap() = Some(state);
                }
                Ok(batch
                    .into_iter()
                    .map(|vals| PyRow {
                        columns: Arc::clone(&self.columns),
                        values: Arc::from(vals),
                    })
                    .collect())
            }
            Err(err) => Err(map_cancel_err(py, err, timed_out)),
        }
    }

    /// Pulls up to `size` rows in a single GIL release and encodes them as a standalone TIPC
    /// binary stream (`bytes`), returning `None` when exhausted.
    #[pyo3(signature = (size=1024))]
    fn next_batch_ipc<'py>(
        &self,
        py: Python<'py>,
        size: usize,
    ) -> PyResult<Option<Bound<'py, PyBytes>>> {
        if size == 0 {
            return Err(PyValueError::new_err("size must be >= 1"));
        }
        py.check_signals()?;
        let Some(mut state) = self.inner.lock().unwrap().take() else {
            return Ok(None);
        };
        let columns = Arc::clone(&self.columns);
        let (state, batch_res) = py.detach(move || {
            let started = Instant::now();
            let mut resolver = CoreValueResolver::new(&state.catalog);
            let mut batch = IpcBatchBuffer::new(columns.len(), size);
            let mut exhausted = false;
            for _ in 0..size {
                match state.stream.next_row() {
                    Ok(Some(row)) => {
                        if let Err(e) = batch.push_row(row.into_values(), &mut resolver) {
                            return (state, Err(e));
                        }
                    }
                    Ok(None) => {
                        exhausted = true;
                        break;
                    }
                    Err(e) => return (state, Err(e)),
                }
            }
            if batch.is_empty() {
                return (state, Ok((None, true)));
            }
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            match encode_ipc_batch_buffer(&columns, &batch, elapsed_ms) {
                Ok(bytes) => (state, Ok((Some(bytes), exhausted))),
                Err(e) => (state, Err(e)),
            }
        });

        let timed_out = state
            .timeout
            .as_ref()
            .is_some_and(TimeoutGuard::did_timeout);

        match batch_res {
            Ok((maybe_bytes, exhausted)) => {
                if !exhausted {
                    *self.inner.lock().unwrap() = Some(state);
                }
                Ok(maybe_bytes.map(|b| PyBytes::new(py, &b)))
            }
            Err(err) => Err(map_cancel_err(py, err, timed_out)),
        }
    }

    /// Consumes all remaining rows from this stream into a materialized `QueryResult`.
    fn to_result(&self, py: Python<'_>) -> PyResult<PyQueryResult> {
        let mut rows = Vec::new();
        loop {
            py.check_signals()?;
            let Some(mut state) = self.inner.lock().unwrap().take() else {
                break;
            };
            let (state, step) = py.detach(move || {
                const BURST: usize = 2048;
                let mut chunk = Vec::new();
                let mut exhausted = false;
                for _ in 0..BURST {
                    match state.stream.next_row() {
                        Ok(Some(row)) => match resolve_engine_row(row, &state.catalog) {
                            Ok(vals) => chunk.push(vals),
                            Err(e) => return (state, Err(e)),
                        },
                        Ok(None) => {
                            exhausted = true;
                            break;
                        }
                        Err(e) => return (state, Err(e)),
                    }
                }
                (state, Ok((chunk, exhausted)))
            });

            let timed_out = state
                .timeout
                .as_ref()
                .is_some_and(TimeoutGuard::did_timeout);

            match step {
                Ok((mut chunk, exhausted)) => {
                    rows.append(&mut chunk);
                    if !exhausted {
                        *self.inner.lock().unwrap() = Some(state);
                    } else {
                        break;
                    }
                }
                Err(err) => return Err(map_cancel_err(py, err, timed_out)),
            }
        }

        Ok(PyQueryResult {
            columns: Arc::clone(&self.columns),
            rows,
        })
    }

    fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __exit__(
        &self,
        _exc_type: Option<&Bound<'_, PyAny>>,
        _exc_value: Option<&Bound<'_, PyAny>>,
        _traceback: Option<&Bound<'_, PyAny>>,
    ) {
        self.close();
    }

    fn __repr__(&self) -> String {
        format!(
            "RowStream(columns={:?}, closed={})",
            self.columns.as_ref(),
            self.is_closed()
        )
    }
}

/// Counters summarizing the graph mutations performed by an MQL update statement.
#[pyclass(name = "MutationSummary", frozen)]
#[derive(Debug, Clone)]
pub struct PyMutationSummary {
    #[pyo3(get)]
    nodes_created: u64,
    #[pyo3(get)]
    nodes_deleted: u64,
    #[pyo3(get)]
    edges_created: u64,
    #[pyo3(get)]
    edges_deleted: u64,
    #[pyo3(get)]
    labels_added: u64,
    #[pyo3(get)]
    labels_removed: u64,
    #[pyo3(get)]
    properties_set: u64,
    #[pyo3(get)]
    properties_removed: u64,
    #[pyo3(get)]
    indexes_created: u64,
    #[pyo3(get)]
    indexes_dropped: u64,
    #[pyo3(get)]
    is_empty: bool,
    display: String,
}

impl PyMutationSummary {
    fn from_rust(summary: MutationSummary) -> Self {
        Self {
            nodes_created: summary.nodes_created,
            nodes_deleted: summary.nodes_deleted,
            edges_created: summary.edges_created,
            edges_deleted: summary.edges_deleted,
            labels_added: summary.labels_added,
            labels_removed: summary.labels_removed,
            properties_set: summary.properties_set,
            properties_removed: summary.properties_removed,
            indexes_created: summary.indexes_created,
            indexes_dropped: summary.indexes_dropped,
            is_empty: summary.is_empty(),
            display: summary.to_string(),
        }
    }
}

#[pymethods]
impl PyMutationSummary {
    fn __str__(&self) -> String {
        self.display.clone()
    }

    fn __repr__(&self) -> String {
        format!("MutationSummary({})", self.display)
    }
}

/// High-level catalog statistics snapshot returned by `Database.stats()`.
#[pyclass(name = "DatabaseStats", frozen)]
#[derive(Debug, Clone)]
pub struct PyDatabaseStats {
    #[pyo3(get)]
    node_count: u64,
    #[pyo3(get)]
    edge_count: u64,
    #[pyo3(get)]
    node_label_count: u64,
    #[pyo3(get)]
    node_key_count: u64,
    #[pyo3(get)]
    edge_key_count: u64,
    #[pyo3(get)]
    label_count: usize,
    #[pyo3(get)]
    key_count: usize,
    #[pyo3(get)]
    secondary_index_count: usize,
    #[pyo3(get)]
    page_count: u32,
}

impl PyDatabaseStats {
    fn from_rust(stats: DatabaseStats) -> Self {
        Self {
            node_count: stats.node_count,
            edge_count: stats.edge_count,
            node_label_count: stats.node_label_count,
            node_key_count: stats.node_key_count,
            edge_key_count: stats.edge_key_count,
            label_count: stats.label_count,
            key_count: stats.key_count,
            secondary_index_count: stats.secondary_index_count,
            page_count: stats.page_count,
        }
    }
}

#[pymethods]
impl PyDatabaseStats {
    fn __repr__(&self) -> String {
        format!(
            "DatabaseStats(nodes={}, edges={}, labels={}, keys={}, secondary_indexes={}, pages={})",
            self.node_count,
            self.edge_count,
            self.label_count,
            self.key_count,
            self.secondary_index_count,
            self.page_count,
        )
    }

    fn __str__(&self) -> String {
        self.__repr__()
    }
}

/// Query plan and optional runtime profiling report returned by `Database.explain()`.
#[pyclass(name = "ExplainReport", frozen)]
#[derive(Debug, Clone)]
pub struct PyExplainReport {
    #[pyo3(get)]
    analyze: bool,
    #[pyo3(get)]
    parse_time_ms: f64,
    #[pyo3(get)]
    optimize_time_ms: f64,
    #[pyo3(get)]
    execution_time_ms: Option<f64>,
    #[pyo3(get)]
    total_time_ms: f64,
    #[pyo3(get)]
    result_rows: Option<u64>,
    #[pyo3(get)]
    total_vars: usize,
    #[pyo3(get)]
    named_vars: usize,
    #[pyo3(get)]
    anonymous_vars: usize,
    #[pyo3(get)]
    text: String,
}

impl PyExplainReport {
    fn from_rust(report: ExplainReport) -> Self {
        let total_time_ms = report.total_time().as_secs_f64() * 1000.0;
        let text = report.to_string();
        Self {
            analyze: report.analyze,
            parse_time_ms: report.parse_time.as_secs_f64() * 1000.0,
            optimize_time_ms: report.optimize_time.as_secs_f64() * 1000.0,
            execution_time_ms: report.execution_time.map(|d| d.as_secs_f64() * 1000.0),
            total_time_ms,
            result_rows: report.result_rows,
            total_vars: report.total_vars,
            named_vars: report.named_vars,
            anonymous_vars: report.anonymous_vars,
            text,
        }
    }
}

#[pymethods]
impl PyExplainReport {
    fn __str__(&self) -> String {
        self.text.clone()
    }

    fn __repr__(&self) -> String {
        format!(
            "ExplainReport(analyze={}, total_time_ms={:.3}, result_rows={:?})",
            self.analyze, self.total_time_ms, self.result_rows,
        )
    }
}

/// Exclusive ACID write transaction handle returned by `Database.write_tx()`.
///
/// Supports context-manager usage (`with db.write_tx() as tx:`): commits automatically on a
/// clean exit and rolls back automatically if an exception is raised or if dropped uncommitted.
#[pyclass(name = "WriteTransaction")]
pub struct PyWriteTransaction {
    inner: Option<OwnedWriteTransaction>,
}

#[pymethods]
impl PyWriteTransaction {
    /// Executes an MQL update statement (`INSERT`, `SET`, `REMOVE`, `DELETE`, `CREATE/DROP INDEX`)
    /// inside this transaction without committing yet.
    #[pyo3(signature = (mql, params=None))]
    fn execute(
        &mut self,
        py: Python<'_>,
        mql: &str,
        params: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<PyMutationSummary> {
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let query_str = mql.to_owned();
        let mut tx = self
            .inner
            .take()
            .ok_or_else(|| DatabaseError::new_err("Transaction is no longer active"))?;

        let (tx, res) = py.detach(move || {
            let res = tx.execute_with_params(&query_str, &rust_params);
            (tx, res)
        });
        self.inner = Some(tx);

        let summary = res.map_err(to_py_err)?;
        Ok(PyMutationSummary::from_rust(summary))
    }

    /// Executes an MQL read query inside this open transaction (supports read-your-own-writes).
    #[pyo3(signature = (mql, params=None))]
    fn query(
        &mut self,
        py: Python<'_>,
        mql: &str,
        params: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<PyQueryResult> {
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let query_str = mql.to_owned();
        let tx = self
            .inner
            .take()
            .ok_or_else(|| DatabaseError::new_err("Transaction is no longer active"))?;

        let (tx, res) = py.detach(move || {
            let res = (|| {
                let result = tx.query_with_params(&query_str, &rust_params)?;
                resolve_query_result(result, tx.catalog())
            })();
            (tx, res)
        });
        self.inner = Some(tx);

        let (columns, rows) = res.map_err(to_py_err)?;
        Ok(PyQueryResult { columns, rows })
    }

    /// Atomically commits all mutations performed in this transaction to disk.
    fn commit(&mut self, py: Python<'_>) -> PyResult<()> {
        let tx = self
            .inner
            .take()
            .ok_or_else(|| DatabaseError::new_err("Transaction is no longer active"))?;
        py.detach(move || tx.commit()).map_err(to_py_err)
    }

    /// Explicitly rolls back all mutations performed in this transaction.
    fn rollback(&mut self, py: Python<'_>) -> PyResult<()> {
        let tx = self
            .inner
            .take()
            .ok_or_else(|| DatabaseError::new_err("Transaction is no longer active"))?;
        py.detach(move || tx.rollback()).map_err(to_py_err)
    }

    #[getter]
    fn is_active(&self) -> bool {
        self.inner.is_some()
    }

    fn __enter__(slf: PyRef<'_, Self>) -> PyResult<PyRef<'_, Self>> {
        if slf.inner.is_none() {
            return Err(DatabaseError::new_err("Transaction is no longer active"));
        }
        Ok(slf)
    }

    fn __exit__(
        &mut self,
        py: Python<'_>,
        exc_type: Option<&Bound<'_, PyAny>>,
        _exc_value: Option<&Bound<'_, PyAny>>,
        _traceback: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<bool> {
        if let Some(tx) = self.inner.take() {
            if exc_type.is_none() {
                py.detach(move || tx.commit()).map_err(to_py_err)?;
            } else {
                let _ = py.detach(move || tx.rollback());
            }
        }
        Ok(false)
    }

    fn __repr__(&self) -> String {
        format!("WriteTransaction(active={})", self.inner.is_some())
    }
}

/// Embedded property graph database handle.
///
/// Supports context-manager usage (`with tucodb.open(path) as db:`) and explicit `db.close()`.
#[pyclass(name = "Database")]
pub struct PyDatabase {
    path: PathBuf,
    read_only: bool,
    inner: Option<Arc<Database>>,
}

impl PyDatabase {
    fn open_impl(
        py: Python<'_>,
        path: PathBuf,
        read_only: bool,
        buffer_pool_mb: usize,
        lock_file: bool,
    ) -> PyResult<Self> {
        let config = DatabaseConfig::default()
            .with_buffer_pool_mb(buffer_pool_mb)
            .with_read_only(read_only)
            .with_lock_file(lock_file);

        let open_path = path.clone();
        let db = py
            .detach(move || Database::open_with_config(&open_path, config))
            .map_err(to_py_err)?;

        Ok(Self {
            path,
            read_only,
            inner: Some(Arc::new(db)),
        })
    }

    fn create_impl(
        py: Python<'_>,
        path: PathBuf,
        buffer_pool_mb: usize,
        lock_file: bool,
    ) -> PyResult<Self> {
        let config = DatabaseConfig::default()
            .with_buffer_pool_mb(buffer_pool_mb)
            .with_read_only(false)
            .with_lock_file(lock_file);

        let create_path = path.clone();
        let db = py
            .detach(move || Database::create_with_config(&create_path, config))
            .map_err(to_py_err)?;

        Ok(Self {
            path,
            read_only: false,
            inner: Some(Arc::new(db)),
        })
    }

    fn open_or_create_impl(
        py: Python<'_>,
        path: PathBuf,
        buffer_pool_mb: usize,
        lock_file: bool,
    ) -> PyResult<Self> {
        let config = DatabaseConfig::default()
            .with_buffer_pool_mb(buffer_pool_mb)
            .with_read_only(false)
            .with_lock_file(lock_file);

        let target_path = path.clone();
        let db = py
            .detach(move || Database::open_or_create_with_config(&target_path, config))
            .map_err(to_py_err)?;

        Ok(Self {
            path,
            read_only: false,
            inner: Some(Arc::new(db)),
        })
    }

    fn active_db(&self) -> PyResult<Arc<Database>> {
        self.inner
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| DatabaseError::new_err("Database is closed"))
    }

    /// Clones the shared engine handle so an embedded server can serve the same `Database`.
    #[cfg(feature = "server")]
    pub(crate) fn shared_handle(&self) -> PyResult<Arc<Database>> {
        self.active_db()
    }

    #[cfg(feature = "server")]
    pub(crate) fn is_read_only(&self) -> bool {
        self.read_only
    }
}

#[pymethods]
impl PyDatabase {
    /// Opens an existing single-file database (any filename; magic number verified).
    #[classmethod]
    #[pyo3(signature = (path, *, read_only=false, buffer_pool_mb=64, lock_file=true))]
    fn open(
        _cls: &Bound<'_, pyo3::types::PyType>,
        py: Python<'_>,
        path: PathBuf,
        read_only: bool,
        buffer_pool_mb: usize,
        lock_file: bool,
    ) -> PyResult<Self> {
        Self::open_impl(py, path, read_only, buffer_pool_mb, lock_file)
    }

    /// Creates and initializes a brand-new empty graph database folder or `.db` file.
    ///
    /// Fails if a non-empty database already exists at `path`.
    #[classmethod]
    #[pyo3(signature = (path, *, buffer_pool_mb=64, lock_file=true))]
    fn create(
        _cls: &Bound<'_, pyo3::types::PyType>,
        py: Python<'_>,
        path: PathBuf,
        buffer_pool_mb: usize,
        lock_file: bool,
    ) -> PyResult<Self> {
        Self::create_impl(py, path, buffer_pool_mb, lock_file)
    }

    /// Opens an existing graph database at `path`, or creates a new empty one if it does not exist.
    #[classmethod]
    #[pyo3(signature = (path, *, buffer_pool_mb=64, lock_file=true))]
    fn open_or_create(
        _cls: &Bound<'_, pyo3::types::PyType>,
        py: Python<'_>,
        path: PathBuf,
        buffer_pool_mb: usize,
        lock_file: bool,
    ) -> PyResult<Self> {
        Self::open_or_create_impl(py, path, buffer_pool_mb, lock_file)
    }

    /// Executes an MQL read query, optionally with bound `$param` values, a timeout (`timeout_ms`),
    /// and/or a cooperative `cancel_token`.
    #[pyo3(signature = (mql, params=None, *, timeout_ms=None, cancel_token=None))]
    fn query(
        &self,
        py: Python<'_>,
        mql: &str,
        params: Option<&Bound<'_, PyDict>>,
        timeout_ms: Option<f64>,
        cancel_token: Option<&PyCancelToken>,
    ) -> PyResult<PyQueryResult> {
        let stream = self.query_stream(py, mql, params, timeout_ms, cancel_token)?;
        stream.to_result(py)
    }

    /// Executes an MQL read query and returns the result encoded in TucoDB's columnar binary IPC
    /// (TIPC) format as a single `bytes` buffer with zero per-cell Python object overhead.
    ///
    /// Pass the returned bytes to `tucodb.decode_ipc_stream(...)` for zero-copy `memoryview`
    /// column views (compatible with NumPy / PyArrow).
    #[pyo3(signature = (mql, params=None, *, batch_size=4096, timeout_ms=None, cancel_token=None))]
    fn query_ipc<'py>(
        &self,
        py: Python<'py>,
        mql: &str,
        params: Option<&Bound<'_, PyDict>>,
        batch_size: usize,
        timeout_ms: Option<f64>,
        cancel_token: Option<&PyCancelToken>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        py.check_signals()?;
        let db = self.active_db()?;
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let flag = match cancel_token {
            Some(tok) => Arc::clone(&tok.flag),
            None => Arc::new(AtomicBool::new(false)),
        };
        let timeout = match timeout_ms {
            Some(ms) => Some(TimeoutGuard::start(ms, Arc::clone(&flag))?),
            None => None,
        };
        let query_str = mql.to_owned();
        let flag_for_engine = Arc::clone(&flag);

        let res = py.detach(move || {
            db.query_ipc_with_cancel(&query_str, &rust_params, batch_size, flag_for_engine)
        });
        let timed_out = timeout.as_ref().is_some_and(TimeoutGuard::did_timeout);
        let bytes = res.map_err(|e| map_cancel_err(py, e, timed_out))?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// Executes an MQL read query via TIPC and returns a decoded `IpcResult` with zero-copy
    /// columnar `memoryview` views (mirroring `RemoteDatabase.query_columnar` / Node / WASM).
    #[pyo3(signature = (mql, params=None, *, batch_size=4096, timeout_ms=None, cancel_token=None))]
    fn query_columnar(
        &self,
        py: Python<'_>,
        mql: &str,
        params: Option<&Bound<'_, PyDict>>,
        batch_size: usize,
        timeout_ms: Option<f64>,
        cancel_token: Option<&PyCancelToken>,
    ) -> PyResult<Py<PyAny>> {
        let raw = self.query_ipc(py, mql, params, batch_size, timeout_ms, cancel_token)?;
        let ipc_mod = py.import("tucodb.ipc")?;
        let res = ipc_mod.getattr("decode_ipc_stream")?.call1((raw,))?;
        Ok(res.unbind())
    }

    /// Lazily streams columnar `ColumnarBatch`es using TIPC without materializing the full
    /// result set in memory.
    #[pyo3(signature = (mql, params=None, *, batch_size=1024, timeout_ms=None, cancel_token=None))]
    fn query_ipc_stream(
        &self,
        py: Python<'_>,
        mql: &str,
        params: Option<&Bound<'_, PyDict>>,
        batch_size: usize,
        timeout_ms: Option<f64>,
        cancel_token: Option<&PyCancelToken>,
    ) -> PyResult<Py<PyAny>> {
        if batch_size == 0 {
            return Err(PyValueError::new_err("batch_size must be >= 1"));
        }
        let stream = self.query_stream(py, mql, params, timeout_ms, cancel_token)?;
        let py_stream = Py::new(py, stream)?;
        let ipc_mod = py.import("tucodb.ipc")?;
        let iter = ipc_mod
            .getattr("_iter_row_stream_ipc")?
            .call1((py_stream, batch_size))?;
        Ok(iter.unbind())
    }

    /// Parses and optimizes an MQL read query and returns a lazy, cancellable `RowStream` iterator.
    #[pyo3(signature = (mql, params=None, *, timeout_ms=None, cancel_token=None))]
    fn query_stream(
        &self,
        py: Python<'_>,
        mql: &str,
        params: Option<&Bound<'_, PyDict>>,
        timeout_ms: Option<f64>,
        cancel_token: Option<&PyCancelToken>,
    ) -> PyResult<PyRowStream> {
        py.check_signals()?;
        let db = self.active_db()?;
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let flag = match cancel_token {
            Some(tok) => Arc::clone(&tok.flag),
            None => Arc::new(AtomicBool::new(false)),
        };
        let timeout = match timeout_ms {
            Some(ms) => Some(TimeoutGuard::start(ms, Arc::clone(&flag))?),
            None => None,
        };
        let query_str = mql.to_owned();
        let flag_for_engine = Arc::clone(&flag);
        let catalog = Arc::clone(db.catalog());

        let stream = py
            .detach(move || db.query_stream_with_cancel(&query_str, &rust_params, flag_for_engine))
            .map_err(|err| {
                let timed_out = timeout.as_ref().is_some_and(TimeoutGuard::did_timeout);
                map_cancel_err(py, err, timed_out)
            })?;

        let columns: Arc<[String]> = Arc::from(stream.columns());
        Ok(PyRowStream {
            columns,
            cancel_flag: flag,
            inner: Mutex::new(Some(PyStreamInner {
                stream,
                catalog,
                timeout,
            })),
        })
    }

    /// Executes an MQL update statement (`INSERT`, `SET`, `REMOVE`, `[DETACH] DELETE`,
    /// `CREATE/DROP TEXT|BM25 INDEX`) inside an auto-committed atomic write transaction.
    #[pyo3(signature = (mql, params=None, *, timeout_ms=None, cancel_token=None))]
    fn execute(
        &self,
        py: Python<'_>,
        mql: &str,
        params: Option<&Bound<'_, PyDict>>,
        timeout_ms: Option<f64>,
        cancel_token: Option<&PyCancelToken>,
    ) -> PyResult<PyMutationSummary> {
        py.check_signals()?;
        let db = self.active_db()?;
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let flag = match cancel_token {
            Some(tok) => Arc::clone(&tok.flag),
            None => Arc::new(AtomicBool::new(false)),
        };
        let timeout = match timeout_ms {
            Some(ms) => Some(TimeoutGuard::start(ms, Arc::clone(&flag))?),
            None => None,
        };
        let query_str = mql.to_owned();
        let flag_for_engine = Arc::clone(&flag);

        let summary = py
            .detach(move || db.execute_with_cancel(&query_str, &rust_params, flag_for_engine))
            .map_err(|err| {
                let timed_out = timeout.as_ref().is_some_and(TimeoutGuard::did_timeout);
                map_cancel_err(py, err, timed_out)
            })?;

        Ok(PyMutationSummary::from_rust(summary))
    }

    /// Begins an explicit ACID write transaction.
    ///
    /// Use as a context manager (`with db.write_tx() as tx:`) for automatic commit on success
    /// and rollback on exception, or call `tx.commit()` / `tx.rollback()` manually.
    fn write_tx(&self, py: Python<'_>) -> PyResult<PyWriteTransaction> {
        let db = self.active_db()?;
        let tx = py
            .detach(move || db.begin_write_owned())
            .map_err(to_py_err)?;
        Ok(PyWriteTransaction { inner: Some(tx) })
    }

    /// Persists catalog statistics/metadata and flushes all dirty buffer pages to disk.
    fn flush(&self, py: Python<'_>) -> PyResult<()> {
        let db = self.active_db()?;
        py.detach(move || db.flush()).map_err(to_py_err)
    }

    /// Returns a snapshot of catalog statistics (node/edge/property/index/page counts).
    fn stats(&self, py: Python<'_>) -> PyResult<PyDatabaseStats> {
        let db = self.active_db()?;
        let stats = py.detach(move || db.stats()).map_err(to_py_err)?;
        Ok(PyDatabaseStats::from_rust(stats))
    }

    /// Checks the on-disk structure of the database (B+Trees, paired trees, stats, page
    /// ownership, free list, search indexes, and tensor extents). Returns a list of problems
    /// found (empty when intact).
    fn check_integrity(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        let db = self.active_db()?;
        py.detach(move || db.check_integrity()).map_err(to_py_err)
    }

    /// Generates an `EXPLAIN` or `EXPLAIN ANALYZE` report for an MQL query.
    #[pyo3(signature = (mql, params=None, *, analyze=false))]
    fn explain(
        &self,
        py: Python<'_>,
        mql: &str,
        params: Option<&Bound<'_, PyDict>>,
        analyze: bool,
    ) -> PyResult<PyExplainReport> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let query_str = mql.to_owned();

        let report = py
            .detach(move || db.explain_with_params(&query_str, &rust_params, analyze))
            .map_err(to_py_err)?;

        Ok(PyExplainReport::from_rust(report))
    }

    /// Closes the database handle and immediately releases its OS file lock.
    fn close(&mut self) {
        self.inner = None;
    }

    #[getter]
    fn path(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    #[getter]
    fn read_only(&self) -> bool {
        self.read_only
    }

    #[getter]
    fn is_closed(&self) -> bool {
        self.inner.is_none()
    }

    fn __enter__(slf: PyRef<'_, Self>) -> PyResult<PyRef<'_, Self>> {
        if slf.inner.is_none() {
            return Err(DatabaseError::new_err("Database is closed"));
        }
        Ok(slf)
    }

    fn __exit__(
        &mut self,
        _exc_type: Option<&Bound<'_, PyAny>>,
        _exc_value: Option<&Bound<'_, PyAny>>,
        _traceback: Option<&Bound<'_, PyAny>>,
    ) {
        self.close();
    }

    fn __repr__(&self) -> String {
        format!(
            "Database(path={:?}, read_only={}, closed={})",
            self.path,
            self.read_only,
            self.inner.is_none()
        )
    }
}

/// Opens an existing single-file database (any filename; magic number verified).
#[pyfunction]
#[pyo3(signature = (path, *, read_only=false, buffer_pool_mb=64, lock_file=true))]
fn open(
    py: Python<'_>,
    path: PathBuf,
    read_only: bool,
    buffer_pool_mb: usize,
    lock_file: bool,
) -> PyResult<PyDatabase> {
    PyDatabase::open_impl(py, path, read_only, buffer_pool_mb, lock_file)
}

/// Creates and initializes a brand-new empty graph database folder or `.db` file.
#[pyfunction]
#[pyo3(signature = (path, *, buffer_pool_mb=64, lock_file=true))]
fn create(
    py: Python<'_>,
    path: PathBuf,
    buffer_pool_mb: usize,
    lock_file: bool,
) -> PyResult<PyDatabase> {
    PyDatabase::create_impl(py, path, buffer_pool_mb, lock_file)
}

/// Opens an existing graph database at `path`, or creates a new empty one if it does not exist.
#[pyfunction]
#[pyo3(signature = (path, *, buffer_pool_mb=64, lock_file=true))]
fn open_or_create(
    py: Python<'_>,
    path: PathBuf,
    buffer_pool_mb: usize,
    lock_file: bool,
) -> PyResult<PyDatabase> {
    PyDatabase::open_or_create_impl(py, path, buffer_pool_mb, lock_file)
}

/// Summary returned by `import_file()` and `import_stdin()`.
#[pyclass(name = "ImportSummary", frozen)]
#[derive(Debug, Clone)]
pub struct PyImportSummary {
    #[pyo3(get)]
    node_count: u64,
    #[pyo3(get)]
    edge_count: u64,
    #[pyo3(get)]
    node_label_count: u64,
    #[pyo3(get)]
    node_key_count: u64,
    #[pyo3(get)]
    edge_key_count: u64,
    #[pyo3(get)]
    total_pages: u32,
    #[pyo3(get)]
    parsing_errors: u64,
    #[pyo3(get)]
    error_messages: Vec<String>,
    #[pyo3(get)]
    total_secs: f64,
}

impl PyImportSummary {
    fn from_rust(summary: ImportSummary, total_secs: f64) -> Self {
        Self {
            node_count: summary.node_count,
            edge_count: summary.edge_count,
            node_label_count: summary.node_label_count,
            node_key_count: summary.node_key_count,
            edge_key_count: summary.edge_key_count,
            total_pages: summary.total_pages,
            parsing_errors: summary.parsing_errors,
            error_messages: summary.error_messages,
            total_secs,
        }
    }
}

#[pymethods]
impl PyImportSummary {
    fn __repr__(&self) -> String {
        format!(
            "ImportSummary(nodes={}, edges={}, node_labels={}, node_props={}, edge_props={}, pages={}, warnings={}, total_secs={:.3})",
            self.node_count,
            self.edge_count,
            self.node_label_count,
            self.node_key_count,
            self.edge_key_count,
            self.total_pages,
            self.parsing_errors,
            self.total_secs,
        )
    }

    fn __str__(&self) -> String {
        self.__repr__()
    }
}

fn make_import_config(temp_dir: Option<PathBuf>, mem_limit_tuples: usize) -> ImportConfig {
    ImportConfig {
        temp_dir,
        mem_limit_tuples,
    }
}

/// Bulk-imports a Quad Model (`.qm`) file into a new single-file database at `output_path`.
///
/// Passing `"-"` as `input_path` streams from standard input (`stdin`).
#[pyfunction]
#[pyo3(signature = (input_path, output_path, *, temp_dir=None, mem_limit_tuples=2_000_000))]
fn import_file(
    py: Python<'_>,
    input_path: PathBuf,
    output_path: PathBuf,
    temp_dir: Option<PathBuf>,
    mem_limit_tuples: usize,
) -> PyResult<PyImportSummary> {
    if input_path.as_os_str() == "-" {
        return import_stdin(py, output_path, temp_dir, mem_limit_tuples);
    }

    let config = make_import_config(temp_dir, mem_limit_tuples);
    let (summary, total_secs) = py
        .detach(move || -> tucodb::Result<(ImportSummary, f64)> {
            let start = Instant::now();
            let mut importer = BulkImporter::new(config)?;
            let summary = importer.import_from_file(&input_path, &output_path)?;
            Ok((summary, start.elapsed().as_secs_f64()))
        })
        .map_err(to_py_err)?;

    Ok(PyImportSummary::from_rust(summary, total_secs))
}

/// Bulk-imports a Quad Model (`.qm`) stream from standard input (`stdin`) into `output_path`
/// in 4 MB line-aligned chunks without buffering the entire stream in memory.
#[pyfunction]
#[pyo3(signature = (output_path, *, temp_dir=None, mem_limit_tuples=2_000_000))]
fn import_stdin(
    py: Python<'_>,
    output_path: PathBuf,
    temp_dir: Option<PathBuf>,
    mem_limit_tuples: usize,
) -> PyResult<PyImportSummary> {
    let config = make_import_config(temp_dir, mem_limit_tuples);
    let (summary, total_secs) = py
        .detach(move || -> tucodb::Result<(ImportSummary, f64)> {
            let start = Instant::now();
            let stdin = io::stdin();
            let mut reader = BufReader::with_capacity(4 * 1024 * 1024, stdin.lock());
            let mut importer = BulkImporter::new(config)?;
            let summary = importer.import_from_reader(&mut reader, &output_path)?;
            Ok((summary, start.elapsed().as_secs_f64()))
        })
        .map_err(to_py_err)?;

    Ok(PyImportSummary::from_rust(summary, total_secs))
}

/// Multi-graph workspace mapping logical graph names to open [`Database`] handles.
#[pyclass(name = "Workspace")]
pub struct PyWorkspace {
    inner: Arc<GraphWorkspace>,
}

#[pymethods]
impl PyWorkspace {
    #[new]
    fn new() -> Self {
        Self {
            inner: Arc::new(GraphWorkspace::new()),
        }
    }

    /// Attaches an open [`Database`] under `name` (plain identifier or `org/team/name`).
    fn attach(&self, name: &str, db: &PyDatabase) -> PyResult<()> {
        let handle = db.active_db()?;
        self.inner.attach(name, handle).map_err(to_py_err)
    }

    /// Detaches `name`, returning `True` if it was attached.
    fn detach(&self, name: &str) -> bool {
        self.inner.detach(name).is_some()
    }

    /// Sets the default graph used for unqualified `MATCH` / updates without `USE`.
    fn set_default(&self, name: &str) -> PyResult<()> {
        self.inner.set_default(name).map_err(to_py_err)
    }

    /// Returns the sorted list of attached graph names.
    fn graph_names(&self) -> Vec<String> {
        self.inner.list()
    }

    /// Executes a single- or multi-graph read query (`USE`, `GRAPH { ... }`, `CALL { ... }`, `@graph`).
    #[pyo3(signature = (mql, params=None, *, cancel_token=None))]
    fn query(
        &self,
        py: Python<'_>,
        mql: String,
        params: Option<&Bound<'_, PyDict>>,
        cancel_token: Option<&PyCancelToken>,
    ) -> PyResult<PyQueryResult> {
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let cancel = cancel_token
            .map(|t| Arc::clone(&t.flag))
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let ws = Arc::clone(&self.inner);
        let res = py
            .detach(move || ws.query_with_params_and_cancel(&mql, &rust_params, cancel))
            .map_err(to_py_err)?;
        let columns: Arc<[String]> = Arc::from(res.columns());
        let rows: Vec<Vec<ResolvedValue>> = res
            .into_rows()
            .into_iter()
            .map(|r| r.into_iter().map(ResolvedValue::from_core).collect())
            .collect();
        Ok(PyQueryResult { columns, rows })
    }

    /// Executes a single- or multi-graph read query and returns raw TIPC binary bytes.
    #[pyo3(signature = (mql, params=None, *, batch_size=None, cancel_token=None))]
    fn query_ipc(
        &self,
        py: Python<'_>,
        mql: String,
        params: Option<&Bound<'_, PyDict>>,
        batch_size: Option<usize>,
        cancel_token: Option<&PyCancelToken>,
    ) -> PyResult<Py<PyBytes>> {
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let cancel = cancel_token
            .map(|t| Arc::clone(&t.flag))
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let bsize = batch_size.unwrap_or(DEFAULT_IPC_BATCH_SIZE);
        let ws = Arc::clone(&self.inner);
        let bytes = py
            .detach(move || ws.query_ipc_with_params_and_cancel(&mql, &rust_params, bsize, cancel))
            .map_err(to_py_err)?;
        Ok(PyBytes::new(py, &bytes).unbind())
    }

    /// Executes a single- or multi-graph update statement (atomic on its single write target).
    #[pyo3(signature = (mql, params=None, *, cancel_token=None))]
    fn execute(
        &self,
        py: Python<'_>,
        mql: String,
        params: Option<&Bound<'_, PyDict>>,
        cancel_token: Option<&PyCancelToken>,
    ) -> PyResult<PyMutationSummary> {
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let cancel = cancel_token
            .map(|t| Arc::clone(&t.flag))
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let ws = Arc::clone(&self.inner);
        let summary = py
            .detach(move || ws.execute_with_params_and_cancel(&mql, &rust_params, cancel))
            .map_err(to_py_err)?;
        Ok(PyMutationSummary::from_rust(summary))
    }

    /// Explains a single- or multi-graph query plan (`analyze=True` runs `EXPLAIN ANALYZE`).
    #[pyo3(signature = (mql, params=None, *, analyze=false, cancel_token=None))]
    fn explain(
        &self,
        py: Python<'_>,
        mql: String,
        params: Option<&Bound<'_, PyDict>>,
        analyze: bool,
        cancel_token: Option<&PyCancelToken>,
    ) -> PyResult<PyExplainReport> {
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let cancel = cancel_token
            .map(|t| Arc::clone(&t.flag))
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let ws = Arc::clone(&self.inner);
        let report = py
            .detach(move || ws.explain_with_params_and_cancel(&mql, &rust_params, analyze, cancel))
            .map_err(to_py_err)?;
        Ok(PyExplainReport::from_rust(report))
    }
}

/// Validates a non-empty query string? Not needed; exposed for testing only if wanted.
#[pymodule]
fn _tucodb(py: Python<'_>, m: &Bound<'_, PyModule>) -> PyResult<()> {
    register_exceptions(py, m)?;
    m.add_class::<PyCancelToken>()?;
    m.add_class::<PyDatabase>()?;
    m.add_class::<PyDatabaseStats>()?;
    m.add_class::<PyExplainReport>()?;
    m.add_class::<PyImportSummary>()?;
    m.add_class::<PyMutationSummary>()?;
    m.add_class::<PyQueryResult>()?;
    m.add_class::<PyRow>()?;
    m.add_class::<PyRowStream>()?;
    m.add_class::<PyTensor>()?;
    m.add_class::<PyWorkspace>()?;
    m.add_class::<PyWriteTransaction>()?;
    m.add_function(wrap_pyfunction!(create, m)?)?;
    m.add_function(wrap_pyfunction!(import_file, m)?)?;
    m.add_function(wrap_pyfunction!(import_stdin, m)?)?;
    m.add_function(wrap_pyfunction!(open, m)?)?;
    m.add_function(wrap_pyfunction!(open_or_create, m)?)?;
    #[cfg(feature = "server")]
    {
        m.add_class::<server::PyServer>()?;
        m.add_function(wrap_pyfunction!(server::serve, m)?)?;
    }
    Ok(())
}
