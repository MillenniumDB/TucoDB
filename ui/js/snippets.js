// Saved queries ("snippets"), kept in localStorage: the one thing that survives a reload, and the way
// to keep a query (databases are for the session).
//
// snippet:    { id, name, text, at, collection }   at: when it was last saved; collection: its
//                                                  collection's name, or null for none
// collection: { name, color, db, sample }          one level deep; color: a COLORS key (always one)
//   db: the database it is for, { place, name }, or null for any. place is a server's address, or null
//   for this browser. It stays when that database is not here, and works again once one with that name is.
//   sample: the id of the sample whose queries it was made with (samples.js), if it was.
// Collections are kept apart from snippets, so an empty one stays too.

import { toast } from "./dom.js";

const KEY = "tucodb.snippets.v1";
const COLLECTIONS = "tucodb.snippetCollections.v1";
const OLD_FOLDERS = "tucodb.snippetFolders.v1"; // before collections had colors: plain names

/** What a snippet's collection is called when it has none. */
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
  for (const [i, c] of colls.entries()) {
    if (!COLORS.includes(c.color)) c.color = COLORS[i % COLORS.length]; // every one has a color
    if (typeof c.db?.name !== "string") c.db = null;
  }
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
/** Collections ({ name, color, db }), by name. */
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

const make = ({ name, text, collection = null }) => ({
  id: `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`, name: name.trim() || "Untitled", text, at: Date.now(), collection,
});

export function add(snippet) {
  const s = make(snippet);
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

// ---------- Collections ----------

/** Move every snippet of a collection to another (null: none). */
export function moveAll(from, to) {
  for (const s of list) if ((s.collection ?? null) === from) s.collection = to;
  save();
}

/** Why a collection name can't be used, or null. except: the collection being renamed. */
export function collectionNameError(name, except = null) {
  const n = name.trim();
  if (!n) return "Give it a name";
  if (same(n, NO_COLLECTION)) return `"${NO_COLLECTION}" is taken: it stands for the snippets in none`;
  if (colls.some((c) => same(c.name, n) && !(except && same(c.name, except)))) return `There is already a collection "${n}"`;
  return null;
}

/** The color a new collection gets by default: the first one no collection uses yet. */
export function nextColor() {
  const used = new Set(colls.map((c) => c.color));
  return COLORS.find((k) => !used.has(k)) ?? COLORS[colls.length % COLORS.length];
}

/** Create a collection. db: the database it is for (a link, see linkTo), or null for any. Returns its name. */
export function addCollection(name, { color = nextColor(), db = null } = {}) {
  const n = name.trim();
  const existing = colls.find((c) => same(c.name, n));
  if (existing) return existing.name;
  colls.push({ name: n, color: COLORS.includes(color) ? color : nextColor(), db });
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

/** Change a collection's color (a COLORS key) or its database (a link, or null for any). */
export function setCollection(name, { color, db }) {
  const c = collection(name);
  if (!c) return;
  if (COLORS.includes(color)) c.color = color;
  if (db !== undefined) c.db = db;
  save();
}

/** Delete a collection; its snippets stay, in none. */
export function removeCollection(name) {
  colls = colls.filter((c) => c.name !== name);
  list = list.filter((s) => (s.collection ?? null) !== name);
  save();
}

// ---------- The database of a collection ----------

/** What a collection keeps of a database (dbs.js) to find it again: where it is and its name. */
export const linkTo = (db) => (db ? { place: db.server?.label ?? null, name: db.name } : null);
export const sameLink = (a, b) => !!a && !!b && a.place === b.place && a.name === b.name;
/** The collections for db. */
export const collectionsOf = (db) => collections().filter((c) => sameLink(c.db, linkTo(db)));
/** The place of a link, to show. */
export const placeName = (link) => link.place ?? "This browser";

/** A database got another name: its collections follow. from, to: links. */
export function databaseRenamed(from, to) {
  const mine = colls.filter((c) => sameLink(c.db, from));
  if (!mine.length) return;
  for (const c of mine) c.db = to;
  save();
}

/**
 * The collection of a sample's queries, for a database just made from it. If they are there already (the
 * same database was here before the page was closed), they stay as they are. Returns its name.
 */
export function addSampleCollection({ id, examples }, db) {
  const link = linkTo(db);
  const have = colls.find((c) => sameLink(c.db, link) && list.some((s) => s.collection === c.name && examples.some((ex) => ex.title === s.name)));
  if (have) {
    if (have.sample !== id) { have.sample = id; save(); }
    return have.name;
  }
  // "metro (sample)", or if taken "metro (sample) · the server's address", then "metro (sample) 2". It is
  // a name like any other from then on: renaming the database leaves it as it is.
  const base = `${db.name} (sample)`;
  const names = [base, ...(link.place ? [`${base} · ${link.place}`] : [])];
  for (let i = 2; names.every((n) => collectionNameError(n)); i++) names.push(`${base} ${i}`);
  const name = names.find((n) => !collectionNameError(n));
  colls.push({ name, color: nextColor(), db: link, sample: id });
  list.push(...examples.map((ex) => make({ name: ex.title, text: ex.query, collection: name })));
  save();
  return name;
}

// Another tab of the playground changed them: follow.
window.addEventListener("storage", (e) => {
  if (e.key !== KEY && e.key !== COLLECTIONS) return;
  read();
  for (const fn of listeners) fn();
});
