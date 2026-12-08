mod errors;
mod table;
mod values;

use std::fs;
use std::io::{self, BufReader};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use pyo3::exceptions::{PyIndexError, PyKeyError, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::{PyAny, PyDict, PyList};
use rust_db::{BulkImporter, Database, DatabaseConfig, ImportConfig, ImportSummary, Params};

use crate::errors::{DatabaseError, register_exceptions, to_py_err};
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

/// Embedded property graph database handle.
///
/// Supports context-manager usage (`with rust_db.open(path) as db:`) and explicit `db.close()`.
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
            .allow_threads(move || Database::open_with_config(&open_path, config))
            .map_err(to_py_err)?;

        Ok(Self {
            path,
            read_only,
            inner: Some(Arc::new(db)),
        })
    }

    fn active_db(&self) -> PyResult<Arc<Database>> {
        self.inner
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| DatabaseError::new_err("Database is closed"))
    }
}

#[pymethods]
impl PyDatabase {
    /// Opens an existing graph database folder (containing `graph.db`) or `.db` file.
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

    /// Executes an MQL read query, optionally with bound `$param` values.
    #[pyo3(signature = (mql, params=None))]
    fn query(
        &self,
        py: Python<'_>,
        mql: &str,
        params: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<PyQueryResult> {
        let db = self.active_db()?;
        let rust_params = match params {
            Some(dict) => py_dict_to_params(dict)?,
            None => Params::new(),
        };
        let query_str = mql.to_owned();

        let (columns, resolved_rows) = py
            .allow_threads(move || -> rust_db::Result<(Arc<[String]>, Vec<Vec<ResolvedValue>>)> {
                let result = db.query_with_params(&query_str, &rust_params)?;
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
            })
            .map_err(to_py_err)?;

        Ok(PyQueryResult {
            columns,
            rows: resolved_rows,
        })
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

/// Opens an existing graph database folder (containing `graph.db`) or `.db` file.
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

/// Bulk-imports a Quad Model (`.qm`) file into `output_path` (a graph folder or `.db` file).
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
        .allow_threads(move || -> rust_db::Result<(ImportSummary, f64)> {
            let start = Instant::now();
            let content = fs::read_to_string(&input_path)?;
            let mut importer = BulkImporter::new(config)?;
            let summary = importer.import_from_str(&content, &output_path)?;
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
        .allow_threads(move || -> rust_db::Result<(ImportSummary, f64)> {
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

/// Convenience helper to create a 32-bit float tensor (`tensorFloat`) for `$param` queries.
#[pyfunction]
fn tensor_f32(values: Vec<f32>) -> PyResult<PyTensor> {
    PyTensor::from_f32_vec(values)
}

/// Convenience helper to create a 64-bit float tensor (`tensorDouble`) for `$param` queries.
#[pyfunction]
fn tensor_f64(values: Vec<f64>) -> PyResult<PyTensor> {
    PyTensor::from_f64_vec(values)
}

/// Validates a non-empty query string? Not needed; exposed for testing only if wanted.
#[pymodule]
fn _rust_db(py: Python<'_>, m: &Bound<'_, PyModule>) -> PyResult<()> {
    register_exceptions(py, m)?;
    m.add_class::<PyDatabase>()?;
    m.add_class::<PyImportSummary>()?;
    m.add_class::<PyQueryResult>()?;
    m.add_class::<PyRow>()?;
    m.add_class::<PyTensor>()?;
    m.add_function(wrap_pyfunction!(open, m)?)?;
    m.add_function(wrap_pyfunction!(import_file, m)?)?;
    m.add_function(wrap_pyfunction!(import_stdin, m)?)?;
    m.add_function(wrap_pyfunction!(tensor_f32, m)?)?;
    m.add_function(wrap_pyfunction!(tensor_f64, m)?)?;
    Ok(())
}
