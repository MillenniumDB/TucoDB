use std::collections::HashSet;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const MIN_NODES: usize = 20;
const MIN_EDGES: usize = 20;
const DIFF_MAX_LINES: usize = 30;
const DIFF_CONTEXT_LINES: usize = 3;
const LCS_MAX_LINES: usize = 1500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Profile {
    Debug,
    Release,
}

impl Profile {
    fn as_str(self) -> &'static str {
        match self {
            Profile::Debug => "debug",
            Profile::Release => "release",
        }
    }
}

struct Colors {
    green: &'static str,
    bold_green: &'static str,
    red: &'static str,
    bold_red: &'static str,
    yellow: &'static str,
    cyan: &'static str,
    bold: &'static str,
    dim: &'static str,
    reset: &'static str,
}

impl Colors {
    fn new(enabled: bool) -> Self {
        if enabled {
            Self {
                green: "\x1b[0;32m",
                bold_green: "\x1b[1;32m",
                red: "\x1b[0;31m",
                bold_red: "\x1b[1;31m",
                yellow: "\x1b[0;33m",
                cyan: "\x1b[0;36m",
                bold: "\x1b[1m",
                dim: "\x1b[2m",
                reset: "\x1b[0m",
            }
        } else {
            Self {
                green: "",
                bold_green: "",
                red: "",
                bold_red: "",
                yellow: "",
                cyan: "",
                bold: "",
                dim: "",
                reset: "",
            }
        }
    }
}

struct Config {
    profile: Profile,
    do_build: bool,
    use_color: bool,
    keep_dbs: bool,
    failures_only: bool,
    jobs: usize,
    filter: Option<String>,
}

struct RunContext {
    tucodb_bin: PathBuf,
    db_out_dir: PathBuf,
    failures_only: bool,
    filter: Option<String>,
    colors: Colors,
}

struct DatasetResult {
    label: String,
    total: usize,
    passed: usize,
    failed: usize,
    output: String,
}

enum QueryTarget {
    SingleDb(PathBuf),
    MultiDir {
        dir: PathBuf,
        default_graph: Option<String>,
    },
}

impl QueryTarget {
    fn build_query_cmd(&self, tucodb_bin: &Path, query_file: &Path) -> Command {
        let mut cmd = Command::new(tucodb_bin);
        cmd.args(["query", "--csv", "--file"]).arg(query_file);
        match self {
            Self::SingleDb(db_path) => {
                cmd.arg(db_path);
            }
            Self::MultiDir { dir, default_graph } => {
                cmd.arg("--dir").arg(dir);
                if let Some(def) = default_graph {
                    cmd.arg("--default").arg(def);
                }
            }
        }
        cmd
    }
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create() -> io::Result<Self> {
        let base = env::temp_dir();
        let pid = process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);

        for attempt in 0u32..1000 {
            let candidate = base.join(format!("tucodb-itests-{pid}-{nanos}-{attempt}"));
            match fs::create_dir(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Failed to allocate a unique temporary directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn print_usage() {
    println!(
        "\
Usage: ./scripts/run-tests [OPTIONS] [FILTER]

Run all integration tests under integration_tests/.

Options:
  --release         Build and run using release binaries
  --no-build        Skip running 'cargo build' before tests
  --keep-dbs        Keep imported database files in target/integration_dbs/
  --no-color        Disable colored terminal output
  --failures-only   Suppress PASS lines and build status; show only failures and summary
  -j, --jobs <N>    Maximum number of datasets to run in parallel (default: CPU cores)
  -h, --help        Show this help message

Arguments:
  FILTER        Optional substring filter matching dataset name or test path"
    );
}

fn default_jobs() -> usize {
    thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

fn parse_args(args: &[String], no_color_env: bool) -> Result<Option<Config>, String> {
    let mut cfg = Config {
        profile: Profile::Debug,
        do_build: true,
        use_color: !no_color_env,
        keep_dbs: false,
        failures_only: false,
        jobs: default_jobs(),
        filter: None,
    };

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--release" => cfg.profile = Profile::Release,
            "--no-build" => cfg.do_build = false,
            "--keep-dbs" => cfg.keep_dbs = true,
            "--no-color" => cfg.use_color = false,
            "--failures-only" | "-q" => cfg.failures_only = true,
            "-j" | "--jobs" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    return Err(format!(
                        "Error: '{arg}' requires a positive integer argument"
                    ));
                };
                cfg.jobs = parse_jobs_value(val)?;
            }
            _ if arg.starts_with("--jobs=") => {
                let val = &arg["--jobs=".len()..];
                cfg.jobs = parse_jobs_value(val)?;
            }
            "-h" | "--help" => {
                print_usage();
                return Ok(None);
            }
            _ if arg.starts_with('-') => {
                return Err(format!("Error: Unknown option '{arg}'"));
            }
            _ => {
                if let Some(prev) = &cfg.filter {
                    return Err(format!(
                        "Error: Multiple filters provided ('{prev}' and '{arg}')"
                    ));
                }
                cfg.filter = Some(arg.to_string());
            }
        }
        i += 1;
    }

    Ok(Some(cfg))
}

