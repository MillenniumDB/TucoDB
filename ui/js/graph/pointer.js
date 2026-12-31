// What the pointer does on the graph: point, select, expand, open menus and drag.

import { edgeAt } from "./pick.js";

/** on: the parts of the stage (stage.js). gl: the element of the graph. stir(): draw again. */
export function listen({ graph, on, drag, gl, stir, onExpand, onMenu }) {
  const { sigma } = on;

  function edgeUnder({ x, y }) {
    const edge = graph.large ? edgeAt(graph, on.cam, x, y) : null;
    return edge && { edge };
  }

  const nodeOf = ({ node }) => ({ node: graph.node(node) });
  const edgeOf = ({ edge }) => ({ edge: graph.edges.get(edge) });
  const enter = (x) => { if (!drag.node && (x.node || x.edge)) graph.hover(x); };
  const leave = () => { if (!drag.node && !graph.hovered?.spot) graph.hover(null); };
  const menu = (e, x) => {
    e.preventSigmaDefault();
    e.event.original.preventDefault();
    if (x) graph.select(x);
    onMenu(e.event.original, x);
  };
  sigma.on("enterNode", (e) => enter(nodeOf(e)));
  sigma.on("leaveNode", leave);
  sigma.on("enterEdge", (e) => enter(edgeOf(e)));
  sigma.on("leaveEdge", leave);
  sigma.on("leaveStage", leave);
  sigma.on("clickNode", (e) => graph.select(nodeOf(e)));
  sigma.on("clickEdge", (e) => graph.select(edgeOf(e)));
  sigma.on("clickStage", (e) => { const x = edgeUnder(e.event); graph.select(x); });
  sigma.on("doubleClickNode", (e) => { e.preventSigmaDefault(); onExpand(nodeOf(e).node); });
  sigma.on("rightClickNode", (e) => menu(e, nodeOf(e)));
  sigma.on("rightClickEdge", (e) => menu(e, edgeOf(e)));
  sigma.on("rightClickStage", (e) => menu(e, edgeUnder(e.event)));
  sigma.on("nodeDragStart", (e) => { graph.hold(true); graph.hover(nodeOf(e)); drag.start(nodeOf(e).node, graph.large); stir(); });
  sigma.on("nodeDragEnd", () => { drag.end(); graph.hold(false); stir(); });
  // In a large graph sigma doesn't look for edges: we do, once a frame at most
  let looking = 0;
  sigma.on("moveBody", ({ event }) => {
    if (!graph.large || drag.node || looking) return;
    const { x, y } = event;
    looking = requestAnimationFrame(() => {
      looking = 0;
      if (graph.hovered?.node || graph.hovered?.spot) return;
      const found = edgeUnder({ x, y });
      if (found || graph.hovered?.edge) graph.hover(found);
      gl.style.cursor = found ? "pointer" : "";
    });
  });
}
