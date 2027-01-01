//! Multi-graph workspace registry, graph name validation, and deadlock-free locking.
//!
//! Under TucoDB's `1 .db = 1 graph` rule, every `.db` file remains an independent [`Database`].
//! [`GraphWorkspace`] maps logical graph names (plain identifiers or `/`-separated namespace paths
//! such as `"org/team/finance"`) to open [`Database`] handles and coordinates canonical sorted
//! lock acquisition across multiple graphs.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};

use crate::catalog::{GraphCatalog, GraphSlot, ResolvedValue, ValueResolver};
use crate::db::{Database, GraphLease, OwnedReadPermit, WritePermit, compute_projection};
use crate::error::{DatabaseError, Result};
use crate::platform::time::Instant;
use crate::query::executor::update::{MutationSummary, execute_update_with_graphs};
use crate::query::explain::ExplainReport;
use crate::query::ipc::{IpcBatchBuffer, IpcStreamWriter};
use crate::query::logical::graph::scan_query_graphs;
use crate::query::logical::op::Op;
use crate::query::optimizer::Optimizer;
use crate::query::params::Params;
use crate::query::parser::lexer::{Lexer, TokenKind};
use crate::query::parser::parse_query_with_graphs;
use crate::query::var::VarManager;
use crate::storage::buffer_manager::BufferPoolStats;

/// Output of [`GraphWorkspace::execute_statement_with_params_and_cancel`].
#[derive(Debug)]
pub enum WorkspaceStatementOutput {
    Query(ResolvedQueryResult),
    Update(MutationSummary),
    Explain(Box<ExplainReport>),
}

/// Fast lexical check returning `true` if `mql` contains multi-graph syntax (`USE`, `GRAPH`, or `@`).
///
/// Single-graph queries without these tokens skip multi-graph workspace orchestration altogether.
pub fn query_uses_multi_graph_syntax(mql: &str) -> bool {
    let Ok(tokens) = Lexer::new(mql).tokenize() else {
        return false;
    };
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    for tok in &tokens {
        match &tok.kind {
            TokenKind::LPar => paren_depth += 1,
            TokenKind::RPar => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::LBracket | TokenKind::DashBracket | TokenKind::LeftArrowBracket => {
                bracket_depth += 1;
            }
            TokenKind::RBracket
            | TokenKind::BracketDash
            | TokenKind::BracketRightArrow
            | TokenKind::BracketEqArrow
            | TokenKind::BracketEq => {
                bracket_depth = bracket_depth.saturating_sub(1);
            }
            TokenKind::At => return true,
            TokenKind::Ident(s)
                if paren_depth == 0
                    && bracket_depth == 0
                    && (s.eq_ignore_ascii_case("USE") || s.eq_ignore_ascii_case("GRAPH")) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Maximum number of `/`-separated segments in a logical graph name (matches `tucodb serve`).
pub const MAX_GRAPH_PATH_DEPTH: usize = 8;
/// Maximum total byte length of a logical graph name (matches `tucodb serve`).
pub const MAX_GRAPH_PATH_LEN: usize = 256;
/// Maximum byte length of a single segment in a logical graph name.
const MAX_GRAPH_SEGMENT_LEN: usize = 64;

/// Validates a logical graph name (`seg` or `ns1/ns2/.../seg`, up to 8 segments, max 256 bytes).
///
/// Mirrors `tucodb serve`'s `validate_db_name` rules so embedded workspaces, CLI flags, `$param`
/// graph names, and HTTP server databases enforce the exact same naming contract:
/// - Each segment is 1..=64 ASCII characters starting with an ASCII letter or digit.
/// - Only ASCII letters, digits, `_`, `-`, and `.` are allowed inside segments.
/// - Segments may not end with `.` or contain `..`.
pub fn validate_graph_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > MAX_GRAPH_PATH_LEN {
        return Err(DatabaseError::QueryExecution(format!(
            "Invalid graph name '{}': must be between 1 and {} characters",
            name, MAX_GRAPH_PATH_LEN
        )));
    }
    let segments: Vec<&str> = name.split('/').collect();
    if segments.len() > MAX_GRAPH_PATH_DEPTH {
        return Err(DatabaseError::QueryExecution(format!(
            "Invalid graph name '{}': path exceeds maximum depth of {} segments",
            name, MAX_GRAPH_PATH_DEPTH
        )));
    }
    for seg in segments {
        let bytes = seg.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_GRAPH_SEGMENT_LEN {
            return Err(DatabaseError::QueryExecution(format!(
                "Invalid graph name '{}': each segment must be 1..={} characters",
                name, MAX_GRAPH_SEGMENT_LEN
            )));
        }
        if !bytes[0].is_ascii_alphanumeric() {
            return Err(DatabaseError::QueryExecution(format!(
                "Invalid graph name '{}': segment '{}' must start with an ASCII letter or digit",
                name, seg
            )));
        }
        if seg.ends_with('.') || seg.contains("..") {
            return Err(DatabaseError::QueryExecution(format!(
                "Invalid graph name '{}': segment '{}' may not end with '.' or contain '..'",
                name, seg
            )));
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-' || *b == b'.')
        {
            return Err(DatabaseError::QueryExecution(format!(
                "Invalid graph name '{}': segment '{}' may contain only ASCII letters, digits, '_', '-', and '.'",
                name, seg
            )));
        }
    }
    Ok(())
}

/// Returns `true` if `name` can appear unquoted in `@<graph>` syntax (`[A-Za-z][A-Za-z0-9_]*`).
pub fn is_plain_graph_ident(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_alphabetic()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// Formats a canonical graph name for MQL output: bare for plain identifiers (`finance`), or
/// double-quoted for namespaced/special names (`"org/team/finance"`).
pub fn format_graph_ref(name: &str) -> String {
    if is_plain_graph_ident(name) {
        name.to_string()
    } else {
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    }
}

/// Formats an edge ID with an optional canonical graph suffix: `_e0` when `graph` is `None`, or
/// `_e0@finance` / `_e0@"org/team/finance"` when `graph` is `Some(...)`.
pub fn format_scoped_edge(edge_id: u64, graph: Option<&str>) -> String {
    match graph {
        None => format!("_e{edge_id}"),
        Some(g) => format!("_e{edge_id}@{}", format_graph_ref(g)),
    }
}

/// One graph slot attached to a multi-graph [`ExecutionContext`](crate::ExecutionContext).
#[derive(Clone)]
pub struct GraphContextEntry {
    pub name: Arc<str>,
    pub catalog: Arc<GraphCatalog>,
}

impl std::fmt::Debug for GraphContextEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphContextEntry")
            .field("name", &self.name)
            .field("graph_id", &self.catalog.graph_id)
            .finish()
    }
}

/// Resolves logical graph names (e.g. `"social"`, `"org/team/finance"`, or `"default"`) to open
/// [`Database`] handles for multi-graph query planning and execution.
pub trait GraphResolver: Send + Sync {
    /// Resolves `name` to `(canonical_name, Database)`.
    fn resolve_graph(&self, name: &str) -> Result<(Arc<str>, Arc<Database>)>;

    /// Returns the ambient default graph `(canonical_name, Database)` if one is configured.
    fn default_graph(&self) -> Option<(Arc<str>, Arc<Database>)> {
        None
    }
}

#[derive(Default)]
struct WorkspaceInner {
    graphs: BTreeMap<String, Arc<Database>>,
    default_graph: Option<String>,
}

/// Thread-safe registry of named [`Database`] handles for embedded multi-graph queries.
///
/// Each attached graph remains an independent `.db` file (`1 .db = 1 graph`).
#[derive(Default)]
pub struct GraphWorkspace {
    inner: RwLock<WorkspaceInner>,
}

impl std::fmt::Debug for GraphWorkspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let names: Vec<&str> = guard.graphs.keys().map(String::as_str).collect();
        f.debug_struct("GraphWorkspace")
            .field("graphs", &names)
            .field("default_graph", &guard.default_graph)
            .finish()
    }
}

