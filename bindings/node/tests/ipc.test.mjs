import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import {
  ColumnEncoding,
  IPC_MIME_TYPE,
  IpcStreamDecoder,
  Server,
  Tensor,
  create,
  decodeIpcStream,
} from "../index.mjs";
import { connect, ColumnEncoding as ClientColumnEncoding } from "../../client-ts/dist/index.js";

function withTempDir(fn) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tucodb-ipc-node-"));
  const finish = () => {
    try {
      fs.rmSync(dir, { recursive: true, force: true });
    } catch (_) {
      // ignore Windows handle cleanup timing
    }
  };
  try {
    const res = fn(dir);
    if (res && typeof res.then === "function") {
      return res.finally(finish);
    }
    finish();
    return res;
  } catch (err) {
    finish();
    throw err;
  }
}

function seedRichGraph(db) {
  db.execute(
    `
    INSERT
      (N1 :Item {
        name: "Alpha",
        rank: 10,
        score: 1.5,
        flag: true,
        day: DATE("2025-01-15"),
        vec: TENSOR([1.0, 2.0, 3.0], FLOAT32),
        vec64: TENSOR([10.5, 20.5], FLOAT64),
        tags: $tags1,
        meta: $meta1
      }),
      (N2 :Item {
        name: "Beta",
        rank: 20,
        score: 2.5,
        flag: false,
        vec: TENSOR([4.0, 5.0, 6.0], FLOAT32),
        vec64: TENSOR([30.5, 40.5], FLOAT64),
        tags: $tags2,
        meta: $meta2
      }),
      (N3 :Item {
        name: "Gamma",
        rank: 30,
        score: 3.5,
        flag: true,
        vec: TENSOR([7.0, 8.0, 9.0], FLOAT32),
        vec64: TENSOR([50.5, 60.5], FLOAT64)
      }),
      (N1)-[:NEXT { weight: 1.25 }]->(N2),
      (N2)-[:NEXT { weight: 2.75 }]->(N3)
  `,
    {
      tags1: ["a", "b"],
      meta1: { k: 1, ok: true },
      tags2: [1, "two"],
      meta2: { nested: [3, 4] },
    },
  );
}

