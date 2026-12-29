// Text for values, durations and counts. Shared by the results table, messages and status bar.

/** A query value as { text, kind }. kind picks the cell style: null, num, str, bool, node, list, ... */
export function formatValue(v) {
  if (v == null) return { text: "null", kind: "null" };
  switch (typeof v) {
    case "string": return { text: v, kind: "str" };
    case "number":
    case "bigint": return { text: String(v), kind: "num" };
    case "boolean": return { text: String(v), kind: "bool" };
  }
  if (Array.isArray(v)) return { text: inner(v), kind: "list" };
  if (isPlainObject(v)) return { text: inner(v), kind: "dict" };
  if (v instanceof Date) return { text: v.toISOString(), kind: "date" };
  if (v instanceof Uint8Array) return { text: `bytes(${v.length})`, kind: "bytes" };
  // GraphNode, GraphEdge, GraphPath and Tensor print themselves.
  const kind = { GraphNode: "node", GraphEdge: "edge", GraphPath: "path", Tensor: "tensor" }[v.constructor?.name] ?? "other";
  return { text: String(v), kind };
}

/**
 * A value as plain JSON data, for copying and the value card: nodes and edges become their MQL
 * names, paths their text, tensors arrays of numbers, dates ISO strings, bytes hex.
 */
export function plainValue(v) {
  if (v == null || typeof v === "string" || typeof v === "number" || typeof v === "boolean") return v ?? null;
  if (typeof v === "bigint") return Number.isSafeInteger(Number(v)) ? Number(v) : String(v);
  if (Array.isArray(v)) return v.map(plainValue);
  if (isPlainObject(v)) return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, plainValue(x)]));
  if (v instanceof Date) return v.toISOString();
  if (v instanceof Uint8Array) return `0x${[...v].map((b) => b.toString(16).padStart(2, "0")).join("")}`;
  if (v.constructor?.name === "Tensor") return [...v];
  return String(v);
}

/** The text a cell copies: strings as they are, everything else as shown. */
export const copyText = (v) => (typeof v === "string" ? v : formatValue(v).text);

/** A value as the text of a file or spreadsheet cell: lists, dicts and tensors as JSON, null empty. */
export function cellText(v) {
  if (v == null) return "";
  const nested = Array.isArray(v) || isPlainObject(v) || v.constructor?.name === "Tensor";
  return nested ? JSON.stringify(plainValue(v)) : copyText(v);
}

/**
 * Rows of values as tab-separated text, what spreadsheets read from the clipboard. A text with tabs or
 * line breaks in it, or that starts with a quote, is quoted so it stays in one cell. A single value is
 * left as it is.
 */
export function toTsv(rows) {
  if (rows.length === 1 && rows[0].length === 1) return cellText(rows[0][0]);
  const field = (v) => {
    const s = cellText(v);
    return /[\t\r\n]|^"/.test(s) ? `"${s.replaceAll('"', '""')}"` : s;
  };
  return rows.map((row) => row.map(field).join("\t")).join("\n");
}

/** A value nested in a list or dict: strings get quotes so "1" and 1 look different. */
function inner(v) {
  if (typeof v === "string") return JSON.stringify(v);
  if (Array.isArray(v)) return `[${v.map(inner).join(", ")}]`;
  if (isPlainObject(v)) return `{${Object.entries(v).map(([k, x]) => `${k}: ${inner(x)}`).join(", ")}}`;
  return formatValue(v).text;
}

function isPlainObject(v) {
  if (v === null || typeof v !== "object") return false;
  const proto = Object.getPrototypeOf(v);
  return proto === Object.prototype || proto === null;
}

/**
 * 999, 4K, 45.3K+, 1.2M+: short and rounded down, with a "+" if there are more than it says: 100,000 is
 * 100K and 100,001 is 100K+. more: n itself is not all of them (rows still loading, say), so always "+".
 */
export function shortCount(n, more = false) {
  if (n < 1000) return `${n}${more ? "+" : ""}`;
  const [unit, suffix] = n < 1e6 ? [1e3, "K"] : n < 1e9 ? [1e6, "M"] : [1e9, "B"];
  const digits = n < 100 * unit ? 10 : 1; // one decimal under 100
  const shown = Math.floor((n * digits) / unit);
  return `${shown / digits}${suffix}${more || shown * unit < n * digits ? "+" : ""}`;
}

/** 0.4 ms, 12 ms, 1.24 s, 2m 05s. */
export function duration(ms) {
  if (ms < 1) return `${ms.toFixed(1)} ms`;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(ms < 10_000 ? 2 : 1)} s`;
  const s = Math.floor(ms / 1000);
  return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
}

/** "1 row", "1,234 rows". */
export function plural(n, word, many = `${word}s`) {
  return `${n.toLocaleString("en-US")} ${n === 1 ? word : many}`;
}

const SUMMARY = [
  ["nodesCreated", "node", "created"], ["nodesDeleted", "node", "deleted"],
  ["edgesCreated", "edge", "created"], ["edgesDeleted", "edge", "deleted"],
  ["labelsAdded", "label", "added"], ["labelsRemoved", "label", "removed"],
  ["propertiesSet", "property", "set"], ["propertiesRemoved", "property", "removed"],
  ["indexesCreated", "index", "created"], ["indexesDropped", "index", "dropped"],
];
const PLURALS = { property: "properties", index: "indexes" };

/** "2 nodes created, 1 edge created", or "No changes". */
export function mutationSummary(summary) {
  const parts = SUMMARY.filter(([key]) => summary[key] > 0).map(([key, word, verb]) => {
    const n = summary[key];
    return `${n.toLocaleString("en-US")} ${n === 1 ? word : PLURALS[word] ?? word + "s"} ${verb}`;
  });
  return parts.length ? parts.join(", ") : "No changes";
}

/** 14:03:27 */
export function clock(date = new Date()) {
  return date.toLocaleTimeString("en-GB", { hour12: false });
}
