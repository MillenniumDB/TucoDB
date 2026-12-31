// Finding nodes and edges of the database: what a search asks, in MQL, and what of a result matched.
//
//   ask: { text, regex: whether text is a regular expression, labels, types, keys: names to look only in those }
//   hit: { kind: "node", node } or { kind: "edge", edge, nodes }   records of source.js
//
// Text matches if every word of it is in the ID or in some property, whatever the case and the accents. Those that
// are exactly the text come first, and then those that start with it.

import * as dbs from "../dbs.js";
import { isPlain } from "../mql-names.js";
import { at } from "./source.js";

export const PAGE = 100;
/** With more nodes and edges than this, looking in all of them waits for Enter. */
const LARGE = 200_000;
const SAMPLED = 40; // labels looked at to know what properties hold

const quote = JSON.stringify;
const EDGE_ID = /^\s*_e\d/i;
const literal = (text) => text.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");
export const fold = (text) => text.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase();
export const isEmpty = (ask) => !ask.text.trim() && !ask.labels.length && !ask.types.length && !ask.keys.length;
/** Which kinds an ask can find: a label is only of nodes, and a type of edges. */
export const canFind = (ask, kind) => (kind === "node" ? ask.labels.length > 0 || !ask.types.length : ask.types.length > 0 || !ask.labels.length);

export function createSearch({ source, getDb }) {
  /** The properties to look in: [{ key, text: how MQL reads it as text, or null if its name can't be written }]. */
  async function fieldsOf(db, ask) {
    const { keys, nodeLabels, edgeLabels } = await dbs.schema(db);
    const sampled = await Promise.all([["node", nodeLabels], ["edge", edgeLabels]]
      .flatMap(([kind, list]) => list.slice(0, SAMPLED).map((l) => dbs.sampleProperties(db, kind, l.name))));
    const types = new Map();
    for (const { key, types: seen } of sampled.flat()) types.set(key, [...types.get(key) ?? [], ...seen]);
    // Tensors are not read as text, which takes long: only STR() would do it
    const asIs = (key) => !types.has(key) || types.get(key).some((t) => t.startsWith("tensor"));
    return keys.filter((k) => !ask.keys.length || ask.keys.includes(k.name))
      .map(({ name }) => ({ key: name, text: !isPlain(name) ? null : asIs(name) ? `?x.${name}` : `STR(?x.${name})` }));
  }

  /** The condition that some field matches a pattern. */
  function anyField(fields, pattern, { kind, ask }) {
    const test = ask.regex ? (text, p) => `REGEX(${text}, ${quote(p)}, "i")` : (text, p) => `REGEX(NORMALIZE(${text}, "ASCII_FOLD"), ${quote(p)})`;
    const inside = (key) => `"${literal(ask.regex ? key : fold(key))}": (?:"(?:[^"\\\\]|\\\\.)*|[^,}"]*)(?:${pattern})`;
    const tests = fields.map(({ key, text }) => (text ? test(text, pattern) : test("STR(PROPERTIES(?x))", inside(key))));
    if (!ask.keys.length && (kind === "node" || EDGE_ID.test(ask.text))) tests.unshift(test("STR(?x)", pattern));
    return tests.length ? `(${tests.join(" OR ")})` : "false";
  }

  /** The statement of a page of nodes or edges. */
  function statement(kind, ask, fields, offset) {
    const text = ask.text.trim();
    const names = kind === "node" ? ask.labels : ask.types;
    const own = names.length === 1 && isPlain(names[0]) ? `:${names[0]}` : null;
    const where = [];
    if (names.length && !own) {
      where.push(kind === "node" ? `REGEX(STR(LABELS(?x)), ${quote(names.map((l) => literal(quote(l))).join("|"))})` : `(${names.map((t) => `STR(?t) == ${quote(t)}`).join(" OR ")})`);
    }
    const about = { kind, ask };
    let order = "";
    if (!text && ask.keys.length) where.push(`(${fields.map(({ key, text: t }) => (t ? `?x.${key} IS NOT NULL` : `REGEX(STR(PROPERTIES(?x)), ${quote(`${literal(quote(key))}:`)})`)).join(" OR ")})`);
    else if (text && ask.regex) where.push(anyField(fields, text, about));
    else if (text) {
      where.push(...fold(text).split(/\s+/).map((word) => anyField(fields, literal(word), about)));
      const all = literal(fold(text));
      order = `${anyField(fields, `^${all}$`, about)} DESC, ${anyField(fields, `^${all}`, about)} DESC, `;
    }
    const match = kind === "node" ? `(?x ${own ?? ""})` : `(?a)-[?x ${own ?? ":?t"}]->(?b)`;
    return `MATCH ${match}${where.length ? ` WHERE ${where.join(" AND ")}` : ""} RETURN ?x ORDER BY ${order}?x LIMIT ${PAGE + 1} OFFSET ${offset}`;
  }

  /** Nodes or edges, as the database gives them, as hits in the same order. */
  async function hitsOf(kind, values) {
    if (!values.length) return [];
    const ids = [...new Set(values.map((v) => String(v.id)))];
    if (kind === "node") {
      const found = new Map((await source.nodes([...new Map(values.map((v) => [String(v.id), v])).values()])).map((n) => [n.id, n]));
      return ids.filter((id) => found.has(id)).map((id) => ({ kind, node: found.get(id) }));
    }
    const { edges, nodes } = await source.edges(ids);
    const [byId, ends] = [edges, nodes].map((list) => new Map(list.map((x) => [x.id, x])));
    return ids.filter((id) => byId.has(id)).map((id) => ({ kind, edge: byId.get(id), nodes: [ends.get(byId.get(id).from), ends.get(byId.get(id).to)] }));
  }

  const inFilter = (ask) => ({ kind, node, edge }) => (kind === "node" ? !ask.labels.length || node.labels.some((l) => ask.labels.includes(l)) : !ask.types.length || ask.types.includes(edge.type));

  return {
    /** Whether looking everywhere takes long enough to wait for Enter. */
    async isLarge() {
      const { nodeCount, edgeCount } = (await dbs.schema(getDb())).stats;
      return Number(nodeCount) + Number(edgeCount) > LARGE;
    },

    /** The labels and types with that text in their name: [{ kind, name, count }]. */
    async names(ask) {
      const text = fold(ask.text.trim());
      if (!text || ask.regex || ask.labels.length || ask.types.length) return [];
      const { nodeLabels, edgeLabels } = await dbs.schema(getDb());
      const of = (kind, list) => list.filter((l) => fold(l.name).includes(text)).slice(0, 4).map((l) => ({ kind, ...l }));
      return [...of("node", nodeLabels), ...of("edge", edgeLabels)];
    },

    /** A page of what matches, from everything: { hits, more: whether there are others }. */
    async page(kind, ask, { offset = 0, signal } = {}) {
      const db = getDb();
      if (kind === "edge" && ask.text.trim() && !EDGE_ID.test(ask.text) && Number((await dbs.schema(db)).stats.edgeKeyCount ?? 1) === 0) return { hits: [], more: false };
      const found = await dbs.rowsOf(db, statement(kind, ask, await fieldsOf(db, ask), offset), { signal });
      return { hits: await hitsOf(kind, found.slice(0, PAGE).map(([x]) => x)), more: found.length > PAGE };
    },

    /** What can be found at once in a large database: that ID, and the words that are in an index. */
    async quick(ask, { signal } = {}) {
      const db = getDb();
      const text = ask.text.trim();
      if (!text || ask.regex) return [];
      const ask1 = (statement1) => dbs.rowsOf(db, statement1, { signal }).then((rows) => rows.map(([x]) => x));
      const found = ask.keys.length ? [] : await ask1(`MATCH ${at({ ref: text })}=[:x{0,0}]=>(?x) RETURN ?x`).catch((err) => {
        if (/not found/i.test(err.message)) return [];
        throw err;
      });
      const { indexes } = await dbs.schema(db);
      const lists = { node: found, edge: /^_e\d+$/.test(text) ? await ask1(`MATCH (?a)-[${text} :?t]->(?b) RETURN ${text} AS ?x`) : [] };
      for (const { name, type, target, property } of indexes) {
        if (ask.keys.length && !ask.keys.includes(property)) continue;
        const call = type === "BM25" ? `CALL BM25_SEARCH(${quote(name)}, ${quote(text)}, ${PAGE})` : `CALL TEXT_SEARCH(${quote(name)}, ${quote(text)}, "prefix")`;
        lists[target]?.push(...await ask1(`${call} YIELD ?object RETURN ?object LIMIT ${PAGE}`));
      }
      return [...await hitsOf("node", lists.node), ...await hitsOf("edge", lists.edge)].filter(inFilter(ask));
    },
  };
}

