// Query history, kept in localStorage so it survives a reload. Newest first. Runs of the same query
// (the same text, ignoring spacing) on the same database are one entry that counts its runs and
// keeps the latest time and outcome. The newest MAX entries are kept.
//
// entry: { id, text, db, at, first, runs, ms, status: "ok" | "bad" | "warn", note }
//   text    the query as it was last sent (EXPLAIN prefix included)
//   db      the name of the database it ran against
//   at      when it last ran; first: when it first ran; runs: how many times
//   ms, status, note   the latest run: how long, how it went, what came of it ("18 rows", an error)

import { toast } from "./dom.js";

const KEY = "tucodb.history.v1";
const MAX = 500;

const listeners = new Set();
let entries = read();

function read() {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    return Array.isArray(raw) ? raw.filter((e) => e && typeof e.text === "string" && typeof e.id === "string") : [];
  } catch {
    return [];
  }
}

let warned = false;
function changed() {
  try {
    localStorage.setItem(KEY, JSON.stringify(entries));
  } catch {
    if (!warned) toast("Could not keep the history: the browser's storage is off or full", "alert", 4000);
    warned = true;
  }
  for (const fn of listeners) fn();
}

/** Two runs are the same query when their text matches ignoring spacing, on the same database. */
const key = (text, db) => `${db}\u0000${text.trim().replace(/\s+/g, " ")}`;

export const all = () => entries;

/** Call fn() when the history changes (here or in another tab of the playground). Returns an unsubscribe. */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** Record a run: a repeat of a query moves its entry to the top and counts one more run. */
export function add({ text, db, ms, status, note }) {
  const k = key(text, db);
  const old = entries.find((e) => key(e.text, e.db) === k);
  const now = Date.now();
  const e = old
    ? { ...old, text, at: now, runs: (old.runs ?? 1) + 1, ms, status, note }
    : { id: `${now.toString(36)}${Math.random().toString(36).slice(2, 6)}`, text, db, at: now, first: now, runs: 1, ms, status, note };
  entries = [e, ...entries.filter((x) => x !== old)].slice(0, MAX);
  changed();
}

export function remove(id) {
  entries = entries.filter((e) => e.id !== id);
  changed();
}

export function clear() {
  entries = [];
  changed();
}

// Another tab of the playground ran something: follow.
window.addEventListener("storage", (e) => {
  if (e.key !== KEY) return;
  entries = read();
  for (const fn of listeners) fn();
});
