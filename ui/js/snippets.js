// Saved queries ("snippets"), kept in localStorage: the one thing that survives a reload, and the way
// to keep a query (history and databases are for the session). Not tied to a database: a snippet runs
// against whichever database its tab picks.
//
// snippet: { id, name, text, at, folder }   at: when it was last saved; folder: its folder's name, or
//                                            null for General (shown at the top level, no folder)
// Folders are one level deep, kept by name (so an empty one stays too).

import { toast } from "./dom.js";

const KEY = "tucodb.snippets.v1";
const FOLDERS = "tucodb.snippetFolders.v1";
const listeners = new Set();
let list = load(KEY, (s) => s && typeof s.id === "string" && typeof s.text === "string");
let folderList = load(FOLDERS, (f) => typeof f === "string");

function load(key, ok) {
  try {
    const raw = JSON.parse(localStorage.getItem(key) ?? "[]");
    return Array.isArray(raw) ? raw.filter(ok) : [];
  } catch {
    return [];
  }
}

function save() {
  try {
    localStorage.setItem(KEY, JSON.stringify(list));
    localStorage.setItem(FOLDERS, JSON.stringify(folderList));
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
/** Folder names, sorted. */
export const folders = () => [...folderList].sort(byName);
/** The snippets in a folder (null: General), by name. */
export const inFolder = (folder) => all().filter((s) => (s.folder ?? null) === folder);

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

export function add({ name, text, folder = null }) {
  const s = { id: `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`, name: name.trim() || "Untitled", text, at: Date.now(), folder: folder ?? null };
  list.push(s);
  save();
  return s;
}

/** Change a snippet's name, text and/or folder (null: General). */
export function update(id, changes) {
  const s = get(id);
  if (!s) return null;
  if (changes.name != null) s.name = changes.name.trim() || s.name;
  if (changes.text != null) { s.text = changes.text; s.at = Date.now(); }
  if (changes.folder !== undefined) s.folder = changes.folder;
  save();
  return s;
}

export function remove(id) {
  list = list.filter((s) => s.id !== id);
  save();
}

/** Why a folder name can't be used, or null. except: the folder being renamed. */
export function folderNameError(name, except = null) {
  const n = name.trim();
  if (!n) return "Give it a name";
  if (folderList.some((f) => same(f, n) && !(except && same(f, except)))) return `There is already a folder "${n}"`;
  return null;
}

/** Create a folder (or return the existing one with that name). */
export function addFolder(name) {
  const n = name.trim();
  const existing = folderList.find((f) => same(f, n));
  if (existing) return existing;
  folderList.push(n);
  save();
  return n;
}

/** Rename a folder; its snippets follow. */
export function renameFolder(old, name) {
  const n = name.trim();
  if (!n || folderNameError(n, old)) return;
  folderList = folderList.map((f) => (f === old ? n : f));
  for (const s of list) if (s.folder === old) s.folder = n;
  save();
}

/** Delete a folder; its snippets move to General (they are not deleted). */
export function removeFolder(name) {
  folderList = folderList.filter((f) => f !== name);
  for (const s of list) if (s.folder === name) s.folder = null;
  save();
}

// Another tab of the playground changed them: follow.
window.addEventListener("storage", (e) => {
  if (e.key !== KEY && e.key !== FOLDERS) return;
  list = load(KEY, (s) => s && typeof s.id === "string" && typeof s.text === "string");
  folderList = load(FOLDERS, (f) => typeof f === "string");
  for (const fn of listeners) fn();
});