impl GraphWorkspace {
    /// Creates an empty workspace with no attached graphs and no default graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Attaches `db` under logical name `name`. Fails if `name` is invalid or already attached.
    pub fn attach(&self, name: impl Into<String>, db: Arc<Database>) -> Result<()> {
        let name = name.into();
        validate_graph_name(&name)?;
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if guard.graphs.contains_key(&name) {
            return Err(DatabaseError::QueryExecution(format!(
                "Graph '{}' is already attached to this workspace",
                name
            )));
        }
        guard.graphs.insert(name, db);
        Ok(())
    }

    /// Attaches `db` under logical name `name`, replacing any existing handle with that name.
    pub fn attach_or_replace(
        &self,
        name: impl Into<String>,
        db: Arc<Database>,
    ) -> Result<Option<Arc<Database>>> {
        let name = name.into();
        validate_graph_name(&name)?;
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        Ok(guard.graphs.insert(name, db))
    }

    /// Detaches the graph named `name`, clearing the default graph if it pointed to `name`.
    pub fn detach(&self, name: &str) -> Option<Arc<Database>> {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if guard.default_graph.as_deref() == Some(name) {
            guard.default_graph = None;
        }
        guard.graphs.remove(name)
    }

    /// Sets the workspace's ambient default graph. `name` must already be attached.
    pub fn set_default(&self, name: impl Into<String>) -> Result<()> {
        let name = name.into();
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if !guard.graphs.contains_key(&name) {
            return Err(DatabaseError::QueryExecution(format!(
                "Cannot set default graph to '{}': graph is not attached",
                name
            )));
        }
        guard.default_graph = Some(name);
        Ok(())
    }

