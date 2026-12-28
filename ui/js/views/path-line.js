// A path in a results cell, drawn as a metro line: its two ends by name, a grey stop per node, and the
// edges in the color and with the arrowhead of their type (edge-colors.js). Narrow cells squeeze the
// stops, then draw only the line. Hovering a stop marks that node in every row, and hovering a type in
// the column's header lights up its edges (createPathHover).

import { h } from "../dom.js";
import { edgeLine, headMarkup, lookOf, placeOf } from "../edge-colors.js";

const GAP = 20;       // px between stops, given room
const GAP_MIN = 6;    // closer than this, only the line is drawn
const SPLIT_GAP = 12; // from here on the line stops short of every stop, so that no border is needed
const ARROW_GAP = 17; // from here on there is room for the arrows of the edges
const END = 6;        // px from the end stops to the edge of the drawing
const COUNT_W = 30;   // the number of steps, before the line
const SPACE = 16;     // around the line, between the names
const LINE_MIN = 260; // of a long path, if the cell has twice that: each stop needs some px to be hovered

export const isPath = (v) => v?.constructor?.name === "GraphPath";

/** Whether step i goes the way of its edge. */
export const forward = (path, i) => path.steps[i].from.id === path.nodes[i].id;

const isLoop = (path) => path.steps.length > 0 && path.start.id === path.end.id;

/** The edge types of db in `types`, in the order of the Explorer. */
export const sortTypes = (db, types) => [...types].sort((a, b) => placeOf(db, a) - placeOf(db, b) || 0);

const LEGEND_GAP = 5; // letters that the line and the gap of each type take

/** The letters that the names of these types take in a header. */
export const legendChars = (types) => types.reduce((n, t) => n + t.length + LEGEND_GAP, 0);

/** Edge types and how they look. room: letters that fit; the types past it become "+3". */
export function lineLegend(db, types, room = Infinity) {
  const limit = legendChars(types) > room ? room - LEGEND_GAP : room;
  let used = 0;
  const fit = types.filter((t) => (used += t.length + LEGEND_GAP) <= limit);
  const more = types.slice(fit.length);
  // The empty title keeps that of the header cell away.
  return h("span", { class: "pl-legend" },
    fit.map((t) => h("span", { data: { type: t }, title: "" }, edgeLine(lookOf(db, t)), t)),
    more.length > 0 && h("span", { text: `+${more.length}`, title: more.join(", ") }));
}

/** The width a cell needs to show the path without squeezing it (names count up to 26 letters). */
export function lineWidth(path, charW) {
  const name = (n) => Math.min(26, String(n).length) * charW;
  return COUNT_W + name(path.start) + (isLoop(path) ? 16 : name(path.end)) + SPACE + path.steps.length * GAP + 2 * END;
}

/**
 * Radius of a stop. end: of the path. kind: "at", the stop hovered; "echo", its node at another place, in
 * this path or in another row; or none. AROUND: the room the line leaves around a stop.
 */
export function stopR(end, kind = "") {
  if (kind === "at") return 5.8;
  const r = end ? 4.4 : 3;
  return kind === "echo" ? Math.max(r, 3.4) : r;
}
export const AROUND = 1.6;
const WAVE_R = 13;
const ECHO_R = 9;
const CROWDED = 15; // px between visits to a node; closer than this, its echoes are only tiny dots

/**
 * The mark of a stop of the node hovered (kind: see stopR), at x, y: a dot, and behind it a wave in the color
 * of each of its edges, the pulse of .btn.ping (a still disc with a half of each if motion is reduced); an
 * echo is smaller and softer, so that the stop hovered stands out. down: the path goes down.
 */
export function stopMark(path, i, db, x, y, kind, down = false) {
  const { steps } = path;
  const color = (k) => (steps.length ? lookOf(db, steps[Math.max(0, Math.min(steps.length - 1, k))].label).color : "var(--path-node)");
  const colors = [color(i - 1), color(i)];
  const r = kind === "at" ? WAVE_R : ECHO_R;
  const half = (c, first) => `<path style="--c:${c}" d="${down
    ? `M${x - r} ${y}A${r} ${r} 0 0 ${first ? 1 : 0} ${x + r} ${y}z`
    : `M${x} ${y - r}A${r} ${r} 0 0 ${first ? 0 : 1} ${x} ${y + r}z`}"/>`;
  const disc = `<g class="pl-disc">${half(colors[0], true)}${half(colors[1], false)}</g>`;
  const waves = colors.map((c) => `<circle class="pl-wave" style="--c:${c}" cx="${x}" cy="${y}" r="${r}"/>`).join("");
  return `<g class="pl-mark ${kind}">${disc}${waves}<circle class="pl-dot" cx="${x}" cy="${y}" r="${stopR(i === 0 || i === steps.length, kind)}"/></g>`;
}

