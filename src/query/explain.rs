use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::platform::time::Instant;

use crate::catalog::GraphCatalog;
use crate::query::logical::op::Op;
use crate::query::optimizer::Optimizer;
use crate::query::params::Params;
use crate::query::parser::{parse_query_with_catalog, parse_query_with_params};
use crate::query::var::VarManager;
use crate::storage::buffer_manager::BufferPoolStats;

/// Optimizer cardinality and cost estimates attached to a physical operator.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlanEstimate {
    pub estimated_rows: f64,
    pub estimated_cost: f64,
}

impl PlanEstimate {
    pub fn new(estimated_rows: f64, estimated_cost: f64) -> Self {
        Self {
            estimated_rows,
            estimated_cost,
        }
    }
}

/// Runtime profiling counters collected for a physical operator during `EXPLAIN ANALYZE`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OperatorStats {
    pub begin_calls: u64,
    pub next_calls: u64,
    pub results: u64,
    pub begin_time: Duration,
    pub next_time: Duration,
}

impl OperatorStats {
    pub fn total_time(&self) -> Duration {
        self.begin_time + self.next_time
    }
}

/// Operator classification used to compute operator-specific derived metrics in reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperatorKind {
    Generic,
    Filter,
    DistinctHash,
    OrderBy,
    TopK { offset: usize, limit: usize },
    AssignProperties { property_count: usize },
    IndexScan,
    NodeScan,
    Slice { offset: usize, limit: usize },
}

/// Structured snapshot of a physical operator node and its child subtree.
#[derive(Debug, Clone)]
pub struct PlanNode {
    pub name: String,
    pub details: Option<String>,
    pub kind: OperatorKind,
    pub estimate: Option<PlanEstimate>,
    pub stats: Option<OperatorStats>,
    pub children: Vec<PlanNode>,
}

