// The stage: the graph (sigma), what stands out over it (front.js) and two canvases of ours, and what moves on them
// from frame to frame. It works only while something changes, 60 times a second at most.

import { h } from "../dom.js";
import { onThemeChange } from "../theme.js";
import { createCamera } from "./camera.js";
import { COUNTED } from "./counting.js";
import { createDrag } from "./drag.js";
import { calm } from "./effects.js";
import { flowAt } from "./flow.js";
import { frontOf, WAIT } from "./focus.js";
import { createFront } from "./front.js";
import { createLooks } from "./looks.js";
import { createOverlay } from "./overlay.js";
import { listen } from "./pointer.js";
import { createRenderer, loadSigma } from "./renderer.js";

const FRAME = 1000 / 60;
const LIGHTS = 400; // edges with a light running at once
const ease = (t) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);

/**
 * getDb(): for the colors; covered(), beside(): pixels the card hides at the right and the legend at the
 * left; onExpand(node) for a double click, onMenu(event, x) for a right
 * click on a node, an edge or nothing; onError(error) if it can't draw.
 */
export function createStage({ graph, getDb, covered, beside, onExpand, onMenu, onError }) {
  const under = h("canvas", { "aria-hidden": "true" });
  const gl = h("div", { class: "g-gl" });
  const top = h("div", { class: "g-gl g-front", "aria-hidden": "true" });
  const over = h("canvas", { "aria-hidden": "true" });
  const el = h("div", { class: "g-stage", tabindex: 0, role: "group", "aria-label": "Graph" }, gl, under, top, over);
  let box = { w: 1, h: 1 };
  const size = () => box;
  let on = null; // { sigma, cam, looks, front, overlay }, once sigma is read
  let gone = false;
  const drag = createDrag({ graph });

  // ---------- Frames ----------

  let asked = 0;
  let last = 0;
  let due = 0;
  let live = false; // shown on screen
  let stale = true; // our canvases need drawing
  let fitNext = false;
  let ahead = frontOf(graph, 0); // what is at the front, and for what (aheadFor)
  let aheadFor = "";
  const behind = new Set(); // nodes that moved, and the graph under the front doesn't know yet

  function stir() {
    stale = true;
    if (!live || !on || asked) return;
    asked = requestAnimationFrame(frame);
  }

  function frame(t) {
    asked = 0;
    if (t < due - 1.5) { asked = requestAnimationFrame(frame); return; }
    due = Math.max(due + FRAME, t);
    const dt = Math.min(t - last, 50);
    last = t;
    const now = performance.now();
    const moved = glide(now) ?? drag.step(dt);
    place(moved);
    aim(now);
    // What sigma has to draw again calls paint() when it is drawn, so names and nodes move together
    const drawing = [on.looks.step(dt), on.front.step(dt), shine(now), moved.length > 0].some(Boolean);
    if (!drawing && stale) paint();
    const waiting = graph.hovered?.node && now - graph.hoveredAt < WAIT + 40;
    if (drawing || waiting || graph.motion || drag.busy || stale) stir();
  }

  function paint() {
    stale = false;
    if (on.overlay.paint(performance.now())) stale = true;
    el.dispatchEvent(new CustomEvent("drawn"));
  }

  /** Nodes that moved. In a large graph only the front follows a drag; the rest is drawn again when it ends. */
  function place(moved) {
    on.front.place(moved);
    if (!graph.large) { if (moved.length) on.looks.place(moved); return; }
    for (const n of moved) behind.add(n);
    if (drag.busy || !behind.size) return;
    on.looks.place([...behind].filter((n) => graph.node(n.id) === n));
    behind.clear();
  }

  /** See what should be at the front now; it changes with the pointer, the selection and the graph. */
  function aim(now) {
    const { hovered: h, selected: s } = graph;
    const held = drag.node ?? (graph.large ? drag.busy : null);
    const waited = !!h?.node && now - graph.hoveredAt >= WAIT;
    const key = [held?.id, h?.node?.id, h?.edge?.id, !!h?.spot, waited, s?.node?.id, s?.edge?.id].join("|");
    if (key === aheadFor) return;
    aheadFor = key;
    for (const e of ahead.lights) on.front.light(e, 0);
    ahead = frontOf(graph, now, held);
    on.front.aim(ahead);
  }

  /** Nodes on their way to a new place: the ones that moved, or null if none is going anywhere. */
  function glide(now) {
    const m = graph.motion;
    if (!m) return null;
    const p = calm ? 1 : Math.min(Math.max((now - m.t) / m.ms, 0), 1);
    const q = ease(p);
    for (const [n, [x, y]] of m.to) {
      const [x0, y0] = m.from.get(n);
      n.x = x0 + (x - x0) * q;
      n.y = y0 + (y - y0) * q;
    }
    if (p >= 1) graph.motion = null;
    return [...m.to.keys()].filter((n) => graph.node(n.id) === n);
  }

  /** Move the lights of the edges at the front. Returns whether there are any, or a pulse. */
  function shine(now) {
    if (calm || drag.node || graph.hovered?.spot || !(ahead.lights.length || ahead.of)) return false;
    const flow = flowAt(Math.max(now - graph.hoveredAt - (graph.hovered?.edge ? 0 : WAIT), 0));
    for (const e of ahead.lights.slice(0, LIGHTS)) on.front.light(e, flow);
    if (!ahead.lights.length) stale = true; // a node without edges only pulses
    return ahead.lights.length > 0;
  }

  // ---------- Pointer ----------

  el.addEventListener("pointerdown", (e) => { if (gl.contains(e.target)) { stay(); el.focus({ preventScroll: true, focusVisible: false }); } }, true);
  el.addEventListener("wheel", stay, { passive: true, capture: true });
  el.addEventListener("contextmenu", (e) => { if (gl.contains(e.target)) e.preventDefault(); });

  // ---------- Looking at things ----------

  const places = () => graph.nodes.filter((n) => !n.off).map(graph.placeOf);
  function fit(ms) {
    if (on && box.w > 1) on.cam.fit(places(), ms);
    else fitNext = true; // not on screen yet
  }

  /** Go to a node or edge if it can't be seen now, or anyway; null: only give the stage the keys. */
  function show(x, anyway = false) {
    if (!x) el.focus({ preventScroll: true });
    if (!on || !x) return;
    const ends = (x.node ? [x.node] : [x.edge.s, x.edge.t]).map(graph.placeOf);
    if (!anyway && !ends.some(on.cam.outside)) return;
    const [a, b] = [ends[0], ends.at(-1)];
    on.cam.look((a[0] + b[0]) / 2 + covered() / 2 / on.cam.k, (a[1] + b[1]) / 2);
  }

  /** What is pointed at from a list goes to the middle, and the view back to where it was if it is not chosen. */
  let bringing = 0;
  let home = null; // [x, y, k] to go back to
  function bring() {
    clearTimeout(bringing);
    const x = graph.hovered;
    if (!on || (!x?.spot && !home)) return;
    bringing = setTimeout(() => {
      if (graph.hovered !== x || !on) return;
      if (!x?.spot) {
        on.cam.look(...home);
        home = null;
        return;
      }
      home ??= [...on.cam.middle(), on.cam.k];
      const [a, b] = x.node ? [x.node, x.node] : [x.edge.s, x.edge.t];
      on.cam.look((a.x + b.x) / 2 + covered() / 2 / on.cam.k, (a.y + b.y) / 2);
    }, x?.spot ? 200 : 350);
  }
  function stay() {
    if (home) clearTimeout(bringing);
    home = null;
  }

  let empty = true;
  let fromLegend = false; // whether the pointer is on the legend
  /** sigma looks for edges under the pointer only in small graphs (pick.js). */
  function seeEdges() {
    const { sigma } = on;
    if (sigma.getSetting("enableEdgeEvents") === graph.large) sigma.setSetting("enableEdgeEvents", !graph.large);
  }

  function onGraph(what) {
    if (what === "hover") bring();
    if (what === "select" || what === "graph" || what === "arranged") stay();
    if (!on) return;
    const { looks, cam, front } = on;
    if (what === "graph") {
      drag.stop();
      if (empty && graph.nodes.length) fit(0);
      empty = !graph.nodes.length;
      seeEdges();
      looks.sync();
      aheadFor = "";
      front.sync();
    } else if (what === "counts") { if (graph.nodes.length <= COUNTED) looks.redraw(); }
    else if (what === "colors") { looks.redraw(); front.sync(); }
    else if (what === "hover" && fromLegend !== !!(graph.hovered?.label != null || graph.hovered?.type != null)) { fromLegend = !fromLegend; looks.turn(); }
    else if (what === "hover" && fromLegend) looks.turn();
    if (what === "select" && graph.selected?.node) {
      if (!graph.selected.node.counts) graph.reads(() => graph.count([graph.selected.node]));
      const [x] = cam.screen(graph.selected.node.x, graph.selected.node.y);
      if (x > box.w - covered() - 40) { const [mx, my] = cam.middle(); cam.look(mx + (x - (box.w - covered() - 90)) / cam.k, my); } // not under the card
    }
    if (what === "moved") {
      const seen = graph.nodes.filter((n) => !n.off);
      looks.place(seen);
      front.place(seen);
    }
    if (what === "arranged" || what === "placed") drag.stop(); // it would take them back
    if (what === "arranged") fit();
    if (what === "placed" && (graph.nodes.length <= 1 || graph.nodes.some((n) => !n.off && cam.outside(graph.placeOf(n))))) fit();
    stir();
  }

  const off = [graph.on(onGraph), onThemeChange(() => { on?.looks.redraw(); on?.front.sync(); stir(); })];
  const watch = new ResizeObserver(() => {
    box = { w: Math.max(1, el.clientWidth), h: Math.max(1, el.clientHeight) };
    if (!on || box.w <= 1) return;
    for (const one of [on.sigma, on.front.sigma]) { one.resize(); one.scheduleRender(); }
    if (fitNext) { fitNext = false; fit(0); }
    stir();
  });
  watch.observe(el);

  loadSigma().then((lib) => {
    if (gone) return;
    const { sigma } = createRenderer(lib, gl, { onDrag: (id, x, y) => { drag.move(x, y); stir(); } });
    const cam = createCamera({ sigma, size, covered, beside });
    const looks = createLooks({ graph, sigma, getDb });
    const front = createFront({ lib, box: top, back: sigma, picture: gl, graph, getDb });
    const overlay = createOverlay({ graph, cam, under, over, getDb, size, sizeOf: (px) => sigma.scaleSize(px), nthOf: (e) => sigma.getEdgeState(e.id), front: () => ahead, inkOf: front.inkOf });
    front.sigma.on("afterRender", () => { if (live) paint(); });
    on = { sigma, cam, looks, front, overlay };
    listen({ graph, on, drag, gl, stir, onExpand, onMenu });
    sigma.on("afterRender", () => { if (live) paint(); });
    if (graph.nodes.length) {
      empty = false;
      seeEdges();
      looks.sync();
      fit(0);
    }
    stir();
  }).catch(onError);

  return {
    el,
    fit: () => fit(),
    show,
    stir,
    /** The zoom, 1 being 100%. */
    get zoom() { return on?.cam.k ?? 1; },
    zoomBy: (factor) => on?.cam.zoom(factor),
    focus: () => el.focus({ preventScroll: true }),
    /** Draw or not: a tab that is not on screen doesn't. */
    setLive(value) {
      live = value;
      if (value) stir();
      else { cancelAnimationFrame(asked); asked = 0; }
    },
    dispose() {
      gone = true;
      live = false;
      cancelAnimationFrame(asked);
      clearTimeout(bringing);
      watch.disconnect();
      for (const fn of off) fn?.();
      on?.front.kill();
      on?.sigma.kill();
      on = null;
    },
  };
}