test("embedded Node queryIpc, queryIpcAsync, queryColumnar, and zero-copy typed views", async () => {
  await withTempDir(async (dir) => {
    const dbPath = path.join(dir, "rich.db");
    const db = create(dbPath);
    try {
      seedRichGraph(db);

      const mql = `
        MATCH (?n :Item)
        RETURN ?n, ?n.name, ?n.rank, ?n.score, ?n.flag, ?n.day, ?n.vec, ?n.vec64, ?n.tags, ?n.meta, ?n.missing
        ORDER BY ?n.rank
      `;

      // Sync raw TIPC bytes
      const raw = db.queryIpc(mql, undefined, { batchSize: 2 });
      assert.equal(raw[0], 0x54); // 'T'
      assert.equal(raw[1], 0x49); // 'I'
      assert.equal(raw[2], 0x50); // 'P'
      assert.equal(raw[3], 0x43); // 'C'

      const decoded = decodeIpcStream(raw);
      assert.equal(decoded.totalRows, 3);
      assert.equal(decoded.batches.length, 2); // batchSize=2 -> 2 + 1
      assert.equal(decoded.columns.length, 11);

      const b0 = decoded.batches[0];
      assert.equal(b0.numRows, 2);
      assert.equal(b0.column("?n").encoding, ColumnEncoding.Node);
      assert.equal(b0.column("?n.name").encoding, ColumnEncoding.Utf8);
      assert.equal(b0.column("?n.rank").encoding, ColumnEncoding.Int64);
      assert.equal(b0.column("?n.score").encoding, ColumnEncoding.Float64);
      assert.equal(b0.column("?n.flag").encoding, ColumnEncoding.Bool);
      assert.equal(b0.column("?n.day").encoding, ColumnEncoding.DateTime);
      assert.equal(b0.column("?n.vec").encoding, ColumnEncoding.FixedTensorF32);
      assert.equal(b0.column("?n.vec").dim, 3);
      assert.equal(b0.column("?n.vec64").encoding, ColumnEncoding.FixedTensorF64);
      assert.equal(b0.column("?n.vec64").dim, 2);
      assert.equal(b0.column("?n.tags").encoding, ColumnEncoding.Mixed);
      assert.equal(b0.column("?n.meta").encoding, ColumnEncoding.Mixed);
      assert.equal(b0.column("?n.missing").encoding, ColumnEncoding.Null);

      // Zero-copy typed array views
      const ranks = b0.column("?n.rank").asInt64();
      assert.deepEqual(Array.from(ranks), [10n, 20n]);
      const scores = b0.column("?n.score").asFloat64();
      assert.deepEqual(Array.from(scores), [1.5, 2.5]);
      const f32 = b0.column("?n.vec").asFloat32();
      assert.deepEqual(Array.from(f32), [1, 2, 3, 4, 5, 6]);
      const f64 = b0.column("?n.vec64").asFloat64();
      assert.deepEqual(Array.from(f64), [10.5, 20.5, 30.5, 40.5]);
      const nodeIds = b0.column("?n").asUint64();
      assert.equal(nodeIds.length, 2);

      // Check zero-copy when aligned
      if (raw.byteOffset % 8 === 0) {
        assert.equal(f32.buffer, raw.buffer);
        assert.equal(scores.buffer, raw.buffer);
      }

      // Check decoded values & nullability
      assert.equal(b0.column("?n.name").get(0), "Alpha");
      assert.equal(b0.column("?n.flag").get(0), true);
      assert.equal(b0.column("?n.flag").get(1), false);
      assert.equal(b0.column("?n.day").get(0), "2025-01-15");
      assert.equal(b0.column("?n.day").isNull(1), true);
      assert.equal(b0.column("?n.day").get(1), null);
      assert.ok(b0.column("?n.vec").get(0) instanceof Tensor);
      assert.deepEqual(b0.column("?n.vec").get(0).toArray(), [1, 2, 3]);
      assert.deepEqual(b0.column("?n.tags").get(0), ["a", "b"]);
      assert.deepEqual(b0.column("?n.meta").get(0), { k: 1, ok: true });
      assert.equal(b0.column("?n.missing").get(0), null);

      // Async queryColumnar parity with query()
      const columnar = await db.queryColumnarAsync(mql, undefined, { batchSize: 2 });
      const rowObjs = db.query(mql).toObjects();
      assert.equal(columnar.totalRows, rowObjs.length);
      assert.deepEqual(
        columnar.toObjects().map((o) => ({
          name: o["n.name"],
          rank: o["n.rank"],
          score: o["n.score"],
          flag: o["n.flag"],
        })),
        rowObjs.map((o) => ({
          name: o["n.name"],
          rank: o["n.rank"],
          score: o["n.score"],
          flag: o["n.flag"],
        })),
      );

      // Chunked streaming decode (7-byte arbitrary slices)
      const streamDec = new IpcStreamDecoder();
      const streamedBatches = [];
      let sawEos = false;
      for (let off = 0; off < raw.length; off += 7) {
        const frames = streamDec.push(raw.subarray(off, Math.min(raw.length, off + 7)));
        for (const f of frames) {
          if (f.type === "batch") streamedBatches.push(f.batch);
          if (f.type === "eos") sawEos = true;
        }
      }
      streamDec.finish();
      assert.equal(sawEos, true);
      assert.equal(streamedBatches.length, 2);
      assert.equal(streamedBatches[1].column("?n.name").get(0), "Gamma");

      // Embedded db.queryIpcStream() + toColumns() + iterable IpcResult
      const embeddedStreamed = [];
      for await (const b of db.queryIpcStream(mql, undefined, { batchSize: 1 })) {
        embeddedStreamed.push(b.toColumns()["n.name"][0]);
      }
      assert.deepEqual(embeddedStreamed, ["Alpha", "Beta", "Gamma"]);
      assert.deepEqual(columnar.toColumns()["n.rank"], [10, 20, 30]);
      assert.equal([...columnar].length, 2);
    } finally {
      db.close();
    }
  });
});

