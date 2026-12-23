// Saved queries ("snippets"), kept in localStorage: the one thing that survives a reload, and the way
// to keep a query (history and databases are for the session). Not tied to a database: a snippet runs
// against whichever database its tab picks.
//
// snippet:    { id, name, text, at, collection }   at: when it was last saved; collection: its
//                                                  collection's name, or null for none (shown as the
//                                                  "No collection" group)
// collection: { name, color }                      one level deep; color: a COLORS key (always one)
// Collections are kept apart from snippets, so an empty one stays too.

import { toast } from "./dom.js";

const KEY = "tucodb.snippets.v1";
const COLLECTIONS = "tucodb.snippetCollections.v1";
const OLD_FOLDERS = "tucodb.snippetFolders.v1"; // before collections had colors: plain names

/** What the snippets in no collection are shown under (a group, not a collection: it can't be renamed). */
export const NO_COLLECTION = "No collection";

/** The colors a collection can have (css: .coll-<key>), in menu order. */
export const COLORS = ["red", "orange", "yellow", "green", "teal", "blue", "purple", "pink"];

const listeners = new Set();
let list = [];
let colls = [];
read();

function load(key) {
  try {
    const raw = JSON.parse(localStorage.getItem(key) ?? "null");
    return Array.isArray(raw) ? raw : null;
  } catch {
    return null;
  }
}

function read() {
  list = (load(KEY) ?? []).filter((s) => s && typeof s.id === "string" && typeof s.text === "string");
  for (const s of list) if (s.collection === undefined) { s.collection = s.folder ?? null; delete s.folder; } // was "folder"
  colls = (load(COLLECTIONS) ?? (load(OLD_FOLDERS) ?? []).map((name, i) => ({ name, color: COLORS[i % COLORS.length] })))
    .filter((c) => c && typeof c.name === "string");
  for (const [i, c] of colls.entries()) if (!COLORS.includes(c.color)) c.color = COLORS[i % COLORS.length]; // every one has a color
}

function save() {
  try {
    localStorage.setItem(KEY, JSON.stringify(list));
    localStorage.setItem(COLLECTIONS, JSON.stringify(colls));
    localStorage.removeItem(OLD_FOLDERS);
  } catch {
    toast("Could not keep snippets: the browser's storage is off or full", "alert", 4000);
  }
  for (const fn of listeners) fn();
}

const byName = (a, b) => a.localeCompare(b, undefined, { sensitivity: "base", numeric: true });
const same = (a, b) => a.localeCompare(b, undefined, { sensitivity: "base" }) === 0;

/** All snippets, by name. */
export const all = () => [...list].sort((a, b) => byName(a.name, b.name));
export const get = (id) => list.find((s) => s.id === id) ?? null;
/** Collections ({ name, color }), by name. */
export const collections = () => [...colls].sort((a, b) => byName(a.name, b.name));
export const collection = (name) => colls.find((c) => c.name === name) ?? null;
/** The snippets in a collection (null: in none), by name. */
export const inCollection = (name) => all().filter((s) => (s.collection ?? null) === name);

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

export function add({ name, text, collection = null }) {
  const s = { id: `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`, name: name.trim() || "Untitled", text, at: Date.now(), collection: collection ?? null };
  list.push(s);
  save();
  return s;
}

/** Change a snippet's name, text and/or collection (null: none). */
export function update(id, changes) {
  const s = get(id);
  if (!s) return null;
  if (changes.name != null) s.name = changes.name.trim() || s.name;
  if (changes.text != null) { s.text = changes.text; s.at = Date.now(); }
  if (changes.collection !== undefined) s.collection = changes.collection;
  save();
  return s;
}

export function remove(id) {
  list = list.filter((s) => s.id !== id);
  save();
}

/** Why a collection name can't be used, or null. except: the collection being renamed. */
export function collectionNameError(name, except = null) {
  const n = name.trim();
  if (!n) return "Give it a name";
  if (same(n, NO_COLLECTION)) return `"${NO_COLLECTION}" is taken: it holds the snippets in no collection`;
  if (colls.some((c) => same(c.name, n) && !(except && same(c.name, except)))) return `There is already a collection "${n}"`;
  return null;
}

/** The color a new collection gets by default: the first one no collection uses yet. */
export function nextColor() {
  const used = new Set(colls.map((c) => c.color));
  return COLORS.find((k) => !used.has(k)) ?? COLORS[colls.length % COLORS.length];
}

/** Create a collection (or return the existing one's name). */
export function addCollection(name, color = nextColor()) {
  const n = name.trim();
  const existing = colls.find((c) => same(c.name, n));
  if (existing) return existing.name;
  colls.push({ name: n, color: COLORS.includes(color) ? color : nextColor() });
  save();
  return n;
}

/** Rename a collection; its snippets follow. */
export function renameCollection(old, name) {
  const n = name.trim();
  const c = collection(old);
  if (!c || !n || collectionNameError(n, old)) return;
  c.name = n;
  for (const s of list) if (s.collection === old) s.collection = n;
  save();
}

/** Set a collection's color (a COLORS key). */
export function setCollectionColor(name, color) {
  const c = collection(name);
  if (!c || !COLORS.includes(color)) return;
  c.color = color;
  save();
}

/** Delete a collection; its snippets move to No collection (they are not deleted). */
export function removeCollection(name) {
  colls = colls.filter((c) => c.name !== name);
  for (const s of list) if (s.collection === name) s.collection = null;
  save();
}

// Another tab of the playground changed them: follow.
window.addEventListener("storage", (e) => {
  if (e.key !== KEY && e.key !== COLLECTIONS) return;
  read();
  for (const fn of listeners) fn();
});
