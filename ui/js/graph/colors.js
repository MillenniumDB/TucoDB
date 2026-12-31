// Colors for the canvas, which can't read CSS variables: every color is resolved once for each theme.
// Also the color of each label, by the place it has in the Explorer, as edge-colors.js does for edge types.

import * as dbs from "../dbs.js";
import { lookOf } from "../edge-colors.js";
import { onThemeChange } from "../theme.js";

const LABELS = 8; // --label-0 to --label-7 in css/tokens.css

const pixel = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
const probe = document.createElement("i");
probe.hidden = true;
let known = new Map();
onThemeChange(() => { known = new Map(); });

/** [r, g, b], 0 to 255, of a CSS color. */
export function rgb(color) {
  if (!known.has(color)) {
    if (!probe.isConnected) document.body.append(probe);
    probe.style.color = color;
    pixel.clearRect(0, 0, 1, 1);
    pixel.fillStyle = getComputedStyle(probe).color;
    pixel.fillRect(0, 0, 1, 1);
    known.set(color, [...pixel.getImageData(0, 0, 1, 1).data].slice(0, 3));
  }
  return known.get(color);
}

/** A color with some transparency. */
export const fade = (color, alpha = 1) => `rgba(${rgb(color)},${alpha})`;

/** A color mixed with the background instead of see-through, so nothing shows through it. */
export function solid(color, amount = 1) {
  if (amount >= 1) return `rgb(${rgb(color)})`;
  const back = rgb("var(--code-bg)");
  return `rgb(${rgb(color).map((c, i) => Math.round(back[i] + (c - back[i]) * amount))})`;
}

const orders = new WeakMap(); // database -> Map of label to its place

/** Give the labels of db their colors. Those it had keep them. */
export async function learnLabels(db) {
  const { nodeLabels } = await dbs.schema(db);
  if (!orders.has(db)) orders.set(db, new Map());
  const order = orders.get(db);
  for (const { name } of nodeLabels) if (!order.has(name)) order.set(name, order.size);
}

const placeOf = (db, label) => orders.get(db)?.get(label) ?? Infinity;

/** The CSS color of a label; "" is having none. */
export function labelColor(db, label) {
  const place = placeOf(db, label);
  return Number.isFinite(place) ? `var(--label-${place % LABELS})` : "var(--label-none)";
}

export const typeColor = (db, type) => lookOf(db, type).color;

/** The labels of a node, the most common in the database first. */
export const inOrder = (db, node) => [...node.labels].sort((a, b) => placeOf(db, a) - placeOf(db, b));

/** The colors a node is split in: one for each label, and from the fourth on one grey for the rest. */
export function slices(db, node) {
  const labels = inOrder(db, node);
  if (!labels.length) return ["var(--label-none)"];
  const colors = labels.slice(0, 3).map((l) => labelColor(db, l));
  return labels.length > 3 ? [...colors, "var(--label-none)"] : colors;
}