/** Step i, from x to x2; arrow: the middle of its arrowhead, if it has one. */
function segment(path, i, db, x, x2, arrow) {
  const { color, head } = lookOf(db, path.steps[i].label);
  return `<g class="pl-seg" data-s="${i}" style="--c:${color}"><path d="M${x} 14H${x2}"/>${arrow ? headMarkup(head, arrow, 14, forward(path, i) ? 1 : -1) : ""}</g>`;
}

/** Step i of a line whose stops have room between them; at: the stop hovered, which is larger. */
function splitSegment(path, i, gap, db, at = -1) {
  const n = path.steps.length;
  const room = (k) => stopR(k === 0 || k === n, k === at ? "at" : "") + AROUND;
  const x = END + i * gap;
  return segment(path, i, db, x + room(i), x + gap - room(i + 1), gap >= ARROW_GAP && x + gap / 2);
}

// Numbers and our own colors only, never text of the data, so building it as markup is safe.
function track(path, gap, db) {
  const n = path.steps.length;
  const every = gap >= 1 || !n ? 1 : 1 / gap; // of paths with more steps than pixels, one step per pixel
  let lines = "";
  let stops = "";
  for (let k = 0; k < n;) {
    const i = Math.floor(k);
    let next = k + every;
    if (gap >= SPLIT_GAP) lines += splitSegment(path, i, gap, db);
    else {
      while (next < n && path.steps[Math.floor(next)].label === path.steps[i].label) next += every; // one line for a run
      next = Math.min(next, n);
      lines += segment(path, i, db, END + k * gap, END + next * gap);
    }
    k = next;
  }
  for (let i = 0; i <= n; i += gap >= GAP_MIN || !n ? 1 : n) {
    const end = i === 0 || i === n;
    stops += `<circle class="pl-stop" data-i="${i}" cx="${END + i * gap}" cy="14" r="${end || gap >= SPLIT_GAP ? stopR(end) : 2}"/>`;
  }
  const el = document.createElement("template");
  el.innerHTML = `<svg width="${n * gap + 2 * END}" height="28" aria-hidden="true"><g class="pl-track">${lines}${stops}</g></svg>`;
  return el.content.firstChild;
}

/** The line for a cell with `room` px inside. charW: px per letter. */
export function pathLine(path, room, charW, db) {
  const steps = path.steps.length;
  const loop = isLoop(path);
  const left = room - COUNT_W - SPACE;
  const a = String(path.start);
  const b = loop || !steps ? "" : String(path.end);
  // Long names give way to the line, down to a short one.
  const need = Math.min(steps * GAP_MIN, LINE_MIN, Math.max(80, left / 2)) + 2 * END;
  let aw = a.length * charW;
  let bw = b ? b.length * charW : 16;
  if (aw + bw + need > left) {
    const half = Math.max(charW * 4, (left - need) / 2);
    if (bw <= half) aw = Math.max(half, left - need - bw);
    else if (aw <= half) bw = Math.max(half, left - need - aw);
    else aw = bw = half;
  }
  const name = (node, text, max, i) => h("b", { data: { i }, style: { maxWidth: `${Math.ceil(max) + 1}px` } }, text);

  const space = Math.max(1, left - aw - bw - 2 * END);
  const gap = steps ? Math.min(GAP, space / steps) : 0;
  const el = h("div", { class: "pl" }, h("small", { class: "pl-count", text: String(steps) }), name(path.start, a, aw, 0), track(path, gap, db),
    loop ? h("small", { text: "↻" }) : b && name(path.end, b, bw, steps));
  el._path = path;
  el._gap = gap;
  el._db = db;
  return el;
}

