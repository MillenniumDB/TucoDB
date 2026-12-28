import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  ColumnEncoding,
  DatabaseError,
  IpcStreamDecoder,
  Tensor,
  decodeIpcStream,
} from "../dist/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const GOLDEN_PATH = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "tests",
  "fixtures",
  "ipc_golden.tipc",
);
const GOLDEN_BYTES = new Uint8Array(readFileSync(GOLDEN_PATH));

function assertGoldenResult(res, rawForZeroCopyCheck = null) {
  assert.equal(res.totalRows, 20);
  assert.equal(res.length, 20);
  assert.equal(res.elapsedMs, 1.25);
  assert.equal(res.batches.length, 2);
  assert.equal(res.batches[0].numRows, 19);
  assert.equal(res.batches[1].numRows, 1);
  assert.equal([...res].length, 2);

  const b0 = res.batches[0];
  assert.deepEqual(
    b0.columnViews.map((c) => c.encoding),
    [
      ColumnEncoding.Null,
      ColumnEncoding.Bool,
      ColumnEncoding.Int64,
      ColumnEncoding.Float64,
      ColumnEncoding.Decimal,
      ColumnEncoding.DateTime,
      ColumnEncoding.Utf8,
      ColumnEncoding.Label,
      ColumnEncoding.Key,
      ColumnEncoding.Edge,
      ColumnEncoding.Node,
      ColumnEncoding.FixedTensorF32,
      ColumnEncoding.FixedTensorF64,
      ColumnEncoding.Mixed,
      ColumnEncoding.Mixed,
    ],
  );

  // 0: Null
  assert.equal(b0.column("?null_col").nullCount, 19);
  assert.equal(b0.column("?null_col").get(0), null);
  assert.equal(b0.column("?null_col").isNull(18), true);

  // 1: Bool across 3 bitmap bytes (nulls at 0, 7, 8, 15, 16)
  const boolCol = b0.column("?bool_col");
  assert.equal(boolCol.nullCount, 5);
  for (let i = 0; i < 19; i++) {
    if ([0, 7, 8, 15, 16].includes(i)) {
      assert.equal(boolCol.isNull(i), true);
      assert.equal(boolCol.get(i), null);
    } else {
      assert.equal(boolCol.isValid(i), true);
      assert.equal(boolCol.get(i), i % 2 === 1);
    }
  }

  // 2: Int64 including values outside JS safe integer range -> BigInt
  const i64Col = b0.column("?i64_col");
  assert.equal(i64Col.get(0), 0);
  assert.equal(i64Col.get(1), null);
  assert.equal(i64Col.get(2), 9_007_199_254_740_993n);
  assert.equal(i64Col.get(3), -9_007_199_254_740_993n);
  assert.equal(i64Col.get(4), 9_223_372_036_854_775_807n);
  assert.equal(i64Col.get(5), -9_223_372_036_854_775_808n);
  assert.equal(i64Col.get(17), null);
  assert.equal(i64Col.get(18), 180);
  const rawI64 = i64Col.asInt64();
  assert.equal(rawI64[2], 9_007_199_254_740_993n);
  if (rawForZeroCopyCheck && rawForZeroCopyCheck.byteOffset % 8 === 0) {
    assert.equal(rawI64.buffer, rawForZeroCopyCheck.buffer);
  }

  // 3: Float64 including NaN, +Infinity, -Infinity
  const f64Col = b0.column("?f64_col");
  assert.equal(f64Col.get(0), 0.0);
  assert.equal(f64Col.get(1), -1.5);
  assert.ok(Number.isNaN(f64Col.get(2)));
  assert.equal(f64Col.get(3), Number.POSITIVE_INFINITY);
  assert.equal(f64Col.get(4), Number.NEGATIVE_INFINITY);
  assert.equal(f64Col.get(5), null);

  // 4: Decimal
  const decCol = b0.column("?dec_col");
  assert.equal(decCol.get(0), "0");
  assert.equal(decCol.get(1), "12.345");
  assert.equal(decCol.get(2), "-0.0001");
  assert.equal(decCol.get(3), "999999.9999");
  assert.equal(decCol.get(4), null);

  // 5: DateTime (Date -> ISO string, DateTime -> Date, Time -> ISO string)
  const dtCol = b0.column("?dt_col");
  assert.equal(dtCol.get(0), "2025-01-15");
  assert.ok(dtCol.get(1) instanceof Date);
  assert.equal(dtCol.get(1).toISOString(), "2025-06-30T14:30:45.000Z");
  assert.equal(dtCol.get(2), "08:15:30");
  assert.equal(dtCol.get(3), null);

  // 6, 7, 8: Utf8 (empty + multibyte emoji), Label, Key
  assert.equal(b0.column("?str_col").get(0), "");
  assert.equal(b0.column("?str_col").get(1), "hello");
  assert.equal(b0.column("?str_col").get(2), "h\u00e9llo \u{1f680}");
  assert.equal(b0.column("?str_col").get(3), null);
  assert.equal(b0.column("?lbl_col").get(0), "Person");
  assert.equal(b0.column("?lbl_col").get(2), null);
  assert.equal(b0.column("?key_col").get(0), "name");
  assert.equal(b0.column("?key_col").get(3), null);

  // 9: Edge
  assert.equal(b0.column("?edge_col").get(0), "_e100");
  assert.equal(b0.column("?edge_col").get(1), null);
  assert.equal(b0.column("?edge_col").asUint64()[0], 100n);

  // 10: Node (all 4 NodeName variants: String, Uint64, Hex, Uuid)
  const nodeCol = b0.column("?node_col");
  assert.equal(nodeCol.get(0), "Alice");
  assert.equal(nodeCol.get(1), "_n12345");
  assert.deepEqual(nodeCol.get(2), new Uint8Array([0xde, 0xad, 0xbe, 0xef]));
  assert.equal(nodeCol.get(3), "01234567-89ab-cdef-fedc-ba9876543210");
  assert.equal(nodeCol.get(4), null);
  assert.deepEqual(Array.from(nodeCol.asUint64().subarray(0, 4)), [1n, 2n, 3n, 4n]);

  // 11 & 12: FixedTensorF32 & FixedTensorF64
  const t32 = b0.column("?t32_col");
  assert.equal(t32.dim, 3);
  assert.ok(t32.get(0) instanceof Tensor);
  assert.deepEqual(t32.get(0).toArray(), [0, 0.5, -1]);
  assert.equal(t32.get(2), null);
  const t64 = b0.column("?t64_col");
  assert.equal(t64.dim, 2);
  assert.deepEqual(t64.get(0).toArray(), [0.25, -20.5]);
  assert.equal(t64.get(3), null);

  // 13: Mixed, of tensors that differ in type or size (F32 dim=2, F32 dim=4, F64 dim=3, null)
  const vt = b0.column("?vt_col");
  assert.equal(vt.get(0).dtype, "FLOAT32");
  assert.deepEqual(vt.get(0).toArray(), [1, 2]);
  assert.deepEqual(vt.get(1).toArray(), [1, 2, 3, 4]);
  assert.equal(vt.get(2).dtype, "FLOAT64");
  assert.deepEqual(vt.get(2).toArray(), [9.5, -2.5, 0]);
  assert.equal(vt.get(3), null);

  // 14: Mixed (Int, String, Bool, List, Dict, Path forward+inverse, Decimal, Tensor, Node, Edge, Null)
  const mx = b0.column("?mixed_col");
  assert.equal(mx.get(0), 7);
  assert.equal(mx.get(1), "mix");
  assert.equal(mx.get(2), true);
  assert.deepEqual(mx.get(3), [1, "a", null]);
  assert.deepEqual(mx.get(4), { a: 1, nested: [false] });
  assert.equal(mx.get(5), "(Alice)-[:KNOWS]->(_n12345)<-[:FOLLOWS]-(Alice)");
  assert.equal(mx.get(6), "1.25");
  assert.deepEqual(mx.get(7).toArray(), [0.5, 1.5]);
  assert.equal(mx.get(8), "Alice");
  assert.equal(mx.get(9), "_e77");
  assert.equal(mx.get(10), null);

  // Batch 1 (20th row, index 19)
  assert.equal(res.batches[1].column("?str_col").get(0), "row-19");
  assert.equal(res.toColumns().str_col[19], "row-19");
}

