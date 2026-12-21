// Files a user can bring in, and their size limits. The Import data drawer (shell/import.js)
// checks them here, lists them for review, then loads them through dbs.load.
//
// Limits:
// - .db opens lazily from the File (the engine reads pages as it needs them), so it never has to
//   fit in WebAssembly memory. 2 GB keeps it well inside what browsers handle reliably.
// - .qm is read whole into a string (Chrome caps strings near 512 MB), then built into an
//   in-memory database that must fit in WebAssembly memory next to it. Hence 256 MB.

const MB = 1024 * 1024;

export const FORMATS = [
  { ext: ".db", kind: "db", maxBytes: 2048 * MB, label: "2 GB" },
  { ext: ".qm", kind: "qm", maxBytes: 256 * MB, label: "256 MB" },
];
export const ACCEPT = FORMATS.map((f) => f.ext).join(",");

const formatOf = (file) => FORMATS.find((f) => file.name.toLowerCase().endsWith(f.ext));

/** Split files into accepted { file, kind } and rejected { file, reason }. */
export function check(files) {
  const accepted = [];
  const rejected = [];
  for (const file of files) {
    const format = formatOf(file);
    if (!format) rejected.push({ file, reason: "is not a .db or .qm file" });
    else if (file.size > format.maxBytes) rejected.push({ file, reason: `is over the ${format.label} limit for ${format.ext} files` });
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
