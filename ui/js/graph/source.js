// What the Graph tab reads from its database. Everything it knows about MQL is here, so the rest of the tab
// works with plain records:
//   node: { id, ref, name, labels: [], props: {} }   id: its number in the database, as text
//   edge: { id, type, props: {}, from, to }          from, to: ids of nodes
//
// Many small lookups are joined with UNION ALL: each finds its node by name at once, where one query with a
// list of names would read every node. When so much is asked that reading everything once is faster, that is
// what it does (scan).

import * as dbs from "../dbs.js";
import { isPlain } from "../mql-names.js";

const AT_ONCE = 200; // lookups in one statement
/** Nodes with more edges than this are never read whole to look for the edges between two of them. */
const FEW = 2000;
const SOME = 500;  // lookups that are never worth a scan
const FASTER = 25; // a scan reads this many edges or nodes in the time of one lookup

/** A node as MQL writes it in a pattern: ("Ada Lovelace"), (_n42), (0xfacade) or a UUID. */
const FIXED = /^(_n\d+|0x[0-9a-f]+|[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12})$/i;
export const at = (node) => {
  const name = String(node.ref);
  return `(${FIXED.test(name) ? name : JSON.stringify(name)})`;
};
const quote = JSON.stringify;

export const nodeOf = (ref, labels, props) => ({ id: String(ref.id), ref, name: String(ref), labels: labels ?? [], props: props ?? {} });

