// How each edge type of a database looks: ten colors (--path-0 to --path-9 in css/tokens.css) with an
// open arrowhead, then the same ten with a solid, a double and a round one, then grey. Types get them in
// the order the Explorer lists them, most edges first. The Explorer and the paths in the results both
// draw them, so one is the legend of the other. The order is the one found when the database was first
// read: a write only adds new types at the end, looks never change.

import * as dbs from "./dbs.js";
import { h } from "./dom.js";

const COLORS = 10;
const HEADS = 4;

const orders = new WeakMap(); // database -> Map of edge type to its place

/** Give the types in `edgeLabels` (of dbs.schema) that have no look yet one. */
export function learnTypes(db, edgeLabels) {
  if (!orders.has(db)) orders.set(db, new Map());
  const order = orders.get(db);
  for (const { name } of edgeLabels) if (!order.has(name)) order.set(name, order.size);
}

/** Read the edge types of db; resolves to whether there were any that had no look. */
export async function loadTypes(db, known = typeCount(db)) {
  learnTypes(db, (await dbs.schema(db)).edgeLabels);
  return typeCount(db) !== known;
}

const typeCount = (db) => orders.get(db)?.size ?? 0;

/** The place of a type in the order; the last one while it is not known. */
export const placeOf = (db, type) => orders.get(db)?.get(type) ?? Infinity;

/** { color, head }: a CSS color, and the arrowhead for headMarkup(). */
export function lookOf(db, type) {
  const place = placeOf(db, type);
  if (place >= COLORS * HEADS) return { color: "var(--path-other)", head: 0 };
  return { color: `var(--path-${place % COLORS})`, head: Math.floor(place / COLORS) };
}

/**
 * An arrowhead as SVG markup, centered on x, y. dir: 1 points right, -1 left. k: its size.
 * It goes in an element with a stroke, no fill, and its color in --c (.edge-line in css/grid.css).
 */
export function headMarkup(head, x, y, dir = 1, k = 1) {
  const d = dir * k;
  const open = (cx, w, t) => `M${cx - (w / 2) * d} ${y - t * k}l${w * d} ${t * k}l${-w * d} ${t * k}`;
  if (head === 1) return `<path class="head" d="M${x - 3 * d} ${y - 4.4 * k}l${7 * d} ${4.4 * k}l${-7 * d} ${4.4 * k}z"/>`;
  if (head === 2) return `<path stroke-width="${1.7 * k}" d="${open(x - 2.4 * k, 3.4, 3.6)}${open(x + 2.4 * k, 3.4, 3.6)}"/>`;
  if (head === 3) return `<path class="head" d="M${x - 2 * d} ${y - 4.4 * k}a${4.4 * k} ${4.4 * k} 0 0 ${dir > 0 ? 1 : 0} 0 ${8.8 * k}z"/>`;
  return `<path d="${open(x, 4, 3.5)}"/>`;
}

/** A short piece of line with its arrowhead, to go next to the name of a type. */
export function edgeLine({ color, head }, dir = 1) {
  const el = h("span", { class: "edge-line", "aria-hidden": "true", style: { "--c": color } });
  el.innerHTML = `<svg width="18" height="10"><path d="M0 5h18"/>${headMarkup(head, 9, 5, dir)}</svg>`;
  return el;
}
