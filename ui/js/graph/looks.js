// Keeps sigma's copy of the graph like ours: the same nodes and edges, and how each looks. What it looks like
// changes only when the graph or the legend does; the pointer and the selection are for the front (front.js).
//
// A node or edge has look: { dim, show }, from 0 to 1: how faded it is, and how much of it has appeared. They
// go smoothly to where they should be, a step each frame; in a large graph, at once.

import { fade, slices, solid, typeColor } from "./colors.js";
import { litByLegend } from "./focus.js";

/** How much what is not looked at fades. */
export const DIM = 0.78;
const MANY = 600;    // changes from which sigma is told once and not for each
const WHOLE = 10_000; // and from which it gets a new graph

/** The radius of a node at 100%: a little more with more edges. */
export const radius = (n) => Math.min(8 + Math.sqrt(n.weight ?? 0) * 1.15, 15);

/** What sigma draws for a node. ink: how much of its color it has; hot: how much it stands out; rim: whether
    it has one, of the background, that tells it apart from what is under it. */
export function nodeLook(db, n, ink, hot = 0, rim = true) {
  const colors = slices(db, n).map((c) => solid(c, ink));
  const c = (i) => colors[Math.min(i, colors.length - 1)];
  const v = (i) => (i < colors.length ? 1 : 0);
  return {
    size: (radius(n) + 1.4) * (0.4 + 0.6 * n.look.show) * (1 + 0.18 * hot), off: !!n.off, rim: rim ? solid("var(--code-bg)") : fade("var(--code-bg)", 0), hollow: fade("var(--code-bg)", 0),
    c1: c(0), c2: c(1), c3: c(2), c4: c(3), v1: v(0), v2: v(1), v3: v(2), v4: v(3),
  };
}

export const edgeLook = (db, e, ink, hot = 0) => ({ size: 2.3 + 2.7 * hot, color: solid(typeColor(db, e.type), ink * (0.86 + 0.14 * hot)), off: !!e.off });

