// The graph of one tab: which nodes and edges are in view, where they are, what is selected, and every way
// to change that. The parts around it (stage, legend, card, toolbar) read it and call it, and redraw when it
// says so; none of them knows the others.
//
//   graph.on(fn)     fn(what): "graph" (nodes, edges or what is ticked), "counts" (how many edges nodes have),
//                    "names", "select", "hover", "reading" (it started or ended), "placing" (the same, finding
//                    places), "placed" (new nodes have places), "arranged" (all do) or "moved" (they are there,
//                    without gliding), or "suggest" (suggestions.js). Returns an unsubscribe function
//   graph.nodes      node records (source.js) with x, y; off: hidden from the legend; near: the nodes joined
//                    to it; counts: [{ type, dir, count }], null until read; weight: its edges, for its size
//   graph.edges      Map of id to edge records, with s and t, their nodes
//   graph.links      the edges that are not hidden
//   graph.motion     where nodes are going: { t, ms, to: Map of node to [x, y], from }

import { addCounting, COUNTED } from "./counting.js";
import { addExpanding } from "./expand.js";
import { createNames } from "./names.js";
import { addPlacing, startAt } from "./places.js";
import { addSuggesting } from "./suggestions.js";
import { createTicks } from "./ticks.js";

/** Nodes and edges in view at once: more take too long to read. */
export const MAX_NODES = 100_000;
export const MAX_EDGES = 250_000;
/** With more nodes and edges than this, what is drawn for all of them changes as little as possible. */
const LARGE = 8000;

