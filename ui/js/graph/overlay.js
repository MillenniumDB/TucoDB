// What we draw on two canvases of our own: between the graph and the front (front.js), the ring of the selected node
// and the pulses; over everything, the names, how many edges of each node are not in view, and the ring. Names go where they cover nothing.

import { fade, slices, solid, typeColor } from "./colors.js";
import { calm, pulses, ring, selection } from "./effects.js";
import { WAIT } from "./focus.js";
import { radius } from "./looks.js";
import { cut } from "./names.js";
import { LOOP_ANGLE, SPREAD } from "./renderer.js";

const SIDES = [[Math.PI / 2, 0], [-Math.PI / 2, 0.15], [0, 0.3], [Math.PI, 0.3]]; // where a name can go, best first
const MOST = 400; // nodes, and edges, on screen that names are tried for
const CROWD = 1500; // with more nodes on screen, only the names of the FEW most connected show
const FEW = 45;
const BUSY = 250;   // and with more than this, no names of edges, but those of what is looked at
const PULSES = 40;  // edges whose two ends pulse; with more, only the node they are of
const CELL = 80;

/** Boxes that are taken, looked up by the squares they touch. */
function createBoxes() {
  const cells = new Map();
  const each = (x, y, w, h, fn) => {
    for (let i = Math.floor(x / CELL); i <= Math.floor((x + w) / CELL); i++) {
      for (let j = Math.floor(y / CELL); j <= Math.floor((y + h) / CELL); j++) if (fn(`${i} ${j}`)) return true;
    }
    return false;
  };
  const boxes = {
    take: (x, y, w, h) => { each(x, y, w, h, (key) => { if (cells.has(key)) cells.get(key).push([x, y, w, h]); else cells.set(key, [[x, y, w, h]]); }); },
    /** Take a box if nothing is there. */
    free(x, y, w, h) {
      if (each(x, y, w, h, (key) => cells.get(key)?.some((b) => x < b[0] + b[2] && x + w > b[0] && y < b[1] + b[3] && y + h > b[1]))) return false;
      boxes.take(x, y, w, h);
      return true;
    },
  };
  return boxes;
}

/** sizeOf(px): a size at 100%, at the zoom of now. nthOf(edge): { parallelIndex, parallelCount } among
    those that join the same nodes. front(): what is at the front (focus.js); inkOf(x): how much of its color a node
    or edge has. */