/** getDb() gives the database, or null if it is gone. */
export function createSource(getDb) {
  function open() {
    const db = getDb();
    if (!db) throw new Error("This graph's database is not here any more");
    const trouble = dbs.trouble(db);
    if (trouble) throw new Error(`${db.name}: ${trouble}`);
    return db;
  }
  const rows = async (text) => dbs.rowsOf(open(), text);

  const EDGES = "MATCH (?a)-[?e :?t]->(?b)";
  const NODES = "MATCH (?n)";
  /** Whether to read all edges (or nodes) once instead of making this many lookups. */
  async function worthScan(lookups, all) {
    if (lookups < SOME) return false;
    const [[count]] = await rows(`${all} RETURN COUNT(*) AS ?n`);
    return Number(count) < lookups * FASTER;
  }
  const scan = (text, fn) => dbs.eachRow(open(), text, fn);

  /**
   * The rows of many statements, joined. If one fails (a node deleted meanwhile), the others still count.
   * closing: a statement to end each UNION with, when they have a LIMIT: that of the last one is for all of them.
   */
  async function rowsOfAll(statements, closing = null) {
    const out = [];
    for (let i = 0; i < statements.length; i += AT_ONCE) {
      const some = statements.slice(i, i + AT_ONCE);
      try {
        out.push(...await rows((closing ? [...some, closing] : some).join("\nUNION ALL ")));
      } catch (err) {
        if (some.length === 1 || !/not found/i.test(err.message)) throw err;
        for (const one of some) out.push(...await rows(one).catch(() => []));
      }
    }
    return out;
  }

  /** [?e, ?t, ?b, LABELS(?b), PROPERTIES(?b), PROPERTIES(?e)] as an edge of node, and the node at its other end. */
  function reached(node, dir, [e, type, b, labels, props, own]) {
    const other = nodeOf(b, labels, props);
    const [from, to] = dir === "in" ? [other.id, node.id] : [node.id, other.id];
    return { edge: { id: String(e.id), type, props: own ?? {}, from, to }, node: other };
  }

  /** The pattern of the edges of node in a direction, of one type or of any. */
  function pattern(node, dir, type) {
    const edge = type != null && isPlain(type) ? `-[?e :${type}]->` : "-[?e :?t]->";
    const where = type != null && !isPlain(type) ? ` WHERE STR(?t) == ${quote(type)}` : "";
    const name = type != null && isPlain(type) ? quote(type) : "?t";
    const text = dir === "self" ? `${at(node)}${edge}${at(node)}` : dir === "in" ? `(?b)${edge}${at(node)}` : `${at(node)}${edge}(?b)`;
    return { match: `MATCH ${text}${where}`, name };
  }

  const lists = new Map();
  /** The same list for all nodes with the same counts: they are few, and nodes may be very many. */
  function shared(list) {
    const key = list.map((c) => `${c.dir} ${c.count} ${c.type}`).join("|");
    if (!lists.has(key)) lists.set(key, list);
    return lists.get(key);
  }

  /** counts() for so many nodes that all edges are read. */
  async function countAll(nodes) {
    const tally = new Map(nodes.map((n) => [n.id, new Map()])); // id -> "dir type" -> { type, dir, count }
    const count = (id, type, dir) => {
      const mine = tally.get(id);
      if (!mine) return;
      const key = `${dir} ${type}`;
      if (!mine.has(key)) mine.set(key, { type, dir, count: 0 });
      mine.get(key).count += 1;
    };
    await scan(`${EDGES} RETURN ?t, ?a, ?b`, ([type, from, to]) => {
      const [s, t] = [String(from.id), String(to.id)];
      if (s === t) count(s, type, "self");
      else { count(s, type, "out"); count(t, type, "in"); }
    });
    return new Map([...tally].map(([id, mine]) => [id, shared([...mine.values()].sort((x, y) => y.count - x.count))]));
  }

  /** aroundMany() for so many that all edges are read. */
  async function aroundAll(asks) {
    const wanted = new Map(asks.map((ask, i) => [`${ask.node.id} ${ask.dir} ${ask.type}`, i]));
    const edges = asks.map(() => []);
    const others = new Map();
    const take = (key, edge, end) => {
      const i = wanted.get(key);
      if (i == null || edges[i].length >= asks[i].limit || asks[i].seen.has(edge.id)) return;
      edges[i].push(edge);
      others.set(String(end.id), end);
    };
    await scan(`${EDGES} RETURN ?e, ?t, PROPERTIES(?e) AS ?p, ?a, ?b`, (row) => {
      const edge = record(row);
      if (edge.from === edge.to) take(`${edge.from} self ${edge.type}`, edge, row[3]);
      else {
        take(`${edge.from} out ${edge.type}`, edge, row[4]);
        take(`${edge.to} in ${edge.type}`, edge, row[3]);
      }
    });
    const nodes = new Map((await source.nodes([...others.values()])).map((n) => [n.id, n]));
    return asks.map(({ node, dir }, i) => ({
      found: edges[i].map((edge) => ({ edge, node: dir === "self" ? node : nodes.get(dir === "out" ? edge.to : edge.from) })).filter((x) => x.node),
      passed: 0,
      ended: false,
    }));
  }

  const source = {
    /** Whether counting the edges of so many nodes takes one query. */
    countsAtOnce: (count) => worthScan(count, EDGES),

    /** Different after the database changes. */
    version: () => dbs.version(open()),

    /** Labels and properties of nodes given as GraphNode values. */
    async nodes(refs) {
      if (await worthScan(refs.length, NODES)) {
        const asked = new Set(refs.map((r) => String(r.id)));
        const out = [];
        await scan(`${NODES} RETURN ?n, LABELS(?n) AS ?l, PROPERTIES(?n) AS ?p`, (row) => { if (asked.has(String(row[0].id))) out.push(nodeOf(...row)); });
        return out;
      }
      // A path of no steps: the one way to bind any fixed node, whatever its name, to a variable
      const found = await rowsOfAll(refs.map((ref) => `MATCH ${at({ ref })}=[:x{0,0}]=>(?n) RETURN ?n, LABELS(?n) AS ?l, PROPERTIES(?n) AS ?p`));
      return found.map(([ref, labels, props]) => nodeOf(ref, labels, props));
    },

    /** Edges by id, as { edges, nodes }, with the nodes at their ends. */
    async edges(ids) {
      if (await worthScan(ids.length, EDGES)) {
        const asked = new Set(ids);
        const ends = new Map();
        const edges = [];
        await scan(`${EDGES} RETURN ?e, ?t, PROPERTIES(?e) AS ?p, ?a, ?b`, ([e, type, props, a, b]) => {
          if (!asked.has(String(e.id))) return;
          const edge = record([e, type, props, a, b]);
          edges.push(edge);
          ends.set(edge.from, a);
          ends.set(edge.to, b);
        });
        return { nodes: await source.nodes([...ends.values()]), edges };
      }
      const found = await rowsOfAll(ids.map((id) => `MATCH (?a)-[_e${id} :?t]->(?b) RETURN _e${id} AS ?e, ?t, PROPERTIES(_e${id}) AS ?p, ?a, LABELS(?a) AS ?la, PROPERTIES(?a) AS ?pa, ?b, LABELS(?b) AS ?lb, PROPERTIES(?b) AS ?pb`));
      const nodes = found.flatMap(([, , , a, la, pa, b, lb, pb]) => [nodeOf(a, la, pa), nodeOf(b, lb, pb)]);
      return { nodes, edges: found.map(([e, type, props, a, , , b]) => ({ id: String(e.id), type, props: props ?? {}, from: String(a.id), to: String(b.id) })) };
    },

    /**
     * How many edges each node has: Map of id to [{ type, dir, count }], dir "out", "in" or "self" (which
     * the other two leave out).
     */
    async counts(nodes) {
      if (await worthScan(nodes.length, EDGES)) return countAll(nodes);
      const count = (dir) => nodes.map((n, i) => {
        const { match } = pattern(n, dir, null);
        return `${match} GROUP BY ?t RETURN ${i} AS ?i, ?t, COUNT(*) AS ?n`;
      });
      const result = new Map(nodes.map((n) => [n.id, []]));
      const read = async (dir) => { for (const [i, type, n] of await rowsOfAll(count(dir))) result.get(nodes[Number(i)].id).push({ type, dir, count: Number(n) }); };
      await read("self");
      await read("out");
      await read("in");
      for (const list of result.values()) {
        for (const self of list.filter((c) => c.dir === "self")) {
          for (const c of list) if (c.dir !== "self" && c.type === self.type) c.count -= self.count;
        }
      }
      for (const [id, list] of result) result.set(id, shared(list.filter((c) => c.count > 0).sort((a, b) => b.count - a.count)));
      return result;
    },

    /** Up to `limit` edges of a node, as { edge, node }; dir "out", "in" or "self", type optional. */
    async around(node, { dir, type = null, limit }) {
      const { match, name } = pattern(node, dir, type);
      if (dir === "self") {
        const found = await rows(`${match} RETURN ?e, ${name} AS ?t, PROPERTIES(?e) AS ?p LIMIT ${limit}`);
        return found.map(([e, t, props]) => ({ edge: { id: String(e.id), type: t, props: props ?? {}, from: node.id, to: node.id }, node }));
      }
      const found = await rows(`${match} RETURN ?e, ${name} AS ?type, ?b, LABELS(?b) AS ?l, PROPERTIES(?b) AS ?p, PROPERTIES(?e) AS ?own LIMIT ${limit}`);
      return found.map((row) => reached(node, dir, row));
    },

    /**
     * The next edges of many nodes. asks: [{ node, dir, type, limit, seen: Set of the edges not wanted, passed: how
     * many were read before, all of them in seen }]. A node's edges always come in the same order, so it goes on
     * from there. Resolves to one { found: [{ edge, node }], passed: how many more were read, ended: whether there
     * are no others } for each.
     */
    async aroundMany(asks) {
      if (await worthScan(asks.length, EDGES)) return aroundAll(asks);
      // Those in seen that were not read yet are still to come: room for them too
      const limits = asks.map((a) => a.limit + a.seen.size - a.passed);
      const lists = asks.map(() => []);
      const statements = asks.map(({ node, dir, type, passed }, i) => {
        const { match, name } = pattern(node, dir, type);
        const other = dir === "self" ? `${quote(node.id)} AS ?b, 0 AS ?l, 0 AS ?p` : "?b, LABELS(?b) AS ?l, PROPERTIES(?b) AS ?p";
        return `${match} RETURN ${i} AS ?i, ?e, ${name} AS ?type, ${other}, PROPERTIES(?e) AS ?own LIMIT ${limits[i]} OFFSET ${passed}`;
      });
      const closing = asks.length && `MATCH ${at(asks[0].node)}=[:x{0,0}]=>(?z) RETURN ${asks.length} AS ?i, ?z, 0 AS ?type, 0 AS ?b, 0 AS ?l, 0 AS ?p, 0 AS ?own`;
      for (const [i, ...row] of await rowsOfAll(statements, closing)) lists[Number(i)]?.push(row);
      return lists.map((list, i) => {
        const { node, dir, limit, seen } = asks[i];
        const found = [];
        let passed = 0;
        for (const row of list) {
          if (found.length >= limit) break;
          passed += 1;
          if (seen.has(String(row[0].id))) continue;
          found.push(dir === "self" ? { edge: { id: String(row[0].id), type: row[1], props: row[5] ?? {}, from: node.id, to: node.id }, node } : reached(node, dir, row));
        }
        return { found, passed, ended: passed === list.length && list.length < limits[i] };
      });
    },

    /** Every edge between two nodes, in both directions. */
    async betweenTwo(a, b) {
      const one = (s, t) => `MATCH ${at(s)}-[?e :?t]->${at(t)} RETURN ?e, ?t, PROPERTIES(?e) AS ?p, ${quote(s.id)} AS ?from, ${quote(t.id)} AS ?to`;
      return (await rowsOfAll(a === b ? [one(a, b)] : [one(a, b), one(b, a)])).map(record);
    },

    /** Every edge that joins two of these nodes. */
    async between(nodes) {
      if (await worthScan(nodes.length, EDGES)) {
        const inView = new Set(nodes.map((n) => n.id));
        const out = [];
        await scan(`${EDGES} RETURN ?e, ?t, PROPERTIES(?e) AS ?p, ?a, ?b`, (row) => { if (inView.has(String(row[3].id)) && inView.has(String(row[4].id))) out.push(record(row)); });
        return out;
      }
      const uncounted = nodes.filter((n) => !n.counts);
      if (uncounted.length) for (const [id, counts] of await source.counts(uncounted)) uncounted.find((n) => n.id === id).counts = counts;
      const total = (n, dir) => n.counts.reduce((sum, c) => sum + (c.dir === dir ? c.count : 0), 0);
      const here = new Set(nodes.map((n) => n.id));
      const ends = `RETURN ?e, ?t, PROPERTIES(?e) AS ?p`;
      const asked = [];
      const big = nodes.filter((n) => total(n, "out") > FEW);
      for (const n of nodes) {
        const out = total(n, "out");
        if (out && out <= FEW) asked.push(`MATCH ${at(n)}-[?e :?t]->(?b) ${ends}, ${quote(n.id)} AS ?from, ?b AS ?to`);
        if (total(n, "self")) asked.push(`MATCH ${at(n)}-[?e :?t]->${at(n)} ${ends}, ${quote(n.id)} AS ?from, ${quote(n.id)} AS ?to`);
        // From a node with very many edges: read this one's instead, or just the ones between the two
        if (!big.length || !total(n, "in")) continue;
        if (total(n, "in") <= FEW) asked.push(`MATCH (?a)-[?e :?t]->${at(n)} ${ends}, ?a AS ?from, ${quote(n.id)} AS ?to`);
        else for (const b of big) if (b !== n) asked.push(`MATCH ${at(b)}-[?e :?t]->${at(n)} ${ends}, ${quote(b.id)} AS ?from, ${quote(n.id)} AS ?to`);
      }
      const found = new Map();
      for (const row of await rowsOfAll(asked)) {
        const edge = record(row);
        if (here.has(edge.from) && here.has(edge.to)) found.set(edge.id, edge);
      }
      return [...found.values()];
    },
  };

  const idOf = (v) => (typeof v === "string" ? v : String(v.id));
  const record = ([e, type, props, from, to]) => ({ id: String(e.id), type, props: props ?? {}, from: idOf(from), to: idOf(to) });
  return source;
}