impl PlanNode {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            details: None,
            kind: OperatorKind::Generic,
            estimate: None,
            stats: None,
            children: Vec::new(),
        }
    }

    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }

    pub fn with_kind(mut self, kind: OperatorKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn with_estimate(mut self, estimate: Option<PlanEstimate>) -> Self {
        self.estimate = estimate;
        self
    }

    pub fn with_stats(mut self, stats: OperatorStats) -> Self {
        self.stats = Some(stats);
        self
    }

    pub fn with_child(mut self, child: PlanNode) -> Self {
        self.children.push(child);
        self
    }

    pub fn with_children(mut self, children: Vec<PlanNode>) -> Self {
        self.children = children;
        self
    }

    /// Computes exclusive (self) time for this operator by subtracting direct children's total time.
    pub fn self_time(&self) -> Option<Duration> {
        let stats = self.stats?;
        let children_total: Duration = self
            .children
            .iter()
            .filter_map(|c| c.stats.map(|s| s.total_time()))
            .sum();
        Some(stats.total_time().saturating_sub(children_total))
    }

    /// Formats the physical plan tree. When `exec_time` is provided, renders analyzed statistics.
    pub fn format_tree(&self, exec_time: Option<Duration>) -> String {
        let mut out = String::new();
        let _ = self.write_node(&mut out, "", "", true, true, exec_time);
        out
    }

    fn header_string(&self) -> String {
        match &self.details {
            Some(d) if !d.is_empty() => format!("{}({})", self.name, d),
            _ => self.name.clone(),
        }
    }

    fn write_node(
        &self,
        f: &mut impl fmt::Write,
        prefix: &str,
        child_prefix: &str,
        is_root: bool,
        is_last: bool,
        exec_time: Option<Duration>,
    ) -> fmt::Result {
        let branch = if is_root {
            ""
        } else if is_last {
            "`-- "
        } else {
            "|-- "
        };

        let header = self.header_string();
        if self.stats.is_none() {
            if let Some(est) = self.estimate {
                writeln!(
                    f,
                    "{}{}{} [est_rows={:.2}, est_cost={:.2}]",
                    prefix, branch, header, est.estimated_rows, est.estimated_cost
                )?;
            } else {
                writeln!(f, "{}{}{}", prefix, branch, header)?;
            }
        } else {
            writeln!(f, "{}{}{}", prefix, branch, header)?;
        }

        let next_child_prefix = if is_root {
            String::new()
        } else if is_last {
            format!("{}    ", child_prefix)
        } else {
            format!("{}|   ", child_prefix)
        };

        if let Some(stats) = self.stats {
            let stats_line = self.format_stats_line(stats, exec_time);
            writeln!(f, "{}  [{}]", next_child_prefix, stats_line)?;
        }

        let child_count = self.children.len();
        for (i, child) in self.children.iter().enumerate() {
            let child_is_last = i + 1 == child_count;
            child.write_node(
                f,
                &next_child_prefix,
                &next_child_prefix,
                false,
                child_is_last,
                exec_time,
            )?;
        }

        Ok(())
    }

    fn format_stats_line(&self, stats: OperatorStats, exec_time: Option<Duration>) -> String {
        let mut parts = Vec::new();
        parts.push(format!("results={}", stats.results));

        if let Some(est) = self.estimate {
            parts.push(format!("est_rows={:.2}", est.estimated_rows));
        }

        parts.push(format!("begin={}", stats.begin_calls));
        parts.push(format!("next={}", stats.next_calls));

        match self.kind {
            OperatorKind::Filter => {
                if let Some(child_stats) = self.children.first().and_then(|c| c.stats) {
                    let sel = if child_stats.results > 0 {
                        (stats.results as f64 / child_stats.results as f64) * 100.0
                    } else {
                        0.0
                    };
                    parts.push(format!("selectivity={:.1}%", sel));
                }
            }
            OperatorKind::DistinctHash => {
                if let Some(child_stats) = self.children.first().and_then(|c| c.stats) {
                    let unique_pct = if child_stats.results > 0 {
                        (stats.results as f64 / child_stats.results as f64) * 100.0
                    } else {
                        0.0
                    };
                    parts.push(format!("unique={:.1}%", unique_pct));
                }
            }
            OperatorKind::OrderBy | OperatorKind::TopK { .. } => {
                if let Some(child_stats) = self.children.first().and_then(|c| c.stats) {
                    parts.push(format!("materialized={}", child_stats.results));
                }
                parts.push(format!("begin_time={:.3} ms", to_ms(stats.begin_time)));
            }
            OperatorKind::AssignProperties { property_count } => {
                let lookups = stats.results.saturating_mul(property_count as u64);
                parts.push(format!("lookups={}", lookups));
            }
            OperatorKind::IndexScan | OperatorKind::NodeScan => {
                if stats.begin_calls > 1 {
                    let avg = stats.results as f64 / stats.begin_calls as f64;
                    parts.push(format!("avg_results/begin={:.2}", avg));
                }
            }
            OperatorKind::Generic | OperatorKind::Slice { .. } => {}
        }

        let total_dur = stats.total_time();
        let self_dur = self.self_time().unwrap_or(total_dur);
        let denom_ns = exec_time
            .map(|d| d.as_nanos())
            .filter(|&ns| ns > 0)
            .unwrap_or(total_dur.as_nanos());

        if denom_ns > 0 {
            let pct = ((self_dur.as_nanos() as f64 / denom_ns as f64) * 100.0).min(100.0);
            parts.push(format!("self={:.3} ms ({:.1}%)", to_ms(self_dur), pct));
        } else {
            parts.push(format!("self={:.3} ms", to_ms(self_dur)));
        }

        parts.push(format!("total={:.3} ms", to_ms(total_dur)));

        parts.join(", ")
    }
}