export function createLooks({ graph, sigma, getDb }) {
  let drawn = sigma.getGraph();
  const moving = new Set(); // still on their way to their look
  const inkOf = ({ look }) => (1 - look.dim) * look.show;
  const nodeAttributes = (n) => { n.look.drawn = stamp(n); return nodeLook(getDb(), n, inkOf(n), 0, !graph.large); }; // from far, rims would cover tiny nodes
  const edgeAttributes = (e) => { e.look.drawn = stamp(e); return edgeLook(getDb(), e, inkOf(e)); };
  const isNode = (x) => !!x.near;

  /** How faded each should be now. */
  function aim() {
    const lit = litByLegend(graph);
    return (x) => (lit && !(isNode(x) ? lit.node(x) : lit.edge(x)) ? DIM : 0);
  }
  const step = (from, to, q) => (Math.abs(to - from) < 0.012 ? to : from + (to - from) * q);

  /** In a large graph, go at once to how faded each should be. */
  function snap() {
    const to = aim();
    const go = (x) => { if (x.look) { x.look.dim = to(x); x.look.show = 1; } };
    graph.nodes.forEach(go);
    graph.edges.forEach(go);
  }
  /** What sigma has of a node or edge, in short; whether that is not how it looks now. */
  const stamp = (x) => `${graph.large} ${x.look.dim} ${x.look.show} ${x.off} ${x.weight}`;
  const isOld = (x) => x.look.drawn !== stamp(x);

  function write(nodes, edges) {
    put(nodes, nodeAttributes, drawn.mergeNodeAttributes, drawn.updateEachNodeAttributes);
    put(edges, edgeAttributes, drawn.mergeEdgeAttributes, drawn.updateEachEdgeAttributes);
  }
  function put(list, attributesOf, one, all) {
    if (!list.length) return;
    if (list.length < MANY) {
      for (const x of list) one.call(drawn, x.id, attributesOf(x));
      return;
    }
    const changed = new Map(list.map((x) => [x.id, x]));
    all.call(drawn, (id, old) => (changed.has(id) ? { ...old, ...attributesOf(changed.get(id)) } : old));
  }

  /** Leave out of moving what is gone. */
  function forget() {
    for (const x of moving) if (isNode(x) ? !drawn.hasNode(x.id) : !drawn.hasEdge(x.id)) moving.delete(x);
  }

  /** Whether so much changed that it is faster to start over. */
  function enough() {
    snap();
    let count = Math.abs(drawn.order - graph.nodes.length) + Math.abs(drawn.size - graph.edges.size);
    const check = (x) => { if (!x.look || isOld(x)) count += 1; };
    graph.nodes.forEach(check);
    graph.edges.forEach(check);
    return count > WHOLE;
  }

  /** Put everything in a new graph, that sigma reads once and not one by one. */
  function whole() {
    const to = aim();
    drawn = new drawn.constructor();
    moving.clear();
    for (const n of graph.nodes) {
      n.look = { dim: to(n), show: 1 };
      drawn.addNode(n.id, { x: n.x, y: -n.y, ...nodeAttributes(n) });
    }
    for (const e of graph.edges.values()) {
      e.look = { dim: to(e), show: 1 };
      drawn.addDirectedEdgeWithKey(e.id, e.from, e.to, { flow: 0, ...edgeAttributes(e) });
    }
    sigma.setGraph(drawn);
  }

  const looks = {
    /** Take in the nodes and edges that came, and out those that left. */
    sync() {
      if (graph.large && enough()) { whole(); return; }
      const to = aim();
      const here = new Set(graph.nodes.map((n) => n.id));
      if (!here.size) drawn.clear();
      for (const id of drawn.edges()) if (!graph.edges.has(id)) drawn.dropEdge(id);
      for (const id of drawn.nodes()) if (!here.has(id)) drawn.dropNode(id);
      const { large } = graph;
      const show = large ? 1 : 0;
      if (large) snap();
      const [nodes, edges] = [graph.nodes.filter((n) => drawn.hasNode(n.id)), [...graph.edges.values()].filter((e) => drawn.hasEdge(e.id))];
      const isNew = nodes.length < graph.nodes.length || edges.length < graph.edges.size;
      if (nodes.length) write(...(large ? [nodes.filter(isOld), edges.filter(isOld)] : [nodes, edges]));
      for (const n of graph.nodes) {
        n.look ??= { dim: to(n), show };
        if (!drawn.hasNode(n.id)) drawn.addNode(n.id, { x: n.x, y: -n.y, ...nodeAttributes(n) });
      }
      for (const e of graph.edges.values()) {
        e.look ??= { dim: to(e), show };
        if (!drawn.hasEdge(e.id)) drawn.addDirectedEdgeWithKey(e.id, e.from, e.to, { flow: 0, ...edgeAttributes(e) });
      }
      if (isNew) sigma.refresh(); // it can't be told about changes in what it has not seen
      forget();
      looks.turn();
    },
    /** Write every look again: the colors or the sizes changed. */
    redraw() {
      if (graph.large) { whole(); return; }
      write(graph.nodes, [...graph.edges.values()]);
      looks.turn();
    },
    /** What the legend says changed: start going there. */
    turn() {
      const to = aim();
      const check = (x) => { if (x.look.dim !== to(x) || x.look.show !== 1) moving.add(x); };
      graph.nodes.forEach(check);
      graph.edges.forEach(check);
    },
    /** One frame, of dt ms. Returns whether something changed. */
    step(dt) {
      if (!moving.size) return false;
      const to = aim();
      const q = graph.large ? 1 : 1 - Math.exp(-dt / 85);
      const [nodes, edges] = [[], []];
      for (const x of moving) {
        (isNode(x) ? nodes : edges).push(x);
        const { look } = x;
        const dim = to(x);
        look.dim = step(look.dim, dim, q);
        look.show = step(look.show, 1, q);
        if (look.dim === dim && look.show === 1) moving.delete(x);
      }
      write(nodes, edges);
      return true;
    },
    /** Copy where these nodes are; all of them, if there are many. */
    place(nodes) {
      if (nodes.length < MANY) for (const n of nodes) drawn.mergeNodeAttributes(n.id, { x: n.x, y: -n.y });
      else {
        const at = new Map(nodes.map((n) => [n.id, n]));
        drawn.updateEachNodeAttributes((id, old) => { const n = at.get(id); return n ? { ...old, x: n.x, y: -n.y } : old; }, { attributes: ["x", "y"] });
      }
    },
  };
  return looks;
}
