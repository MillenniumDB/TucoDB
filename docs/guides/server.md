# Server Guide

`tucodb serve` serves TucoDB databases over HTTP with a JSON API. Use it when several
programs or machines need the same database, or for languages without an embedded binding. The
server also offers a web UI (`tucodb ui`) and an MCP server (`tucodb mcp`) for AI agents.

- [Install](#install)
- [Run a server](#run-a-server)
- [Authentication and tokens](#authentication-and-tokens)
- [Connect to it](#connect-to-it)
- [Snapshots and backups](#snapshots-and-backups)
- [Web UI](#web-ui)
- [MCP server for AI agents](#mcp-server-for-ai-agents)
- [Docker](#docker)
- [Python: a server inside your program](#python-a-server-inside-your-program)
- [All options](#all-options)

## Install

The easiest ways to run the server are:

- **With Cargo:** `cargo install tucodb` installs the single self-contained `tucodb` binary with
  `tucodb serve`, `tucodb ui`, and `tucodb mcp` built in (requires Rust 1.89 or newer).
- **Prebuilt binaries:** download the archive for your platform from
  [GitHub Releases](https://github.com/MillenniumDB/TucoDB/releases) — it contains the single
  `tucodb` binary with the HTTP server, web UI, and MCP server built in.
- **Docker:** use the [Docker image](#docker), which also includes the web UI and MCP server.

To build from a clone:

```bash
git clone https://github.com/MillenniumDB/TucoDB.git
cd TucoDB
cargo build --release                                        # target/release/tucodb (with serve, ui, mcp)
```

The build embeds the web UI from `ui/` as it is. To also include the engine that lets the UI open databases
in the browser itself, build that first (it needs the
[WebAssembly toolchain](../../bindings/wasm/README.md#building-from-source)); without it, the UI works with
databases on servers only:

```bash
node ui/scripts/vendor-wasm.mjs --build
```

## Run a server

**One database:**

```bash
tucodb serve my_graph.db
tucodb serve --create-if-missing my_graph.db  # start with an empty database
tucodb serve --read-only my_graph.db
```

**Many databases & nested namespaces** in one directory:

```bash
TUCODB_ADMIN_TOKEN=change-me tucodb serve --data-dir ./graphs --ui
```

In this mode you create, import (`.qm`, `.qm.bz2`, `.qm.gz`, `.qm.zst`, `.qm.xz`), delete and back up databases
through the API or the web UI, organized either at the root (`social`) or under arbitrary nested
namespaces (`org/team/social`). Scoped API tokens support namespace wildcards like `"org/team/*"`.
By default, all loaded graphs in `--data-dir` mode share a sharded `BufferManager` pool (up to 16
shards) rather than allocating an independent buffer pool per graph.

The server listens on `127.0.0.1:7687` by default. To accept connections from other machines,
pass `--host 0.0.0.0` **and** set an admin token. The server refuses to listen on a
non-loopback address without authentication unless you add `--allow-unauthenticated`.

Queries time out after 30 seconds by default (`--timeout-ms`). A request can ask for a longer
timeout, up to `--max-timeout-ms` (5 minutes by default). If a client disconnects, its query is
cancelled.

## Authentication and tokens

Without `--admin-token` (or `TUCODB_ADMIN_TOKEN`), there is no authentication. That is only
allowed on localhost.

With an admin token, every request except `GET /v1/health` must send
`Authorization: Bearer <token>`. The admin token can mint **scoped tokens** for other users:

| Role | Can |
| :--- | :--- |
| `read-only` | Query, stream, explain, read stats and schema |
| `read-write` | Also `execute`, `tx` and `flush` |
| `admin` | Everything: create and delete databases, import, snapshots, tokens, integrity checks |

```bash
curl -X POST http://127.0.0.1:7687/v1/tokens \
  -H "Authorization: Bearer change-me" -H "Content-Type: application/json" \
  -d '{"label": "dashboard", "role": "read-only", "graphs": ["people"]}'
# {"id":"tok_…","token":"tdb_…", …}   the token is shown only once
```

`graphs` limits the token to the listed databases. Revoke a token with
`DELETE /v1/tokens/{id}`. Tokens are stored as SHA-256 hashes in `<data-dir>/_server/tokens.json`.

## Connect to it

### From the command line

```bash
tucodb query --url http://127.0.0.1:7687 "MATCH (?p :Person) RETURN ?p.name"
tucodb query --url http://127.0.0.1:7687 --db people --token change-me     # interactive shell
```

`--db` chooses the database in `--data-dir` mode. `--token` can also come from `TUCODB_TOKEN`.

### From code

| Language | Client |
| :--- | :--- |
| Python | `tucodb.connect(url)`, included in `pip install tucodb`. See the [Python guide](../../bindings/python/README.md#remote-client). |
| TypeScript / JavaScript (Node.js and browsers) | `@tucodb/client`. See its [README](../../bindings/client-ts/README.md). |
| Anything else | The [HTTP API](../reference/http-api.md). |

The clients have the same methods as the embedded bindings, so moving from embedded to remote
mostly means replacing `open(path)` with `connect(url)`.

### With curl

Send MQL directly as `text/plain` (no JSON escaping required). Queries return RFC 4180 **CSV by
default**; pass `Accept: application/json` (or `application/x-ndjson` on `/query/stream`) for JSON:

```bash
# Plain MQL -> CSV (default)
curl -X POST http://127.0.0.1:7687/v1/query \
  -H "Content-Type: text/plain" \
  -d 'MATCH (?p :Person) WHERE ?p.name == "Ada" RETURN ?p.name, ?p.born'

# Directly from a file -> CSV
curl -X POST http://127.0.0.1:7687/v1/query \
  -H "Content-Type: text/plain" \
  --data-binary @query.mql

# Request JSON instead
curl -X POST http://127.0.0.1:7687/v1/query \
  -H "Content-Type: text/plain" -H "Accept: application/json" \
  -d 'MATCH (?p :Person) RETURN ?p.name, ?p.born'
```

For `$param` bindings (including tensors, dates, and decimals), send `Content-Type: application/json`
with `{"mql": "...", "params": {...}}`.

In single-database mode, use `/v1/query`, `/v1/execute` and so on. In `--data-dir` mode, use
`/v1/dbs/{name}/query` (or `/v1/dbs/org/team/name/query` for nested namespaces). See the
[HTTP API reference](../reference/http-api.md).

## Snapshots, exports, and backups

A **snapshot** streams the consistent raw binary database file (including B+tree indexes,
secondary indexes, and tensors) while the server keeps running—no `.tar` wrapper and no rebuild
on restore:

```bash
# Download raw binary database snapshot
curl -H "Authorization: Bearer change-me" -o people.db \
  http://127.0.0.1:7687/v1/dbs/people/snapshot

# Restore as a new database (accepts any raw TucoDB database file or legacy .tar snapshot)
curl -X POST -H "Authorization: Bearer change-me" --data-binary @people.db \
  http://127.0.0.1:7687/v1/dbs/people_copy/snapshot
```

You can also **export** any readable graph as a portable, human-readable Quad Model (`.qm`)
stream (and pipe it straight into `zstd`, `gzip`, or another server's `/import`):

```bash
curl -H "Authorization: Bearer change-me" -o people.qm \
  http://127.0.0.1:7687/v1/dbs/people/export
```

To import a `.qm`, `.qm.bz2`, `.qm.gz`, `.qm.zst`, or `.qm.xz` file into a new database (flat or namespaced; compression is detected automatically and decoded in a streaming pipeline):

```bash
curl -X POST -H "Authorization: Bearer change-me" --data-binary @people.qm.bz2 \
  http://127.0.0.1:7687/v1/dbs/org/team/people/import
```

Uploads stream to disk up to `--max-upload-mb` (default 1024 MB; `0` = unlimited), and JSON requests up to 16 MB.

## Web UI

A web app for working with databases, included by default (the `ui` feature):

- An MQL editor with autocomplete, history and saved queries; results as a table that shows paths, and
  query plans
- The databases of the server and their schema: create, import (`.qm`, also compressed, or `.db`) and delete
- Other servers next to it, and databases opened in the browser itself: your own files, which are not
  uploaded, and samples

```bash
tucodb serve --ui my_graph.db      # then open http://127.0.0.1:7687/ui
tucodb ui my_graph.db              # opens my_graph.db read-only in your browser
tucodb ui --read-write my_graph.db # open it writable
tucodb ui --data-dir ./graphs      # browse a multi-graph data directory
```

`tucodb ui` uses port 7688, or a free one if that is taken. The browser keeps your history, saved queries
and settings for each address, so they are there again the next time.

**What happens to a file you import.** It depends on where it goes. Your original is never changed.

| File | Browser, saved | Browser, temporary | On a server |
| :--- | :--- | :--- | :--- |
| `.db` | Copied into the browser's storage. Edits are saved in that copy | Opened where it is and read as needed, not copied. Edits are lost when the page closes | Copied to the server's data directory, with its indexes and tensors. Edits are saved in that copy |
| `.qm`, also compressed | Built into a new database in the browser's storage | Built into a new database, lost when the page closes | Built into a new database in the server's data directory |

Building from a big `.qm` in the browser needs about as much memory as the file has text, also if it is
compressed, and up to three times that of free disk space meanwhile. A browser has 4 GB of memory for it at
most, so the import warns above 2 GB: a server is safer there. If it doesn't fit, only that import fails.

**Databases saved in the browser** stay on your computer, for you only, and are there when you come back.
Keep a copy of what matters (right-click, *Download*), because the browser owns that storage:

- Clearing the site's data deletes them. The browser may also do it when the disk is almost full, and Safari
  after seven days of use without a visit to the page.
- They belong to the exact address of the page: another port or host has its own.
- They need HTTPS or `localhost`, and don't work in some private windows. Temporary databases always do.
- One browser tab at a time can have a database open. *Use it here* moves it from another tab.

**Download and check.** Right-click a database: *Download* gives you its `.db` file, or its nodes and edges as `.qm`
text, without the indexes. To restore one, import it. *Check integrity* looks for damage in the file; it needs
about 3.5 times the size of the file in memory. On a server with tokens, the `.db` and the check need an admin one.

**Tokens.** If the server asks for a token, the UI asks you for it, and keeps it until you close the browser
tab.

**Other servers.** *Connect to a server* adds one by its URL. That server has to allow the page's address,
for example `tucodb serve --cors-origin http://127.0.0.1:7688 ...`.

## MCP server for AI agents

The [Model Context Protocol](https://modelcontextprotocol.io) server lets AI agents explore and
query a database. It is included by default (the `mcp` feature).

It provides the tools `list_databases`, `get_schema`, `query`, `explain`, `bm25_search` and
`hybrid_search`. They only read; `--allow-writes` adds an `execute` tool. When running over HTTP
(`POST /mcp`) with bearer authentication enabled, every tool enforces the token's per-graph read or
write permissions (`execute` requires a `read-write` or `admin` token scoped to the target graph).

```bash
tucodb mcp my_graph.db                        # stdio, for local agents
tucodb mcp --data-dir ./graphs                # stdio, every database in the directory
tucodb serve my_graph.db                      # HTTP: POST /mcp on the running server
tucodb serve my_graph.db --allow-writes       # also expose the execute tool
```

For example, to add it to Claude Code:

```bash
claude mcp add tucodb -- /path/to/tucodb mcp /path/to/my_graph.db
```

## Cloud embedding: separating compute from storage

When embedding `tucodb::server` in a multi-tenant cloud service (for example, stateless compute
pods with Local NVMe cache backed by object storage such as Google Cloud Storage or S3), you can
configure `DatabaseManager::multi_with_options` with [`MultiDbOptions`](../../src/server/db_manager.rs):

- **Sharded shared buffer pool:** `with_shared_buffer_pool_bytes(bytes)` and
  `with_shared_buffer_pool_shards(n)` bound total pod RAM across thousands of graphs while keeping
  cross-tenant lock contention low.
- **LRU & idle eviction:** `with_max_loaded_graphs(n)`, `with_idle_ttl(duration)`, and
  `DatabaseManager::unload(name)` flush, sync, and unload idle graphs (with an automatic background
  reaper when started via `start_server_with_auth`).
- **Pluggable remote store (`GraphStore`):** implement [`GraphStore`](../../src/server/storage.rs)
  (`pull_graph`, `push_graph` with optimistic generation fencing, `delete_graph`, `release_lease`)
  for transparent cache-miss hydration, snapshot syncing (`with_sync_on_write(bool)` /
  `sync_graph(name)`), per-graph singleflight deduplication, and clean shutdown draining.
- **Pluggable authentication (`AuthProvider`):** implement [`AuthProvider`](../../src/server/auth.rs)
  and pass it to `start_server_with_auth` to validate external JWTs, gateway headers, or
  database-backed API keys instead of the local `_server/tokens.json` file.

## Docker

The image `tucodb/tucodb` contains the single `tucodb` binary, built with the HTTP server, admin
UI, and MCP server, for x86-64 and ARM64. Its entrypoint is `tucodb` and by default it runs
`serve --host 0.0.0.0 --port 7687 --data-dir /data --ui`, keeping databases in the `/data` volume.

```bash
docker run -p 7687:7687 -v tucodb-data:/data -e TUCODB_ADMIN_TOKEN=change-me tucodb/tucodb
```

The server listens on `0.0.0.0` inside the container, so it won't start without an admin token
(or `--allow-unauthenticated`). Arguments after the image name replace the default `serve …`
command, so any `tucodb` subcommand works directly. For example, to run the MCP server over stdio:

```bash
docker run -i -v tucodb-data:/data tucodb/tucodb mcp --data-dir /data
```

## Python: a server inside your program

The Python package can run the server in a background thread of your program. The server doesn't
hold the GIL, so your Python code keeps running.

```python
import tucodb

with tucodb.open("my_graph.db") as db:
    with tucodb.Server(db, port=7687) as srv:   # serves the handle you already have
        print(srv.url)
        ...
```

It also installs `tucodb serve` and `tucodb ui` commands with the same options. See the
[Python guide](../../bindings/python/README.md#running-a-server--admin-ui).

## All options

```text
tucodb serve [OPTIONS] <db_file>
tucodb serve [OPTIONS] --data-dir <dir>
tucodb ui [OPTIONS] <db_file>
tucodb ui [OPTIONS] --data-dir <dir>
tucodb mcp <db_file> [--data-dir <dir>] [--allow-writes]
```

| Option | Default | Meaning |
| :--- | :--- | :--- |
| `--data-dir <dir>` | | Serve every database file discovered in `<dir>` (checked by magic number) and its namespace subdirectories. |
| `--host <ip>` | `127.0.0.1` | Address to listen on. |
| `--port <port>` | `7687` | Port; `0` picks a free one. |
| `--read-only` | | Open the databases read-only. |
| `--create-if-missing` | | Create the database file if it doesn't exist (one-database mode). |
| `--buffer-pool-mb <MB>` | `64` | Page cache per database. |
| `--admin-token <token>` | | Admin token; or set `TUCODB_ADMIN_TOKEN`. |
| `--allow-unauthenticated` | | Allow a non-loopback address without authentication. |
| `--timeout-ms <ms>` | `30000` | Default query timeout. |
| `--max-timeout-ms <ms>` | `300000` | Largest timeout a request can ask for. |
| `--max-concurrent <n>` | | Maximum number of queries and writes running at once. |
| `--max-upload-mb <MB>` | `1024` | Maximum upload size in MB for `.qm`/snapshot imports (`0` = unlimited). |
| `--cors-origin <origin>` | | Allow browser requests from this origin; repeat it for several, or use `*`. |
| `--ui` | | Serve the web UI at `/ui` (`ui` feature). |
| `--allow-writes` | | Add the MCP `execute` tool (`mcp` feature). |
