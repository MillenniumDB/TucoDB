// sigma.js, set up for our graphs: it draws nodes, edges and arrows on the graphics card, and says what is
// under the pointer (names are ours: overlay.js). How each thing looks is in the attributes that looks.js writes,
// and the rules here only point at them. When anything in it changes, sigma reads all of it again: that is why
// what follows the pointer is in another one (front.js).

import { flowLayer } from "./flow.js";

const at = (attribute) => ({ attribute });
const unlessOff = { whenData: "off", then: "hidden", else: "visible" };

let library = null;
/** Read on the first graph, not with the page: it is half a megabyte. */
export const loadSigma = () => (library ??= import("../../vendor/sigma/sigma.js"));

/** Sizes shrink less than distances when zooming out, and stop growing soon when zooming in. ratio: 1 / zoom. */
export const shrink = (ratio) => 1 / Math.min(1.35, Math.pow(1 / ratio, 0.55));

/** How far apart the edges that join the same two nodes are, as a part of their length. */
export const SPREAD = 0.22;
/** The way loops go. */
export const LOOP_ANGLE = Math.PI * 0.72;

/** onDrag(id, x, y): a node is dragged there. Without it, it only draws, and the pointer does nothing. */
export function createRenderer(lib, box, { onDrag = null } = {}) {
  const { Sigma, MultiDirectedGraph, extremityArrow, layerBorder, layerPiechart, layerPlain, pathCurved, pathLine, pathLoop, sdfCircle } = lib;
  const drawn = new MultiDirectedGraph();
  const color = { type: "color", default: "#888" };
  const sigma = new Sigma(drawn, box, {
    settings: {
      allowInvalidContainer: true, // a tab in the background has no size
      autoRescale: false,          // places are pixels at 100%
      itemSizesReference: "screen",
      zoomToSizeRatioFunction: shrink,
      minNodeSize: 1.3,
      minEdgeThickness: 0.5,
      renderLabels: false,
      enableEdgeEvents: !!onDrag,
      edgePickingPadding: 5,
      nodePickingPadding: 4,
      enableNodeDrag: !!onDrag,
      ...(onDrag ? { setNodeDragPosition: (id, { x, y }) => onDrag(id, x, -y) } : {}),
      enableCameraRotation: false,
      zoomingRatio: 1.45,
      zoomDuration: 220,
      minCameraRatio: 0.2,
    },
    primitives: {
      depthLayers: ["edges", "nodes"],
      nodes: {
        shapes: [sdfCircle()],
        variables: { c1: color, c2: color, c3: color, c4: color, rim: color, hollow: color },
        layers: [
          layerPiechart({ offset: Math.PI / 4, slices: ["c1", "c2", "c3", "c4"].map((c, i) => ({ color: at(c), value: { attribute: `v${i + 1}`, default: 0 } })) }),
          layerBorder({ borders: [{ size: 1.4, mode: "pixels", color: at("rim") }, { size: 0, fill: true, color: at("hollow") }] }),
        ],
      },
      edges: {
        paths: [pathLine(), pathCurved({ segments: 14 }), pathLoop({ segments: 24 })],
        extremities: [extremityArrow({ lengthRatio: 5.4, widthRatio: 4.4, margin: 1 })],
        variables: { flow: { type: "number", default: 0 } },
        layers: [layerPlain(), flowLayer()],
      },
    },
    styles: {
      nodes: {
        x: at("x"), y: at("y"), size: at("size"), color: at("c1"), depth: "nodes", visibility: unlessOff, cursor: "pointer", label: "",
        c1: at("c1"), c2: at("c2"), c3: at("c3"), c4: at("c4"), v1: at("v1"), v2: at("v2"), v3: at("v3"), v4: at("v4"), rim: at("rim"), hollow: at("hollow"),
      },
      edges: {
        size: at("size"), color: at("color"), depth: "edges", visibility: unlessOff, cursor: "pointer", flow: at("flow"),
        head: "arrow", path: "straight", selfLoopPath: "loop", loopAngle: LOOP_ANGLE, parallelPath: "curved", parallelSpread: SPREAD, label: "",
      },
      stage: [{ cursor: "grab" }, { whenState: "isPanning", then: { cursor: "grabbing" } }, { whenState: "isDragging", then: { cursor: "grabbing" } }],
    },
  });
  return { sigma, drawn };
}