/** The property a hit was found by, to show it: { key, before, match, after }, or null if it was by its ID. */
export function reasonOf(ask, x) {
  const text = ask.text.trim();
  const value = (v) => (v == null || v.constructor?.name === "Tensor" ? "" : typeof v === "object" && !(v instanceof Date) ? quote(v, (_, y) => (typeof y === "bigint" ? String(y) : y)) : String(v instanceof Date ? v.toISOString() : v));
  const entries = Object.entries(x.props).filter(([key]) => !ask.keys.length || ask.keys.includes(key)).map(([key, v]) => [key, value(v)]);
  if (!text) return ask.keys.length && entries.length ? { key: entries[0][0], before: entries[0][1].slice(0, 80), match: "", after: "" } : null;
  let finds; // the first that finds something says why
  if (ask.regex) {
    try {
      const pattern = new RegExp(text, "iu");
      finds = [(s) => { const m = pattern.exec(s); return m && [m.index, m[0].length]; }];
    } catch {
      return null; // the engine takes some that JavaScript doesn't
    }
  } else {
    const all = fold(text);
    // Without its accents a text can have another length: what matched is only marked if it doesn't
    const finder = (w) => (s) => { const f = fold(s); const i = f.indexOf(w); return i < 0 ? null : f.length === s.length ? [i, w.length] : [0, 0]; };
    finds = [all, ...all.split(/\s+/)].map(finder);
  }
  if (x.name != null && !ask.keys.length && finds[0](x.name)) return null;
  for (const find of finds) {
    for (const [key, s] of entries) {
      const found = find(s);
      if (!found) continue;
      const [start, length] = found;
      const from = Math.max(0, start - 18);
      return { key, before: (from ? "…" : "") + s.slice(from, start), match: s.slice(start, start + length), after: s.slice(start + length, start + length + 60) };
    }
  }
  return null;
}