    /// Clears the workspace's ambient default graph.
    pub fn clear_default(&self) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.default_graph = None;
    }

    /// Returns the attached [`Database`] for `name`, if present.
    pub fn get(&self, name: &str) -> Option<Arc<Database>> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.graphs.get(name).cloned()
    }

    /// Returns `true` if a graph named `name` is attached.
    pub fn contains(&self, name: &str) -> bool {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.graphs.contains_key(name)
    }

    /// Lists all attached graph names in sorted order.
    pub fn list(&self) -> Vec<String> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.graphs.keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.graphs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Acquires deadlock-free sorted locks for `read_names` and an optional single `write_name`.
    pub fn acquire_locks(
        &self,
        read_names: &[&str],
        write_name: Option<&str>,
    ) -> Result<GraphLockSet> {
        acquire_graph_locks(self, read_names, write_name)
    }

    /// Executes a single- or multi-graph read query without parameters and returns self-contained
    /// [`ResolvedValue`] rows (with graph provenance on edges/paths only when 2+ graphs participate).
    pub fn query(&self, mql: &str) -> Result<ResolvedQueryResult> {
        self.query_with_params(mql, &Params::new())
    }

    /// Executes a parameterized single- or multi-graph read query (`USE`, `GRAPH { ... }`,
    /// `@graph`, `$param` graph names, `COALESCE`, `UNION`, `DESCRIBE`, etc.).
    pub fn query_with_params(&self, mql: &str, params: &Params) -> Result<ResolvedQueryResult> {
        self.query_with_params_and_cancel(mql, params, Arc::new(AtomicBool::new(false)))
    }

    /// Executes a parameterized single- or multi-graph read query with cooperative cancellation.
    pub fn query_with_params_and_cancel(
        &self,
        mql: &str,
        params: &Params,
        cancel: Arc<AtomicBool>,
    ) -> Result<ResolvedQueryResult> {
        self.query_resolved_internal(mql, params, cancel, false)
            .map(|(res, _)| res)
    }

    fn query_resolved_internal(
        &self,
        mql: &str,
        params: &Params,
        cancel: Arc<AtomicBool>,
        always_tag_graph: bool,
    ) -> Result<(ResolvedQueryResult, bool)> {
        let default_name = self.default_graph().map(|(n, _)| n.to_string());
        let scanned = scan_query_graphs(mql, params, default_name.as_deref())
            .map_err(DatabaseError::ParseError)?;
        if scanned.write_graph.is_some() {
            return Err(DatabaseError::QueryExecution(
                "Update statements must be run via GraphWorkspace::execute / execute_with_params"
                    .into(),
            ));
        }

        let read_refs: Vec<&str> = scanned.read_graphs.iter().map(String::as_str).collect();
        let locks = self.acquire_locks(&read_refs, None)?;
        let (base_catalog, default_slot, catalogs_by_name, ref_to_slot) =
            build_plan_bindings(&locks, &scanned, default_name.as_deref())?;

        let mut var_mgr = VarManager::new();
        let ambient_cat = scanned
            .ambient_graph
            .as_deref()
            .and_then(|n| catalogs_by_name.get(n).cloned())
            .or_else(|| default_slot.and_then(|s| locks.entry(s).map(|e| Arc::clone(&e.catalog))));
        let op = parse_query_with_graphs(mql, &mut var_mgr, ambient_cat, &catalogs_by_name, params)
            .map_err(DatabaseError::ParseError)?;
        if matches!(op, Op::Explain { .. }) {
            return Err(DatabaseError::QueryExecution(
                "EXPLAIN queries must be run via GraphWorkspace::explain / explain_with_params"
                    .into(),
            ));
        }
        if matches!(op, Op::Update { .. })
            || matches!(&op, Op::GraphScope { op: inner, .. } if matches!(inner.as_ref(), Op::Update { .. }))
        {
            return Err(DatabaseError::QueryExecution(
                "Update statements must be run via GraphWorkspace::execute / execute_with_params"
                    .into(),
            ));
        }

        let mut optimizer = Optimizer::with_graphs(
            Arc::clone(&base_catalog),
            var_mgr,
            locks.context_entries(),
            ref_to_slot,
            default_slot,
        );
        let mut plan = optimizer.optimize_with_params(&op, params)?;
        let (headers, proj_vars) = compute_projection(&op, &optimizer);
        let mut ctx = optimizer
            .create_context()
            .with_params(Arc::new(params.clone()));
        ctx.interruption_requested = cancel;

        plan.begin(&mut ctx)?;
        let is_multi_graph = locks.entries().len() > 1;
        let mut resolver = if always_tag_graph {
            ValueResolver::with_graphs_always_provenance(&base_catalog, locks.entries())
        } else {
            ValueResolver::with_graphs(&base_catalog, locks.entries())
        };
        let mut rows = Vec::new();
        while plan.next(&mut ctx)? {
            let mut row = Vec::with_capacity(proj_vars.len());
            for v in &proj_vars {
                row.push(resolver.resolve(ctx.binding.get(v).clone())?);
            }
            rows.push(row);
        }

        Ok((
            ResolvedQueryResult {
                columns: Arc::from(headers),
                rows,
            },
            is_multi_graph,
        ))
    }

    /// Executes a parameterized single- or multi-graph read query and encodes the result directly
    /// as a TIPC binary stream.
    ///
    /// Always includes canonical graph provenance (`COL_FLAG_HAS_GRAPH` / `QUALIFIED_EDGE` /
    /// `QUALIFIED_PATH`) for every edge and path so multi-tab UI clients know which graph owns
    /// each entity, while setting `STREAM_FLAG_MULTI_GRAPH` in the stream header only when 2+
    /// graphs participated so single-graph text formatting stays `_e0`.
    pub fn query_ipc_with_params_and_cancel(
        &self,
        mql: &str,
        params: &Params,
        batch_size: usize,
        cancel: Arc<AtomicBool>,
    ) -> Result<Vec<u8>> {
        let started = Instant::now();
        let (res, is_multi_graph) = self.query_resolved_internal(mql, params, cancel, true)?;
        let batch_size = batch_size.clamp(1, 65_536);
        let cols: Vec<String> = res.columns().to_vec();
        let total_rows = res.len() as u64;

        let mut buf = Vec::new();
        let mut writer = IpcStreamWriter::new(&mut buf).with_multi_graph(is_multi_graph);
        writer.write_schema(&cols)?;

        let mut batch = IpcBatchBuffer::new(cols.len(), batch_size);
        for row in res.into_rows() {
            batch.push_resolved_row(row);
            if batch.num_rows() >= batch_size {
                writer.write_batch_buffer(&batch)?;
                batch.clear();
            }
        }
        if !batch.is_empty() {
            writer.write_batch_buffer(&batch)?;
            batch.clear();
        }
        writer.write_eos(total_rows, started.elapsed().as_secs_f64() * 1000.0)?;
        Ok(buf)
    }

    /// Executes a single- or multi-graph update statement (`INSERT`, `SET`, `REMOVE`,
    /// `[DETACH] DELETE`, or DDL) atomically against its single write target graph.
    pub fn execute(&self, mql: &str) -> Result<MutationSummary> {
        self.execute_with_params(mql, &Params::new())
    }

    /// Executes a parameterized single- or multi-graph update statement (reading from any number
    /// of attached graphs and mutating at most one write target graph inside an ACID transaction).
    pub fn execute_with_params(&self, mql: &str, params: &Params) -> Result<MutationSummary> {
        self.execute_with_params_and_cancel(mql, params, Arc::new(AtomicBool::new(false)))
    }

    /// Executes a parameterized single- or multi-graph update statement with cooperative cancellation.
    pub fn execute_with_params_and_cancel(
        &self,
        mql: &str,
        params: &Params,
        cancel: Arc<AtomicBool>,
    ) -> Result<MutationSummary> {
        let default_name = self.default_graph().map(|(n, _)| n.to_string());
        let scanned = scan_query_graphs(mql, params, default_name.as_deref())
            .map_err(DatabaseError::ParseError)?;
        let write_name = scanned.write_graph.as_deref().ok_or_else(|| {
            DatabaseError::QueryExecution(
                "GraphWorkspace::execute requires an update statement (INSERT/SET/REMOVE/DELETE/DDL)"
                    .into(),
            )
        })?;

        let read_refs: Vec<&str> = scanned.read_graphs.iter().map(String::as_str).collect();
        let locks = self.acquire_locks(&read_refs, Some(write_name))?;
        let (_, write_db) = self.resolve_graph(write_name)?;
        let (_, default_slot, catalogs_by_name, ref_to_slot) =
            build_plan_bindings(&locks, &scanned, default_name.as_deref())?;

        let mut var_mgr = VarManager::new();
        let ambient_cat = Some(Arc::clone(write_db.catalog()));
        let op = parse_query_with_graphs(mql, &mut var_mgr, ambient_cat, &catalogs_by_name, params)
            .map_err(DatabaseError::ParseError)?;

        let (input, actions) = match op {
            Op::Update { input, actions } => (input, actions),
            Op::GraphScope { op: inner, .. } => match *inner {
                Op::Update { input, actions } => (input, actions),
                _ => {
                    return Err(DatabaseError::QueryExecution(
                        "GraphWorkspace::execute requires an update statement".into(),
                    ));
                }
            },
            _ => {
                return Err(DatabaseError::QueryExecution(
                    "GraphWorkspace::execute requires an update statement".into(),
                ));
            }
        };

        write_db.begin_write_tx_unlocked()?;
        let res = execute_update_with_graphs(
            Arc::clone(write_db.catalog()),
            locks.context_entries(),
            ref_to_slot,
            default_slot,
            var_mgr,
            input.as_deref(),
            &actions,
            Arc::new(params.clone()),
            cancel,
            None,
        );
        match res {
            Ok(summary) => {
                write_db.commit_tx_unlocked()?;
                Ok(summary)
            }
            Err(err) => {
                let _ = write_db.rollback_tx_unlocked();
                Err(err)
            }
        }
    }

    /// Generates an `EXPLAIN` (or `EXPLAIN ANALYZE`) report for a single- or multi-graph query.
    pub fn explain(&self, mql: &str, analyze: bool) -> Result<ExplainReport> {
        self.explain_with_params(mql, &Params::new(), analyze)
    }

    /// Generates a parameterized `EXPLAIN` (or `EXPLAIN ANALYZE`) report across workspace graphs.
    pub fn explain_with_params(
        &self,
        mql: &str,
        params: &Params,
        analyze: bool,
    ) -> Result<ExplainReport> {
        self.explain_with_params_and_cancel(mql, params, analyze, Arc::new(AtomicBool::new(false)))
    }

    /// Generates a parameterized `EXPLAIN` (or `EXPLAIN ANALYZE`) report with cooperative cancellation.
    pub fn explain_with_params_and_cancel(
        &self,
        mql: &str,
        params: &Params,
        analyze: bool,
        cancel: Arc<AtomicBool>,
    ) -> Result<ExplainReport> {
        let default_name = self.default_graph().map(|(n, _)| n.to_string());
        let scanned = scan_query_graphs(mql, params, default_name.as_deref())
            .map_err(DatabaseError::ParseError)?;
        let read_refs: Vec<&str> = scanned.read_graphs.iter().map(String::as_str).collect();
        let locks = self.acquire_locks(&read_refs, None)?;
        let (base_catalog, default_slot, catalogs_by_name, ref_to_slot) =
            build_plan_bindings(&locks, &scanned, default_name.as_deref())?;

        let t_parse = Instant::now();
        let mut var_mgr = VarManager::new();
        let ambient_cat = scanned
            .ambient_graph
            .as_deref()
            .and_then(|n| catalogs_by_name.get(n).cloned())
            .or_else(|| default_slot.and_then(|s| locks.entry(s).map(|e| Arc::clone(&e.catalog))));
        let parsed =
            parse_query_with_graphs(mql, &mut var_mgr, ambient_cat, &catalogs_by_name, params)
                .map_err(DatabaseError::ParseError)?;
        let (logical_plan, effective_analyze) = match parsed {
            Op::Explain { op, analyze: a } => (*op, analyze || a),
            other => (other, analyze),
        };
        let parse_time = t_parse.elapsed();

        let t_opt = Instant::now();
        let mut optimizer = Optimizer::with_graphs(
            Arc::clone(&base_catalog),
            var_mgr,
            locks.context_entries(),
            ref_to_slot,
            default_slot,
        );
        let mut plan = if effective_analyze {
            optimizer.optimize_profiled_with_params(&logical_plan, params)?
        } else {
            optimizer.optimize_with_params(&logical_plan, params)?
        };
        let optimize_time = t_opt.elapsed();

        let (execution_time, result_rows, buffer_pool_exec) = if effective_analyze {
            let mut ctx = optimizer
                .create_context()
                .with_params(Arc::new(params.clone()));
            ctx.interruption_requested = cancel;
            let t_exec = Instant::now();
            plan.begin(&mut ctx)?;
            let mut count = 0u64;
            while plan.next(&mut ctx)? {
                count += 1;
            }
            (
                Some(t_exec.elapsed()),
                Some(count),
                Some(BufferPoolStats::default()),
            )
        } else {
            (None, None, None)
        };

        let physical_plan = plan.explain();
        let vm = optimizer.var_manager();
        let total_vars = vm.vars().len();
        let named_vars = vm.vars().iter().filter(|v| !v.is_anonymous()).count();
        let anonymous_vars = total_vars - named_vars;
        let binding_id_bytes = vm.total_binding_id_size();

        Ok(ExplainReport {
            analyze: effective_analyze,
            logical_plan,
            physical_plan,
            parse_time,
            optimize_time,
            execution_time,
            result_rows,
            total_vars,
            named_vars,
            anonymous_vars,
            binding_id_bytes,
            buffer_pool_exec,
        })
    }

    /// Executes any MQL statement (read query, update/DDL, or `EXPLAIN [ANALYZE]`) against this
    /// workspace with cooperative cancellation.
    pub fn execute_statement_with_params_and_cancel(
        &self,
        mql: &str,
        params: &Params,
        cancel: Arc<AtomicBool>,
    ) -> Result<WorkspaceStatementOutput> {
        let tokens = Lexer::new(mql)
            .tokenize()
            .map_err(DatabaseError::ParseError)?;
        if matches!(
            tokens.first().map(|t| &t.kind),
            Some(TokenKind::Ident(s)) if s.eq_ignore_ascii_case("EXPLAIN")
        ) {
            let report = self.explain_with_params_and_cancel(mql, params, false, cancel)?;
            return Ok(WorkspaceStatementOutput::Explain(Box::new(report)));
        }

        let default_name = self.default_graph().map(|(n, _)| n.to_string());
        let scanned = scan_query_graphs(mql, params, default_name.as_deref())
            .map_err(DatabaseError::ParseError)?;
        if scanned.write_graph.is_some() {
            let summary = self.execute_with_params_and_cancel(mql, params, cancel)?;
            return Ok(WorkspaceStatementOutput::Update(summary));
        }

        let result = self.query_with_params_and_cancel(mql, params, cancel)?;
        Ok(WorkspaceStatementOutput::Query(result))
    }
}

