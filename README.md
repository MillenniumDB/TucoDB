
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
- **Search:** full-text and BM25 indexes, exact vector search, and hybrid search that combines
  them. BM25 scores are also a composable expression (`BM25_SCORE(...)`) for re-scoring graph
  joins and weighting lexical against vector evidence, with optional stemming (EN/ES), a
  block-compressed backend for large corpora, and `REINDEX` maintenance.
- **ACID transactions:** one writer and many readers, with a journal for crash recovery.
- **Optional server:** an HTTP/JSON server with remote clients, a browser admin UI and an
  MCP server for AI agents.

## Try it in 60 seconds

**Python** (embedded, no server needed):

```bash
pip install tucodb
```

```python
import tucodb

with tucodb.open_or_create("demo.db") as db:
    db.execute(
        """
        INSERT
          (Ada :Person {name: "Ada Lovelace"}),
          (Alan :Person {name: "Alan Turing"}),
          (P1 :Paper {title: "Graph Joins", body: "leapfrog triejoin for cyclic graphs", emb: $v1}),
          (P2 :Paper {title: "Hybrid Search", body: "bm25 full text and vector search", emb: $v2}),
          (Ada)-[:Inspired]->(Alan),
          (Alan)-[:Wrote]->(P1),
          (P2)-[:Cites]->(P1)
        """,
        {"v1": tucodb.Tensor([1.0, 0.2]), "v2": tucodb.Tensor([0.3, 1.0])},
    )
    db.execute('CREATE BM25 INDEX "paper_bm25" WITH { property: "body", stopwords: "en" }')

    # Shortest path query
    for row in db.query("MATCH (Ada)=[ANY SHORTEST ?p (:Inspired | :Wrote)+]=>(?doc :Paper) RETURN ?doc.title, ?p"):
        print(row["doc.title"], "->", row["p"])

    # Hybrid BM25 + vector search
    for row in db.query(
        """
        CALL HYBRID_SEARCH(
          sparse_index="paper_bm25", sparse_query="bm25 vector search",
          dense_property="emb", dense_query=$q, dense_metric="cosine", limit=2
        ) YIELD ?object, ?score
        RETURN ?object.title, ?score
        """,
        {"q": tucodb.Tensor([0.2, 1.0])},
    ):
        print(row["object.title"], round(row["score"], 4))
```

**Command line & Admin UI** (using the bundled sample dataset [examples/demo.qm](examples/demo.qm)):

```bash
tucodb import examples/demo.qm demo.db
tucodb ui demo.db           # opens demo.db in the browser Admin UI
```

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
> `@tucodb/wasm`, `@tucodb/client`), crates.io (`cargo install tucodb` / `cargo add tucodb`),
> Docker Hub (`tucodb/tucodb`), and
> [GitHub Releases](https://github.com/MillenniumDB/TucoDB/releases) (prebuilt `tucodb`
> archives for Linux, macOS, and Windows).

## Learn MQL

- [MQL reference](docs/reference/mql.md): patterns, filters, paths, aggregation and updates.
- [Expressions and functions](docs/reference/expressions.md): operators, types and built-in functions.
- [Search](docs/reference/search.md): text, BM25, vector and hybrid search.
- [Full-text and hybrid search guide](docs/guides/full-text-search.md): a walkthrough from a
  `.qm` file to ranked search, scoring, stemming and fusion.
- [Importing data](docs/guides/importing-data.md): the `.qm` file format and bulk import.

All documentation, including how the engine works inside, is listed in [docs/](docs/README.md).

## Status and limitations

- **One writer at a time.** A database can have many readers or one writer. Writers lock the
  database file, including against other processes.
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
