import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  ColumnEncoding,
  IpcStreamDecoder,
  decodeIpcStream,
} from "../dist/ipc.js";
import {
  GraphEdge,
  GraphNode,
  GraphPath,
  Tensor,
  TucoError,
} from "../dist/types.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const GOLDEN_PATH = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "server",
  "tests",
  "fixtures",
  "ipc_golden.tipc",
);
const GOLDEN_BYTES = new Uint8Array(readFileSync(GOLDEN_PATH));

test("@tucodb/wasm IPC decoder decodes golden fixture with rich GraphNode/GraphEdge/GraphPath & zero-copy views", () => {
  const aligned = new Uint8Array(GOLDEN_BYTES.length);
  aligned.set(GOLDEN_BYTES);

  const res = decodeIpcStream(aligned);
  assert.equal(res.totalRows, 20);
  assert.equal(res.batches.length, 2);
  assert.equal(res.elapsedMs, 1.25);

  const b0 = res.batches[0];
  assert.equal(b0.numRows, 19);

  // Zero-copy typed arrays point directly into `aligned.buffer`
  const i64 = b0.column("?i64_col").asInt64();
  assert.equal(i64.buffer, aligned.buffer);
  assert.equal(b0.column("?i64_col").get(2), 9_007_199_254_740_993n);
  assert.equal(b0.column("?i64_col").get(4), 9_223_372_036_854_775_807n);
  assert.equal(b0.column("?i64_col").get(5), -9_223_372_036_854_775_808n);

  // Float special values
  assert.ok(Number.isNaN(b0.column("?f64_col").get(2)));
  assert.equal(b0.column("?f64_col").get(3), Number.POSITIVE_INFINITY);
  assert.equal(b0.column("?f64_col").get(4), Number.NEGATIVE_INFINITY);

  // Multi-byte Bool + validity bitmap (19 rows -> 3 bytes)
  const boolCol = b0.column("?bool_col");
  for (let i = 0; i < 19; i++) {
    assert.equal(boolCol.get(i), [0, 7, 8, 15, 16].includes(i) ? null : i % 2 === 1);
  }

  // Edge -> GraphEdge
  const e0 = b0.column("?edge_col").get(0);
  assert.ok(e0 instanceof GraphEdge);
  assert.equal(e0.id, 100);
  assert.equal(b0.column("?edge_col").get(1), null);

  // Node -> GraphNode (all 4 NodeName variants)
  const nodeCol = b0.column("?node_col");
  const n0 = nodeCol.get(0);
  const n1 = nodeCol.get(1);
  const n2 = nodeCol.get(2);
  const n3 = nodeCol.get(3);
  assert.ok(n0 instanceof GraphNode && n0.id === 1 && n0.name === "Alice");
  assert.ok(n1 instanceof GraphNode && n1.id === 2 && n1.name === "_n12345");
  assert.ok(n2 instanceof GraphNode && n2.id === 3);
  assert.deepEqual(n2.name, new Uint8Array([0xde, 0xad, 0xbe, 0xef]));
  assert.ok(
    n3 instanceof GraphNode && n3.id === 4 && n3.name === "01234567-89ab-cdef-fedc-ba9876543210",
  );
  assert.equal(nodeCol.get(4), null);

  // FixedTensorF32 & VarTensor
  const t32 = b0.column("?t32_col");
  assert.equal(t32.encoding, ColumnEncoding.FixedTensorF32);
  assert.equal(t32.dim, 3);
  assert.equal(t32.asFloat32().buffer, aligned.buffer);
  assert.ok(t32.get(0) instanceof Tensor);
  assert.deepEqual(t32.get(0).toArray(), [0, 0.5, -1]);

  // Mixed Path -> GraphPath with forward & inverse steps!
  const p = b0.column("?mixed_col").get(5);
  assert.ok(p instanceof GraphPath);
  assert.equal(p.nodes.length, 3);
  assert.equal(p.steps.length, 2);
  assert.equal(p.steps[0].label, "KNOWS");
  assert.equal(p.steps[0].from.name, "Alice");
  assert.equal(p.steps[0].to.name, "_n12345");
  assert.equal(p.steps[1].label, "FOLLOWS");
  // Step 1 is inverse: (_n12345)<-[:FOLLOWS]-(Alice) => from=Alice, to=_n12345
  assert.equal(p.steps[1].from.name, "Alice");
  assert.equal(p.steps[1].to.name, "_n12345");

  // toColumns() and toQueryResult()
  const cols = res.toColumns();
  assert.equal(cols.str_col[2], "h\u00e9llo \u{1f680}");
  assert.equal(cols.str_col[19], "row-19");
  const qr = res.toQueryResult();
  assert.equal(qr.length, 20);
  assert.ok(res.toString().includes("Alice"));

  // Unaligned slice (byteOffset % 8 === 3) + 7-byte chunked IpcStreamDecoder
  const padded = new Uint8Array(GOLDEN_BYTES.length + 5);
  padded.set(GOLDEN_BYTES, 3);
  const unalignedRes = decodeIpcStream(padded.subarray(3, 3 + GOLDEN_BYTES.length));
  assert.equal(unalignedRes.batches[0].column("?i64_col").get(2), 9_007_199_254_740_993n);

  const dec = new IpcStreamDecoder();
  let batchCount = 0;
  for (let off = 0; off < GOLDEN_BYTES.length; off += 7) {
    for (const f of dec.push(GOLDEN_BYTES.subarray(off, Math.min(GOLDEN_BYTES.length, off + 7)))) {
      if (f.type === "batch") batchCount++;
    }
  }
  dec.finish();
  assert.equal(batchCount, 2);
});

test("@tucodb/wasm IPC decoder rejects malformed and truncated payloads cleanly", () => {
  assert.throws(() => decodeIpcStream(new Uint8Array(0)), TucoError);
  assert.throws(() => decodeIpcStream(new Uint8Array([0, 0, 0, 0, 1, 0, 0, 0])), TucoError);
  assert.throws(() => decodeIpcStream(GOLDEN_BYTES.subarray(0, 64)), TucoError);
});
