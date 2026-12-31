// Bringing more of the database into view: the edges around a node or around all of them, and those between the
// nodes in view.

import { plural } from "../format.js";

const num = (n) => n.toLocaleString("en-US");
const FIRST = 5000;  // edges added at first
const NEXT = 20_000; // and each time it goes on
const STEP = 60;  // edges of the node itself when it is expanded two steps

/** How many each can take at most, so that together they take `total`: what one doesn't need goes to the others. */
function shareOf(wants, total) {
  let left = total;
  const sorted = [...wants].sort((a, b) => a - b);
  for (let i = 0; i < sorted.length; i++) {
    const share = Math.ceil(left / (sorted.length - i));
    if (sorted[i] > share) return share;
    left -= sorted[i];
  }
  return Infinity;
}

/** Give a graph (graph.js) its ways to expand. reads(fn): runs what reads the database, and shows its errors. */
export function addExpanding(graph, { reads }) {
  const { source } = graph;

  /** What is around a node and not in view yet: up to `limit` edges, of one type and direction or of any. */
  async function beyond(node, { type = null, dir = null, limit = FIRST } = {}) {
    node.counts ??= (await source.counts([node])).get(node.id);
    const groups = node.counts.filter((c) => (type == null || c.type === type) && (dir == null || c.dir === dir));
    const out = [];
    for (const d of ["out", "in", "self"]) {
      if (out.length >= limit || !groups.some((c) => c.dir === d)) continue;
      // The ones in view come too: ask for enough to have `limit` others
      const have = node.all.filter((e) => type == null || e.type === type).length;
      const found = await source.around(node, { dir: d, type, limit: limit + have });
      for (const x of found) {
        // A loop is found in every direction, and counts only as "self"
        if ((x.edge.from === x.edge.to) !== (d === "self") || graph.edges.has(x.edge.id)) continue;
        if (out.length < limit) out.push(x);
      }
    }
    return out;
  }

  const wayOf = (e, node) => (e.from === e.to ? "self" : e.from === node.id ? "out" : "in");
  const asRecords = (list) => ({ nodes: list.map((x) => x.node), edges: list.map((x) => x.edge) });

  /** How many edges of a node are not in view, of one type or direction or of any. */
  graph.left = (node, { type = null, dir = null } = {}) => {
    const fits = (t, d) => (type == null || t === type) && (dir == null || d === dir);
    const all = (node.counts ?? []).reduce((sum, c) => sum + (fits(c.type, c.dir) ? c.count : 0), 0);
    return Math.max(0, all - node.all.filter((e) => fits(e.type, wayOf(e, node))).length);
  };

  // ---------- An expansion: it can go on, always from the nodes it started from ----------
  //
  // graph.run, while there is more to add: { added, left, next }: edges added, still to add, and to add next time (0 if
  // no more fit). Inside: nodes it started from; asks: [{ node, type, dir, count, seen: Set of edges, passed }], one for
  // each kind of edge of each node (source.aroundMany).

  graph.run = null;
  graph.endRun = () => {
    graph.run = null;
    graph.unsuggest("run");
  };
  /** Offer to go on with it, if there is more. */
  function setRun(run) {
    if (!run) { graph.endRun(); return; }
    graph.run = run;
    graph.suggest({
      key: "run",
      read: () => (!run.nodes.some((n) => graph.node(n.id) === n) ? null : run.next ? { text: `${num(run.added)} of ${num(run.added + run.left)} edges added`, label: `Show ${num(run.next)} more` }
        : { text: `The view is full: ${plural(run.left, "edge")} left out` }),
      act: graph.expandMore,
      close: graph.endRun,
    });
  }

  async function begin(nodes, { type = null, dir = null } = {}) {
    await graph.count(nodes);
    const asks = nodes.flatMap((node) => node.counts.filter((c) => (type == null || c.type === type) && (dir == null || c.dir === dir))
      .map((c) => ({ node, type: c.type, dir: c.dir, count: c.count, seen: new Set(), passed: 0 })));
    return { nodes, only: { type, dir }, asks, version: source.version(), added: 0, left: 0, next: 0 };
  }

  /** See what is left: what came into view in another way is done too, and nodes that are gone don't count. */
  function measure(run) {
    const byKey = new Map(run.asks.map((a) => [`${a.node.id} ${a.dir} ${a.type}`, a]));
    for (const node of run.nodes) for (const e of node.all) byKey.get(`${node.id} ${wayOf(e, node)} ${e.type}`)?.seen.add(e.id);
    run.left = 0;
    for (const a of run.asks) {
      a.left = graph.node(a.node.id) === a.node ? Math.max(0, a.count - a.seen.size) : 0;
      run.left += a.left;
    }
    const room = graph.room();
    run.next = Math.max(0, Math.min(run.left, NEXT, room.nodes, room.edges));
  }

  async function advance(run, limit) {
    if (source.version() !== run.version) {
      // The database changed, and with it the order of its edges: from the start, leaving out what is in view
      for (const n of run.nodes) n.counts = null;
      run = { ...await begin(run.nodes.filter((n) => graph.node(n.id) === n), run.only), added: run.added };
    }
    measure(run);
    let room = Math.min(limit, run.next);
    const share = shareOf(run.asks.map((a) => a.left), room);
    const asks = [];
    for (const a of run.asks) {
      const take = Math.min(a.left, share, room);
      room -= take;
      if (take) asks.push({ ...a, limit: take, of: a });
    }
    const results = asks.length ? await source.aroundMany(asks) : [];
    const records = [];
    results.forEach(({ found, passed, ended }, i) => {
      const { of } = asks[i];
      for (const x of found) { of.seen.add(x.edge.id); records.push(x); }
      of.passed += passed;
      if (ended) of.count = of.seen.size;
    });
    run.added += graph.add(asRecords(records), { from: run.nodes.length === 1 ? run.nodes[0] : null }).edges;
    measure(run);
    return run.left ? run : null;
  }

  let latest = 0;
  /** Work on an expansion; if another one starts meanwhile, that one stays. */
  const work = (fn) => reads(async () => {
    const mine = ++latest;
    const run = await fn();
    if (mine === latest) setRun(run);
  });
  const start = (nodes, some) => {
    graph.endRun();
    return work(async () => advance(await begin(nodes, some), FIRST));
  };

  /** Add the edges of a node, and the nodes they lead to. some: { type, dir } to add only those. */
  graph.expand = (node, some) => start([node], some);
  /** The same from every node in view, of one type or of any. What is added at first is shared between them. */
  graph.expandAll = (type = null) => start([...graph.nodes], { type });
  /** Go on with the last expansion. */
  graph.expandMore = () => { const { run } = graph; if (run?.next) return work(() => advance(run, NEXT)); };

  /** Edges not in view around all nodes: [[type, how many at most]], most first. One between two of them may count twice. */
  graph.beyondAll = () => {
    const left = new Map();
    for (const n of graph.nodes) for (const c of n.counts ?? []) left.set(c.type, (left.get(c.type) ?? 0) + c.count);
    for (const e of graph.edges.values()) left.set(e.type, (left.get(e.type) ?? 0) - (e.s === e.t || !e.s.counts || !e.t.counts ? 1 : 2));
    return [...left].filter(([, count]) => count > 0).sort((a, b) => b[1] - a[1]);
  };

  /** Add a node's edges and those of its neighbors. */
  graph.expandTwice = (node) => reads(async () => {
    const first = await beyond(node, { limit: STEP });
    const next = [...new Map([...node.near, ...first.map((x) => x.node)].map((n) => [n.id, n])).values()].slice(0, 40);
    const counts = await source.counts(next);
    const each = Math.max(2, Math.floor((STEP * 4) / Math.max(1, next.length)));
    const all = [...first];
    for (const n of next) all.push(...await beyond({ all: [], ...n, counts: counts.get(n.id) }, { limit: each }));
    if (graph.node(node.id)) graph.add(asRecords(all), { from: node });
  });

  /** Add every edge between the nodes in view. Resolves to how many there were, or null if it failed. */
  graph.join = () => reads(async () => {
    return graph.add({ edges: await source.between(graph.nodes) }).edges;
  });
}