test("HTTP server + @tucodb/client queryIpc and queryIpcStream end-to-end", async () => {
  await withTempDir(async (dir) => {
    const dbPath = path.join(dir, "remote_ipc.db");
    const db = create(dbPath);
    seedRichGraph(db);
    db.flush();
    db.close();

    const srv = new Server(dbPath, { port: 0 });
    try {
      const client = connect(srv.url);
      await client.ready();

      const mql =
        "MATCH (?a :Item)-[?e :NEXT]->(?b :Item) WHERE ?a.rank >= $min RETURN ?a.name, ?e, ?b.name, ?a.vec ORDER BY ?a.rank";

      // Unary queryIpc
      const ipcRes = await client.queryIpc(mql, { min: 10 }, { batchSize: 1 });
      assert.equal(ipcRes.totalRows, 2);
      assert.equal(ipcRes.batches.length, 2);
      assert.equal(ipcRes.batches[0].column("?e").encoding, ClientColumnEncoding.Edge);
      assert.equal(ipcRes.batches[0].column("?a.vec").encoding, ClientColumnEncoding.FixedTensorF32);
      assert.equal(ipcRes.batches[0].column("?a.vec").dim, 3);
      assert.deepEqual(Array.from(ipcRes.batches[0].column("?a.vec").asFloat32()), [1, 2, 3]);

      // Exact parity with JSON query()
      const jsonRes = await client.query(mql, { min: 10 });
      assert.deepEqual(
        ipcRes.toObjects().map((o) => ({ a: o["a.name"], e: o.e, b: o["b.name"] })),
        jsonRes.toObjects().map((o) => ({ a: o["a.name"], e: o.e, b: o["b.name"] })),
      );

      // Streaming queryIpcStream
      const streamedNames = [];
      for await (const batch of client.queryIpcStream(mql, { min: 10 }, { batchSize: 1 })) {
        assert.equal(batch.numRows, 1);
        streamedNames.push([batch.column("?a.name").get(0), batch.column("?b.name").get(0)]);
      }
      assert.deepEqual(streamedNames, [
        ["Alpha", "Beta"],
        ["Beta", "Gamma"],
      ]);

      // Verify raw HTTP Content-Type header
      const rawResp = await fetch(`${srv.url}/v1/query`, {
        method: "POST",
        headers: { "Content-Type": "text/plain", Accept: IPC_MIME_TYPE },
        body: "MATCH (?n :Item) RETURN ?n.rank ORDER BY ?n.rank",
      });
      assert.equal(rawResp.status, 200);
      assert.equal(rawResp.headers.get("content-type"), IPC_MIME_TYPE);

      // In-stream error frame propagates as typed error
      await assert.rejects(async () => {
        for await (const _batch of client.queryIpcStream("MATCH (broken syntax")) {
          // should throw
        }
      }, /syntax|parse|expected/i);

      // Transparent protocol: "ipc" mode on connect() for query() & queryStream()
      const ipcClient = connect(srv.url, { protocol: "ipc" });
      await ipcClient.ready();
      assert.equal(ipcClient.protocol, "ipc");
      const qViaIpc = await ipcClient.query(mql, { min: 10 });
      assert.deepEqual(
        qViaIpc.toObjects().map((o) => ({ a: o["a.name"], e: o.e, b: o["b.name"] })),
        jsonRes.toObjects().map((o) => ({ a: o["a.name"], e: o.e, b: o["b.name"] })),
      );
      const streamedViaIpc = [];
      for await (const row of ipcClient.queryStream(mql, { min: 10 }, { batchSize: 1 })) {
        streamedViaIpc.push(row.get("?a.name"));
      }
      assert.deepEqual(streamedViaIpc, ["Alpha", "Beta"]);
      const colRes = await ipcClient.queryColumnar(mql, { min: 10 });
      assert.deepEqual(colRes.toColumns()["a.name"], ["Alpha", "Beta"]);
      assert.ok(colRes.toString().includes("Alpha"));
      const rawBytes = await ipcClient.queryIpcRaw(mql, { min: 10 });
      assert.equal(rawBytes[0], 0x54);
      ipcClient.close();

      client.close();
    } finally {
      srv.stop();
    }
  });
});

