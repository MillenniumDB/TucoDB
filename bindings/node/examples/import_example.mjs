#!/usr/bin/env node
/**
 * Example: bulk-importing a Quad Model (.qm, .qm.bz2, or .qm.gz) graph from a file or stdin in Node.js.
 *
 * Usage:
 *   # From a .qm, .qm.bz2, or .qm.gz file (decompressed automatically):
 *   node bindings/node/examples/import_example.mjs integration_tests/family/db.qm /tmp/family_js
 *   node bindings/node/examples/import_example.mjs data/graph.qm.bz2 /tmp/graph_js
 *
 *   # Streaming from stdin (plain, .bz2, or .gz):
 *   cat data/graph.qm.gz | node bindings/node/examples/import_example.mjs - /tmp/graph_js
 *   cat data/graph.qm.gz | node bindings/node/examples/import_example.mjs /tmp/graph_js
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
      "  node import_example.mjs <input.qm[.bz2|.gz]|-> <output_dir>\n" +
      "  cat graph.qm.gz | node import_example.mjs <output_dir>"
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