/// Self-contained result set returned by [`GraphWorkspace::query`] and
/// [`GraphWorkspace::query_with_params`].
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedQueryResult {
    columns: Arc<[String]>,
    rows: Vec<Vec<ResolvedValue>>,
}

impl ResolvedQueryResult {
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    pub fn into_rows(self) -> Vec<Vec<ResolvedValue>> {
        self.rows
    }

    pub fn rows(&self) -> &[Vec<ResolvedValue>] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn get(&self, row: usize, col: usize) -> Option<&ResolvedValue> {
        self.rows.get(row).and_then(|r| r.get(col))
    }

    pub fn get_by_name(&self, row: usize, name: &str) -> Option<&ResolvedValue> {
        let stripped = name.strip_prefix('?').unwrap_or(name);
        let idx = self
            .columns
            .iter()
            .position(|c| c == name || c.strip_prefix('?').unwrap_or(c) == stripped)?;
        self.get(row, idx)
    }
}

#[allow(clippy::type_complexity)]
fn build_plan_bindings(
    locks: &GraphLockSet,
    scanned: &crate::query::logical::graph::ScannedGraphs,
    default_name: Option<&str>,
) -> Result<(
    Arc<GraphCatalog>,
    Option<GraphSlot>,
    HashMap<String, Arc<GraphCatalog>>,
    HashMap<String, GraphSlot>,
)> {
    let mut catalogs_by_name: HashMap<String, Arc<GraphCatalog>> = HashMap::new();
    let mut ref_to_slot: HashMap<String, GraphSlot> = HashMap::new();

    for (idx, entry) in locks.entries().iter().enumerate() {
        let slot = GraphSlot(idx as u16);
        catalogs_by_name.insert(entry.name.to_string(), Arc::clone(&entry.catalog));
        ref_to_slot.insert(entry.name.to_string(), slot);
    }

    let default_slot = default_name.and_then(|d| locks.slot_of(d));
    if let Some(dslot) = default_slot {
        ref_to_slot.insert("default".to_string(), dslot);
        if let Some(dentry) = locks.entry(dslot) {
            catalogs_by_name
                .entry("default".to_string())
                .or_insert_with(|| Arc::clone(&dentry.catalog));
        }
    }

    for (alias, canonical) in &scanned.aliases {
        if let Some(slot) = locks.slot_of(canonical) {
            ref_to_slot.insert(alias.clone(), slot);
            if let Some(entry) = locks.entry(slot) {
                catalogs_by_name
                    .entry(alias.clone())
                    .or_insert_with(|| Arc::clone(&entry.catalog));
            }
        }
    }

    for (param, canonical) in &scanned.param_graphs {
        if let Some(slot) = locks.slot_of(canonical) {
            ref_to_slot.insert(format!("${param}"), slot);
        }
    }

    let base_catalog = scanned
        .ambient_graph
        .as_deref()
        .and_then(|n| catalogs_by_name.get(n).cloned())
        .or_else(|| locks.entries().first().map(|e| Arc::clone(&e.catalog)))
        .ok_or_else(|| {
            DatabaseError::QueryExecution(
                "No active graph in workspace; attach a graph and specify USE <graph> or set_default"
                    .into(),
            )
        })?;

    Ok((base_catalog, default_slot, catalogs_by_name, ref_to_slot))
}

