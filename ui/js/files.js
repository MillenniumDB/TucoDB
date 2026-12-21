// Files a user can bring in, and their size limits. Accepted files go to dbs.openFiles.
//
// Limits:
// - .db opens lazily from the File (the engine reads pages as it needs them), so it never has to
//   fit in WebAssembly memory. 2 GB keeps it well inside what browsers handle reliably.
// - .qm is read whole into a string (Chrome caps strings near 512 MB), then built into an
//   in-memory database that must fit in WebAssembly memory next to it. Hence 256 MB.

import * as dbs from "./dbs.js";
import { toast } from "./dom.js";
import { duration, plural } from "./format.js";

const MB = 1024 * 1024;

export const FORMATS = [
  { ext: ".db", maxBytes: 2048 * MB, label: "2 GB" },
  { ext: ".qm", maxBytes: 256 * MB, label: "256 MB" },
];
export const ACCEPT = FORMATS.map((f) => f.ext).join(",");

const formatOf = (file) => FORMATS.find((f) => file.name.toLowerCase().endsWith(f.ext));

/** Split files into accepted ones and { file, reason } for the rest. */
export function check(files) {
  const accepted = [];
  const rejected = [];
  for (const file of files) {
    const format = formatOf(file);
    if (!format) rejected.push({ file, reason: "is not a .db or .qm file" });
    else if (file.size > format.maxBytes) rejected.push({ file, reason: `is over the ${format.label} limit for ${format.ext} files` });
    else accepted.push(file);
  }
  return { accepted, rejected };
}

/** Handle files from a picker or a drop. */
export function handleFiles(files) {
  const { accepted, rejected } = check(files);
  if (rejected.length) {
    const { file, reason } = rejected[0];
    const more = rejected.length > 1 ? ` (and ${rejected.length - 1} more)` : "";
    toast(`${file.name} ${reason}${more}`, "alert");
    return;
  }
  if (accepted.length) dbs.openFiles(accepted, report);
}

function report(file, { db, summary, error }) {
  if (error) {
    toast(`Could not open ${file.name}: ${error.message}`, "alert", 6000);
  } else if (!summary) {
    toast(`Opened ${file.name} as ${db.name}`);
  } else {
    const skipped = summary.parsingErrors ? `, ${plural(summary.parsingErrors, "line")} skipped` : "";
    toast(`Imported ${db.name}: ${plural(summary.nodeCount, "node")}, ${plural(summary.edgeCount, "edge")}`
      + ` in ${duration(summary.totalSecs * 1000)}${skipped}`, skipped ? "alert" : "check", 5000);
    if (summary.parsingErrors) console.warn(`${file.name}: skipped lines`, summary.errorMessages);
  }
}
