// Saved queries ("snippets"), kept in localStorage: the one thing that survives a reload, and the way
// to keep a query (history and databases are for the session). Not tied to a database: a snippet runs
// against whichever database its tab picks.
//
// snippet: { id, name, text, at }   at: when it was last saved

import { toast } from "./dom.js";

const KEY = "tucodb.snippets.v1";
const listeners = new Set();
let list = load();

function load() {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    return Array.isArray(raw) ? raw.filter((s) => s && typeof s.id === "string" && typeof s.text === "string") : [];
  } catch {
    return [];
  }
}

function save() {
  try {
    localStorage.setItem(KEY, JSON.stringify(list));
  } catch {
    toast("Could not keep snippets: the browser's storage is off or full", "alert", 4000);
  }
  for (const fn of listeners) fn();
}

/** All snippets, by name. */
export const all = () => [...list].sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base", numeric: true }));
export const get = (id) => list.find((s) => s.id === id) ?? null;

/** Call fn() when snippets change (here or in another tab of the playground). Returns an unsubscribe. */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** A name for a new snippet: the query's first line, shortened. */
export function suggestName(text) {
  const first = (text.split("\n").find((l) => l.trim()) ?? "").trim().replace(/\s+/g, " ");
  return (first.length > 48 ? `${first.slice(0, 47)}…` : first) || "Untitled";
}

export function add({ name, text }) {
  const s = { id: `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`, name: name.trim() || "Untitled", text, at: Date.now() };
  list.push(s);
  save();
  return s;
}

/** Change a snippet's name and/or text. */
export function update(id, changes) {
  const s = get(id);
  if (!s) return null;
  if (changes.name != null) s.name = changes.name.trim() || s.name;
  if (changes.text != null) { s.text = changes.text; s.at = Date.now(); }
  save();
  return s;
}

export function remove(id) {
  list = list.filter((s) => s.id !== id);
  save();
}

// Another tab of the playground changed them: follow.
window.addEventListener("storage", (e) => {
  if (e.key !== KEY) return;
  list = load();
  for (const fn of listeners) fn();
});