export function createOverlay({ graph, cam, under, over, getDb, size, sizeOf, nthOf, front, inkOf }) {
  const U = under.getContext("2d");
  const O = over.getContext("2d");
  const at = (n) => [...cam.screen(n.x, n.y), sizeOf(radius(n) + 1.4)];

  function clear() {
    const { w, h } = size();
    const r = devicePixelRatio;
    for (const c of [U, O]) {
      const [cw, ch] = [Math.round(w * r), Math.round(h * r)];
      if (c.canvas.width !== cw || c.canvas.height !== ch) {
        c.canvas.width = cw;
        c.canvas.height = ch;
      }
      c.setTransform(r, 0, 0, r, 0, 0);
      c.clearRect(0, 0, w, h);
    }
  }

  /** Draw it as of time t. Returns whether something in it is still moving fast. */
  function paint(t) {
    clear();
    const { selected, hovered } = graph;
    const { of, lights } = front();
    if (selected?.node && !selected.node.off) selection(U, ...at(selected.node));
    if ((of || lights.length) && !calm && !hovered?.spot) {
      const age = Math.max(t - graph.hoveredAt - (hovered?.edge ? 0 : WAIT), 0);
      const few = lights.length > 0 && lights.length <= PULSES;
      const [leave, arrive] = few ? [new Set(lights.map((e) => e.s)), new Set(lights.map((e) => e.t))] : [new Set(of ? [of] : []), []];
      pulses(U, leave, arrive, (n) => slices(getDb(), n), at, age);
    }
    texts();
    return !!(hovered?.spot && hovered.node && !hovered.node.off && ring(O, ...at(hovered.node), t - graph.hoveredAt));
  }

  // ---------- Text ----------

  /** All nodes, the most connected first; sorted again only when the graph changes. */
  let sorted = [];
  let sortedFor = null;
  function byEdges() {
    if (sortedFor !== graph.links) {
      sortedFor = graph.links;
      sorted = [...graph.nodes].sort((a, b) => b.near.size - a.near.size);
    }
    return sorted;
  }

  function texts() {
    const { w, h } = size();
    const { hovered, selected, names } = graph;
    const isMain = (n) => n === hovered?.node || n === selected?.node;
    const mains = [hovered?.node, selected?.node].filter((n, i, all) => n && all.indexOf(n) === i);
    // Those on screen: how many, and the first of them
    const shown = [];
    let count = 0;
    const { ox, oy, k } = cam.plane();
    const look = (n) => {
      if (n.off || !n.look) return;
      const [x, y] = [ox + n.x * k, oy + n.y * k];
      if (x < -40 || x > w + 40 || y < -40 || y > h + 40) return;
      count += 1;
      if (shown.length < MOST) shown.push(n);
    };
    mains.forEach(look);
    for (const n of byEdges()) {
      if (!isMain(n)) look(n);
      if (count > CROWD && shown.length >= FEW) break; // no need to know how many more
    }
    const busy = count > BUSY;
    const seen = shown.slice(0, count > CROWD ? FEW : MOST).map((n) => { const [x, y, r] = at(n); return { n, x, y, r }; });

    O.textAlign = "center";
    O.lineJoin = "round";
    const boxes = createBoxes();
    for (const { x, y, r } of seen) boxes.take(x - r, y - r, r * 2, r * 2);
    const badges = cam.k > 0.4 ? seen.filter(({ n }) => graph.missing(n)).map(badgeOf) : [];
    if (cam.k > 0.4) graph.seen(seen.map(({ n }) => n));
    for (const b of badges) boxes.take(b.x - b.w / 2, b.y - 7.5, b.w, 15);
    if (names.shown.node) for (const one of seen) nameOf(one, isMain(one.n), boxes);
    if (names.shown.edge) edgeNames(boxes, busy, seen);
    for (const b of badges) drawBadge(b);
    O.globalAlpha = 1;
  }

  function pill(text, x, y, back, ink) {
    const w = O.measureText(text).width + 16;
    O.fillStyle = fade(back);
    O.beginPath();
    O.roundRect(x - w / 2, y - 14, w, 20, 10);
    O.fill();
    O.fillStyle = fade(ink);
    O.fillText(text, x, y);
  }

  /** The angles that the edges of a node leave with; few are enough. */
  function anglesOf(n, x, y) {
    const out = [];
    for (const m of n.near) {
      if (m.off) continue;
      const [a, b] = cam.screen(m.x, m.y);
      out.push(Math.atan2(b - y, a - x));
      if (out.length > 12) break;
    }
    if (n.links.some((e) => e.s === e.t)) out.push(-2.3); // where loops are
    return out;
  }

  function nameOf({ n, x, y, r }, main, boxes) {
    const { selected, hovered, names } = graph;
    const text = cut(names.node(n), main ? 46 : 26);
    const named = names.keyOf("node", n) != null;
    O.globalAlpha = inkOf(n);
    O.font = named ? `${main ? 700 : 600} 12px Manrope, sans-serif` : `${main ? 600 : 500} 11.5px "JetBrains Mono", monospace`;
    if (hovered?.spot && hovered.node === n) { pill(text, x, y + r + 32, "var(--tx)", "var(--s1)"); return; }
    const w = O.measureText(text).width;
    const isSelected = n === selected?.node;
    const place = (side) => [
      x + (side === 0 ? r + 8 + w / 2 : side === Math.PI ? -r - 8 - w / 2 : 0),
      y + (side === Math.PI / 2 ? r + (isSelected ? 22 : 16) : side === -Math.PI / 2 ? -r - (isSelected ? 14 : 8) : 4),
    ];
    // The side furthest from its edges; the one it had is worth a little more, so names don't jump
    const angles = anglesOf(n, x, y);
    const room = (side) => Math.min(...angles.map((a) => Math.abs(Math.atan2(Math.sin(a - side), Math.cos(a - side)))), 1.1);
    const order = SIDES.map(([side, cost]) => [side, room(side) - cost + (n.side === side ? 0.18 : 0)]).sort((a, b) => b[1] - a[1]).map(([side]) => side);
    const side = order.find((s) => { const [a, b] = place(s); return boxes.free(a - w / 2 - 2, b - 12, w + 4, 15); });
    if (side != null) n.side = side;
    else if (!main) return;
    const [a, b] = place(side ?? order[0]);
    if (side == null) boxes.take(a - w / 2 - 2, b - 12, w + 4, 15); // shown anyway, so nothing else goes there
    if (isSelected) { pill(text, a, b, "var(--tx)", "var(--s1)"); return; }
    O.strokeStyle = solid("var(--code-bg)");
    O.lineWidth = 4;
    O.strokeText(text, a, b);
    O.fillStyle = fade(named || main ? "var(--tx)" : "var(--tx2)");
    O.fillText(text, a, b);
  }

  // ---------- Names of edges: in the middle of each, along it ----------

  /** The middle of an edge on screen, as sigma draws it: { x, y, angle, length }. */
  function middleOf(e) {
    const { parallelIndex: nth, parallelCount: count } = nthOf(e);
    const [ax, ay] = cam.screen(e.s.x, e.s.y);
    if (e.s === e.t) {
      const reach = (sizeOf(radius(e.s) + 1.4) * (nth + 4)) / 2 + 12; // each loop goes out half a radius more
      return { x: ax + Math.cos(LOOP_ANGLE) * reach, y: ay - Math.sin(LOOP_ANGLE) * reach, angle: 0, length: 90 };
    }
    const [bx, by] = cam.screen(e.t.x, e.t.y);
    const [dx, dy] = [bx - ax, by - ay];
    const bend = count > 1 ? (nth - (count - 1) / 2) * SPREAD * (e.from > e.to ? -1 : 1) / 2 : 0;
    return { x: (ax + bx) / 2 + dy * bend, y: (ay + by) / 2 - dx * bend, angle: Math.atan2(dy, dx), length: Math.hypot(dx, dy) - sizeOf(radius(e.s) + radius(e.t)) };
  }

  function edgeNames(boxes, busy, seen) {
    const { w, h } = size();
    const { hovered, selected, names } = graph;
    const isMain = (e) => e === hovered?.edge || e === selected?.edge;
    const first = [hovered?.edge, selected?.edge].filter((e, i, all) => e && !e.off && all.indexOf(e) === i);
    // Those of the node that is looked at go before the others
    const near = hovered?.node && !hovered.spot ? hovered.node.links : [];
    const tried = new Set([...first, ...near]);
    let left = MOST;
    O.font = "600 10.5px Manrope, sans-serif";
    const draw = (e) => {
      const m = middleOf(e);
      if (m.x < 0 || m.x > w || m.y < 0 || m.y > h || !e.look) return;
      const text = names.edge(e);
      const main = isMain(e);
      if (!main && m.length < 34) return;
      const wide = O.measureText(text).width;
      left -= 1;
      // The box around the name, turned
      const [bw, bh] = [Math.abs(Math.cos(m.angle)) * wide + Math.abs(Math.sin(m.angle)) * 11, Math.abs(Math.sin(m.angle)) * wide + Math.abs(Math.cos(m.angle)) * 11];
      if (!main && (m.length < wide + 26 || !boxes.free(m.x - bw / 2, m.y - bh / 2, bw, bh))) return;
      let angle = m.angle;
      if (angle > Math.PI / 2) angle -= Math.PI;
      if (angle < -Math.PI / 2) angle += Math.PI;
      O.save();
      O.globalAlpha = inkOf(e);
      O.translate(m.x, m.y);
      O.rotate(angle);
      if (e === selected?.edge) pill(text, 0, 3.7, "var(--tx)", "var(--s1)");
      else {
        O.strokeStyle = solid("var(--code-bg)");
        O.lineWidth = 5;
        O.strokeText(text, 0, 3.7);
        O.fillStyle = fade(typeColor(getDb(), e.type));
        O.fillText(text, 0, 3.7);
      }
      O.restore();
    };
    tried.forEach(draw);
    if (busy) return;
    // In a large graph, only those with an end in sight: all of them are too many to look at on every frame
    const links = graph.large ? new Set(seen.flatMap(({ n }) => n.links)) : graph.links;
    for (const e of links) {
      if (left <= 0) break;
      if (!tried.has(e)) draw(e);
    }
  }

  /** "+12" on a node: how many of its edges are not in view. */
  function badgeOf({ n, x, y, r }) {
    const missing = graph.missing(n);
    const text = `+${missing > 999 ? `${Math.floor(missing / 1000)}K+` : missing}`;
    O.font = "700 10px Manrope, sans-serif";
    return { n, text, w: Math.max(O.measureText(text).width + 9, 17), x: x + r * 0.72 + 4, y: y - r * 0.72 - 8 };
  }

  function drawBadge({ n, text, w, x, y }) {
    O.globalAlpha = inkOf(n);
    O.font = "700 10px Manrope, sans-serif";
    O.fillStyle = fade("var(--s1)");
    O.strokeStyle = fade("var(--line-2)");
    O.lineWidth = 1;
    O.beginPath();
    O.roundRect(x - w / 2, y - 7.5, w, 15, 8);
    O.fill();
    O.stroke();
    O.fillStyle = fade("var(--tx2)");
    O.fillText(text, x, y + 3.6);
  }

  return { paint, clear };
}