impl GraphResolver for GraphWorkspace {
    fn resolve_graph(&self, name: &str) -> Result<(Arc<str>, Arc<Database>)> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if let Some(db) = guard.graphs.get(name) {
            return Ok((Arc::from(name), Arc::clone(db)));
        }
        if name == "default"
            && let Some(def) = &guard.default_graph
            && let Some(db) = guard.graphs.get(def)
        {
            return Ok((Arc::from(def.as_str()), Arc::clone(db)));
        }
        Err(DatabaseError::QueryExecution(format!(
            "Unknown graph '{}'",
            name
        )))
    }

    fn default_graph(&self) -> Option<(Arc<str>, Arc<Database>)> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let def = guard.default_graph.as_deref()?;
        let db = guard.graphs.get(def)?;
        Some((Arc::from(def), Arc::clone(db)))
    }
}

#[allow(dead_code)] // Held solely for RAII Drop permit release
enum AcquiredPermit {
    Read(OwnedReadPermit),
    Write(WritePermit),
}

/// RAII set of read/write permits and graph leases acquired in canonical sorted order across one
/// or more graphs, eliminating multi-graph deadlocks.
pub struct GraphLockSet {
    entries: Vec<GraphContextEntry>,
    name_to_slot: HashMap<String, GraphSlot>,
    write_slot: Option<GraphSlot>,
    /// Permits acquired in strict sorted order (dropped in reverse order on Drop).
    _permits: Vec<AcquiredPermit>,
    /// Keeps every underlying `BufferManager` graph registration alive for the lock's lifetime.
    _leases: Vec<Arc<GraphLease>>,
}

