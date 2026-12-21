# Server Guide

`tucodb-server` serves TucoDB databases over HTTP with a JSON API. Use it when several
programs or machines need the same database, or for languages without an embedded binding. The
server also offers a browser admin UI and an MCP server for AI agents.

- [Install](#install)
- [Run a server](#run-a-server)
- [Authentication and tokens](#authentication-and-tokens)
- [Connect to it](#connect-to-it)
- [Snapshots and backups](#snapshots-and-backups)
- [Admin UI](#admin-ui)
- [MCP server for AI agents](#mcp-server-for-ai-agents)
- [Docker](#docker)
- [Python: a server inside your program](#python-a-server-inside-your-program)
- [All options](#all-options)

## Install

The easiest ways to run the server are:

- **Prebuilt binaries:** download the archive for your platform from
  [GitHub Releases](https://github.com/MillenniumDB/TucoDB/releases) — it includes both `tucodb`
  and `tucodb-server` with the admin UI and MCP server built in.
- **Docker:** use the [Docker image](#docker), which also includes the admin UI and MCP server.

To build it yourself, you need Rust 1.89 or newer:

```bash
git clone https://github.com/MillenniumDB/TucoDB.git
cd TucoDB
cargo build --release -p tucodb -p tucodb-server --bins
```

This produces `target/release/tucodb-server` and `target/release/tucodb`. Keep them in the
same folder: `tucodb serve`, `tucodb ui` and `tucodb mcp` start `tucodb-server` from there
(or from your `PATH`).

The admin UI and the MCP server are optional features. To include them:

```bash
(cd ui && npm install && npm run build)    # only for the UI: builds ui/dist
cargo build --release -p tucodb-server --features ui,mcp --bin tucodb-server
```

## Run a server

**One database:**

```bash
tucodb-server my_graph                      # or: tucodb serve my_graph
tucodb-server --create-if-missing my_graph  # start with an empty database
tucodb-server --read-only my_graph
```

**Many databases** in one directory, each in its own subfolder:

```bash
TUCODB_ADMIN_TOKEN=change-me tucodb-server --data-dir ./graphs
```

In this mode you create, import, delete and back up databases through the API, and refer to
each one by name.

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

```bash
curl -X POST http://127.0.0.1:7687/v1/query \
  -H "Content-Type: application/json" \
  -d '{"mql": "MATCH (?p :Person) RETURN ?p.name, ?p.born", "format": "plain"}'
```

In single-database mode, use `/v1/query`, `/v1/execute` and so on. In `--data-dir` mode, use
`/v1/dbs/{name}/query`. See the [HTTP API reference](../reference/http-api.md).

## Snapshots and backups

A snapshot is a consistent `.tar` of a database, taken while the server keeps running:

```bash
# Download
curl -H "Authorization: Bearer change-me" -o people.tar \
  http://127.0.0.1:7687/v1/dbs/people/snapshot

# Restore as a new database
curl -X POST -H "Authorization: Bearer change-me" --data-binary @people.tar \
  http://127.0.0.1:7687/v1/dbs/people_copy/snapshot
```

To import a `.qm` file into a new database:

```bash
curl -X POST -H "Authorization: Bearer change-me" --data-binary @people.qm \
  http://127.0.0.1:7687/v1/dbs/people/import
```

Uploads can be up to 256 MB, and JSON requests up to 16 MB.

## Admin UI

A web app for working with the server. It needs a server built with the `ui` feature
(see [Install](#install)).

- An MQL editor with autocomplete, and results as a table, JSON, a graph or a query plan
- A database and schema browser
- Token management

```bash
tucodb-server --ui my_graph        # then open http://127.0.0.1:7687/ui
tucodb ui my_graph                 # opens my_graph read-only on a free port, in your browser
```

## MCP server for AI agents

The [Model Context Protocol](https://modelcontextprotocol.io) server lets AI agents explore and
query a database. It needs a server built with the `mcp` feature.

It provides the tools `list_databases`, `get_schema`, `query`, `explain`, `bm25_search` and
`hybrid_search`. They only read; `--allow-writes` adds an `execute` tool.

```bash
tucodb mcp my_graph                          # stdio, for local agents
tucodb mcp --data-dir ./graphs               # stdio, every database in the directory
tucodb-server my_graph                       # HTTP: POST /mcp on the running server
tucodb-server my_graph --allow-writes        # also expose the execute tool
```

For example, to add it to Claude Code:

```bash
claude mcp add tucodb -- /path/to/tucodb mcp /path/to/my_graph
```

## Docker

The image `tucodb/tucodb` contains `tucodb` and `tucodb-server`, built with the admin UI and
the MCP server, for x86-64 and ARM64. By default it runs the server in `--data-dir` mode on port
7687, keeps the databases in the volume `/data`, and serves the admin UI at `/ui`.

```bash
docker run -p 7687:7687 -v tucodb-data:/data -e TUCODB_ADMIN_TOKEN=change-me tucodb/tucodb
```

The server listens on `0.0.0.0` inside the container, so it won't start without an admin token
(or `--allow-unauthenticated`). Arguments after the image name replace the defaults. For example,
to run the MCP server over stdio:

```bash
docker run -i -v tucodb-data:/data tucodb/tucodb mcp --data-dir /data
```

## Python: a server inside your program

The Python package can run the server in a background thread of your program. The server doesn't
hold the GIL, so your Python code keeps running.

```python
import tucodb

with tucodb.open("my_graph") as db:
    with tucodb.Server(db, port=7687) as srv:   # serves the handle you already have
        print(srv.url)
        ...
```

It also installs a `tucodb serve` command with the same options as `tucodb-server`. See the
[Python guide](../../bindings/python/README.md#running-a-server).

## All options

```text
tucodb-server [OPTIONS] <graph_folder>
tucodb-server [OPTIONS] --data-dir <dir>
tucodb-server mcp <graph_folder> [--data-dir <dir>] [--allow-writes]
```

| Option | Default | Meaning |
| :--- | :--- | :--- |
| `--data-dir <dir>` | | Serve every database in `<dir>`. |
| `--host <ip>` | `127.0.0.1` | Address to listen on. |
| `--port <port>` | `7687` | Port; `0` picks a free one. |
| `--read-only` | | Open the databases read-only. |
| `--create-if-missing` | | Create the database folder if it doesn't exist (one-database mode). |
| `--buffer-pool-mb <MB>` | `64` | Page cache per database. |
| `--admin-token <token>` | | Admin token; or set `TUCODB_ADMIN_TOKEN`. |
| `--allow-unauthenticated` | | Allow a non-loopback address without authentication. |
| `--timeout-ms <ms>` | `30000` | Default query timeout. |
| `--max-timeout-ms <ms>` | `300000` | Largest timeout a request can ask for. |
| `--max-concurrent <n>` | | Maximum number of queries and writes running at once. |
| `--cors-origin <origin>` | | Allow browser requests from this origin; repeat it for several, or use `*`. |
| `--ui` | | Serve the admin UI at `/ui` (`ui` feature). |
| `--allow-writes` | | Add the MCP `execute` tool (`mcp` feature). |
