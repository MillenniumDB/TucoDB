// The circle of a node outside the graph (its card, lists), split between the colors of its labels.

import { h } from "../dom.js";
import { fade, slices } from "./colors.js";

export function glyph(db, node, big = false) {
  const colors = slices(db, node).map((c) => fade(c));
  const part = 360 / colors.length;
  const gap = big ? 5 : 0;
  const wheel = colors.map((c, i) => `${c} ${i * part + gap}deg ${(i + 1) * part - gap}deg, var(--s1) ${(i + 1) * part - gap}deg ${(i + 1) * part + gap}deg`);
  return h("i", { class: big ? "g-glyph big" : "g-glyph", "aria-hidden": "true", style: { background: colors.length < 2 ? colors[0] : `conic-gradient(from ${45 - part / 2}deg, ${wheel.join(", ")})` } });
}