/// Complete report produced by `EXPLAIN` or `EXPLAIN ANALYZE`.
#[derive(Debug, Clone)]
pub struct ExplainReport {
    pub analyze: bool,
    pub logical_plan: Op,
    pub physical_plan: PlanNode,
    pub parse_time: Duration,
    pub optimize_time: Duration,
    pub execution_time: Option<Duration>,
    pub result_rows: Option<u64>,
    pub total_vars: usize,
    pub named_vars: usize,
    pub anonymous_vars: usize,
    pub binding_id_bytes: usize,
    pub buffer_pool_exec: Option<BufferPoolStats>,
}

impl ExplainReport {
    pub fn total_time(&self) -> Duration {
        self.parse_time + self.optimize_time + self.execution_time.unwrap_or(Duration::ZERO)
    }
}

impl fmt::Display for ExplainReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "=== Logical Plan ===")?;
        write!(f, "{}", self.logical_plan)?;
        writeln!(f)?;

        if self.analyze {
            writeln!(f, "=== Physical Plan (Analyzed) ===")?;
        } else {
            writeln!(f, "=== Physical Plan ===")?;
        }
        write!(f, "{}", self.physical_plan.format_tree(self.execution_time))?;
        writeln!(f)?;

        if self.analyze {
            writeln!(f, "=== Execution Summary ===")?;
            if let Some(rows) = self.result_rows {
                writeln!(f, "Rows returned:        {}", rows)?;
            }

            let total = self.total_time();
            let exec = self.execution_time.unwrap_or(Duration::ZERO);
            writeln!(
                f,
                "Parser time:          {:.3} ms ({:.1}%)",
                to_ms(self.parse_time),
                pct(self.parse_time, total)
            )?;
            writeln!(
                f,
                "Optimizer time:       {:.3} ms ({:.1}%)",
                to_ms(self.optimize_time),
                pct(self.optimize_time, total)
            )?;
            writeln!(
                f,
                "Execution time:       {:.3} ms ({:.1}%)",
                to_ms(exec),
                pct(exec, total)
            )?;
            writeln!(f, "Total time:           {:.3} ms", to_ms(total))?;
            writeln!(
                f,
                "Variables:            {} ({} named, {} anonymous) | BindingId size: {} bytes",
                self.total_vars, self.named_vars, self.anonymous_vars, self.binding_id_bytes
            )?;

            if let Some(bp) = self.buffer_pool_exec {
                let total_acc = bp.total_accesses();
                let bytes_str = format_bytes(bp.bytes_read());
                if let Some(hit_rate) = bp.hit_rate() {
                    writeln!(
                        f,
                        "Buffer pool (exec):   {} accesses ({} hits, {} disk reads / {}, {:.1}% hit rate, {} evictions)",
                        total_acc, bp.page_hits, bp.page_misses, bytes_str, hit_rate, bp.evictions
                    )?;
                } else {
                    writeln!(
                        f,
                        "Buffer pool (exec):   0 accesses (0 hits, 0 disk reads / {}, 0 evictions)",
                        bytes_str
                    )?;
                }
            }
        } else {
            writeln!(f, "=== Plan Info ===")?;
            writeln!(f, "Parser time:          {:.3} ms", to_ms(self.parse_time))?;
            writeln!(
                f,
                "Optimizer time:       {:.3} ms",
                to_ms(self.optimize_time)
            )?;
            writeln!(
                f,
                "Variables:            {} ({} named, {} anonymous) | BindingId size: {} bytes",
                self.total_vars, self.named_vars, self.anonymous_vars, self.binding_id_bytes
            )?;
            writeln!(f, "(Plan not executed)")?;
        }

        Ok(())
    }
}

/// Runs `EXPLAIN` or `EXPLAIN ANALYZE` for an already-parsed inner logical operator.
pub fn run_explain(
    catalog: Arc<GraphCatalog>,
    var_mgr: VarManager,
    inner_op: Op,
    analyze: bool,
    parse_time: Duration,
) -> Result<ExplainReport, String> {
    run_explain_with_params(
        catalog,
        var_mgr,
        inner_op,
        Arc::new(Params::new()),
        analyze,
        parse_time,
    )
}

