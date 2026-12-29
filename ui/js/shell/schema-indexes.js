// The indexes of a database in the Explorer: their rows, those on nodes and those on edges, each by type, and what
// the properties say and offer about them. Making and deleting them is in index-dialogs.js.

import * as dbs from "../dbs.js";
import { edgeLine } from "../edge-colors.js";
import { plural } from "../format.js";
import { isPlain } from "../mql-names.js";
import { createIndex, deleteIndex, TYPES } from "./index-dialogs.js";

const labelOf = (type) => TYPES[type]?.label ?? type;
const quote = JSON.stringify; // MQL strings escape as JSON's do

const TARGETS = { node: { label: "Nodes", icon: "tag" }, edge: { label: "Edges", get icon() { return edgeLine({ color: "var(--tx3)" }); } } }; // a new element each time

/** The keys of the groups, for them to start open. */
export const INDEX_GROUPS = Object.keys(TARGETS).flatMap((t) => [`index:${t}`, ...Object.keys(TYPES).map((type) => `index:${t}:${type}`)]);

const byType = (target, indexes) => [...new Set([...Object.keys(TYPES), ...indexes.map((x) => x.type)])]
  .map((type) => ({ key: `index:${target}:${type}`, label: labelOf(type), icon: TYPES[type]?.icon ?? "search", list: indexes.filter((x) => x.type === type) }))
  .filter((g) => g.list.length);

/** Those on nodes and those on edges, each by type: [{ key, label, icon, list, types: [{ key, label, icon, list }] }], those that have any. */
export const byTarget = (indexes) => Object.entries(TARGETS)
  .map(([target, t]) => ({ key: `index:${target}`, ...t, list: indexes.filter((x) => x.target === target) }))
  .filter((g) => g.list.length)
  .map((g) => ({ ...g, types: byType(g.key.slice(6), g.list) }));

/** Its row's texts. */
export const indexRow = ({ name, type, target, property, count }) => ({
  icon: "contents", name, meta: property,
  title: `${name}\n${labelOf(type)} index of the property ${property} of ${target}s\n${plural(Number(count ?? 0), target)} in it`,
});

/** A search on an index, for a word of its own data: so it finds something. */
export async function searchText(db, { name, type, target, property }) {
  const word = await dbs.sampleWord(db, target, property).catch(() => null) ?? "word";
  const value = isPlain(property) ? `, ?object.${property}` : "";
  return type === "BM25"
    ? `CALL BM25_SEARCH(${quote(name)}, ${quote(word)}, 100) YIELD ?object, ?score\nRETURN ?object${value}, ?score`
    : `CALL TEXT_SEARCH(${quote(name)}, ${quote(word)}, "prefix") YIELD ?object\nRETURN ?object${value}\nLIMIT 100`;
}

/** Menu entries of an index. */
export const indexMenu = (db, index) => (db.readOnly ? [] : ["-", { icon: "trash", label: "Delete…", danger: true, onClick: () => deleteIndex(db, index) }]);

/** The indexes of a property, for its tooltip. */
export const aboutIndexes = (indexes, target, key) => indexes.filter((x) => x.target === target && x.property === key)
  .map((x) => `\n${labelOf(x.type)} index: ${x.name}`).join("");

/** Menu entries of a property that has text. */
export const createMenu = (db, indexes, target, { key, types }) => (db.readOnly || !types.includes("string") ? []
  : ["-", { icon: "plus", label: "Create index", items: Object.entries(TYPES).map(([type, t]) =>
    ({ icon: t.icon, label: t.label, hint: t.text, onClick: () => createIndex(db, { type, property: key, target }, indexes) })) }]);
