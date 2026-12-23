// Query history for this session: kept in memory only, so a reload starts it empty (like the databases
// themselves). Newest first, no cap. Snippets are the way to keep a query.
//
// entry: { id, text, db, at, ms, status: "ok" | "bad" | "warn", note }
//   text    the query as it was sent (EXPLAIN prefix included)
//   db      the name of the database it ran against
//   note    what came of it, as in Messages ("18 rows", the error's first line, ...)

const listeners = new Set();
let entries = [];
let seq = 0;

const changed = () => { for (const fn of listeners) fn(); };

export const all = () => entries;

/** Call fn() when the history changes. Returns an unsubscribe function. */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** Record a run: every run is its own entry, repeats included. */
export function add({ text, db, ms, status, note }) {
  entries.unshift({ id: String(++seq), text, db, at: Date.now(), ms, status, note });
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
