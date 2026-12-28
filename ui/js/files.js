// Files a user can bring in, and their size limits. The Import data drawer (shell/import.js)
// checks them here, lists them for review, then loads them through dbs.load.
//
// Limits:
// - .db opens lazily from the File (the engine reads pages as it needs them), so it never has to
//   fit in WebAssembly memory. 2 GB keeps it well inside what browsers handle reliably.
// - .qm is read whole into a string (Chrome caps strings near 512 MB), then built into an
//   in-memory database that must fit in WebAssembly memory next to it. Hence 256 MB.
// - A server has its own limit, and also takes compressed .qm files.

const MB = 1024 * 1024;

const FORMATS = [
  { ext: ".db", kind: "db", maxBytes: 2048 * MB, label: "2 GB" },
  { ext: ".qm", kind: "qm", maxBytes: 256 * MB, label: "256 MB" },
];
const COMPRESSED = /\.qm\.(gz|bz2|zst|xz)$/i; // servers only
/** What the file picker offers for each kind. */
export const ACCEPT = { qm: ".qm,.gz,.bz2,.zst,.xz", db: ".db" };
export const limitOf = (kind) => FORMATS.find((f) => f.kind === kind).label;

const formatOf = (file) => FORMATS.find((f) => file.name.toLowerCase().endsWith(f.ext) || (f.kind === "qm" && COMPRESSED.test(file.name)));

/** Why the browser's engine cannot load a file that check() accepted, or null if it can. */
export function browserLimit(file) {
  if (COMPRESSED.test(file.name)) return "Only servers take compressed files: decompress it, or import it to a server";
  const format = formatOf(file);
  return file.size > format.maxBytes ? `Over the ${format.label} limit for ${format.ext} files in the browser` : null;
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
