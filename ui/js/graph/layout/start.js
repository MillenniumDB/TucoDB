// Where nodes start before the forces refine them: each place follows from its distance, in edges, to a few others
// (pivot MDS). That untangles what moving nodes little by little can't.

const PIVOTS = 24;
const MANY = 2000; // nodes: more need room from the start, or pushing each other away takes long
const EACH = 100;  // the side of the room that each of them gets

/** near: the neighbors of each node, as numbers; all are joined. long: about how long an edge is. Returns [xs, ys]. */
export function startPlaces(near, long) {
  const count = near.length;
  // Pivots: the most connected node, then always the one furthest from those there are
  const columns = [];
  const nearest = new Float64Array(count).fill(Infinity);
  let next = near.reduce((best, list, i) => (list.length > near[best].length ? i : best), 0);
  while (columns.length < Math.min(PIVOTS, count)) {
    const steps = stepsFrom(near, next);
    columns.push(steps.map((d) => d * d));
    next = 0;
    for (let i = 0; i < count; i++) {
      nearest[i] = Math.min(nearest[i], steps[i]);
      if (nearest[i] > nearest[next]) next = i;
    }
    if (!nearest[next]) break;
  }
  center(columns, count);
  const [xs, ys] = mainAxes(columns).map((v) => Float64Array.from({ length: count }, (_, i) => columns.reduce((sum, c, j) => sum + c[i] * v[j], 0)));

  let sum = 0;
  let edges = 0;
  near.forEach((list, i) => { for (const j of list) if (j > i) { sum += Math.hypot(xs[i] - xs[j], ys[i] - ys[j]); edges += 1; } });
  let scale = sum ? (long * edges) / sum : 1;
  if (count > MANY) {
    let wide = 0;
    for (let i = 0; i < count; i++) wide += xs[i] * xs[i] + ys[i] * ys[i];
    scale = Math.max(scale, (EACH * count) / Math.sqrt(2 * Math.PI * wide || 1));
  }
  for (let i = 0; i < count; i++) {
    // Those as far from everything as another would share its place, so they fan out
    const r = 6 * Math.sqrt(i + 0.5);
    xs[i] = xs[i] * scale + Math.cos(i * 2.4) * Math.min(r, 60);
    ys[i] = ys[i] * scale + Math.sin(i * 2.4) * Math.min(r, 60);
  }
  return [xs, ys];
}

/** How many edges away from one each node is. */
function stepsFrom(near, first) {
  const steps = new Float64Array(near.length).fill(-1);
  steps[first] = 0;
  const line = [first];
  for (const i of line) {
    for (const j of near[i]) {
      if (steps[j] >= 0) continue;
      steps[j] = steps[i] + 1;
      line.push(j);
    }
  }
  return steps;
}

/** Take the means of rows and columns off. */
function center(columns, count) {
  const mean = (c) => c.reduce((sum, d) => sum + d, 0) / count;
  const rows = new Float64Array(count);
  for (const c of columns) for (let i = 0; i < count; i++) rows[i] += c[i] / columns.length;
  const total = mean(rows);
  for (const c of columns) {
    const m = mean(c);
    for (let i = 0; i < count; i++) c[i] = -(c[i] - m - rows[i] + total) / 2;
  }
}

/** The two directions in which the rows differ the most. */
function mainAxes(columns) {
  const dot = (a, b) => { let sum = 0; for (let i = 0; i < a.length; i++) sum += a[i] * b[i]; return sum; };
  const table = columns.map((a) => columns.map((b) => dot(a, b)));
  const axes = [];
  for (let k = 0; k < 2; k++) {
    let v = columns.map((_, i) => Math.cos(i * 1.7 + k) + 0.1);
    for (let turn = 0; turn < 60; turn++) {
      v = table.map((row) => dot(row, v));
      for (const u of axes) { const d = dot(v, u); v = v.map((x, i) => x - d * u[i]); }
      const length = Math.hypot(...v) || 1;
      v = v.map((x) => x / length);
    }
    axes.push(v);
  }
  return axes;
}
