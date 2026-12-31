// What is drawn around the nodes: the ring of the selected one, the pulses of a hovered one and its neighbors, in
// time with the light on their edges (flow.js), and the ring that closes in on what is pointed at from a list.

import { fade } from "./colors.js";
import { LOOP, TRIP } from "./flow.js";

const BEAT = 640;
const slow = (t) => 1 - Math.pow(1 - t, 3);

/** Someone who asked for less motion gets the same marks, still. */
export const calm = matchMedia("(prefers-reduced-motion: reduce)").matches;

const disc = (c, x, y, r, color) => {
  c.fillStyle = color;
  c.beginPath();
  c.arc(x, y, r, 0, 7);
  c.fill();
};

/** The selected node has a still ring, a little apart from it. */
export function selection(c, x, y, r) {
  c.strokeStyle = fade("var(--tx)");
  c.lineWidth = 2;
  c.beginPath();
  c.arc(x, y, r + 4, 0, 7);
  c.stroke();
}

/**
 * Pulses of nodes, each in the color of one of its labels, and in the next one's the next time. leave: the nodes
 * the lights leave from; arrive: those they get to. colorsOf(n): of its labels; at(n) gives [x, y, r].
 */
export function pulses(c, leave, arrive, colorsOf, at, age) {
  const [turn, now] = [Math.floor(age / LOOP), age % LOOP];
  for (const [nodes, delay] of [[leave, 0], [arrive, TRIP * 0.95]]) {
    const p = (now - delay) / BEAT;
    if (p <= 0 || p >= 1) continue;
    for (const n of nodes) {
      const colors = colorsOf(n);
      const [x, y, r] = at(n);
      disc(c, x, y, r * 0.8 + (19 + r * 0.2) * slow(p), fade(colors[turn % colors.length], 0.5 * (1 - p)));
    }
  }
}

/** A ring that closes in on a node. Returns whether it is still moving. */
export function ring(c, x, y, r, age) {
  const p = calm ? 1 : Math.min(1, age / 420);
  const k = slow(p);
  const at = r + 6 + 46 * (1 - k);
  c.save();
  c.globalAlpha = 0.25 + 0.75 * k;
  c.strokeStyle = fade("var(--tx)");
  c.lineWidth = 2.5;
  c.beginPath();
  c.arc(x, y, at, 0, 7);
  c.stroke();
  for (let i = 0; i < 4; i++) {
    const [ux, uy] = [Math.cos((i * Math.PI) / 2), Math.sin((i * Math.PI) / 2)];
    c.beginPath();
    c.moveTo(x + ux * (at + 2), y + uy * (at + 2));
    c.lineTo(x + ux * (at + 9), y + uy * (at + 9));
    c.stroke();
  }
  c.restore();
  return p < 1;
}
