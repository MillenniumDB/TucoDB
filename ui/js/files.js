// Files a user can bring in, and their size limits. The Import data drawer (shell/import.js)
// checks them here, lists them for review, then loads them through dbs.load.
//
// Limits in the browser:
// - .db opens lazily from the File (the engine reads pages as it needs them), so it never has to
//   fit in WebAssembly memory. 2 GB keeps it well inside what browsers handle reliably.
// - .qm is read in pieces and sorted on the browser's disk (OPFS). What stays in memory is an index of
//   the names in it: measured, about 1 GB for a file of 1 GB with 5 million nodes, and WebAssembly has
//   4 GB at most. Without that disk everything is sorted in memory, which takes five times as much.
// - A compressed .qm is usually 5 to 10 times bigger inside. How much is only known by reading it.
// A server has its own limit.

import * as dbs from "./dbs.js";

const MB = 1024 * 1024;

const FORMATS = [{ ext: ".db", kind: "db" }, { ext: ".qm", kind: "qm" }];
const COMPRESSED = /\.qm\.(gz|bz2|zst|xz)$/i;
/** What the file picker offers for each kind. */
export const ACCEPT = { qm: ".qm,.gz,.bz2,.zst,.xz", db: ".db" };

const formatOf = (file) => FORMATS.find((f) => file.name.toLowerCase().endsWith(f.ext) || (f.kind === "qm" && COMPRESSED.test(file.name)));

/** The most the browser takes, in MB. */
const limits = () => (dbs.cantSave() ? { db: 2048, qm: 256, packed: 32 } : { db: 2048, qm: 2048, packed: 256 });
const inWords = (mb) => (mb >= 1024 ? `${mb / 1024} GB` : `${mb} MB`);

/** The browser's limits for a kind, to show before choosing a file. */
export function limitText(kind) {
  const max = limits();
  return `Up to ${inWords(max[kind])}${kind === "qm" ? `, or ${inWords(max.packed)} compressed (.gz, .bz2, .zst, .xz)` : ""}`;
}

/** Why the browser's engine cannot load a file that check() accepted, or null if it can. */
export function browserLimit(file) {
  const packed = COMPRESSED.test(file.name);
  const max = limits()[packed ? "packed" : formatOf(file).kind];
  return file.size > max * MB ? `Over the ${inWords(max)} limit for ${packed ? "compressed files" : `${formatOf(file).ext} files`} in the browser` : null;
}

/** Split files into accepted { file, kind } and rejected { file, reason }. */
export function check(files) {
  const accepted = [];
  const rejected = [];
  for (const file of files) {
    const format = formatOf(file);
    if (!format) rejected.push({ file, reason: "is not a .db or .qm file" });
    else accepted.push({ file, kind: format.kind });
  }
  return { accepted, rejected };
}

/** "120 KB", "3.4 MB". */
export function size(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < MB) return `${Math.round(bytes / 1024)} KB`;
  if (bytes < 1024 * MB) return `${(bytes / MB).toFixed(bytes < 10 * MB ? 1 : 0)} MB`;
  return `${(bytes / 1024 / MB).toFixed(1)} GB`;
}
