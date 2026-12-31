// Finds a free place for a box of nodes that nothing joins to the rest: the closest to the middle that is clear of
// nodes and edges.

const WIDE = 1.6;      // how much further to the sides than up or down it may go
const MOST = 1200;     // cells across the map of what is taken
const EDGES = 40_000;  // with more, only nodes count
const [LEFT, UP] = [140, 85]; // clear around it: names are wide

/**
 * box: { w, h }; x, y: places; nodes: which of them are taken; pairs: [a, b, ...] the joined ones. Returns the
 * [x, y] of its middle.
 */
export function freeSpot({ w, h }, x, y, nodes, pairs) {
  if (!nodes.length) return [0, 0];
  let [x0, y0, x1, y1, cx, cy] = [Infinity, Infinity, -Infinity, -Infinity, 0, 0];
  for (const n of nodes) {
    x0 = Math.min(x0, x[n]);
    y0 = Math.min(y0, y[n]);
    x1 = Math.max(x1, x[n]);
    y1 = Math.max(y1, y[n]);
    cx += x[n] / nodes.length;
    cy += y[n] / nodes.length;
  }
  const [bw, bh] = [w + 2 * LEFT, h + 2 * UP];
  // With room for the box all around, so there is always a place
  x0 -= bw; y0 -= bh; x1 += bw; y1 += bh;
  const cell = Math.max(20, (x1 - x0) / MOST, (y1 - y0) / MOST);
  const [cols, rows] = [Math.ceil((x1 - x0) / cell) + 1, Math.ceil((y1 - y0) / cell) + 1];

  // sums[i]: how many cells are taken above and to the left of i, to count those in any box at once
  const sums = new Int32Array((cols + 1) * (rows + 1));
  const take = (px, py) => { sums[(Math.floor((py - y0) / cell) + 1) * (cols + 1) + Math.floor((px - x0) / cell) + 1] = 1; };
  for (const n of nodes) take(x[n], y[n]);
  if (pairs.length / 2 <= EDGES) {
    for (let i = 0; i < pairs.length; i += 2) {
      const [a, b] = [pairs[i], pairs[i + 1]];
      const steps = Math.ceil(Math.hypot(x[b] - x[a], y[b] - y[a]) / cell);
      for (let s = 1; s < steps; s++) take(x[a] + ((x[b] - x[a]) * s) / steps, y[a] + ((y[b] - y[a]) * s) / steps);
    }
  }
  for (let r = 1; r <= rows; r++) for (let c = 1; c <= cols; c++) {
    const i = r * (cols + 1) + c;
    sums[i] += sums[i - 1] + sums[i - cols - 1] - sums[i - cols - 2];
  }

  const [nc, nr] = [Math.ceil(bw / cell), Math.ceil(bh / cell)];
  let best = [x1, cy];
  let least = Infinity;
  for (let r = 0; r + nr <= rows; r++) for (let c = 0; c + nc <= cols; c++) {
    const [px, py] = [x0 + (c + nc / 2) * cell, y0 + (r + nr / 2) * cell];
    const far = Math.hypot((px - cx) / WIDE, py - cy);
    if (far >= least) continue;
    const [i, j] = [r * (cols + 1), (r + nr) * (cols + 1)];
    if (sums[j + c + nc] - sums[j + c] - sums[i + c + nc] + sums[i + c]) continue;
    least = far;
    best = [px, py];
  }
  return best;
}
