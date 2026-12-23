// Query history, kept in localStorage so it survives a reload. Newest first, no cap: if the browser's
// storage is full, the oldest entries are dropped to make room (and the user is told once).
//
// entry: { id, text, db, at, ms, status: "ok" | "bad" | "warn", note }
//   text    the query as it was sent (EXPLAIN prefix included)
//   db      the name of the database it ran against
//   note    what came of it, as in Messages ("18 rows", the error's first line, ...)

import { toast } from "./dom.js";

const KEY = "tucodb.history.v1";
const listeners = new Set();
let entries = load();
let warnedFull = false;

function load() {
  try {
    const list = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    return Array.isArray(list) ? list.filter((e) => e && typeof e.text === "string") : [];
  } catch {
    return [];
  }
}

function save() {
  for (;;) {
    try {
      localStorage.setItem(KEY, JSON.stringify(entries));
      break;
    } catch (err) {
      // Full: drop the oldest tenth and try again. Anything else (storage off): keep it in memory only.
      if (err?.name !== "QuotaExceededError" || entries.length <= 1) break;
      entries.splice(Math.ceil(entries.length * 0.9));
      if (!warnedFull) {
        warnedFull = true;
        toast("Browser storage is full: the oldest history was dropped", "info", 4000);
      }
    }
  }
  for (const fn of listeners) fn();
}

export const all = () => entries;

/** Call fn() when the history changes. Returns an unsubscribe function. */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** Record a run. The same query on the same database twice in a row keeps one entry (the latest). */
export function add({ text, db, ms, status, note }) {
  const entry = { id: `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`, text, db, at: Date.now(), ms, status, note };
  if (entries[0]?.text === text && entries[0]?.db === db) entries[0] = { ...entry, id: entries[0].id };
  else entries.unshift(entry);
  save();
}

export function remove(id) {
  entries = entries.filter((e) => e.id !== id);
  save();
}

export function clear() {
  entries = [];
  save();
}

// Another tab of the playground changed it: follow.
window.addEventListener("storage", (e) => {
  if (e.key !== KEY) return;
  entries = load();
  for (const fn of listeners) fn();
});