test("@tucodb/client decodes golden TIPC fixture (aligned, unaligned subarray, and chunked stream)", () => {
  // 1. Aligned zero-copy decode
  const aligned = new Uint8Array(GOLDEN_BYTES.length);
  aligned.set(GOLDEN_BYTES);
  assertGoldenResult(decodeIpcStream(aligned), aligned);

  // 2. Unaligned subarray (byteOffset % 8 === 3)
  const padded = new Uint8Array(GOLDEN_BYTES.length + 5);
  padded.set(GOLDEN_BYTES, 3);
  const unaligned = padded.subarray(3, 3 + GOLDEN_BYTES.length);
  assert.equal(unaligned.byteOffset % 8, 3);
  assertGoldenResult(decodeIpcStream(unaligned));

  // 3. Incremental streaming decoder fed 7 bytes at a time
  const dec = new IpcStreamDecoder();
  const batches = [];
  let eos = null;
  for (let off = 0; off < GOLDEN_BYTES.length; off += 7) {
    for (const f of dec.push(GOLDEN_BYTES.subarray(off, Math.min(GOLDEN_BYTES.length, off + 7)))) {
      if (f.type === "batch") batches.push(f.batch);
      if (f.type === "eos") eos = f;
    }
  }
  dec.finish();
  assert.equal(batches.length, 2);
  assert.deepEqual(eos, { type: "eos", totalRows: 20, elapsedMs: 1.25 });
  assert.equal(batches[0].column("?mixed_col").get(5), "(Alice)-[:KNOWS]->(_n12345)<-[:FOLLOWS]-(Alice)");
});

test("@tucodb/client rejects malformed and truncated TIPC payloads cleanly", () => {
  assert.throws(() => decodeIpcStream(new Uint8Array(0)), DatabaseError);
  assert.throws(() => decodeIpcStream(new TextEncoder().encode("NOPE\x01\x00\x00\x00")), DatabaseError);
  assert.throws(() => decodeIpcStream(new Uint8Array([0x54, 0x49, 0x50, 0x43, 2, 0, 0, 0])), DatabaseError);
  // Truncated mid-batch
  assert.throws(() => decodeIpcStream(GOLDEN_BYTES.subarray(0, 64)), DatabaseError);
  // Streaming decoder rejects trailing truncated bytes on finish()
  const dec = new IpcStreamDecoder();
  dec.push(GOLDEN_BYTES.subarray(0, GOLDEN_BYTES.length - 3));
  assert.throws(() => dec.finish(), DatabaseError);
});
