// CSV export of a result. Every row, not just the loaded ones: if the result is not fully loaded,
// the query runs again (a query that returns rows never writes, so that is safe) and its rows
// stream into the file without being kept. Where the browser can (Chrome, Edge), the rows go
// straight to disk through a save dialog; elsewhere they are gathered and downloaded.

import { copyText, plainValue } from "../format.js";

const BATCH = 10_000;

/** The CSV form of one value: lists, dicts and tensors as JSON. */
function field(v) {
  const s = v != null && typeof v === "object" && !(v instanceof Date) && (Array.isArray(v) || Object.getPrototypeOf(v) === Object.prototype || v.constructor?.name === "Tensor")
    ? JSON.stringify(plainValue(v))
    : v == null ? "" : copyText(v);
  return /[",\n\r]/.test(s) ? `"${s.replaceAll('"', '""')}"` : s;
}

const line = (values) => `${values.map(field).join(",")}\r\n`;

/**
 * Write set's rows as CSV. onProgress(rows) is called as rows are written; signal cancels.
 * Resolves to the number of rows written, or null if the user closed the save dialog.
 */
export async function exportCsv(set, { name = "results.csv", onProgress, signal } = {}) {
  const sink = await openSink(name);
  if (!sink) return null;
  let written = 0;
  try {
    await sink.write(line(set.columns));
    if (set.state === "done") {
      for (let i = 0; i < set.rows.length; i += BATCH) {
        if (signal?.aborted) throw new DOMException("Export cancelled", "AbortError");
        await sink.write(set.rows.slice(i, i + BATCH).map(line).join(""));
        onProgress?.((written = Math.min(i + BATCH, set.rows.length)));
      }
    } else {
      const res = await set.db.run(set.text, { batchSize: BATCH, signal });
      try {
        for (;;) {
          const { rows, done } = await res.next(BATCH);
          if (rows.length) await sink.write(rows.map(line).join(""));
          onProgress?.((written += rows.length));
          if (done || !rows.length) break;
        }
      } finally {
        await res.close().catch(() => {});
      }
    }
    await sink.close();
    return written;
  } catch (err) {
    await sink.abort();
    throw err;
  }
}

async function openSink(name) {
  if (window.showSaveFilePicker) {
    let handle;
    try {
      handle = await window.showSaveFilePicker({ suggestedName: name, types: [{ description: "CSV", accept: { "text/csv": [".csv"] } }] });
    } catch (err) {
      if (err.name === "AbortError") return null; // the user closed the dialog
      throw err;
    }
    const out = await handle.createWritable();
    return { write: (s) => out.write(s), close: () => out.close(), abort: () => out.abort().catch(() => {}) };
  }
  const parts = [];
  return {
    write: async (s) => { parts.push(s); },
    async close() {
      const url = URL.createObjectURL(new Blob(parts, { type: "text/csv" }));
      const a = Object.assign(document.createElement("a"), { href: url, download: name });
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 10_000);
    },
    abort: async () => { parts.length = 0; },
  };
}
