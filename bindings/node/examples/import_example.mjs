#!/usr/bin/env node
/**
 * Example: bulk-importing a Quad Model (.qm) graph from a file or stdin in Node.js.
 *
 * Usage:
 *   # From a .qm file:
 *   node bindings/node/examples/import_example.mjs integration_tests/family/db.qm /tmp/family_js
 *
 *   # Streaming from stdin (e.g. compressed file):
 *   bzcat data/graph.qm.bz2 | node bindings/node/examples/import_example.mjs - /tmp/graph_js
 *   bzcat data/graph.qm.bz2 | node bindings/node/examples/import_example.mjs /tmp/graph_js
 */

import { importFileAsync, importStdinAsync, open } from "../index.mjs";

const args = process.argv.slice(2);
let summary;
let outputDir;

if (args.length === 2) {
  const [inputPath, out] = args;
  outputDir = out;
  summary =
    inputPath === "-"
      ? await importStdinAsync(outputDir)
      : await importFileAsync(inputPath, outputDir);
} else if (args.length === 1 && !process.stdin.isTTY) {
  outputDir = args[0];
  summary = await importStdinAsync(outputDir);
} else {
  console.error(
    "Usage:\n" +
      "  node import_example.mjs <input.qm|-> <output_dir>\n" +
      "  bzcat graph.qm.bz2 | node import_example.mjs <output_dir>"
  );
  process.exit(1);
}

console.log(
  `Imported ${summary.nodeCount} nodes and ${summary.edgeCount} edges ` +
    `(${summary.totalPages} pages, ${summary.parsingErrors} warnings) ` +
    `in ${summary.totalSecs.toFixed(3)}s`
);

const db = open(outputDir, { readOnly: true });
try {
  const res = db.query("MATCH (?n) RETURN ?n LIMIT 5");
  console.log(res.toString());
} finally {
  db.close();
}