fn parse_jobs_value(raw: &str) -> Result<usize, String> {
    match raw.parse::<usize>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!(
            "Error: Invalid jobs value '{raw}' (expected positive integer)"
        )),
    }
}

fn resolve_root_dir() -> PathBuf {
    if let Ok(exe) = env::current_exe()
        && let Some(candidate) = exe
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
        && candidate.join("Cargo.toml").is_file()
    {
        return candidate.to_path_buf();
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(parent) = manifest_dir.parent()
        && parent.join("Cargo.toml").is_file()
        && parent.join("integration_tests").is_dir()
    {
        return parent.to_path_buf();
    }
    if manifest_dir.join("Cargo.toml").is_file() {
        return manifest_dir;
    }

    env::current_dir().unwrap_or(manifest_dir)
}

fn resolve_target_dir(root_dir: &Path) -> PathBuf {
    match env::var_os("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => root_dir.join("target"),
    }
}

fn strip_query_ext(rel: &str) -> &str {
    for ext in [".mql", ".query", ".rq", ".sql", ".txt"] {
        if let Some(stem) = rel.strip_suffix(ext) {
            return stem;
        }
    }
    rel
}

fn normalize_csv_lines(raw: &str) -> Vec<String> {
    let cleaned = raw.replace('\r', "");
    let mut lines: Vec<String> = cleaned.split('\n').map(str::to_string).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

fn parse_import_counts(output: &str) -> (Option<usize>, Option<usize>) {
    let mut nodes = None;
    let mut edges = None;
    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        if nodes.is_none()
            && let Some(rest) = line.strip_prefix("Nodes imported:")
        {
            nodes = rest.trim().parse::<usize>().ok();
        } else if edges.is_none()
            && let Some(rest) = line.strip_prefix("Edges imported:")
        {
            edges = rest.trim().parse::<usize>().ok();
        }
        if nodes.is_some() && edges.is_some() {
            break;
        }
    }
    (nodes, edges)
}

fn collect_files_recursive(base: &Path) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    if !base.is_dir() {
        return Ok(out);
    }
    collect_files_inner(base, base, &mut out)?;
    out.sort();
    Ok(out)
}

fn collect_files_inner(root: &Path, dir: &Path, out: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_files_inner(root, &path, out)?;
        } else if file_type.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(io::Error::other)?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push(rel);
        }
    }
    Ok(())
}