/// Runs `EXPLAIN` or `EXPLAIN ANALYZE` with bound query parameters.
pub fn run_explain_with_params(
    catalog: Arc<GraphCatalog>,
    var_mgr: VarManager,
    inner_op: Op,
    params: Arc<Params>,
    analyze: bool,
    parse_time: Duration,
) -> Result<ExplainReport, String> {
    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);

    let opt_start = Instant::now();
    let mut physical_plan = if analyze {
        optimizer.optimize_profiled_with_params(&inner_op, &params)
    } else {
        optimizer.optimize_with_params(&inner_op, &params)
    }
    .map_err(|e| format!("Optimizer error: {}", e))?;
    let optimize_time = opt_start.elapsed();

    let vm = optimizer.var_manager();
    let total_vars = vm.total_var_count();
    let anonymous_vars = vm.vars().iter().filter(|v| v.is_anonymous()).count();
    let named_vars = total_vars.saturating_sub(anonymous_vars);
    let binding_id_bytes = vm.total_binding_id_size();

    let (execution_time, result_rows, buffer_pool_exec) = if analyze {
        let bm_before = catalog.buffer_manager.stats();
        let mut ctx = optimizer.create_context().with_params(params);

        let exec_start = Instant::now();
        physical_plan
            .begin(&mut ctx)
            .map_err(|e| format!("Execution error: {}", e))?;

        let mut rows: u64 = 0;
        while physical_plan
            .next(&mut ctx)
            .map_err(|e| format!("Execution error: {}", e))?
        {
            rows += 1;
        }
        let exec_dur = exec_start.elapsed();
        let bm_after = catalog.buffer_manager.stats();

        (
            Some(exec_dur),
            Some(rows),
            Some(BufferPoolStats::delta(bm_after, bm_before)),
        )
    } else {
        (None, None, None)
    };

    let physical_tree = physical_plan.explain();

    Ok(ExplainReport {
        analyze,
        logical_plan: inner_op,
        physical_plan: physical_tree,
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

/// Parses and explains an MQL query string (with or without a leading `EXPLAIN [ANALYZE]` prefix).
/// If the query starts with `EXPLAIN` or `EXPLAIN ANALYZE`, that mode is used; otherwise defaults to `analyze = false`.
pub fn explain_query(
    catalog: Arc<GraphCatalog>,
    query_str: &str,
) -> Result<ExplainReport, String> {
    let mut var_mgr = VarManager::new();
    let parse_start = Instant::now();
    let op = parse_query_with_catalog(query_str, &mut var_mgr, catalog.clone())?;
    let parse_time = parse_start.elapsed();

    let (inner_op, analyze) = match op {
        Op::Explain { op, analyze } => (*op, analyze),
        other => (other, false),
    };

    run_explain(catalog, var_mgr, inner_op, analyze, parse_time)
}

/// Parses and explains an MQL query string with bound parameters.
pub fn explain_query_with_params(
    catalog: Arc<GraphCatalog>,
    query_str: &str,
    params: &Params,
    default_analyze: bool,
) -> Result<ExplainReport, String> {
    let mut var_mgr = VarManager::new();
    let parse_start = Instant::now();
    let op = parse_query_with_params(query_str, &mut var_mgr, catalog.clone(), params)?;
    let parse_time = parse_start.elapsed();

    let (inner_op, analyze) = match op {
        Op::Explain { op, analyze } => (*op, analyze),
        other => (other, default_analyze),
    };

    run_explain_with_params(
        catalog,
        var_mgr,
        inner_op,
        Arc::new(params.clone()),
        analyze,
        parse_time,
    )
}

fn to_ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn pct(part: Duration, total: Duration) -> f64 {
    let total_ns = total.as_nanos();
    if total_ns == 0 {
        0.0
    } else {
        (part.as_nanos() as f64 / total_ns as f64) * 100.0
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}
