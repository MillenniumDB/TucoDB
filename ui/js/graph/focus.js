// What stands out and what fades. Two ways: the pointer and the selection bring a few nodes and edges to the
// front (front.js) and the rest fades as one picture; the legend fades some of the graph itself (looks.js).

export const WAIT = 110;  // ms the pointer rests on a node before the others fade
const MOST = 2500;        // edges of a node that come to the front
const CALM = 20_000;      // nodes: with more, pointing at the legend doesn't fade the others

/** The edges that join the same nodes as an edge, itself too: how each one curves depends on them all. */
function siblings(e) {
  const from = e.s.all.length <= e.t.all.length ? e.s : e.t;
  return from.all.filter((x) => (x.s === e.s && x.t === e.t) || (x.s === e.t && x.t === e.s));
}

/**
 * What is at the front at time t: { nodes, edges, lights, of, fade }. nodes, edges: Map of each to { lit, hot }:
 * whether it stays when the rest fades, and how much it stands out. lights: the edges with a light. of: the
 * node it is about. held: a node that is being dragged, and stays at the front.
 */
export function frontOf(graph, t, held = null) {
  const h = held ? { node: held } : graph.hovered;
  const { selected } = graph;
  const front = { nodes: new Map(), edges: new Map(), lights: [], of: null, fade: false };
  const node = (n, hot = 0) => { if (!front.nodes.has(n) || hot) front.nodes.set(n, { lit: 1, hot }); };
  const edge = (e, hot) => {
    if (!front.edges.has(e)) for (const x of siblings(e)) front.edges.set(x, { lit: 0, hot: 0 });
    front.edges.set(e, { lit: 1, hot });
    node(e.s);
    node(e.t);
  };

  if (h?.node && !h.node.off) {
    node(h.node, 1);
    if (held || t - graph.hoveredAt >= WAIT) {
      front.of = h.node;
      front.fade = true;
      if (!h.spot) {
        for (const e of h.node.all.slice(0, MOST)) {
          front.edges.set(e, { lit: 1, hot: 0.4 });
          if (e.off) { if (!front.nodes.has(e.s)) front.nodes.set(e.s, { lit: 0, hot: 0 }); if (!front.nodes.has(e.t)) front.nodes.set(e.t, { lit: 0, hot: 0 }); continue; }
          node(e.s);
          node(e.t);
          front.lights.push(e);
        }
        node(h.node, 1);
      } else if (h.edge && !h.edge.off) {
        edge(h.edge, 1);
        node(h.node, 1);
      }
    }
  } else if (h?.edge && !h.edge.off) {
    edge(h.edge, 1);
    front.fade = !!h.spot;
    if (!h.spot) front.lights.push(h.edge);
  }
  if (selected?.node) node(selected.node);
  if (selected?.edge) edge(selected.edge, 1);
  return front;
}

/** What the legend leaves lit: { node(n), edge(e) }, or null if it is everything. */
export function litByLegend(graph) {
  const { hovered: h, ticks } = graph;
  const calm = graph.nodes.length > CALM;
  if (h?.type != null && ticks.type(h.type) && !calm) return { node: (n) => n.links.some((e) => e.type === h.type), edge: (e) => e.type === h.type };
  if (h?.label != null && !calm) {
    const has = (n) => (h.label ? n.labels.includes(h.label) : !n.labels.length);
    return { node: has, edge: (e) => has(e.s) && has(e.t) };
  }
  if (ticks.allLabels() && ticks.allTypes()) return null;
  return { node: ticks.node, edge: (e) => ticks.type(e.type) && ticks.node(e.s) && ticks.node(e.t) };
}