test("Node IPC decoder matches golden fixture, handles 0-row queries, early break cleanup, and malformed payloads", async () => {
  // 1. Cross-language golden fixture (all 15 encodings, 19+1 rows, BigInt, NaN/Inf, all 4 NodeName kinds, Path)
  const goldenPath = path.resolve(
    path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1")),
    "..",
    "..",
    "..",
    "server",
    "tests",
    "fixtures",
    "ipc_golden.tipc",
  );
  const golden = fs.readFileSync(goldenPath);
  const res = decodeIpcStream(golden);
  assert.equal(res.totalRows, 20);
  assert.equal(res.batches.length, 2);
  const b0 = res.batches[0];
  assert.equal(b0.column("?i64_col").get(2), 9_007_199_254_740_993n);
  assert.equal(b0.column("?i64_col").get(4), 9_223_372_036_854_775_807n);
  assert.ok(Number.isNaN(b0.column("?f64_col").get(2)));
  assert.equal(b0.column("?f64_col").get(3), Number.POSITIVE_INFINITY);
  assert.equal(b0.column("?f64_col").get(4), Number.NEGATIVE_INFINITY);
  assert.equal(b0.column("?node_col").get(0), "Alice");
  assert.equal(b0.column("?node_col").get(1), "_n12345");
  assert.deepEqual(b0.column("?node_col").get(2), Buffer.from([0xde, 0xad, 0xbe, 0xef]));
  assert.equal(b0.column("?node_col").get(3), "01234567-89ab-cdef-fedc-ba9876543210");
  assert.equal(
    b0.column("?mixed_col").get(5),
    "(Alice)-[:KNOWS]->(_n12345)<-[:FOLLOWS]-(Alice)",
  );

  // Unaligned slice (byteOffset % 8 === 3)
  const padded = Buffer.alloc(golden.length + 5);
  golden.copy(padded, 3);
  const unaligned = decodeIpcStream(padded.subarray(3, 3 + golden.length));
  assert.equal(unaligned.batches[0].column("?i64_col").get(2), 9_007_199_254_740_993n);

  // 2. Malformed / truncated inputs throw cleanly
  assert.throws(() => decodeIpcStream(new Uint8Array(0)));
  assert.throws(() => decodeIpcStream(Buffer.from("NOPE\x01\x00\x00\x00")));
  assert.throws(() => decodeIpcStream(golden.subarray(0, 64)));

  // 3. Zero-row query + early break on queryIpcStream releases read permit for immediate write
  await withTempDir(async (dir) => {
    const db = create(path.join(dir, "edge.db"));
    try {
      seedRichGraph(db);
      const empty = db.queryColumnar("MATCH (?n :Item) WHERE ?n.rank > 999 RETURN ?n.name");
      assert.equal(empty.totalRows, 0);
      assert.equal(empty.batches.length, 0);
      assert.deepEqual(empty.toRows(), []);

      // Early break after first batch must close underlying RowStream so execute() does not deadlock
      for await (const b of db.queryIpcStream("MATCH (?n :Item) RETURN ?n.name", undefined, {
        batchSize: 1,
      })) {
        assert.equal(b.numRows, 1);
        break;
      }
      const mut = db.execute('INSERT (N99 :Item { name: "AfterBreak", rank: 99 })');
      assert.equal(mut.nodesCreated, 1);
    } finally {
      db.close();
    }
  });
});