/**
 * Hovering: a stop is marked, and softer, every other visit to its node in the rows of `body`.
 *   nearest(pl, x)  the index of the stop nearest to the pointer's x
 *   at(pl, i)   mark stop i of a line
 *   page(pl, a, b)  highlight stops a to b, the ones its card shows, and fade the others
 *   dim()       fade the rows whose paths do not go through that node
 *   type(c, t)  light up the edges of type t in column c, and fade everything else
 *   clear()
 */
export function createPathHover(body) {
  let lit = [];
  let added = []; // elements put in the lines, to take out again

  function mark(el, ...cls) {
    el.classList.add(...cls);
    lit.push([el, cls]);
  }

  function add(svg, markup, before = null) {
    const el = document.createElementNS("http://www.w3.org/2000/svg", "g");
    el.innerHTML = markup;
    added.push(el);
    svg.insertBefore(el, before);
    return el;
  }

  function light(pl, i, kind) {
    const path = pl._path;
    const { nodes, steps } = path;
    const gap = pl._gap;
    const svg = pl.querySelector("svg");
    let near = "";
    if (kind === "at" && gap >= SPLIT_GAP) { // its edges give way to the larger dot
      for (const s of [i - 1, i]) {
        if (!steps[s]) continue;
        mark(svg.querySelector(`[data-s="${s}"]`), "gone");
        near += splitSegment(path, s, gap, pl._db, i);
      }
    }
    add(svg, near + stopMark(path, i, pl._db, END + i * gap, 14, kind));
    const name = pl.querySelector(`b[data-i="${i}"]`) ?? (nodes[i].id === nodes[0].id ? pl.querySelector("b") : null);
    if (name) mark(name, "lit");
  }

  function tinyDots(pl, visits) {
    let last = -Infinity;
    let dots = "";
    for (const k of visits) {
      const x = END + k * pl._gap;
      if (x - last < 3) continue;
      last = x;
      dots += `<circle class="pl-tiny" cx="${x}" cy="14" r="1.9"/>`;
    }
    add(pl.querySelector("svg"), dots);
  }

  function page(pl, a, b) {
    const track = pl.querySelector(".pl-track");
    const x = END + a * pl._gap - 5;
    const width = Math.max(4, (b - a) * pl._gap + 10);
    const band = add(pl.querySelector("svg"), `<rect class="pl-band" x="${x}" y="3" width="${width}" height="22" rx="4"/><svg class="pl-shown" x="${x}" width="${width}" height="28" viewBox="${x} 0 ${width} 28"></svg>`, track.nextSibling);
    band.lastChild.append(track.cloneNode(true));
    mark(track, "out");
  }

  function clear() {
    for (const [el, cls] of lit) el.classList.remove(...cls);
    lit = [];
    for (const el of added) el.remove();
    added = [];
    body.classList.remove("spot");
  }

  function nearest(pl, x) {
    const from = pl.querySelector("svg").getBoundingClientRect().left + END;
    return pl._gap ? Math.max(0, Math.min(pl._path.nodes.length - 1, Math.round((x - from) / pl._gap))) : 0;
  }

  function at(pl, i) {
    const { id } = pl._path.nodes[i];
    clear();
    for (const other of body.querySelectorAll(".gr:not([hidden]) .pl")) {
      const visits = other._path.nodes.flatMap((node, k) => (node.id === id ? [k] : []));
      if (!visits.length) continue;
      const gap = other._gap;
      if (visits.some((k, v) => v && (k - visits[v - 1]) * gap < CROWDED)) tinyDots(other, visits);
      else for (const k of visits) if (other !== pl || k !== i) light(other, k, "echo");
      if (other === pl) light(pl, i, "at"); // last, on top
      mark(other.closest(".gr"), "has");
    }
  }

  function type(c, name) {
    clear();
    for (const row of body.querySelectorAll(".gr:not([hidden])")) {
      const pl = row.children[c + 1]?.querySelector(".pl");
      if (!pl) continue;
      mark(pl, "typed");
      const { steps } = pl._path;
      if (!steps.some((s) => s.label === name)) continue;
      mark(row, "has");
      for (const seg of pl.querySelectorAll(".pl-seg")) if (steps[seg.dataset.s].label === name) mark(seg, "on");
    }
    body.classList.add("spot");
  }

  return { nearest, at, clear, type, page, dim: () => { if (lit.length) body.classList.add("spot"); } };
}
