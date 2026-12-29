// The indexes of a database in the Explorer: the Indexes group, the mark on the properties that have one,
// and the statements that create and delete them. Those open in a query tab, for the user to run.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { h } from "../dom.js";
import { plural } from "../format.js";
import { icon } from "../icons.js";
import { isPlain } from "../mql-names.js";

const KINDS = { TEXT: "Text", BM25: "BM25" };
const WHAT = { TEXT: "to find words by their start or with typos", BM25: "to rank long texts by the words in them" };
const quote = JSON.stringify; // MQL strings escape as JSON's do

/** Its row's texts: what it is called, its type, and all about it. */
export const indexRow = ({ name, type, target, property, count }) => ({
  icon: "search", name, meta: KINDS[type] ?? type,
  title: `${name}\n${KINDS[type] ?? type} index of ${property}, on ${target}s: ${WHAT[type] ?? ""}\n${plural(Number(count ?? 0), target)} in it`,
});

/** A search on an index, for a word of its own data: so it finds something. */
export async function searchText(db, { name, type, target, property }) {
  const word = await dbs.sampleWord(db, target, property).catch(() => null) ?? "word";
  const value = isPlain(property) ? `, ?object.${property}` : "";
  return type === "BM25"
    ? `CALL BM25_SEARCH(${quote(name)}, ${quote(word)}, 100) YIELD ?object, ?score\nRETURN ?object${value}, ?score`
    : `CALL TEXT_SEARCH(${quote(name)}, ${quote(word)}, "prefix") YIELD ?object\nRETURN ?object${value}\nLIMIT 100`;
}

const statement = (db, text, title) => actions.run("openQueryOn", db, { text, title });

/** Menu entries of an index. */
export const indexMenu = (db, { name, type }) => (db.readOnly ? [] : ["-", {
  icon: "trash", label: "Delete it…", hint: "Opens the statement, for you to run", danger: true,
  onClick: () => statement(db, `DROP ${type} INDEX ${quote(name)}`, `Delete ${name}`),
}]);

const covers = (kind, key) => (x) => x.target === kind && x.property === key;

/** The mark on a property that has indexes, or null; about: the same in words. */
export function indexMark(indexes, kind, key) {
  const own = indexes.filter(covers(kind, key));
  return own.length ? { el: h("span", { class: "tree-index" }, icon("search")), about: own.map((x) => `\n${KINDS[x.type] ?? x.type} index: ${x.name}`).join("") } : null;
}

/** Menu entries of a property with text: to create the indexes it doesn't have. */
export function createMenu(db, indexes, kind, { key, types }) {
  if (db.readOnly || !types.includes("string")) return [];
  const own = new Set(indexes.filter(covers(kind, key)).map((x) => x.type));
  const taken = new Set(indexes.map((x) => x.name));
  const items = Object.keys(KINDS).filter((type) => !own.has(type)).map((type) => {
    const base = `${key}_${type.toLowerCase()}`;
    const name = taken.has(base) ? `${kind}_${base}` : base;
    const target = kind === "edge" ? `,\n  target: "edge"` : "";
    return { icon: "plus", label: `Create a ${KINDS[type] === "Text" ? "text" : KINDS[type]} index…`, hint: `${WHAT[type][0].toUpperCase()}${WHAT[type].slice(1)}`,
      onClick: () => statement(db, `CREATE ${type} INDEX ${quote(name)} WITH {\n  property: ${quote(key)}${target}\n}`, `Index ${key}`) };
  });
  return items.length ? ["-", ...items] : [];
}
