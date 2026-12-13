#!/usr/bin/env node
/**
 * Example: lazy RowStream (for-await-of + nextBatchAsync), AbortSignal, and timeoutMs in Node.js.
 *
 * Usage:
 *   node bindings/node/examples/streaming_and_cancel_example.mjs
 */

import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

import { importFile, open } from "../index.mjs";

const tmpRoot = mkdtempSync(path.join(tmpdir(), "hupaludb-node-stream-"));
try {
  // Build a 1,000-node graph via streaming import
  const qmFile = path.join(tmpRoot, "items.qm");
  const lines = [];
  for (let i = 0; i < 1000; i += 1) {
    lines.push(`N${i} :Item idx:${i} label:"item_${String(i).padStart(4, "0")}"\n`);
  }
  writeFileSync(qmFile, lines.join(""), "utf8");

  const dbDir = path.join(tmpRoot, "items_db");
  importFile(qmFile, dbDir);

  const db = open(dbDir, { readOnly: true });
  try {
    // 1. Lazy async streaming with early break (auto-closes underlying stream)
    const firstFive = [];
    for await (const row of db.queryStream(
      "MATCH (?i :Item) RETURN ?i.idx AS ?idx, ?i.label AS ?label"
    )) {
      firstFive.push(row.toObject());
      if (firstFive.length === 5) break;
    }
    console.log("First 5 async-streamed rows:", firstFive);

    // 2. High-throughput batched async streaming with nextBatchAsync()
    let total = 0;
    let batches = 0;
    const batchStream = db.queryStream("MATCH (?i :Item) RETURN ?i.idx");
    try {
      while (true) {
        const batch = await batchStream.nextBatchAsync(250);
        if (batch.length === 0) break;
        batches += 1;
        total += batch.length;
      }
    } finally {
      batchStream.close();
    }
    console.log(`Streamed ${total} rows across ${batches} batches`);

    // 3. Cooperative cancellation with standard AbortController / AbortSignal
    const ac = new AbortController();
    let seen = 0;
    try {
      for await (const _row of db.queryStream("MATCH (?i :Item) RETURN ?i", undefined, {
        signal: ac.signal,
      })) {
        seen += 1;
        if (seen === 10) {
          ac.abort();
        }
      }
    } catch (err) {
      console.log(`Aborted cleanly via AbortSignal after ${seen} rows:`, err.message);
    }

    // 4. Deadline enforcement with timeoutMs
    try {
      await db.queryAsync("MATCH (?i :Item) RETURN ?i", undefined, { timeoutMs: 0 });
    } catch (err) {
      console.log("Timed out cleanly via timeoutMs=0:", err.message);
    }
  } finally {
    db.close();
  }
} finally {
  rmSync(tmpRoot, { recursive: true, force: true });
}
