import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { Tensor, decodeValue } from "../dist/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");

const cases = JSON.parse(
  readFileSync(path.join(REPO_ROOT, "server", "tests", "fixtures", "wire_values.json"), "utf8"),
);

function assertValue(name, got) {
  switch (name) {
    case "null":
      assert.equal(got, null);
      break;
    case "bool_true":
      assert.equal(got, true);
      break;
    case "string":
      assert.equal(got, "hello");
      break;
    case "int_small":
      assert.equal(got, 42);
      break;
    case "int_big":
      assert.equal(got, 9007199254740999n);
      break;
    case "int_big_neg":
      assert.equal(got, -9007199254740999n);
      break;
    case "double":
      assert.equal(got, 3.14);
      break;
    case "double_nan":
      assert.ok(Number.isNaN(got));
      break;
    case "double_inf":
      assert.equal(got, Infinity);
      break;
    case "double_neg_inf":
      assert.equal(got, -Infinity);
      break;
    case "decimal":
      assert.equal(got, "123.45");
      break;
    case "date":
      assert.equal(got, "1815-12-10");
      break;
    case "datetime":
      assert.ok(got instanceof Date);
      assert.equal(got.toISOString(), "2026-01-01T00:00:00.000Z");
      break;
    case "datetime_tz":
      assert.ok(got instanceof Date);
      assert.equal(got.toISOString(), "2026-01-01T10:30:00.500Z");
      break;
    case "time":
      assert.equal(got, "08:05:09");
      break;
    case "node_string":
      assert.equal(got, "N1");
      break;
    case "node_uint64":
      assert.equal(got, "_n42");
      break;
    case "node_hex":
      assert.deepEqual(got, new Uint8Array([0xca, 0xfe]));
      break;
    case "node_uuid":
      assert.equal(got, "00112233-4455-6677-8899-aabbccddeeff");
      break;
    case "edge":
      assert.equal(got, "_e5");
      break;
    case "label":
      assert.equal(got, "Person");
      break;
    case "key":
      assert.equal(got, "age");
      break;
    case "list":
      assert.equal(got[0], 1);
      assert.equal(got[1], "two");
      assert.ok(Number.isNaN(got[2]));
      break;
    case "dict":
      assert.deepEqual(got, { a: 1, b: "x" });
      break;
    case "dict_with_t":
      assert.deepEqual(got, { $t: "literal", ok: true });
      break;
    case "tensor_f32":
      assert.ok(got instanceof Tensor);
      assert.equal(got.dtype, "FLOAT32");
      assert.deepEqual(got.toArray(), [1.0, 0.5, -0.25]);
      break;
    case "tensor_f64":
      assert.ok(got instanceof Tensor);
      assert.equal(got.dtype, "FLOAT64");
      assert.deepEqual(got.toArray(), [2.0, 4.0]);
      break;
    case "path":
      assert.equal(got, "(N1)-[:KNOWS]->(N2)");
      break;
    default:
      assert.fail(`unhandled fixture case '${name}'`);
  }
}

test("decoder conforms to the shared golden wire fixture", () => {
  assert.ok(cases.length > 0);
  for (const c of cases) {
    assertValue(c.name, decodeValue(c.typed));
  }
});