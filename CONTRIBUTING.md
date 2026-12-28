# Contributing to TucoDB

This page explains how to build everything from source, run the tests, and find your way around
the repository. To learn how the engine works, start with [docs/internals](docs/README.md#internals-how-the-engine-works).

## Prerequisites

- **Rust 1.89 or newer** (edition 2024).
- For the Python package: **Python 3.11+**, `maturin` and `pytest`.
- For the Node.js package, the TypeScript client and the admin UI: **Node.js 18+** (20+ for
  WebAssembly).
- For WebAssembly: `rustup target add wasm32-unknown-unknown`, a `wasm-bindgen-cli` with the same
  version as the `wasm-bindgen` crate in `Cargo.lock`, and optionally `wasm-opt` (binaryen).
- For browser tests: Playwright browsers (`npx playwright install chromium`).

## Build

```bash
cargo build --release                                                    # tucodb CLI & library (includes serve, ui, mcp)
cargo build --release --no-default-features --features embedded          # lean CLI/library without HTTP server
(cd ui && npm install && npm run build)                                  # rebuild admin UI assets in assets/ui/
```

The bindings are built from their own folders; see the "Development" section of each package
README ([Python](bindings/python/README.md#development), [Node.js](bindings/node/README.md#development),
[WebAssembly](bindings/wasm/README.md#building-from-source), [TypeScript client](bindings/client-ts/README.md#develop)).

While working, `cargo check --message-format=short` is the fastest feedback loop. Before
sending a change, run `cargo fmt --all` and make sure `cargo clippy --all-targets -- -D warnings`
is clean. CI fails if `cargo fmt --all --check` reports any difference.

## Tests

### Rust

```bash
cargo test                          # every suite
cargo test -q --test parser_test    # one suite (see tests/)
```

[AGENTS.md](AGENTS.md) maps each part of the code to its test suites.

### End-to-end MQL tests

`integration_tests/<dataset>/` holds a `db.qm` dataset (at least 20 nodes and 20 edges), MQL
queries under `queries/` with their expected CSV output under `results/`, and queries that must
fail cleanly under `errors/`. The runner imports each dataset and checks every query:

```bash
./scripts/run-tests.sh --no-color --failures-only          # Linux, macOS, Git Bash
scripts\run-tests.cmd --no-color --failures-only           # Windows cmd / PowerShell
./scripts/run-tests.sh --no-color --failures-only family   # only paths containing "family"
```

| Flag | Meaning |
| :--- | :--- |
| `--release` | Build and test release binaries |
| `--no-build` | Skip `cargo build` (when only test files changed) |
| `--failures-only`, `-q` | Only print failures and the summary |
| `--no-color` | No ANSI colours |
| `--keep-dbs` | Keep the imported databases in `target/integration_dbs/` |
| `-j, --jobs <N>` | How many datasets to run at once (default: CPU cores) |
| `[FILTER]` | Only datasets or query paths that contain this text |

The `integration_tests/known_bugs_*` datasets hold reproductions of known bugs that are still
open.

### Server, clients, UI and bindings

```bash
cargo test -q --test http_api_test --test cli_serve_test                # HTTP server & CLI serve
cargo test -q --test mcp_test                                           # MCP
(cd ui && npm install && npm run build && npm test)                     # admin UI (Playwright)
pytest bindings/python/tests                                            # Python, incl. the remote client
(cd bindings/node && npm install && npm run build && npm test)          # Node.js
(cd bindings/client-ts && npm install && npm test)                      # TypeScript client
(cd bindings/wasm && npm install && npm run build:release && npm test)  # WebAssembly
(cd bindings/wasm && npm run test:browser)                              # WebAssembly in a real browser
```

Several of these spawn `target/debug/tucodb` (for `import` or `serve`), so run
`cargo build --bin tucodb` first.

### Benchmarks

```bash
cargo bench --bench engine_bench                                        # B+tree, joins, ranges, BM25, vectors, hybrid
cargo bench --bench engine_bench -- --scale 20000 --iters 20 --filter hybrid
cargo bench --bench tensor_scan_bench                                   # exact vector top-k, 100,000 × 768
cargo bench --bench order_by_bench                                      # ORDER BY / top-k (--save / --compare)
cargo bench --bench leapfrog_bench
cargo bench --bench path_bench
```

## Repository layout

```text
src/
  storage/          files, buffer manager, B+trees, text and BM25 indexes, vector store, journal
  catalog/          ids, values, strings, dictionaries, statistics, bulk importer (import/)
  query/            lexer and parser, logical plans, optimizer, executor, CALL procedures
  cli/              the tucodb subcommands
  server/           embedded HTTP API, auth, snapshots, admin UI (`ui` feature), MCP (`mcp` feature)
  db.rs             the embedded Database API
assets/ui/          prebuilt Admin UI bundle embedded by the `ui` feature
ui/                 admin UI single-page app source (TypeScript)
bindings/
  python/           PyO3 package: embedded database, remote client, embedded server
  node/             napi-rs addon
  wasm/             wasm-bindgen package for browsers (Web Worker + OPFS)
  client-ts/        @tucodb/client remote client
tests/              Rust test suites
integration_tests/  end-to-end datasets, queries and expected results
benches/            benchmarks
scripts/            integration test runner
docs/               guides, references, internals and development notes
```

## Documentation

- User guides go in `docs/guides/` or in a package's README. A package README is the page that
  PyPI and npm show, so it uses absolute GitHub links.
- Language and API references go in `docs/reference/`, and explanations of how the code works in
  `docs/internals/`.
- Plans and audits go in `docs/dev/`.
- Keep the main README short: it should point to the guides.
- Test the commands and code samples you write against a current build.

## Releasing

Pushing a `v*` tag runs `.github/workflows/release.yml`. The version must be the same in
`Cargo.toml`, `bindings/python/pyproject.toml`, `bindings/python/python/tucodb/__init__.py`,
`bindings/node/package.json`, `bindings/wasm/package.json` and `bindings/client-ts/package.json`. The workflow:

- builds and packages the single `tucodb` binary (with server, `ui`, and `mcp`) for Linux (linked against
  glibc 2.17 with [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild)), macOS and
  Windows as `.tar.gz`/`.zip` archives;
- builds all macOS (`arm64` and `x86_64`) CLI/server archives, Node addons and Python wheels on
  a self-hosted Apple Silicon runner (`[self-hosted, macOS, ARM64]`; pass `use_hosted_macos=true`
  on manual `workflow_dispatch` to use GitHub's `macos-latest` instead);
- attaches those CLI/server archives, the Python wheels and sdist, the Node addons and a
  `SHA256SUMS.txt` to a GitHub release. Linux Node addons use the same glibc 2.17 floor
  (locally: `node bindings/node/scripts/build.mjs --release --target x86_64-unknown-linux-gnu --glibc 2.17`),
  and the Python wheels get it from manylinux2014;
- publishes to crates.io, PyPI, npm (`tucodb`, its prebuilt addons `@tucodb/node-<platform>`,
  `@tucodb/wasm` and `@tucodb/client`) and Docker Hub, for each registry
  whose credentials are set. PyPI uses Trusted Publishing: no secret, but the job runs in the GitHub
  environment `pypi`, which must exist and match the trusted publisher configured on PyPI. The
  npm and crates.io tokens are the repository secrets `NPM_TOKEN` and `CARGO_REGISTRY_TOKEN`;
  Docker Hub uses `DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN`, and the image name `tucodb/tucodb` can be changed with the repository
  variable `DOCKERHUB_IMAGE`. The image is built natively for x86-64 and ARM64 and published as
  `<version>`, plus `latest` for non-prerelease versions.

CI (`.github/workflows/ci.yml`) also runs on `v*` tags or when started by hand. It doesn't run on
pull requests.

### Self-hosted macOS runner (one-time setup)

Both `build-macos` in `release.yml` and `test-macos` in `ci.yml` default to an Apple Silicon
self-hosted runner (`[self-hosted, macOS, ARM64]`) so releases and CI don't wait on GitHub's hosted
macOS queue. Pass `use_hosted_macos=true` on manual `workflow_dispatch` to run on `macos-latest`
instead.

1. **Prerequisites on the Mac:** Xcode Command Line Tools (`xcode-select --install`) and `rustup`
   (`https://rustup.rs`). Node.js, Python, and `maturin` are installed automatically by the
   workflow.
2. **Register the runner:** open **Settings → Actions → Runners → New self-hosted runner** on
   GitHub, pick **macOS** and **ARM64**, and run the download and `./config.sh` commands inside a
   dedicated folder (e.g. `~/actions-runner`). Accept the default labels (`self-hosted`, `macOS`,
   `ARM64`), and skip installing it as a background service.

### Release checklist

1. **Dry-run:** start `./run.sh` inside `~/actions-runner` on the Mac until it prints
   `Listening for Jobs`, then run **Actions → Release → Run workflow** (`workflow_dispatch`) on
   `master` (leave `use_hosted_macos` unchecked; check it only if you want GitHub's `macos-latest`
   instead). Stop `./run.sh` with `Ctrl+C` once the dry-run succeeds.
2. **Prepare the version:** ensure the version matches across all 6 manifests listed above, and
   replace `Unreleased` with the release date in `CHANGELOG.md`. Commit and push to `master`.
3. **Publish:** start `./run.sh` on the Mac, then tag and push:

   ```bash
   git tag v0.1.0
   git push origin v0.1.0
   ```

4. **Stop the runner:** press `Ctrl+C` on the Mac once both `build-macos` (Release) and `test-macos`
   (CI) finish. Because `release.yml` and `ci.yml` only trigger on `v*` tags and manual runs,
   external PRs cannot execute on the self-hosted runner.

## Rules

- Never commit generated `*.db` files.
- Format Rust code with `cargo fmt --all` (default rustfmt settings) before every commit.
- A commit that only reformats code goes in `.git-blame-ignore-revs`, so `git blame` skips it.
  To use the file locally: `git config blame.ignoreRevsFile .git-blame-ignore-revs`.
