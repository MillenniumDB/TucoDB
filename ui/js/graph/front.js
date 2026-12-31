// The front: a second, small sigma over the graph, with only what stands out. The graph itself fades as one
// picture and nothing in it changes, so pointing at a node takes the same work in a graph of any size.

import { DIM, edgeLook, nodeLook } from "./looks.js";
import { createRenderer } from "./renderer.js";

const SPEED = 85; // ms: how fast looks change
const step = (from, to, q) => (Math.abs(to - from) < 0.012 ? to : from + (to - from) * q);
const GONE = { lit: 0, hot: 0 };

/** back: the sigma of the graph, whose camera it follows; picture: its element, that fades. */
export function createFront({ lib, box, back, picture, graph, getDb }) {
  const { sigma, drawn } = createRenderer(lib, box);
  const looks = new Map(); // node or edge at the front -> { lit, hot }, on their way
  let want = { nodes: new Map(), edges: new Map(), fade: false };
  let fade = 0;
  let settled = true;

  const camera = back.getCamera();
  const follow = () => sigma.getCamera().setState(camera.getState());
  camera.on("updated", follow);
  follow();

  const isNode = (x) => !!x.near;
  const goalOf = (x) => (isNode(x) ? want.nodes : want.edges).get(x) ?? GONE;
  /** How much of its color something has: as in the picture when it is not lit, so it comes and goes unseen. */
  function inkOf(x) {
    const { dim, show } = x.look;
    const under = (1 - dim) * show * (1 - DIM * fade);
    return under + (show - under) * (looks.get(x)?.lit ?? 0);
  }

  function write(x) {
    const { hot } = looks.get(x);
    if (isNode(x)) drawn.mergeNodeAttributes(x.id, nodeLook(getDb(), x, inkOf(x), hot));
    else drawn.mergeEdgeAttributes(x.id, edgeLook(getDb(), x, inkOf(x), hot));
  }

  function bring(n) {
    if (looks.has(n)) return;
    looks.set(n, { ...GONE });
    drawn.addNode(n.id, { x: n.x, y: -n.y, ...nodeLook(getDb(), n, inkOf(n), 0) });
  }

  function dropIf(test) {
    for (const x of looks.keys()) {
      if (isNode(x) || !test(x)) continue;
      drawn.dropEdge(x.id);
      looks.delete(x);
    }
    for (const x of looks.keys()) {
      if (!isNode(x) || !test(x) || drawn.degree(x.id)) continue;
      drawn.dropNode(x.id);
      looks.delete(x);
    }
  }

  return {
    sigma,
    drawn,
    inkOf,
    /** Go there: what frontOf() (focus.js) gives. */
    aim(next) {
      want = next;
      for (const e of want.edges.keys()) {
        bring(e.s);
        bring(e.t);
        if (looks.has(e)) continue;
        looks.set(e, { ...GONE });
        drawn.addDirectedEdgeWithKey(e.id, e.from, e.to, { flow: 0, ...edgeLook(getDb(), e, inkOf(e), 0) });
      }
      for (const n of want.nodes.keys()) bring(n);
      settled = false;
    },
    /** One frame, of dt ms. Returns whether something changed. */
    step(dt) {
      if (settled) return false;
      const q = 1 - Math.exp(-dt / SPEED);
      fade = step(fade, want.fade ? 1 : 0, q);
      settled = fade === (want.fade ? 1 : 0);
      for (const [x, look] of looks) {
        const goal = goalOf(x);
        look.lit = step(look.lit, goal.lit, q);
        look.hot = step(look.hot, goal.hot, q);
        if (look.lit !== goal.lit || look.hot !== goal.hot) settled = false;
        write(x);
      }
      picture.style.opacity = 1 - DIM * fade;
      dropIf((x) => !(isNode(x) ? want.nodes : want.edges).has(x) && !looks.get(x).lit && !looks.get(x).hot);
      return true;
    },
    /** Copy where these nodes are. */
    place(nodes) { for (const n of nodes) if (looks.has(n)) drawn.mergeNodeAttributes(n.id, { x: n.x, y: -n.y }); },
    /** The graph changed: leave out what is gone, and write the rest again (colors, sizes). */
    sync() {
      const gone = (x) => (isNode(x) ? graph.node(x.id) !== x : graph.edges.get(x.id) !== x);
      for (const x of looks.keys()) if (isNode(x) && gone(x)) for (const id of drawn.edges(x.id)) { drawn.dropEdge(id); for (const e of x.all) if (e.id === id) looks.delete(e); }
      dropIf(gone);
      for (const x of looks.keys()) write(x);
      settled = false;
    },
    /** Set the light of an edge (flow.js). */
    light(e, flow) { if (drawn.hasEdge(e.id)) drawn.setEdgeAttribute(e.id, "flow", flow); },
    kill() { camera.off("updated", follow); sigma.kill(); },
  };
}
