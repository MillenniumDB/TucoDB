// Where nodes are and where they go. The places are found in a worker (layout/), so the page never waits for them;
// when they are ready everything goes there at once, gliding if the graph is not too large.

import { arrange, arrangeApart } from "./layout/arrange.js";

const ROUGH = 1000;  // nodes: more, when they are the first ones, are shown in rough places meanwhile
const FEW = 150;     // new nodes on their own: these get their place at once
const GLIDE = 4000;  // nodes and edges: with more, moving all of them on every frame is too slow

/** A graph as layout/arrange.js wants it. */
function problem(nodes, isKnown, placeOf) {
  const at = new Map(nodes.map((n, i) => [n, i]));
  const pairs = [];
  for (const [n, i] of at) for (const m of n.near) if (at.get(m) > i) pairs.push(i, at.get(m));
  return {
    count: nodes.length,
    pairs: Int32Array.from(pairs),
    x: Float64Array.from(nodes, (n) => placeOf(n)[0]),
    y: Float64Array.from(nodes, (n) => placeOf(n)[1]),
    known: isKnown && Uint8Array.from(nodes, (n) => (isKnown(n) ? 1 : 0)),
  };
}

/** Give a graph (graph.js) its ways to place nodes. */
export function addPlacing(graph, { tell, onError }) {
  let worker = null;
  let running = null; // { nodes, all, what }
  let ready = null;   // what to do with places that came during a drag
  let dragging = false;
  const loose = new Set(); // new nodes without a place of their own yet

  function stop() {
    if (running) { worker.terminate(); worker = null; }
    running = null;
    ready = null;
  }

  function open() {
    if (worker) return;
    worker = new Worker(new URL("./layout/worker.js", import.meta.url), { type: "module" });
    worker.onmessage = ({ data }) => {
      const { nodes, what } = running;
      running = null;
      ready = () => move(nodes, data, what);
      if (!dragging) settle();
      tell("placing");
    };
    worker.onerror = (e) => {
      e.preventDefault();
      stop();
      tell("placing");
      onError(new Error(`The nodes can't be arranged${e.message ? `: ${e.message}` : ""}`));
    };
  }

  function settle() {
    const go = ready;
    ready = null;
    go?.();
  }

  function move(nodes, { x, y }, what) {
    const to = new Map();
    nodes.forEach((n, i) => { if (graph.node(n.id) === n) to.set(n, [x[i], y[i]]); });
    loose.clear();
    if (graph.nodes.length + graph.edges.size <= GLIDE) {
      graph.motion = { t: performance.now(), ms: 700, to, from: new Map([...to.keys()].map((n) => [n, [n.x, n.y]])) };
    } else {
      graph.motion = null;
      for (const [n, place] of to) [n.x, n.y] = place;
      tell("moved");
    }
    tell(what);
  }

  /** Find places: for everything, or only for the new nodes, with the others about where they are. */
  function find(all) {
    all ||= !!running?.all; // it was arranging everything: that is still to be done
    stop();
    const nodes = graph.nodes.filter((n) => !n.off);
    if (!nodes.length) return;
    open();
    running = { nodes, all, what: all ? "arranged" : "placed" };
    const data = problem(nodes, all ? null : (n) => !loose.has(n), graph.placeOf);
    worker.postMessage(data, [data.pairs.buffer, data.x.buffer, data.y.buffer]);
    tell("placing");
  }

  /** New nodes that nothing joins to the others appear where they stay. */
  function putApart() {
    const nodes = graph.nodes.filter((n) => !n.off);
    const data = problem(nodes, (n) => !loose.has(n), graph.placeOf);
    for (const i of arrangeApart(data, FEW)) {
      [nodes[i].x, nodes[i].y] = [data.x[i], data.y[i]];
      loose.delete(nodes[i]);
    }
  }

  /** Whether places are being found. */
  Object.defineProperty(graph, "placing", { get: () => !!running });
  /** Where a node is, or will be. */
  graph.placeOf = (n) => graph.motion?.to.get(n) ?? [n.x, n.y];
  graph.arrange = () => { if (graph.nodes.length) find(true); };
  /** Nothing gets a new place while a node is dragged: it would go from under the pointer. */
  graph.hold = (on) => {
    dragging = on;
    if (!on) settle();
  };
  graph.stopPlacing = () => {
    stop();
    loose.clear();
    worker?.terminate();
    worker = null;
  };

  return {
    /** Call when new nodes are there and joined, before anything is drawn. alone: there are no others. */
    first(added, alone) {
      for (const n of added) loose.add(n);
      if (!alone && !running) putApart();
      if (!alone || graph.nodes.length <= ROUGH) return;
      const data = problem(graph.nodes, null, graph.placeOf);
      arrange({ ...data, rough: true });
      graph.nodes.forEach((n, i) => { [n.x, n.y] = [data.x[i], data.y[i]]; });
    },
    /** Then, find a place for those that don't have one yet. */
    added(alone) {
      if (alone || loose.size) find(alone);
      else setTimeout(() => tell("placed")); // once whoever added them is done
    },
  };
}

/** Where new nodes start: fanned out from the node they come from, or else to the right of everything. */
export function startAt(count, from, nodes) {
  if (from) {
    let x = 0;
    let y = 0;
    for (const m of from.near) { x += m.x - from.x; y += m.y - from.y; }
    const middle = x || y ? Math.atan2(-y, -x) : 0; // away from its neighbors
    const step = Math.min(0.7, 5.6 / count);
    return Array.from({ length: count }, (_, i) => {
      const a = middle + (i - (count - 1) / 2) * step;
      return [from.x + Math.cos(a) * 30, from.y + Math.sin(a) * 30];
    });
  }
  const cx = nodes.length ? nodes.reduce((most, n) => Math.max(most, n.x), -Infinity) + 190 : 0;
  const cy = nodes.length ? nodes.reduce((sum, n) => sum + n.y, 0) / nodes.length : 0;
  return Array.from({ length: count }, (_, i) => {
    const r = 34 * Math.sqrt(i + 0.3);
    return [cx + Math.cos(i * 2.4) * r, cy + Math.sin(i * 2.4) * r];
  });
}