export function createGraph({ source, ref, onError }) {
  const listeners = new Set();
  const byId = new Map();
  const ticks = createTicks();
  const names = createNames(ref);
  let reading = 0;

  const graph = {
    nodes: [],
    edges: new Map(),
    links: [],
    ticks,
    names,
    source,
    selected: null, // { node } or { edge }
    hovered: null,  // the same, with spot: true if it is pointed at from a list and not on the graph
    selectedAt: 0,
    hoveredAt: 0,
    motion: null,
    on(fn) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    node: (id) => byId.get(id) ?? null,
    /** How many more fit. */
    room: () => ({ nodes: MAX_NODES - graph.nodes.length, edges: MAX_EDGES - graph.edges.size }),
    get reading() { return reading > 0; },
    get large() { return graph.nodes.length + graph.edges.size > LARGE; },
  };

  const tell = (what, detail) => { for (const fn of [...listeners]) fn(what, detail); };

  /** Run something that reads the database; errors are shown, and give null. */
  async function reads(fn) {
    reading += 1;
    tell("reading");
    try {
      return await fn();
    } catch (err) {
      onError(err);
      return null;
    } finally {
      reading -= 1;
      tell("reading");
    }
  }

  // ---------- What follows from the nodes, the edges and the ticks ----------

  function relink() {
    for (const n of graph.nodes) {
      n.off = ticks.hides.node && !ticks.node(n);
      n.near = new Set();
      n.links = [];
    }
    graph.links = [];
    for (const e of graph.edges.values()) {
      e.off = e.s.off || e.t.off || (ticks.hides.edge && !ticks.type(e.type));
      if (e.off) continue;
      graph.links.push(e);
      e.s.links.push(e);
      if (e.t !== e.s) {
        e.t.links.push(e);
        e.s.near.add(e.t);
        e.t.near.add(e.s);
      }
    }
  }

  /** In a large graph, only edges in view count: sizes that change later would have it all drawn again. */
  function weigh() {
    const few = graph.nodes.length <= COUNTED && !graph.large;
    for (const n of graph.nodes) n.weight = Math.max(n.all.length, !few || !n.counts ? 0 : n.counts.reduce((sum, c) => sum + c.count, 0));
  }

  const stillThere = (x) => x && (x.node ? byId.has(x.node.id) && !x.node.off : graph.edges.has(x.edge.id) && !x.edge.off);

  function changed() {
    ticks.keep(graph.labels().map(([l]) => l), graph.types().map(([t]) => t));
    relink();
    weigh();
    graph.hovered = null;
    if (graph.selected && !stillThere(graph.selected)) graph.selected = null;
    tell("graph");
  }

  // ---------- Counts for the legend ----------

  const tally = (values) => {
    const m = new Map();
    for (const v of values) m.set(v, (m.get(v) ?? 0) + 1);
    return [...m].sort((a, b) => (a[0] === "") - (b[0] === "") || b[1] - a[1]);
  };
  /** [[label, nodes with it]], most first; "" is the nodes without any. */
  graph.labels = () => tally(graph.nodes.flatMap((n) => (n.labels.length ? n.labels : [""])));
  graph.types = () => tally([...graph.edges.values()].map((e) => e.type));

  // ---------- Adding ----------

  /**
   * Add node and edge records; an edge whose nodes are not there is left out. from: the node they come out of.
   * Nothing moves unless there are new nodes. Returns how many nodes and edges are new.
   */
  graph.add = ({ nodes = [], edges = [] }, { from = null } = {}) => {
    const fresh = [...new Map(nodes.filter((n) => !byId.has(n.id)).map((n) => [n.id, n])).values()];
    const room = Math.max(0, MAX_NODES - graph.nodes.length);
    if (fresh.length > room) onError(new Error(`Only ${MAX_NODES.toLocaleString("en-US")} nodes fit in view: some were left out`));
    const known = new Set(graph.nodes);
    const origins = from ? new Map() : originsOf(edges, fresh);
    const start = startAt(Math.min(fresh.length, room), from, graph.nodes);
    const added = start.map((place, i) => {
      const [x, y] = origins.get(fresh[i].id) ?? place;
      const n = { ...fresh[i], x, y, off: false, near: new Set(), links: [], all: [], counts: null };
      byId.set(n.id, n);
      graph.nodes.push(n);
      return n;
    });
    let joined = 0;
    let crowded = false;
    for (const e of edges) {
      const s = byId.get(e.from);
      const t = byId.get(e.to);
      if (!s || !t || graph.edges.has(e.id)) continue;
      if (graph.edges.size >= MAX_EDGES) { crowded = true; continue; }
      const edge = { ...e, s, t };
      graph.edges.set(e.id, edge);
      s.all.push(edge);
      if (t !== s) t.all.push(edge);
      joined += 1;
    }
    if (crowded) onError(new Error(`Only ${MAX_EDGES.toLocaleString("en-US")} edges fit in view: some were left out`));
    if (!added.length && !joined) return { nodes: 0, edges: 0 };
    if (added.length) { relink(); placing.first(added, !known.size); } // before anything is drawn
    changed();
    if (added.length) {
      placing.added(!known.size);
      // On its own time: nothing waits for it
      if (graph.nodes.length <= COUNTED) graph.count(added).catch(onError);
      else graph.countLater();
    }
    return { nodes: added.length, edges: joined };
  };

  /** New nodes joined to one in view start next to it: Map of id to [x, y]. */
  function originsOf(edges, fresh) {
    const isNew = new Set(fresh.map((n) => n.id));
    const places = new Map();
    let i = 0;
    for (const { from, to } of edges) {
      const [id, other] = isNew.has(from) ? [from, byId.get(to)] : [to, byId.get(from)];
      if (!other || !isNew.has(id) || places.has(id)) continue;
      const a = i++ * 2.4;
      places.set(id, [other.x + Math.cos(a) * 40, other.y + Math.sin(a) * 40]);
    }
    return places;
  }

  addCounting(graph, { source, tell, onError, onCounted: weigh });
  addSuggesting(graph, { tell });
  addExpanding(graph, { reads });
  const placing = addPlacing(graph, { tell, onError });
  graph.reads = reads;

  // ---------- Removing (from view: the database doesn't change) ----------

  function removeNodes(gone) {
    if (!gone.size) return;
    graph.nodes = graph.nodes.filter((n) => !gone.has(n));
    for (const n of gone) byId.delete(n.id);
    removeEdges((e) => gone.has(e.s) || gone.has(e.t));
  }

  function removeEdges(test) {
    for (const [id, e] of graph.edges) if (test(e)) graph.edges.delete(id);
    for (const n of graph.nodes) n.all = n.all.filter((e) => graph.edges.has(e.id));
    changed();
  }

  graph.removeNode = (n) => removeNodes(new Set([n]));
  graph.removeNodes = (list) => removeNodes(new Set(list));
  /** The edges of a node, of one type or direction ("out", "in", "self") or of any. */
  graph.removeAround = (node, { type = null, dir = null } = {}) => removeEdges((e) => (e.s === node || e.t === node) && (type == null || e.type === type)
    && (dir == null || dir === (e.s === e.t ? "self" : e.s === node ? "out" : "in")));
  graph.removeEdge = (edge) => removeEdges((e) => e === edge);
  graph.keepNear = (node) => removeNodes(new Set(graph.nodes.filter((n) => n !== node && !node.near.has(n))));

  /** The nodes that no edge in view reaches, hidden edges included. */
  graph.unconnected = () => graph.nodes.filter((n) => !n.all.length);
  graph.removeUnconnected = () => removeNodes(new Set(graph.unconnected()));
  /** "" is having no label. */
  graph.removeLabel = (label) => removeNodes(new Set(graph.nodes.filter((n) => (label ? n.labels.includes(label) : !n.labels.length))));
  graph.removeType = (type) => removeEdges((e) => e.type === type);

  graph.clear = () => {
    graph.nodes = [];
    graph.edges.clear();
    byId.clear();
    ticks.clear();
    graph.motion = null;
    graph.stopPlacing();
    graph.endRun();
    changed();
  };

  // ---------- The rest ----------

  graph.select = (x) => {
    const same = x && graph.selected && x.node === graph.selected.node && x.edge === graph.selected.edge;
    if (!same) graph.selectedAt = performance.now();
    graph.selected = x;
    tell("select");
  };

  graph.hover = (x) => {
    const was = graph.hovered;
    if (x?.node === was?.node && x?.edge === was?.edge && !!x?.spot === !!was?.spot && x?.label === was?.label && x?.type === was?.type) return;
    graph.hovered = x;
    graph.hoveredAt = performance.now();
    tell("hover");
  };

  /** Call after changing graph.ticks. */
  graph.ticked = changed;
  /** Call after changing graph.names. */
  graph.renamed = () => tell("names");

  /** What is in it, to open it again: records without places. */
  graph.contents = () => ({
    nodes: graph.nodes.map(({ id, ref: r, name, labels, props }) => ({ id, ref: r, name, labels, props })),
    edges: [...graph.edges.values()].map(({ id, type, props, from, to }) => ({ id, type, props, from, to })),
  });

  return graph;
}
