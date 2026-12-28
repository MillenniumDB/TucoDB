// The hover card of a path: a line from top to bottom with every node by its name in MQL. Edge types have
// their color and arrowhead but no name, which the column's header has. A path that does not fit scrolls,
// with the stop hovered in the middle, so the card goes where it can be tallest.

import { h } from "../dom.js";
import { headMarkup, lookOf } from "../edge-colors.js";
import { AROUND, forward, stopMark, stopR } from "./path-line.js";

const ROW = 26;         // px per node, if all of them fit
const ROW_TIGHT = 20;   // and if they do not
const RAIL = 14;        // x of the line
const NAME_X = 34;
const WIDTH_MIN = 220;
const PAD_X = 30;       // around the drawing: the card's padding and borders
const PAD_Y = 60;       // and its title
const SIDE_MIN = 300;   // a card this wide still goes at a side, with its longest names shortened
const FULL = 40;        // the whole name of the stop hovered, if names are shortened
const FOOT = 30;        // the line that says which nodes show

let last = null; // the card drawn last: it is changed, not made again, so that it can scroll

/**
 * at: the stop hovered, or -1. room: see showValue in value-card.js.
 * On the element: _side, where the card goes ("left", "right" or none), and _page, the { from, to } stops
 * it shows if that is not all of them.
 */
export function pathCard(path, { at = -1, db, room }) {
  const n = path.nodes.length;
  const key = Object.values(room).map(Math.round).join();
  if (last?.path !== path || last.key !== key) last = create(path, key, room);
  const { el, strip, full, foot, rows, step, width } = last;
  const from = Math.max(0, Math.min(n - rows, at - Math.floor(rows / 2)));
  const to = from + rows - 1;

  const jump = !el.offsetParent || Math.abs(from - last.from) > rows; // just opened, or too far to scroll
  last.from = from;
  strip.style.transition = jump ? "none" : "";
  strip.style.transform = `translateY(${-from * step}px)`;
  // Some more at both ends, which show while it scrolls.
  draw(strip, path, db, { at, step, width, from: Math.max(0, from - rows), to: Math.min(n - 1, to + rows) });
  if (full) full.textContent = at < 0 ? "" : String(path.nodes[at]);
  if (foot) foot.textContent = `Nodes ${from + 1} to ${to + 1} of ${n}${visit(path, at)}`;
  el._page = rows < n ? { from, to } : null;
  return el;
}

/** Which visit stop `at` is, if the path goes through its node more than once. */
function visit(path, at) {
  if (at < 0) return "";
  const { id } = path.nodes[at];
  const same = path.nodes.flatMap((node, i) => (node.id === id ? [i] : []));
  return same.length > 1 ? ` · Visit ${same.indexOf(at) + 1} of ${same.length}` : "";
}

function create(path, key, room) {
  const n = path.nodes.length;
  const names = path.nodes.map(String);
  const widest = names.reduce((w, name) => Math.max(w, measure(name)), 0);
  const wanted = Math.ceil(Math.max(WIDTH_MIN, NAME_X + widest + 8));
  const fits = (height, step) => n * step <= height - PAD_Y;

  // Right of the lines if it fits there; under or over the cell if all of it does; or else at a side,
  // where it is taller, even with shorter names.
  const wide = Math.min(wanted + PAD_X, SIDE_MIN);
  let side = "";
  if (room.right >= wanted + PAD_X) side = "right";
  else if (!fits(room.height, ROW_TIGHT) && Math.max(room.left, room.right) >= wide) side = room.left > room.right ? "left" : "right";
  const width = Math.min(wanted, Math.floor(side ? room[side] : room.width) - PAD_X);
  const full = width < wanted && h("div", { class: "pc-full" });
  const extra = full ? FULL : 0;
  const height = (side ? room.tall : room.height) - extra;
  const step = fits(height, ROW) ? ROW : ROW_TIGHT;
  const rows = fits(height, step) ? n : Math.max(3, Math.floor((height - PAD_Y - FOOT) / step));

  const strip = h("div", { class: "pc-strip" });
  const foot = rows < n && h("div", { class: "pc-foot" });
  const el = h("div", { class: "pc" }, full, h("div", { class: "pc-view", style: { width: `${width}px`, height: `${rows * step + 6}px` } }, strip), foot);
  el._side = side;
  return { path, key, el, strip, full, foot, rows, step, width, from: 0 };
}

/** Stops from..to of a path. Only numbers and our own colors go in as markup; names are set as text. */
function draw(strip, path, db, { at, step, width, from, to }) {
  const n = path.nodes.length;
  const y = (i) => (i + 0.5) * step;
  const isEnd = (i) => i === 0 || i === n - 1;
  const kind = (i) => (i === at ? "at" : at >= 0 && path.nodes[i].id === path.nodes[at].id ? "echo" : "");
  const room = (i) => stopR(isEnd(i), kind(i)) + AROUND;
  let lines = "";
  let dots = "";
  let texts = "";
  for (let i = from; i <= to; i++) {
    if (i < n - 1) {
      const { color, head } = lookOf(db, path.steps[i].label);
      const middle = y(i + 0.5);
      const arrow = `<g transform="rotate(90 ${RAIL} ${middle})">${headMarkup(head, RAIL, middle, forward(path, i) ? 1 : -1)}</g>`;
      lines += `<g class="pc-line" style="--c:${color}"><path d="M${RAIL} ${y(i) + room(i)}V${y(i + 1) - room(i + 1)}"/>${arrow}</g>`;
    }
    if (kind(i)) dots += stopMark(path, i, db, RAIL, y(i), kind(i), true);
    else dots += `<circle class="pc-dot" cx="${RAIL}" cy="${y(i)}" r="${stopR(isEnd(i))}"/>`;
    texts += `<text class="pc-name${isEnd(i) ? " end" : ""} ${kind(i)}" x="${NAME_X}" y="${y(i) + 4}"></text>`;
  }
  strip.innerHTML = `<svg width="${width}" height="${(to + 1) * step}">${lines}${dots}${texts}</svg>`;
  strip.querySelectorAll("text").forEach((t, k) => { t.textContent = shorten(String(path.nodes[from + k]), width - NAME_X); });
}

let pen = null; // measures names, in bold: the stop hovered is

function measure(text) {
  if (!pen) {
    pen = document.createElement("canvas").getContext("2d");
    pen.font = `700 12px ${getComputedStyle(document.body).getPropertyValue("--font-ui")}`;
  }
  return pen.measureText(text).width;
}

/** A name wider than the card loses its middle: ids often differ only at the end. */
function shorten(text, max) {
  if (measure(text) <= max) return text;
  let keep = Math.min(text.length - 1, 400);
  let out;
  do {
    keep--;
    out = `${text.slice(0, Math.ceil(keep / 2))}…${text.slice(-Math.floor(keep / 2))}`;
  } while (keep > 4 && measure(out) > max);
  return out;
}
