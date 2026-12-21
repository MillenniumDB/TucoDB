
<div align="center">
  <picture>
    <img src="docs/images/logo.jpeg" alt="TucoDB logo">
  </picture>
</div>


TucoDB is an embedded property graph database written in Rust. You query it with **MQL**, the
query language of [MillenniumDB](https://github.com/MillenniumDB/MillenniumDB): Cypher-style
patterns with some SPARQL ideas. It can also do full-text, BM25 and vector search.

```text
MATCH (?p :Person)-[:Knows]->(?friend)
WHERE ?p.age >= 30
RETURN ?p.name, ?friend.name
ORDER BY ?p.name
```

> **Beta (`0.1.0`).** The on-disk format may still change before `1.0`; if it does, you will
> need to re-import your data. See [status and limitations](#status-and-limitations).

## Features

- **Embedded:** runs inside your program from Rust, Python, Node.js or the browser (WebAssembly).
  No server needed.
- **Fast graph joins:** B+tree indexes in many orders and a worst-case optimal join
  (Leapfrog Triejoin).
- **Path queries:** regular path queries with GQL-style modes such as `ANY SHORTEST`,
  `ALL SHORTEST`, `TRAILS` and `SIMPLE`.
- **Search:** full-text and BM25 indexes, exact vector search, and hybrid search that combines them.
- **ACID transactions:** one writer and many readers, with a journal for crash recovery.
- **Optional server:** an HTTP/JSON server with remote clients, a browser admin UI and an
  MCP server for AI agents.

## Get started

Pick the guide for how you want to use TucoDB:

| I want to… | Guide |
| :--- | :--- |
| Use the **command line**: import data, run queries, open a shell | [Command-line guide](docs/guides/cli.md) |
| Embed it in a **Rust** program | [Rust guide](docs/guides/rust.md) |
| Embed it in **Python** (or talk to a server from Python) | [Python guide](bindings/python/README.md) |
| Embed it in **Node.js / TypeScript** | [Node.js guide](bindings/node/README.md) |
| Run it **in the browser** with WebAssembly | [Browser guide](bindings/wasm/README.md) |
| Run it as a **server** (HTTP API, Docker, admin UI, MCP) | [Server guide](docs/guides/server.md) |
| Talk to a server from **TypeScript / the browser** | [TypeScript client](bindings/client-ts/README.md) |

> **Installation.** TucoDB is distributed on PyPI (`pip install tucodb`), npm (`tucodb`,
> `@tucodb/wasm`, `@tucodb/client`), crates.io (`tucodb`) and Docker Hub (`tucodb/tucodb`).
> Standalone CLI/server binary downloads are not provided during the beta; install the CLI with
> `cargo install tucodb` or use the Docker image.

## Learn MQL

- [MQL reference](docs/reference/mql.md): patterns, filters, paths, aggregation and updates.
- [Expressions and functions](docs/reference/expressions.md): operators, types and built-in functions.
- [Search](docs/reference/search.md): text, BM25, vector and hybrid search.
- [Importing data](docs/guides/importing-data.md): the `.qm` file format and bulk import.

All documentation, including how the engine works inside, is listed in [docs/](docs/README.md).

## Status and limitations

- **One writer at a time.** A database can have many readers or one writer. Writers lock the
  database folder, including against other processes.
- **Exact vector search.** Vector queries scan every vector, using several threads. Approximate
  indexes (HNSW, IVF) are planned.
- **The file format may change before `1.0`.** TucoDB refuses to open a database written in an
  incompatible format, so you would need to import your data again.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) to build from source, run the tests and find your way
around the code. Most of this code was written with AI assistance: the project began as an AI
port of a unpublished C++ embedded version of MillenniumDB.

## License

MIT. See [LICENSE](LICENSE).
