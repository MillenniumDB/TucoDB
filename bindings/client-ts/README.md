# @tucodb/client

Zero-dependency, `fetch`-based TypeScript client for a remote [TucoDB](https://github.com/MillenniumDB/TucoDB)
server. Works identically in **Node.js >= 18** and **browsers**, and is reused by the embedded Admin UI.

It mirrors the embedded bindings' API, so switching from embedded to remote is close to changing
`open(path)` to `connect(url)`. To run a server, see the
[server guide](https://github.com/MillenniumDB/TucoDB/blob/master/docs/guides/server.md).

## Install

> **Not on npm yet.** This package isn't published, and the release workflow doesn't publish it
> yet either. Build it from a clone of the repository and install it from the folder:
>
> ```bash
> cd bindings/client-ts && npm install && npm run build
> cd /your/project && npm install /path/to/TucoDB/bindings/client-ts
> ```

```ts
import { connect, Tensor } from "@tucodb/client";

const db = connect("http://127.0.0.1:7687", { authToken: "...", timeoutMs: 30_000 });

const res = await db.query("MATCH (?p :Person) RETURN ?p.name, ?p.emb");
for (const row of res) {
  console.log(row.get("p.name"), row.get("p.emb")); // Tensor
}

for await (const row of db.stream("MATCH (?a)-[:KNOWS]->(?b) RETURN ?a, ?b")) {
  // ...
}

await db.execute("INSERT (N9 :Person {name: $n})", { n: "Grace" });

await db.transaction(async (tx) => {
  tx.execute('INSERT (N10 :Person {name: "Linus"})');
  tx.execute("INSERT (N9)-[:KNOWS]->(N10)");
});
```

## Features

- `database` selection, bearer-token auth (`TUCODB_TOKEN` fallback in Node).
- `AbortSignal` cancellation — closing the connection cancels the server-side query/stream.
- `AsyncIterable` NDJSON streaming (`queryStream` / `stream`, `collectAsync`).
- Typed value decoding: `bigint` for large `i64`, exact decimal strings, `Date`, `Uint8Array` (hex
  nodes), canonical UUID strings, and `Tensor` backed by `Float32Array`/`Float64Array`.
- Admin helpers: `listDatabases`, `createDatabase`, `deleteDatabase`, `importQm`, `downloadSnapshot`,
  `uploadSnapshot`, `listTokens`, `mintToken`, `revokeToken`.
- Error hierarchy mapped from server codes (`ParseError`, `ParameterError`, `QueryError`,
  `QueryCancelledError`, `QueryTimeoutError`, `PermissionError`, `ConnectionError`, …).

The wire contract is pinned by `server/tests/fixtures/wire_values.json`; `tests/golden.test.mjs`
asserts the decoder against it so the server and every official client stay consistent.

## Develop

```bash
npm install
npm run typecheck   # tsc --noEmit
npm test            # builds, then Node tests against a live tucodb-server
npm run test:browser  # Playwright browser E2E (requires `npx playwright install chromium`)
```

`npm test` spawns `target/debug/tucodb-server` (build it with
`cargo build -p tucodb-server --bin tucodb-server`).

## Notes

- Mutations are never auto-retried: a network failure may occur after the server committed.
- Batch transactions (`batchTx` / `transaction`) are a single atomic round-trip; per-statement
  results are available after commit (`tx.results`), unlike the embedded interactive transaction.

## Documentation

- [HTTP API reference](https://github.com/MillenniumDB/TucoDB/blob/master/docs/reference/http-api.md)
- [MQL reference](https://github.com/MillenniumDB/TucoDB/blob/master/docs/reference/mql.md)
