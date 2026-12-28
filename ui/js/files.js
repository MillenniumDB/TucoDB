// Files a user can bring in. The Import data drawer (shell/import.js) checks them here, lists them for
// review, then loads them through dbs.load.
//
// The browser refuses none for its size, but warns about a .qm that may not fit in its memory:
// - It is read in pieces and sorted on the browser's disk (OPFS). What stays in memory is an index of the
//   names in it: measured, about 2 GB for 2 GB of text with 10 million nodes, and WebAssembly has 4 GB
//   at most. Without that disk everything is sorted in memory, which takes five times as much.
// - What counts is the text, also in a compressed file. How much it has is only known by reading it:
//   PACKED times its size is a guess (they usually shrink 5 to 10 times).
// A .db is read as the engine needs it, so it never has to fit. A server has its own limit.

import * as dbs from "./dbs.js";

const MB = 1024 * 1024;

const FORMATS = [{ ext: ".db", kind: "db" }, { ext: ".qm", kind: "qm" }];
const COMPRESSED = /\.qm\.(gz|bz2|zst|xz)$/i;
/** What the file picker offers for each kind. */
export const ACCEPT = { qm: ".qm,.gz,.bz2,.zst,.xz", db: ".db" };

const formatOf = (file) => FORMATS.find((f) => file.name.toLowerCase().endsWith(f.ext) || (f.kind === "qm" && COMPRESSED.test(file.name)));

const PACKED = 5;
/** Text, in MB, that fits in the browser with room to spare. */
const fits = () => (dbs.cantSave() ? 256 : 2048);
const inWords = (mb) => (mb >= 1024 ? `${mb / 1024} GB` : `${mb} MB`);

/** What to know before choosing files of a kind for the browser. */
export const sizeAdvice = (kind) => (kind === "qm" ? `Also compressed. Best up to ${inWords(fits())} of text` : "Of any size");

/** A warning about a file that may be too much for the browser, or null. */
export function sizeWarning(file) {
  if (formatOf(file).kind !== "qm") return null;
  const packed = COMPRESSED.test(file.name);
  if (file.size * (packed ? PACKED : 1) <= fits() * MB) return null;
  return `${packed ? `It may hold more than ${inWords(fits())} of text, and not` : "It may not"} fit in the browser's memory. A server is safer`;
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
