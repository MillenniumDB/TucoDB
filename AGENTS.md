# HupaluDB Agent Guide

Single-file property graph database engine in Rust (edition 2024) with MQL query execution.
Binary: `hupaludb` (subcommands: `import`, `query`, `inspect`).

## Subsystem Map

Read only the doc(s) and run only the test binary relevant to the subsystem you touch:

| Subsystem | Source | Docs | Targeted Cargo Test |
| :--- | :--- | :--- | :--- |
| Storage & B+Tree | `src/storage/` | `docs/architecture.md`, `docs/storage.md` | `cargo test -q --test bplus_tree_test --test buffer_manager_test --test bulk_load_test` |
| Transactions, Updates & Embedded API | `src/storage/journal.rs`, `src/db.rs`, `src/catalog/index_hook.rs`, `src/query/executor/update.rs` | `docs/transactions_and_updates.md` | `cargo test -q --test embedded_db_test --test transaction_test --test update_test` |
| Catalog & Values | `src/catalog/` (excl. `import/`) | `docs/catalog_architecture.md` | `cargo test -q --test catalog_test` |
| Bulk Import | `src/catalog/import/`, `src/cli/import.rs` | `docs/import_architecture.md` | `cargo test -q --test bulk_import_test` |
| Query Parser & AST | `src/query/parser/`, `src/query/logical/` | `docs/query_execution.md` | `cargo test -q --test parser_test` |
| Query Optimizer | `src/query/optimizer/` | `docs/query_execution.md` | `cargo test -q --test phase2_optimizer_test --test join_test --test explain_test` |
| `CALL` Procedures | `src/query/procedures/` | `docs/query_execution.md` | `cargo test -q --test procedures_test` |
| Query Executor & CLI | `src/query/executor/`, `src/main.rs`, `src/cli/` | `docs/query_execution.md` | `cargo test -q --test cli_test --test optional_union_test --test aggregation_test --test path_query_test` |
| HTTP Server & Remote CLI | `server/`, `src/cli/remote.rs` | `docs/server_and_client_plan.md` | `cargo build --bin hupaludb && cargo test -q -p hupaludb-server` |
| Search, Tensors & Hybrid | `src/storage/text_index/`, `src/storage/sparse_search/`, `src/storage/tensor_store.rs` | `docs/search_architecture.md`, `docs/search_user_guide.md` | `cargo test -q --test bm25_hybrid_test --test text_index_test --test tensor_test` |
| Python & Node Bindings | `bindings/python/`, `bindings/node/` | `README.md` | `pytest bindings/python/tests` / `npm test` (in `bindings/node`) |
| Browser Playground UI | `ui/` | `docs/ui_plan.md`, `ui/README.md` | `node ui/scripts/vendor-wasm.mjs && node ui/scripts/serve.mjs` (no build step; Playwright tests arrive in M8) |
| WebAssembly Bindings | `bindings/wasm/`, `src/storage/vfs/mem.rs`, `src/platform/` | `bindings/wasm/README.md` | `npm test` & `npm run test:browser` (in `bindings/wasm`) |
| E2E MQL Integration | `integration_tests/` | Skill: `add-integration-test` | `./scripts/run-tests.sh --no-color --failures-only [FILTER]` |

## Token-Efficient Build & Test Workflow

- **Fast compile loop:** Use `cargo check --message-format=short` while iterating across files, and keep `cargo clippy --all-targets -- -D warnings` clean before finishing.
- **Targeted tests first:** Run the specific `cargo test -q --test <suite>` for your subsystem before running the full `cargo test -q`.
- **Integration tests:** In Bash, including Git Bash on Windows, invoke the runner as `./scripts/run-tests.sh`. Use `scripts\run-tests.cmd` only from PowerShell or cmd. Write the prefix exactly like that, with no shell wrappers or `$(...)` substitutions, so prefix-based command allowlists always match. Always pass `--no-color --failures-only`, plus a `FILTER` substring (dataset or query path) and `--no-build` when iterating on fixtures without Rust changes.
- **Automatic `Stop` hook:** On Windows, agents that read `.agents/hooks.json` automatically run the integration tests when files under `src/` have uncommitted changes since the last green run. Claude Code does not read that file, so run the integration tests yourself before finishing changes to `src/`.

## Exploration & Hygiene

- Never traverse `target/` or read `Cargo.lock`. Use `git ls-files` or `rg` for discovery.
- Do not load all files in `docs/` up front; read only the subsystem doc listed above.
- Never commit generated `*.db` files.
