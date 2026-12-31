// Refines places: nodes push each other away, edges pull their ends to the length they should have, and all are
// drawn to the center, less and less until they rest.

import { createTree } from "./tree.js";

const HUGE = 20_000; // nodes: with more, they push each other only every other step

/** The length an edge would like: longer around nodes with many, and past what is around each end. */
const lengthOf = (degA, degB, sizeA, sizeB) => Math.min(Math.max(145, Math.max(degA, degB) * 10), 520) + sizeA + sizeB;

const stepsFor = (count) => (count > HUGE ? 40 : count > 5000 ? 60 : count > 400 ? 110 : count > 150 ? 200 : 320);

/**
 * Changes x and y. near: the neighbors of each node; size: the room each needs around it for its own leaves; known:
 * which stay about where they are (null: none, and all are drawn to the center).
 */
export function refine(x, y, near, size, known) {
  const count = x.length;
  if (count < 2) return;
  const [vx, vy, x0, y0] = [new Float64Array(count), new Float64Array(count), Float64Array.from(x), Float64Array.from(y)];
  const deg = Float64Array.from(near, (list) => Math.max(1, list.length));
  const tree = createTree(x, y, size);
  const [px, py] = [new Float64Array(count), new Float64Array(count)]; // how the others push each one
  const every = count > HUGE ? 2 : 1;
  const gravity = Math.min(1, 300 / count);
  const steps = stepsFor(count);
  const cooling = Math.pow(0.001, 1 / steps);
  let heat = 1;

  for (let step = 0; step < steps; step++) {
    if (step % every === 0) { tree.build(); tree.push(heat, px, py); }
    for (let a = 0; a < count; a++) { vx[a] += px[a]; vy[a] += py[a]; }
    for (let a = 0; a < count; a++) {
      for (const b of near[a]) {
        if (b <= a) continue;
        const dx = x[b] + vx[b] - x[a] - vx[a];
        const dy = y[b] + vy[b] - y[a] - vy[a];
        const d = Math.sqrt(dx * dx + dy * dy) || 1;
        const f = (((d - lengthOf(deg[a], deg[b], size[a], size[b])) / d) * heat) / Math.min(deg[a], deg[b]);
        const share = deg[a] / (deg[a] + deg[b]); // the one with fewer edges moves more
        vx[b] -= dx * f * share;
        vy[b] -= dy * f * share;
        vx[a] += dx * f * (1 - share);
        vy[a] += dy * f * (1 - share);
      }
    }
    for (let a = 0; a < count; a++) {
      if (!known) {
        vx[a] -= x[a] * 0.035 * heat * gravity;
        vy[a] -= y[a] * 0.065 * heat * gravity;
      } else if (known[a]) {
        vx[a] += (x0[a] - x[a]) * 1.1 * heat;
        vy[a] += (y0[a] - y[a]) * 1.1 * heat;
      }
      vx[a] *= 0.6;
      vy[a] *= 0.6;
      x[a] += vx[a];
      y[a] += vy[a];
    }
    heat *= cooling;
  }
}
