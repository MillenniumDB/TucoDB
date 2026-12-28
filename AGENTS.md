# TucoDB Agent Guide

Single-file property graph database engine in Rust (edition 2024) with MQL query execution (any filename; Page 0 magic number verified).
Binary: `tucodb` (subcommands: `import`, `export`, `query`, `inspect`, `serve`, `ui`, `mcp`).

## Subsystem Map

Read only the doc(s) and run only the test binary relevant to the subsystem you touch:

| Subsystem | Source | Docs | Targeted Cargo Test |
| :--- | :--- | :--- | :--- |
| Storage & B+Tree | `src/storage/` | `docs/internals/architecture.md`, `docs/internals/storage.md` | `cargo test -q --test bplus_tree_test --test buffer_manager_test --test bulk_load_test` |
| Transactions, Updates & Embedded API | `src/storage/journal.rs`, `src/db.rs`, `src/catalog/index_hook.rs`, `src/query/executor/update.rs` | `docs/internals/transactions_and_updates.md` | `cargo test -q --test embedded_db_test --test transaction_test --test update_test` |
| Catalog & Values | `src/catalog/` (excl. `import/`) | `docs/internals/catalog_architecture.md` | `cargo test -q --test catalog_test` |
| Bulk Import | `src/catalog/import/`, `src/cli/import.rs` | `docs/internals/import_architecture.md`, `docs/guides/importing-data.md` | `cargo test -q --test bulk_import_test` |
| Query Parser & AST | `src/query/parser/`, `src/query/logical/` | `docs/internals/query_execution.md`, `docs/reference/mql.md`, `docs/reference/expressions.md` | `cargo test -q --test parser_test` |
| Query Optimizer | `src/query/optimizer/` | `docs/internals/query_execution.md` | `cargo test -q --test phase2_optimizer_test --test join_test --test explain_test` |
| `CALL` Procedures | `src/query/procedures/` | `docs/internals/query_execution.md` | `cargo test -q --test procedures_test` |
| Query Executor & CLI | `src/query/executor/`, `src/main.rs`, `src/cli/` | `docs/internals/query_execution.md`, `docs/guides/cli.md` | `cargo test -q --test cli_test --test optional_union_test --test aggregation_test --test path_query_test` |
| HTTP Server & Remote CLI | `src/server/`, `src/cli/remote.rs` | `docs/reference/http-api.md`, `docs/guides/server.md`, `docs/dev/server_and_client_plan.md` | `cargo test -q --test http_api_test --test cli_serve_test --test mcp_test --test wire_codec_test` |
| Columnar IPC (`TIPC`) | `src/query/ipc.rs`, `src/server/stream.rs`, `bindings/*/ipc.*` | `docs/internals/ipc_architecture.md`, `docs/reference/ipc-protocol.md` | `cargo test -q --lib query::ipc && cargo test -q --test http_api_test test_query_and_stream_ipc_protocol` |
| Search, Tensors & Hybrid | `src/storage/text_search/`, `src/storage/sparse_search/`, `src/storage/tensor_store.rs` | `docs/internals/search_architecture.md`, `docs/reference/search.md` | `cargo test -q --test bm25_hybrid_test --test text_index_test --test tensor_test` |
| Python & Node Bindings | `bindings/python/`, `bindings/node/` | `bindings/python/README.md`, `bindings/node/README.md` | `pytest bindings/python/tests` / `npm test` (in `bindings/node`) |
| Browser Playground UI | `ui/` | `docs/dev/ui_plan.md`, `ui/README.md` | `node ui/scripts/vendor-wasm.mjs && node ui/scripts/serve.mjs` (no build step; `cargo build` embeds it for `tucodb ui`; no Playwright tests yet) |
| WebAssembly Bindings | `bindings/wasm/`, `src/storage/vfs/mem.rs`, `src/platform/` | `bindings/wasm/README.md` | `npm test` & `npm run test:browser` (in `bindings/wasm`) |
| E2E MQL Integration | `integration_tests/` | Skill: `add-integration-test` | `./scripts/run-tests.sh --no-color --failures-only [FILTER]` |

## Token-Efficient Build & Test Workflow

- **Fast compile loop:** Use `cargo check --message-format=short` while iterating across files, and keep `cargo clippy --all-targets -- -D warnings` clean before finishing.
- **Formatting:** Always run `cargo fmt --all` after changing Rust code and before committing. CI runs `cargo fmt --all --check` and fails on any difference.
- **Targeted tests first:** Run the specific `cargo test -q --test <suite>` for your subsystem before running the full `cargo test -q`.
- **Integration tests:** In Bash, including Git Bash on Windows, invoke the runner as `./scripts/run-tests.sh`. Use `scripts\run-tests.cmd` only from PowerShell or cmd. Write the prefix exactly like that, with no shell wrappers or `$(...)` substitutions, so prefix-based command allowlists always match. Always pass `--no-color --failures-only`, plus a `FILTER` substring (dataset or query path) and `--no-build` when iterating on fixtures without Rust changes.
- **Automatic `Stop` hook:** On Windows, agents that read `.agents/hooks.json` automatically run the integration tests when files under `src/` have uncommitted changes since the last green run. Claude Code does not read that file, so run the integration tests yourself before finishing changes to `src/`.

## Exploration & Hygiene

- Never traverse `target/` or read `Cargo.lock`. Use `git ls-files` or `rg` for discovery.
- Do not load all files in `docs/` up front; read only the subsystem doc listed above. `docs/README.md` indexes them (guides, reference, internals, dev notes).
- When a change alters user-visible behavior (CLI flags, MQL syntax, binding APIs, server endpoints), update the matching guide or reference doc too.
- Never commit generated `*.db` files.
