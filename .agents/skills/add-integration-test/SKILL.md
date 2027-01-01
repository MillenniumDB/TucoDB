---
name: add-integration-test
description: >-
  Use this skill when adding, updating, or debugging end-to-end MQL integration
  tests under integration_tests/, or when creating new dataset fixtures,
  expected CSV results, or negative error-case queries.
---

# Adding & Running Integration Tests

Integration tests live under `integration_tests/` and are executed by
`scripts/run-tests.cmd` (Windows) or `scripts/run-tests.sh` (Unix/Git Bash).

## Directory Layout

Each top-level folder under `integration_tests/` is a self-contained dataset:

```text
integration_tests/<dataset>/
├── db.qm                           # Single-graph: Quad Model graph input
├── graphs/                         # OR multi-graph: one or more <name>.qm files (queried via --dir)
│   ├── social.qm
│   └── finance.qm
├── default.txt                     # Optional (multi-graph): default graph name for --default
├── pre/                            # Optional: setup queries run in alphabetical order after `tucodb import`
│   ├── 01_create_index.mql
│   └── 02_insert_extra.mql
├── queries/                        # Positive MQL queries (subfolders allowed)
│   ├── basic/all_persons.mql
│   └── ordering/by_age.ordered.mql # *.ordered.<ext> enforces exact row order
├── results/                        # Mirrors queries/ paths with .csv outputs
│   ├── basic/all_persons.csv
│   └── ordering/by_age.ordered.csv
└── errors/                         # Optional: queries expected to fail cleanly
    └── syntax_error.mql
```

## Fixture Conventions

1. **Graph file (`db.qm`)**:
   - Nodes: `N1 :Person age:10 name:"John Doe"`
   - Edges: `N2->N3 :Married date:"2020-01-01" valid:true`
   - **Minimum size**: Must contain at least **20 nodes** and **20 edges** to avoid overly trivial test graphs. Enforced automatically by the integration test runner (`scripts/run_integration_tests.rs`, fails with `[min-size]` if below the threshold).
   - Imported fresh via `tucodb import` before running the dataset's queries.
2. **Setup queries (`pre/`, optional)**:
   - Executed in alphabetical (`LC_ALL=C sort`) order via `tucodb query --csv --file` right after `tucodb import` and before `queries/` and `errors/` (e.g., `01_create_index.mql`, `02_insert_data.mql`).
   - No matching files in `results/` are needed; if any `pre/` query exits non-zero, the dataset fails with `[pre]` and skips its remaining queries.
3. **Positive queries (`queries/`)**:
   - Recognized extensions: `.mql` (preferred), `.query`, `.rq`, `.sql`, `.txt`.
   - Every query must have a matching result file at `results/<relative_stem>.csv`.
   - **Ordering**: By default, CSV rows (excluding header) are sorted before comparison. Append `.ordered` before the extension (e.g., `top_users.ordered.mql` + `top_users.ordered.csv`) to assert exact row order (such as `ORDER BY` / `LIMIT`).
   - **No orphans**: Every file in `results/` must match a query in `queries/`, or the suite fails with `[orphan]`.
4. **Expected CSV (`results/`)**:
   - Line 1 must match the exact CSV header emitted by `tucodb query --csv` (e.g., `?n,?age`).
   - CRLF and trailing blank lines are normalized automatically.
5. **Negative error tests (`errors/`)**:
   - Must exit with a non-zero status code **without** panicking (exit code `101` or `"panicked at"` in stderr fails the test).
   - No matching file in `results/` is needed.

## Verification

1. Run only the new/modified dataset or query first:
   ```powershell
   scripts\run-tests.cmd --no-color --failures-only <filter>
   ```
   Add `--no-build` if `src/` has not changed since the last build.
2. If you want to inspect the imported graph folder with `tucodb inspect` or `tucodb query`, pass `--keep-dbs` (writes to `target/integration_dbs/<dataset>`).
3. Run the full suite before finishing to ensure no orphan results or regressions:
   ```powershell
   scripts\run-tests.cmd --no-color --failures-only
   ```
