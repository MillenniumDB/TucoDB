import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test, { after, before } from "node:test";

import {
  CancelToken,
  create,
  importFile,
  open,
} from "../index.mjs";

let tempRoot;
let itemsDbDir;

before(() => {
  tempRoot = mkdtempSync(path.join(tmpdir(), "hupaludb-node-stream-test-"));
  const qmFile = path.join(tempRoot, "items.qm");
  const lines = [];
  for (let i = 0; i < 600; i += 1) {
    lines.push(`N${i} :Item idx:${i} name:"item_${String(i).padStart(4, "0")}"\n`);
  }
  writeFileSync(qmFile, lines.join(""), "utf8");
  itemsDbDir = path.join(tempRoot, "items_db");
  importFile(qmFile, itemsDbDir);
});

after(() => {
  if (tempRoot) {
    rmSync(tempRoot, { recursive: true, force: true });
  }
});

test("RowStream sync & async iteration, batching, collect, and early break", async () => {
  const db = open(itemsDbDir, { readOnly: true, bufferPoolMb: 8 });
  try {
    // 1. Sync for..of with early break auto-closes stream
    const syncStream = db.queryStream(
      "MATCH (?i :Item) WHERE ?i.idx >= $min RETURN ?i.idx AS ?idx",
      { min: 100 }
    );
    assert.deepEqual(syncStream.columns, ["?idx"]);
    assert.equal(syncStream.isClosed, false);

    const firstThree = [];
    for (const row of syncStream) {
      firstThree.push(row.get("idx"));
      if (firstThree.length === 3) break;
    }
    assert.equal(firstThree.length, 3);
    assert.equal(syncStream.isClosed, true);
    assert.equal(syncStream.next(), null);

    // 2. Async for await..of streams all 600 rows
    let asyncCount = 0;
    for await (const row of db.queryStream("MATCH (?i :Item) RETURN ?i.idx AS ?idx")) {
      assert.equal(typeof row.get("idx"), "number");
      asyncCount += 1;
    }
    assert.equal(asyncCount, 600);

    // 3. Explicit next(), nextBatch(), nextAsync(), nextBatchAsync(), collectAsync()
    const s = db.queryStream("MATCH (?i :Item) RETURN ?i.idx AS ?idx");
    const r0 = s.next();
    assert.notEqual(r0, null);
    const b1 = s.nextBatch(99);
    assert.equal(b1.length, 99);
    const r100 = await s.nextAsync();
    assert.notEqual(r100, null);
    const b2 = await s.nextBatchAsync(199);
    assert.equal(b2.length, 199);
    const rest = await s.collectAsync();
    assert.equal(rest.length, 600 - 300);
    assert.equal(s.isClosed, true);
  } finally {
    db.close();
  }
});

test("CancelToken and AbortSignal cancel queries and streams cleanly", async () => {
  const db = open(itemsDbDir, { readOnly: true, bufferPoolMb: 8 });
  try {
    // 1. Pre-cancelled CancelToken
    const tok = new CancelToken();
    assert.equal(tok.isCancelled, false);
    tok.cancel();
    assert.equal(tok.isCancelled, true);

    assert.throws(
      () => db.query("MATCH (?i :Item) RETURN ?i", undefined, { cancelToken: tok }),
      /ERR_HUPALUDB_INTERRUPTED/
    );
    await assert.rejects(
      db.queryAsync("MATCH (?i :Item) RETURN ?i", undefined, { cancelToken: tok }),
      /ERR_HUPALUDB_INTERRUPTED/
    );

    // 2. Pre-aborted AbortSignal
    const ac1 = new AbortController();
    ac1.abort();
    await assert.rejects(
      db.queryAsync("MATCH (?i :Item) RETURN ?i", undefined, { signal: ac1.signal }),
      /ERR_HUPALUDB_INTERRUPTED/
    );

    // 3. Mid-stream AbortSignal cancellation during async iteration
    const ac2 = new AbortController();
    let seen = 0;
    const stream = db.queryStream("MATCH (?i :Item) RETURN ?i.idx", undefined, {
      signal: ac2.signal,
    });
    await assert.rejects(async () => {
      while (true) {
        const row = await stream.nextAsync();
        if (!row) break;
        seen += 1;
        if (seen === 12) {
          ac2.abort();
        }
      }
    }, /ERR_HUPALUDB_INTERRUPTED/);
    assert.equal(seen, 12);
    assert.equal(stream.isCancelled, true);
    stream.close();
  } finally {
    db.close();
  }
});

test("timeoutMs enforces deadlines on query, queryAsync, queryStream, execute, executeAsync", async () => {
  const dbDir = path.join(tempRoot, "timeout_db");
  const db = create(dbDir, { bufferPoolMb: 8 });
  try {
    db.execute('INSERT (N1 :Item {name: "One"}), (N2 :Item {name: "Two"})');

    assert.throws(
      () => db.query("MATCH (?n) RETURN ?n", undefined, { timeoutMs: -1 }),
      /timeoutMs/
    );

    assert.throws(
      () => db.query("MATCH (?n) RETURN ?n", undefined, { timeoutMs: 0 }),
      /ERR_HUPALUDB_TIMEOUT/
    );
    await assert.rejects(
      db.queryAsync("MATCH (?n) RETURN ?n", undefined, { timeoutMs: 0 }),
      /ERR_HUPALUDB_TIMEOUT/
    );
    assert.throws(() => {
      const s = db.queryStream("MATCH (?n) RETURN ?n", undefined, { timeoutMs: 0 });
      s.collect();
    }, /ERR_HUPALUDB_TIMEOUT/);
    assert.throws(
      () => db.execute('INSERT (N3 :Item {name: "Three"})', undefined, { timeoutMs: 0 }),
      /ERR_HUPALUDB_TIMEOUT/
    );
    await assert.rejects(
      db.executeAsync('INSERT (N4 :Item {name: "Four"})', undefined, { timeoutMs: 0 }),
      /ERR_HUPALUDB_TIMEOUT/
    );

    // Neither N3 nor N4 should have been persisted
    const res = db.query("MATCH (?n :Item) RETURN ?n", undefined, { timeoutMs: 5000 });
    assert.equal(res.length, 2);
  } finally {
    db.close();
  }
});
