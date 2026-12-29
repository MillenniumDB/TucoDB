// The indexes of a database in the Explorer: their rows, grouped by type like the labels are, and what
// the properties say and offer about them. The dialogs that make and delete them are in index-dialogs.js.

import * as dbs from "../dbs.js";
import { plural } from "../format.js";
import { isPlain } from "../mql-names.js";
import { createIndex, deleteIndex, TYPES } from "./index-dialogs.js";

const labelOf = (type) => TYPES[type]?.label ?? type;
const quote = JSON.stringify; // MQL strings escape as JSON's do

/** By type: [{ type, label, icon, list }], those that have any. */
export const byType = (indexes) => [...new Set([...Object.keys(TYPES), ...indexes.map((x) => x.type)])]
  .map((type) => ({ type, label: labelOf(type), icon: TYPES[type]?.icon ?? "search", list: indexes.filter((x) => x.type === type) }))
  .filter((g) => g.list.length);

/** Its row's texts. */
export const indexRow = ({ name, type, target, property, count }) => ({
  name, meta: property + (target === "edge" ? " · edges" : ""),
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
  : ["-", { icon: "plus", label: "Create an index…", hint: "To search its text", onClick: () => createIndex(db, { property: key, target }, indexes) }]);