fn collect_dataset_dirs(tests_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(tests_dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    Ok(dirs)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffOp {
    Equal,
    Delete,
    Insert,
}

fn build_diff_ops(expected: &[String], actual: &[String]) -> Vec<(DiffOp, usize)> {
    let n = expected.len();
    let m = actual.len();

    // Trim common prefix and suffix to keep DP tiny in common cases.
    let mut prefix = 0;
    while prefix < n && prefix < m && expected[prefix] == actual[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < (n - prefix)
        && suffix < (m - prefix)
        && expected[n - 1 - suffix] == actual[m - 1 - suffix]
    {
        suffix += 1;
    }

    let mid_n = n - prefix - suffix;
    let mid_m = m - prefix - suffix;

    let mut ops = Vec::with_capacity(n + m);
    for idx in 0..prefix {
        ops.push((DiffOp::Equal, idx));
    }

    if mid_n <= LCS_MAX_LINES && mid_m <= LCS_MAX_LINES {
        let cols = mid_m + 1;
        let mut dp = vec![0u32; (mid_n + 1) * cols];
        for i in (0..mid_n).rev() {
            for j in (0..mid_m).rev() {
                dp[i * cols + j] = if expected[prefix + i] == actual[prefix + j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }

        let mut i = 0;
        let mut j = 0;
        while i < mid_n && j < mid_m {
            if expected[prefix + i] == actual[prefix + j] {
                ops.push((DiffOp::Equal, prefix + i));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                ops.push((DiffOp::Delete, prefix + i));
                i += 1;
            } else {
                ops.push((DiffOp::Insert, prefix + j));
                j += 1;
            }
        }
        while i < mid_n {
            ops.push((DiffOp::Delete, prefix + i));
            i += 1;
        }
        while j < mid_m {
            ops.push((DiffOp::Insert, prefix + j));
            j += 1;
        }
    } else {
        for idx in prefix..(n - suffix) {
            ops.push((DiffOp::Delete, idx));
        }
        for idx in prefix..(m - suffix) {
            ops.push((DiffOp::Insert, idx));
        }
    }

    for idx in (n - suffix)..n {
        ops.push((DiffOp::Equal, idx));
    }
    ops
}

fn write_diff_snippet(
    out: &mut String,
    expected: &[String],
    actual: &[String],
    label_expected: &str,
    label_actual: &str,
    colors: &Colors,
) {
    let ops = build_diff_ops(expected, actual);

    // Find non-equal op ranges and expand with context, merging adjacent hunks.
    let mut change_indices = Vec::new();
    for (idx, (op, _)) in ops.iter().enumerate() {
        if *op != DiffOp::Equal {
            change_indices.push(idx);
        }
    }
    if change_indices.is_empty() {
        return;
    }

    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(DIFF_CONTEXT_LINES);
        let end = (idx + DIFF_CONTEXT_LINES + 1).min(ops.len());
        if let Some(last) = hunks.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
            continue;
        }
        hunks.push((start, end));
    }

    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("--- {label_expected}"));
    lines.push(format!("+++ {label_actual}"));

    for (start, end) in hunks {
        let mut exp_before = 0usize;
        let mut act_before = 0usize;
        for (op, _) in &ops[..start] {
            match op {
                DiffOp::Equal => {
                    exp_before += 1;
                    act_before += 1;
                }
                DiffOp::Delete => exp_before += 1,
                DiffOp::Insert => act_before += 1,
            }
        }

        let mut exp_len = 0usize;
        let mut act_len = 0usize;
        for (op, _) in &ops[start..end] {
            match op {
                DiffOp::Equal => {
                    exp_len += 1;
                    act_len += 1;
                }
                DiffOp::Delete => exp_len += 1,
                DiffOp::Insert => act_len += 1,
            }
        }

        let exp_start = if exp_len == 0 {
            exp_before
        } else {
            exp_before + 1
        };
        let act_start = if act_len == 0 {
            act_before
        } else {
            act_before + 1
        };
        lines.push(format!(
            "@@ -{exp_start},{exp_len} +{act_start},{act_len} @@"
        ));

        for &(op, idx) in &ops[start..end] {
            match op {
                DiffOp::Equal => lines.push(format!(" {}", expected[idx])),
                DiffOp::Delete => lines.push(format!("-{}", expected[idx])),
                DiffOp::Insert => lines.push(format!("+{}", actual[idx])),
            }
        }
    }

    for (count, line) in lines.iter().enumerate() {
        if count >= DIFF_MAX_LINES {
            let _ = writeln!(
                out,
                "      {}... (diff truncated){}",
                colors.dim, colors.reset
            );
            break;
        }
        if line.starts_with("---") || line.starts_with("+++") || line.starts_with("@@") {
            let _ = writeln!(out, "      {}{}{}", colors.dim, line, colors.reset);
        } else if line.starts_with('-') {
            let _ = writeln!(out, "      {}{}{}", colors.red, line, colors.reset);
        } else if line.starts_with('+') {
            let _ = writeln!(out, "      {}{}{}", colors.green, line, colors.reset);
        } else {
            let _ = writeln!(out, "      {line}");
        }
    }
}

fn ensure_ds_header(
    out: &mut String,
    printed: &mut bool,
    ds_name: &str,
    ds_label: &str,
    colors: &Colors,
) {
    if !*printed {
        let _ = writeln!(
            out,
            "\n{}{}[{}]{} {}({}){}",
            colors.cyan, colors.bold, ds_name, colors.reset, colors.dim, ds_label, colors.reset
        );
        *printed = true;
    }
}

fn import_qm_checked(
    tucodb_bin: &Path,
    qm_path: &Path,
    db_path: &Path,
    display_qm: &str,
    ds_name: &str,
    ds_label: &str,
    c: &Colors,
    out: &mut String,
    header_printed: &mut bool,
    ds_total: &mut usize,
    ds_failed: &mut usize,
) -> bool {
    if let Some(parent) = db_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let import_res = Command::new(tucodb_bin)
        .arg("import")
        .arg(qm_path)
        .arg(db_path)
        .output();

    let import_output = match import_res {
        Ok(o) => o,
        Err(e) => {
            ensure_ds_header(out, header_printed, ds_name, ds_label, c);
            let _ = writeln!(
                out,
                "  {}FAIL{}  Failed to invoke tucodb import for {display_qm}: {e}",
                c.bold_red, c.reset
            );
            return false;
        }
    };

    let mut import_combined = String::from_utf8_lossy(&import_output.stdout).into_owned();
    if !import_output.stderr.is_empty() {
        if !import_combined.is_empty() && !import_combined.ends_with('\n') {
            import_combined.push('\n');
        }
        import_combined.push_str(&String::from_utf8_lossy(&import_output.stderr));
    }

    if !import_output.status.success() {
        ensure_ds_header(out, header_printed, ds_name, ds_label, c);
        let _ = writeln!(
            out,
            "  {}FAIL{}  Bulk import failed for {display_qm}",
            c.bold_red, c.reset
        );
        for line in import_combined.lines() {
            let _ = writeln!(
                out,
                "        {}{}{}",
                c.red,
                line.trim_end_matches('\r'),
                c.reset
            );
        }
        return false;
    }

    // Enforce minimum dataset size
    let (node_count, edge_count) = parse_import_counts(&import_combined);
    match (node_count, edge_count) {
        (Some(nodes), Some(edges)) if nodes >= MIN_NODES && edges >= MIN_EDGES => {}
        (Some(nodes), Some(edges)) => {
            *ds_total += 1;
            *ds_failed += 1;
            ensure_ds_header(out, header_printed, ds_name, ds_label, c);
            let _ = writeln!(
                out,
                "  {}FAIL{}  {display_qm} {}[min-size]{}",
                c.bold_red, c.reset, c.dim, c.reset
            );
            let _ = writeln!(
                out,
                "        {}Dataset has {nodes} nodes and {edges} edges (minimum required: {MIN_NODES} nodes and {MIN_EDGES} edges){}",
                c.red, c.reset
            );
        }
        _ => {
            *ds_total += 1;
            *ds_failed += 1;
            ensure_ds_header(out, header_printed, ds_name, ds_label, c);
            let _ = writeln!(
                out,
                "  {}FAIL{}  {display_qm} {}[min-size]{}",
                c.bold_red, c.reset, c.dim, c.reset
            );
            let _ = writeln!(
                out,
                "        {}Could not determine imported node/edge counts from tucodb import output{}",
                c.red, c.reset
            );
        }
    }
    true
}

fn run_dataset(ds_dir: &Path, ctx: &RunContext) -> Option<DatasetResult> {
    let ds_name = ds_dir.file_name()?.to_string_lossy().into_owned();
    let db_qm = ds_dir.join("db.qm");
    let graphs_dir = ds_dir.join("graphs");
    let is_multi_graph = !db_qm.is_file() && graphs_dir.is_dir();
    let ds_label = if is_multi_graph {
        format!("{ds_name}/graphs/")
    } else {
        format!("{ds_name}/db.qm")
    };
    let pre_dir = ds_dir.join("pre");
    let queries_dir = ds_dir.join("queries");
    let results_dir = ds_dir.join("results");
    let errors_dir = ds_dir.join("errors");

    let filter = ctx.filter.as_deref().unwrap_or("");
    let ds_filter_match = filter.is_empty() || ds_name.contains(filter);

    let all_queries = collect_files_recursive(&queries_dir).unwrap_or_default();
    let query_files: Vec<String> = all_queries
        .into_iter()
        .filter(|rel| ds_filter_match || format!("{ds_name}/{rel}").contains(filter))
        .collect();

    let all_errors = collect_files_recursive(&errors_dir).unwrap_or_default();
    let error_files: Vec<String> = all_errors
        .into_iter()
        .filter(|rel| ds_filter_match || format!("{ds_name}/errors/{rel}").contains(filter))
        .collect();

    if !filter.is_empty() && !ds_filter_match && query_files.is_empty() && error_files.is_empty() {
        return None;
    }

    let c = &ctx.colors;
    let mut out = String::new();
    let mut header_printed = false;
    if !ctx.failures_only {
        ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
    }

    let mut ds_total = 0usize;
    let mut ds_passed = 0usize;
    let mut ds_failed = 0usize;

    let query_target = if is_multi_graph {
        let qm_files: Vec<String> = collect_files_recursive(&graphs_dir)
            .unwrap_or_default()
            .into_iter()
            .filter(|rel| rel.ends_with(".qm"))
            .collect();
        if qm_files.is_empty() {
            ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
            let _ = writeln!(
                out,
                "  {}FAIL{}  No .qm files found under {ds_name}/graphs/",
                c.bold_red, c.reset
            );
            return Some(DatasetResult {
                label: ds_label,
                total: 1,
                passed: 0,
                failed: 1,
                output: out,
            });
        }

        let ws_dir = ctx.db_out_dir.join(&ds_name);
        if ws_dir.is_dir() {
            let _ = fs::remove_dir_all(&ws_dir);
        } else if ws_dir.exists() {
            let _ = fs::remove_file(&ws_dir);
        }
        if let Err(e) = fs::create_dir_all(&ws_dir) {
            ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
            let _ = writeln!(
                out,
                "  {}FAIL{}  Failed to create workspace dir for {ds_name}: {e}",
                c.bold_red, c.reset
            );
            return Some(DatasetResult {
                label: ds_label,
                total: 1,
                passed: 0,
                failed: 1,
                output: out,
            });
        }

        for rel in &qm_files {
            let qm_path = graphs_dir.join(rel);
            let db_rel = format!("{}.db", rel.strip_suffix(".qm").unwrap_or(rel));
            let db_path = ws_dir.join(&db_rel);
            let display_qm = format!("{ds_name}/graphs/{rel}");
            if !import_qm_checked(
                &ctx.tucodb_bin,
                &qm_path,
                &db_path,
                &display_qm,
                &ds_name,
                &ds_label,
                c,
                &mut out,
                &mut header_printed,
                &mut ds_total,
                &mut ds_failed,
            ) {
                return Some(DatasetResult {
                    label: ds_label,
                    total: ds_total.max(1),
                    passed: ds_passed,
                    failed: ds_failed.max(1),
                    output: out,
                });
            }
        }

        let default_graph = fs::read_to_string(ds_dir.join("default.txt"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        QueryTarget::MultiDir {
            dir: ws_dir,
            default_graph,
        }
    } else {
        if !db_qm.is_file() {
            ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
            let _ = writeln!(
                out,
                "  {}FAIL{}  Missing graph file: {ds_name}/db.qm",
                c.bold_red, c.reset
            );
            return Some(DatasetResult {
                label: ds_label,
                total: 1,
                passed: 0,
                failed: 1,
                output: out,
            });
        }

        let db_dir = ctx.db_out_dir.join(format!("{ds_name}.db"));
        if db_dir.is_dir() {
            let _ = fs::remove_dir_all(&db_dir);
        } else if db_dir.exists() {
            let _ = fs::remove_file(&db_dir);
        }

        let display_qm = format!("{ds_name}/db.qm");
        if !import_qm_checked(
            &ctx.tucodb_bin,
            &db_qm,
            &db_dir,
            &display_qm,
            &ds_name,
            &ds_label,
            c,
            &mut out,
            &mut header_printed,
            &mut ds_total,
            &mut ds_failed,
        ) {
            return Some(DatasetResult {
                label: ds_label,
                total: ds_total.max(1),
                passed: ds_passed,
                failed: ds_failed.max(1),
                output: out,
            });
        }

        QueryTarget::SingleDb(db_dir)
    };

    // Execute optional pre/ setup queries in alphabetical order
    if pre_dir.is_dir() {
        let pre_files = collect_files_recursive(&pre_dir).unwrap_or_default();
        for rel in pre_files {
            let pre_path = pre_dir.join(&rel);
            let output = query_target
                .build_query_cmd(&ctx.tucodb_bin, &pre_path)
                .output();

            match output {
                Ok(o) if o.status.success() => {
                    if !ctx.failures_only {
                        let _ = writeln!(out, "  {}PRE {}  pre/{rel}", c.cyan, c.reset);
                    }
                }
                Ok(o) => {
                    let rc = o.status.code().unwrap_or(-1);
                    ds_total += 1;
                    ds_failed += 1;
                    ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
                    let _ = writeln!(
                        out,
                        "  {}FAIL{}  pre/{rel} {}[pre]{}",
                        c.bold_red, c.reset, c.dim, c.reset
                    );
                    let _ = writeln!(
                        out,
                        "        {}Pre-query exited with code {rc}:{}",
                        c.red, c.reset
                    );
                    for line in String::from_utf8_lossy(&o.stderr).lines() {
                        let _ = writeln!(
                            out,
                            "        {}{}{}",
                            c.dim,
                            line.trim_end_matches('\r'),
                            c.reset
                        );
                    }
                    return Some(DatasetResult {
                        label: ds_label,
                        total: ds_total,
                        passed: ds_passed,
                        failed: ds_failed,
                        output: out,
                    });
                }
                Err(e) => {
                    ds_total += 1;
                    ds_failed += 1;
                    ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
                    let _ = writeln!(
                        out,
                        "  {}FAIL{}  pre/{rel} {}[pre]{}",
                        c.bold_red, c.reset, c.dim, c.reset
                    );
                    let _ = writeln!(
                        out,
                        "        {}Failed to invoke tucodb: {e}{}",
                        c.red, c.reset
                    );
                    return Some(DatasetResult {
                        label: ds_label,
                        total: ds_total,
                        passed: ds_passed,
                        failed: ds_failed,
                        output: out,
                    });
                }
            }
        }
    }

    let mut matched_results: HashSet<String> = HashSet::new();

    // Run positive query tests
    for rel in &query_files {
        ds_total += 1;
        let query_path = queries_dir.join(rel);
        let stem = strip_query_ext(rel);
        let is_ordered = stem.ends_with(".ordered");
        let tag = if is_ordered {
            format!(" {}[ordered]{}", c.dim, c.reset)
        } else {
            String::new()
        };

        let candidates = [format!("{stem}.csv"), rel.clone(), stem.to_string()];
        let found = candidates.into_iter().find_map(|cand| {
            let p = results_dir.join(&cand);
            if p.is_file() { Some((p, cand)) } else { None }
        });

        let Some((expected_path, matched_rel)) = found else {
            ds_failed += 1;
            ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
            let _ = writeln!(out, "  {}FAIL{}  {rel}{tag}", c.bold_red, c.reset);
            let _ = writeln!(
                out,
                "        {}Missing expected result file (expected results/{stem}.csv){}",
                c.red, c.reset
            );
            continue;
        };

        matched_results.insert(matched_rel);

        let query_res = query_target
            .build_query_cmd(&ctx.tucodb_bin, &query_path)
            .output();

        let query_out = match query_res {
            Ok(o) => o,
            Err(e) => {
                ds_failed += 1;
                ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
                let _ = writeln!(out, "  {}FAIL{}  {rel}{tag}", c.bold_red, c.reset);
                let _ = writeln!(
                    out,
                    "        {}Failed to invoke tucodb: {e}{}",
                    c.red, c.reset
                );
                continue;
            }
        };

        if !query_out.status.success() {
            let rc = query_out.status.code().unwrap_or(-1);
            ds_failed += 1;
            ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
            let _ = writeln!(out, "  {}FAIL{}  {rel}{tag}", c.bold_red, c.reset);
            let _ = writeln!(
                out,
                "        {}Query exited with code {rc}:{}",
                c.red, c.reset
            );
            for line in String::from_utf8_lossy(&query_out.stderr).lines() {
                let _ = writeln!(
                    out,
                    "        {}{}{}",
                    c.dim,
                    line.trim_end_matches('\r'),
                    c.reset
                );
            }
            continue;
        }

        let expected_raw = match fs::read_to_string(&expected_path) {
            Ok(s) => s,
            Err(e) => {
                ds_failed += 1;
                ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
                let _ = writeln!(out, "  {}FAIL{}  {rel}{tag}", c.bold_red, c.reset);
                let _ = writeln!(
                    out,
                    "        {}Failed to read expected result file: {e}{}",
                    c.red, c.reset
                );
                continue;
            }
        };

        let actual_raw = String::from_utf8_lossy(&query_out.stdout);
        let exp_lines = normalize_csv_lines(&expected_raw);
        let act_lines = normalize_csv_lines(&actual_raw);

        let exp_header = exp_lines.first().map(String::as_str).unwrap_or("");
        let act_header = act_lines.first().map(String::as_str).unwrap_or("");

        if exp_header != act_header {
            ds_failed += 1;
            ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
            let _ = writeln!(out, "  {}FAIL{}  {rel}{tag}", c.bold_red, c.reset);
            let _ = writeln!(out, "        {}CSV header mismatch:{}", c.red, c.reset);
            let _ = writeln!(out, "        {}- expected: {exp_header}{}", c.red, c.reset);
            let _ = writeln!(
                out,
                "        {}+ actual:   {act_header}{}",
                c.green, c.reset
            );
            continue;
        }

        let mut exp_body: Vec<String> = if exp_lines.len() > 1 {
            exp_lines[1..].to_vec()
        } else {
            Vec::new()
        };
        let mut act_body: Vec<String> = if act_lines.len() > 1 {
            act_lines[1..].to_vec()
        } else {
            Vec::new()
        };

        if !is_ordered {
            exp_body.sort();
            act_body.sort();
        }

        if exp_body == act_body {
            ds_passed += 1;
            if !ctx.failures_only {
                let _ = writeln!(out, "  {}PASS{}  {rel}{tag}", c.green, c.reset);
            }
        } else {
            ds_failed += 1;
            ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
            let _ = writeln!(out, "  {}FAIL{}  {rel}{tag}", c.bold_red, c.reset);
            let (label_exp, label_act) = if is_ordered {
                ("expected (ordered)", "actual (ordered)")
            } else {
                ("expected (sorted)", "actual (sorted)")
            };
            write_diff_snippet(&mut out, &exp_body, &act_body, label_exp, label_act, c);
        }
    }

    // Check for orphan result files (only when running unfiltered or dataset-filtered)
    if ds_filter_match && results_dir.is_dir() {
        let all_results = collect_files_recursive(&results_dir).unwrap_or_default();
        for r_rel in all_results {
            if !matched_results.contains(&r_rel) {
                ds_total += 1;
                ds_failed += 1;
                ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
                let _ = writeln!(
                    out,
                    "  {}FAIL{}  results/{r_rel} {}[orphan]{}",
                    c.bold_red, c.reset, c.dim, c.reset
                );
                let _ = writeln!(
                    out,
                    "        {}Result file has no matching query in queries/{}",
                    c.red, c.reset
                );
            }
        }
    }

    // Run negative (error) query tests
    for rel in &error_files {
        ds_total += 1;
        let err_query_path = errors_dir.join(rel);
        let err_res = query_target
            .build_query_cmd(&ctx.tucodb_bin, &err_query_path)
            .output();

        let err_out = match err_res {
            Ok(o) => o,
            Err(e) => {
                ds_failed += 1;
                ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
                let _ = writeln!(
                    out,
                    "  {}FAIL{}  errors/{rel} {}[error]{}",
                    c.bold_red, c.reset, c.dim, c.reset
                );
                let _ = writeln!(
                    out,
                    "        {}Failed to invoke tucodb: {e}{}",
                    c.red, c.reset
                );
                continue;
            }
        };

        let rc = err_out.status.code().unwrap_or(-1);
        let stderr_str = String::from_utf8_lossy(&err_out.stderr);

        if err_out.status.success() {
            ds_failed += 1;
            ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
            let _ = writeln!(
                out,
                "  {}FAIL{}  errors/{rel} {}[error]{}",
                c.bold_red, c.reset, c.dim, c.reset
            );
            let _ = writeln!(
                out,
                "        {}Expected query to fail, but it succeeded{}",
                c.red, c.reset
            );
        } else if rc == 101 || stderr_str.contains("panicked at") {
            ds_failed += 1;
            ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
            let _ = writeln!(
                out,
                "  {}FAIL{}  errors/{rel} {}[error]{}",
                c.bold_red, c.reset, c.dim, c.reset
            );
            let _ = writeln!(
                out,
                "        {}Query panicked (exit {rc}) instead of returning a clean error:{}",
                c.red, c.reset
            );
            for line in stderr_str.lines() {
                let _ = writeln!(
                    out,
                    "        {}{}{}",
                    c.dim,
                    line.trim_end_matches('\r'),
                    c.reset
                );
            }
        } else {
            ds_passed += 1;
            if !ctx.failures_only {
                let _ = writeln!(
                    out,
                    "  {}PASS{}  errors/{rel} {}[error]{}",
                    c.green, c.reset, c.dim, c.reset
                );
            }
        }
    }

    if ds_total == 0 {
        ensure_ds_header(&mut out, &mut header_printed, &ds_name, &ds_label, c);
        let _ = writeln!(out, "  {}(no tests found){}", c.yellow, c.reset);
    }

    Some(DatasetResult {
        label: ds_label,
        total: ds_total,
        passed: ds_passed,
        failed: ds_failed,
        output: out,
    })
}

fn find_tucodb_binary(target_dir: &Path, profile: Profile) -> Option<PathBuf> {
    let bin_dir = target_dir.join(profile.as_str());
    for name in ["tucodb.exe", "tucodb"] {
        let p = bin_dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn run() -> i32 {
    let start_time = Instant::now();
    let args: Vec<String> = env::args().skip(1).collect();
    let no_color_env = env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());

    let cfg = match parse_args(&args, no_color_env) {
        Ok(Some(c)) => c,
        Ok(None) => return 0,
        Err(msg) => {
            eprintln!("{msg}");
            if msg.contains("Unknown option") {
                eprintln!();
                print_usage();
            }
            return 1;
        }
    };

    let colors = Colors::new(cfg.use_color);
    let root_dir = resolve_root_dir();
    let target_dir = resolve_target_dir(&root_dir);
    let tests_dir = match env::var_os("INTEGRATION_TESTS_DIR") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => root_dir.join("integration_tests"),
    };

    let prebuilt = env::var_os("TUCODB_RUNNER_PREBUILT").is_some_and(|v| v == "1");
    if cfg.do_build && !prebuilt {
        let mut build_cmd = Command::new("cargo");
        build_cmd
            .current_dir(&root_dir)
            .args(["build", "--bin", "tucodb"]);
        if cfg.profile == Profile::Release {
            build_cmd.arg("--release");
        }
        if cfg.failures_only {
            build_cmd.arg("--quiet");
        } else {
            println!(
                "{}Building tucodb ({})...{}",
                colors.dim,
                cfg.profile.as_str(),
                colors.reset
            );
        }
        let status = build_cmd
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status();
        match status {
            Ok(s) if s.success() => {}
            Ok(s) => return s.code().unwrap_or(1),
            Err(e) => {
                eprintln!(
                    "{}Error: Failed to invoke cargo build: {e}{}",
                    colors.bold_red, colors.reset
                );
                return 1;
            }
        }
    }

    let Some(tucodb_bin) = find_tucodb_binary(&target_dir, cfg.profile) else {
        eprintln!(
            "{}Error: tucodb binary not found in {}{}",
            colors.bold_red,
            target_dir.join(cfg.profile.as_str()).display(),
            colors.reset
        );
        return 1;
    };

    if !tests_dir.is_dir() {
        eprintln!(
            "{}Error: Directory '{}' not found.{}",
            colors.bold_red,
            tests_dir.display(),
            colors.reset
        );
        return 1;
    }

    let datasets = match collect_dataset_dirs(&tests_dir) {
        Ok(d) => d,
        Err(e) => {
            eprintln!(
                "{}Error: Failed to read '{}': {e}{}",
                colors.bold_red,
                tests_dir.display(),
                colors.reset
            );
            return 1;
        }
    };

    if datasets.is_empty() {
        println!(
            "{}No dataset folders found under {}{}",
            colors.yellow,
            tests_dir.display(),
            colors.reset
        );
        return 1;
    }

    let _tmp_guard;
    let db_out_dir = if cfg.keep_dbs {
        let dir = target_dir.join("integration_dbs");
        if let Err(e) = fs::create_dir_all(&dir) {
            eprintln!(
                "{}Error: Failed to create '{}': {e}{}",
                colors.bold_red,
                dir.display(),
                colors.reset
            );
            return 1;
        }
        _tmp_guard = None;
        dir
    } else {
        match TempDirGuard::create() {
            Ok(g) => {
                let p = g.path().to_path_buf();
                _tmp_guard = Some(g);
                p
            }
            Err(e) => {
                eprintln!(
                    "{}Error: Failed to create temporary directory: {e}{}",
                    colors.bold_red, colors.reset
                );
                return 1;
            }
        }
    };

    if !cfg.failures_only {
        println!(
            "\n{}=== TucoDB Integration Test Suite ==={}",
            colors.bold, colors.reset
        );
    }

    let ctx = RunContext {
        tucodb_bin,
        db_out_dir: db_out_dir.clone(),
        failures_only: cfg.failures_only,
        filter: cfg.filter.clone(),
        colors: Colors::new(cfg.use_color),
    };

    let worker_count = datasets.len().min(cfg.jobs.max(1));
    let next_idx = AtomicUsize::new(0);
    let results_slot: Mutex<Vec<Option<DatasetResult>>> =
        Mutex::new((0..datasets.len()).map(|_| None).collect());

    thread::scope(|scope| {
        for _ in 0..worker_count {
            let datasets = &datasets;
            let ctx = &ctx;
            let next_idx = &next_idx;
            let results_slot = &results_slot;
            scope.spawn(move || {
                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= datasets.len() {
                        break;
                    }
                    let res = run_dataset(&datasets[idx], ctx);
                    if let Some(res) = res {
                        let mut guard = results_slot.lock().unwrap();
                        guard[idx] = Some(res);
                    }
                }
            });
        }
    });

    let results: Vec<DatasetResult> = results_slot
        .into_inner()
        .unwrap()
        .into_iter()
        .flatten()
        .collect();

    let mut grand_total = 0usize;
    let mut grand_passed = 0usize;
    let mut grand_failed = 0usize;

    for res in &results {
        if !res.output.is_empty() {
            print!("{}", res.output);
        }
        grand_total += res.total;
        grand_passed += res.passed;
        grand_failed += res.failed;
    }

    println!("\n{}=== Summary ==={}", colors.bold, colors.reset);

    if results.is_empty() {
        let filter_display = cfg.filter.as_deref().unwrap_or("");
        println!(
            "{}No tests matched filter '{}'.{}",
            colors.yellow, filter_display, colors.reset
        );
        return 1;
    }

    println!(
        "{}{:<28} {:>8} {:>8} {:>8}   Status{}",
        colors.bold, "Graph", "Total", "Passed", "Failed", colors.reset
    );
    println!("------------------------------------------------------------------");

    for res in &results {
        let graph_name = &res.label;
        let (status_str, fai_color) = if res.failed == 0 && res.total > 0 {
            (
                format!("{}PASS{}", colors.bold_green, colors.reset),
                colors.dim,
            )
        } else if res.total == 0 {
            (
                format!("{}EMPTY{}", colors.yellow, colors.reset),
                colors.dim,
            )
        } else {
            (
                format!("{}FAIL{}", colors.bold_red, colors.reset),
                colors.bold_red,
            )
        };

        println!(
            "{:<28} {:>8} {}{:>8}{} {}{:>8}{}   {}",
            graph_name,
            res.total,
            colors.green,
            res.passed,
            colors.reset,
            fai_color,
            res.failed,
            colors.reset,
            status_str
        );
    }

    println!("------------------------------------------------------------------");

    let (total_status, total_fai_color) = if grand_failed == 0 && grand_total > 0 {
        (
            format!("{}ALL PASSED{}", colors.bold_green, colors.reset),
            colors.dim,
        )
    } else if grand_total == 0 {
        (
            format!("{}NO TESTS RAN{}", colors.yellow, colors.reset),
            colors.dim,
        )
    } else {
        (
            format!("{}FAILED{}", colors.bold_red, colors.reset),
            colors.bold_red,
        )
    };

    println!(
        "{}{:<28} {:>8} {}{:>8}{} {}{:>8}{}   {} {}({:.2}s){}\n",
        colors.bold,
        "TOTAL",
        grand_total,
        colors.bold_green,
        grand_passed,
        colors.reset,
        total_fai_color,
        grand_failed,
        colors.reset,
        total_status,
        colors.dim,
        start_time.elapsed().as_secs_f64(),
        colors.reset
    );

    if cfg.keep_dbs {
        println!(
            "{}Kept imported databases in: {}{}\n",
            colors.dim,
            db_out_dir.display(),
            colors.reset
        );
    }

    if grand_failed > 0 || grand_total == 0 {
        1
    } else {
        0
    }
}

fn main() {
    process::exit(run());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_query_extensions() {
        assert_eq!(
            strip_query_ext("basic/all_persons.mql"),
            "basic/all_persons"
        );
        assert_eq!(
            strip_query_ext("ordering/top.ordered.mql"),
            "ordering/top.ordered"
        );
        assert_eq!(strip_query_ext("q.query"), "q");
        assert_eq!(strip_query_ext("q.rq"), "q");
        assert_eq!(strip_query_ext("q.sql"), "q");
        assert_eq!(strip_query_ext("q.txt"), "q");
        assert_eq!(strip_query_ext("q.other"), "q.other");
    }

    #[test]
    fn normalize_csv_strips_cr_and_trailing_blank_lines() {
        let lines = normalize_csv_lines("?a,?b\r\n1,2\r\n\r\n\r\n");
        assert_eq!(lines, vec!["?a,?b", "1,2"]);

        let empty = normalize_csv_lines("\r\n\n");
        assert!(empty.is_empty());

        let header_only = normalize_csv_lines("?x\n");
        assert_eq!(header_only, vec!["?x"]);
    }

    #[test]
    fn parse_import_summary_counts() {
        let sample = "Summary:\r\n  Nodes imported:        25\r\n  Edges imported:        40\r\n";
        assert_eq!(parse_import_counts(sample), (Some(25), Some(40)));
    }

    #[test]
    fn parse_cli_args_variants() {
        let args: Vec<String> = [
            "--release",
            "--no-build",
            "--failures-only",
            "-j",
            "4",
            "family",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let cfg = parse_args(&args, false).unwrap().unwrap();
        assert_eq!(cfg.profile, Profile::Release);
        assert!(!cfg.do_build);
        assert!(cfg.failures_only);
        assert_eq!(cfg.jobs, 4);
        assert_eq!(cfg.filter.as_deref(), Some("family"));
    }

    #[test]
    fn diff_snippet_shows_add_and_delete() {
        let exp = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let act = vec!["a".to_string(), "x".to_string(), "c".to_string()];
        let mut buf = String::new();
        write_diff_snippet(
            &mut buf,
            &exp,
            &act,
            "expected",
            "actual",
            &Colors::new(false),
        );
        assert!(buf.contains("--- expected"));
        assert!(buf.contains("+++ actual"));
        assert!(buf.contains("-b"));
        assert!(buf.contains("+x"));
    }
}