impl GraphLockSet {
    /// Returns the ordered graph context entries suitable for [`ExecutionContext::with_graphs`].
    pub fn entries(&self) -> &[GraphContextEntry] {
        &self.entries
    }

    /// Clones the context entries into an `Arc` ready for [`ExecutionContext::with_graphs`].
    pub fn context_entries(&self) -> Arc<Vec<GraphContextEntry>> {
        Arc::new(self.entries.clone())
    }

    /// Looks up the assigned [`GraphSlot`] for a canonical graph name.
    pub fn slot_of(&self, canonical_name: &str) -> Option<GraphSlot> {
        self.name_to_slot.get(canonical_name).copied()
    }

    /// Returns the [`GraphContextEntry`] at `slot`.
    pub fn entry(&self, slot: GraphSlot) -> Option<&GraphContextEntry> {
        self.entries.get(slot.index())
    }

    /// Returns the [`GraphSlot`] holding the exclusive write lock, if any.
    pub fn write_slot(&self) -> Option<GraphSlot> {
        self.write_slot
    }

    /// Returns the number of distinct canonical graphs in this lock set.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Resolves `read_names` and an optional single `write_name` via `resolver`, validates writeability
/// up front, deduplicates shared [`Database`] instances (upgrading read+write on the same database
/// to a single write permit), and acquires permits in strict canonical sorted order to prevent
/// deadlocks.
pub fn acquire_graph_locks(
    resolver: &dyn GraphResolver,
    read_names: &[&str],
    write_name: Option<&str>,
) -> Result<GraphLockSet> {
    // Preserve caller-requested canonical graphs (deduplicated by canonical name).
    let mut canonical_dbs: BTreeMap<String, (Arc<str>, Arc<Database>)> = BTreeMap::new();
    for &name in read_names {
        let (canonical, db) = resolver.resolve_graph(name)?;
        canonical_dbs
            .entry(canonical.to_string())
            .or_insert((canonical, db));
    }

    let write_canonical: Option<Arc<str>> = if let Some(wname) = write_name {
        let (canonical, db) = resolver.resolve_graph(wname)?;
        if db.is_read_only() {
            return Err(DatabaseError::QueryExecution(format!(
                "Cannot write to read-only graph '{}'",
                canonical
            )));
        }
        canonical_dbs
            .entry(canonical.to_string())
            .or_insert((Arc::clone(&canonical), db));
        Some(canonical)
    } else {
        None
    };

    // Deduplicate physical `Database` instances by Arc pointer so aliasing one `Arc<Database>`
    // under two workspace names never attempts to lock the same `RwGate` twice.
    struct LockTarget {
        sort_name: String,
        db_ptr: usize,
        db: Arc<Database>,
        needs_write: bool,
    }

    let mut by_ptr: HashMap<usize, LockTarget> = HashMap::new();
    let write_ptr = write_canonical
        .as_deref()
        .and_then(|wc| canonical_dbs.get(wc))
        .map(|(_, db)| Arc::as_ptr(db) as usize);

    for (name, (_, db)) in &canonical_dbs {
        let ptr = Arc::as_ptr(db) as usize;
        let is_write = write_ptr == Some(ptr);
        by_ptr
            .entry(ptr)
            .and_modify(|t| {
                if name < &t.sort_name {
                    t.sort_name = name.clone();
                }
                t.needs_write |= is_write;
            })
            .or_insert(LockTarget {
                sort_name: name.clone(),
                db_ptr: ptr,
                db: Arc::clone(db),
                needs_write: is_write,
            });
    }

    let mut targets: Vec<LockTarget> = by_ptr.into_values().collect();
    // Strict global total order across concurrent threads: canonical name, then pointer tie-break.
    targets.sort_by(|a, b| {
        a.sort_name
            .cmp(&b.sort_name)
            .then_with(|| a.db_ptr.cmp(&b.db_ptr))
    });

    let mut permits = Vec::with_capacity(targets.len());
    let mut leases = Vec::with_capacity(targets.len());
    for target in targets {
        let permit = if target.needs_write {
            AcquiredPermit::Write(target.db.acquire_write_permit()?)
        } else {
            AcquiredPermit::Read(target.db.acquire_read_permit_owned()?)
        };
        leases.push(target.db.graph_lease_arc());
        permits.push(permit);
    }

    if canonical_dbs.len() > u16::MAX as usize {
        return Err(DatabaseError::QueryExecution(
            "Too many graphs referenced in a single query".into(),
        ));
    }

    let mut entries = Vec::with_capacity(canonical_dbs.len());
    let mut name_to_slot = HashMap::with_capacity(canonical_dbs.len());
    for (idx, (key, (canonical, db))) in canonical_dbs.into_iter().enumerate() {
        let slot = GraphSlot(idx as u16);
        name_to_slot.insert(key, slot);
        entries.push(GraphContextEntry {
            name: canonical,
            catalog: Arc::clone(db.catalog()),
        });
    }

    let write_slot = write_canonical
        .as_deref()
        .and_then(|wc| name_to_slot.get(wc).copied());

    Ok(GraphLockSet {
        entries,
        name_to_slot,
        write_slot,
        _permits: permits,
        _leases: leases,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DatabaseConfig, Vfs};

    fn mem_db(name: &str, read_only: bool) -> Arc<Database> {
        let vfs = Vfs::memory();
        let db = Database::create_with_config(
            name,
            DatabaseConfig::default()
                .with_vfs(vfs.clone())
                .with_buffer_pool_bytes(16 * 4096)
                .with_lock_file(false),
        )
        .unwrap();
        if read_only {
            drop(db);
            Arc::new(
                Database::open_with_config(
                    name,
                    DatabaseConfig::default()
                        .with_vfs(vfs)
                        .with_buffer_pool_bytes(16 * 4096)
                        .with_read_only(true)
                        .with_lock_file(false),
                )
                .unwrap(),
            )
        } else {
            Arc::new(db)
        }
    }

    #[test]
    fn test_validate_and_format_graph_names() {
        for ok in ["social", "finance_v2", "prod-2026", "v1.2", "org/team/prod"] {
            assert!(validate_graph_name(ok).is_ok(), "expected '{ok}' valid");
        }
        for bad in [
            "",
            "_hidden",
            "-dash",
            "org//team",
            "org/../secret",
            "a/b/c/d/e/f/g/h/i",
            "trailing.",
            "has space",
        ] {
            assert!(
                validate_graph_name(bad).is_err(),
                "expected '{bad}' invalid"
            );
        }

        assert_eq!(format_graph_ref("finance"), "finance");
        assert_eq!(format_graph_ref("org/team/finance"), "\"org/team/finance\"");
        assert_eq!(format_graph_ref("prod-2026"), "\"prod-2026\"");
        assert_eq!(format_scoped_edge(0, None), "_e0");
        assert_eq!(format_scoped_edge(4, Some("finance")), "_e4@finance");
        assert_eq!(
            format_scoped_edge(4, Some("org/team/finance")),
            "_e4@\"org/team/finance\""
        );
    }

    #[test]
    fn test_workspace_attach_default_and_resolve() {
        let ws = GraphWorkspace::new();
        let social = mem_db("social.db", false);
        let finance = mem_db("finance.db", false);

        ws.attach("social", Arc::clone(&social)).unwrap();
        ws.attach("org/finance", Arc::clone(&finance)).unwrap();
        assert!(ws.attach("social", Arc::clone(&social)).is_err());
        assert_eq!(ws.list(), vec!["org/finance", "social"]);

        assert!(ws.default_graph().is_none());
        assert!(ws.resolve_graph("default").is_err());

        ws.set_default("social").unwrap();
        let (def_name, _) = ws.resolve_graph("default").unwrap();
        assert_eq!(def_name.as_ref(), "social");

        ws.detach("social");
        assert!(ws.default_graph().is_none());
        assert!(ws.resolve_graph("social").is_err());
    }

    #[test]
    fn test_lock_set_deduplicates_and_rejects_read_only_write() {
        let ws = GraphWorkspace::new();
        let social = mem_db("social.db", false);
        let ro = mem_db("ro.db", true);

        ws.attach("social", Arc::clone(&social)).unwrap();
        ws.attach("alias_social", Arc::clone(&social)).unwrap();
        ws.attach("archive", Arc::clone(&ro)).unwrap();

        // Same DB requested for read twice and write once via alias does not self-deadlock.
        let locks = ws
            .acquire_locks(&["social", "social", "archive"], Some("alias_social"))
            .unwrap();
        assert_eq!(locks.len(), 3);
        assert!(locks.write_slot().is_some());
        drop(locks);

        // Attempting to write to a read-only graph fails cleanly without leaking locks.
        let err = ws.acquire_locks(&["social"], Some("archive"));
        assert!(matches!(
            err,
            Err(DatabaseError::QueryExecution(ref msg)) if msg.contains("read-only")
        ));

        // Subsequent write lock on `social` still succeeds (proving no leaked locks).
        let locks2 = ws.acquire_locks(&["archive"], Some("social")).unwrap();
        assert_eq!(locks2.write_slot(), locks2.slot_of("social"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn test_concurrent_opposite_order_locks_never_deadlock() {
        let ws = Arc::new(GraphWorkspace::new());
        ws.attach("alpha", mem_db("alpha.db", false)).unwrap();
        ws.attach("beta", mem_db("beta.db", false)).unwrap();

        let ws1 = Arc::clone(&ws);
        let t1 = std::thread::spawn(move || {
            for _ in 0..50 {
                let _g = ws1.acquire_locks(&["beta"], Some("alpha")).unwrap();
            }
        });

        let ws2 = Arc::clone(&ws);
        let t2 = std::thread::spawn(move || {
            for _ in 0..50 {
                let _g = ws2.acquire_locks(&["alpha"], Some("beta")).unwrap();
            }
        });

        t1.join().unwrap();
        t2.join().unwrap();
    }
}
