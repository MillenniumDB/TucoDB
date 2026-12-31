// Finds a place for every node. Leaves and tails are set aside (hang.js); each group of joined nodes gets places
// from its distances (start.js) that the forces refine (forces.js); what was set aside goes around it; and the
// groups are put side by side. New nodes that nothing joins to those already there go to a free place near the middle
// (spot.js): the forces would only push them away. The same graph always gives the same picture.

import { refine } from "./forces.js";
import { findHanging, placeHanging, roomFor } from "./hang.js";
import { freeSpot } from "./spot.js";
import { startPlaces } from "./start.js";

const LONG = 145; // about how long an edge is
const GAP = 110;  // between groups
const WIDE = 1.6; // the shape of the whole
const SOME = 2000; // nodes: with more, new ones are placed looking only at what is this close:
const CLOSE = 800;

/**
 * count nodes, numbered from 0; pairs: [a, b, a, b, ...], each two joined nodes once; x, y: where they are, which it
 * changes; known: 1 for each that stays about where it is, or null to arrange everything from scratch; rough: quick,
 * without refining, to have something to show.
 */
export function arrange({ count, pairs, x, y, known, rough = false }) {
  const near = nearOf(count, pairs);
  const apart = known && apartOf(near, known);
  if (known) freeLeaves(near, known);
  const { hung, lines } = findHanging(near, (i) => !!known?.[i]);
  const all = Array.from({ length: count }, (_, i) => i);
  const core = all.filter((i) => !hung[i] && !apart?.has(i));
  const solve = (nodes, from) => {
    const at = new Map(nodes.map((n, i) => [n, i]));
    const inner = nodes.map((n) => near[n].filter((m) => at.has(m)).map((m) => at.get(m)));
    const size = Float64Array.from(nodes, (n) => roomFor(lines.get(n)?.filter((l) => l.length === 1).length ?? 0));
    const [px, py] = from ? [Float64Array.from(nodes, (n) => x[n]), Float64Array.from(nodes, (n) => y[n])]
      : startPlaces(inner, LONG + 2 * (size.reduce((sum, r) => sum + r, 0) / size.length));
    if (!rough) refineInOrder(px, py, inner, size, from);
    nodes.forEach((n, i) => { x[n] = px[i]; y[n] = py[i]; });
    placeHanging(nodes, lines, x, y, near, hung);
  };

  if (known) {
    if (core.some((n) => !known[n] || lines.has(n))) addTo();
    putApart(apart, { count, pairs, x, y });
    return;
  }
  function addTo() {
    const nodes = core.length > SOME ? closeTo(core.filter((n) => !known[n] || lines.has(n)), core, x, y) : core;
    solve(nodes, Uint8Array.from(nodes, (n) => known[n]));
  }
  const { groups, alone } = groupsOf(core, near, hung);
  const boxes = groups.map((group) => {
    solve(group, null);
    return boxOf(group.flatMap((n) => [n, ...(lines.get(n) ?? []).flat()]), x, y);
  });
  if (alone.length) {
    const wide = Math.ceil(Math.sqrt(alone.length * WIDE));
    alone.forEach((n, i) => { x[n] = (i % wide) * 90; y[n] = Math.floor(i / wide) * 90; });
    boxes.push(boxOf(alone, x, y));
  }
  pack(boxes, x, y);
}

function nearOf(count, pairs) {
  const near = Array.from({ length: count }, () => []);
  for (let i = 0; i < pairs.length; i += 2) {
    near[pairs[i]].push(pairs[i + 1]);
    near[pairs[i + 1]].push(pairs[i]);
  }
  return near;
}

/** The new nodes that no path joins to one that was there: a Set. */
function apartOf(near, known) {
  const apart = new Set();
  const seen = new Uint8Array(near.length);
  for (let i = 0; i < near.length; i++) {
    if (known[i] || seen[i]) continue;
    seen[i] = 1;
    const group = [i];
    let joined = false;
    for (const a of group) for (const b of near[a]) {
      if (known[b]) joined = true;
      else if (!seen[b]) { seen[b] = 1; group.push(b); }
    }
    if (!joined) for (const n of group) apart.add(n);
  }
  return apart;
}

/** Arrange these on their own, and put them together where there is room. */
function putApart(apart, { count, pairs, x, y }) {
  if (!apart.size) return;
  const nodes = [...apart];
  const at = new Map(nodes.map((n, i) => [n, i]));
  const own = [];
  const others = [];
  for (let i = 0; i < pairs.length; i += 2) {
    if (apart.has(pairs[i])) own.push(at.get(pairs[i]), at.get(pairs[i + 1]));
    else others.push(pairs[i], pairs[i + 1]);
  }
  const [px, py] = [new Float64Array(nodes.length), new Float64Array(nodes.length)];
  arrange({ count: nodes.length, pairs: own, x: px, y: py, known: null });
  const box = boxOf(nodes.map((_, i) => i), px, py);
  const [w, h] = [box.w - GAP, box.h - GAP];
  const taken = Array.from({ length: count }, (_, i) => i).filter((i) => !apart.has(i));
  const [cx, cy] = freeSpot({ w, h }, x, y, taken, others);
  nodes.forEach((n, i) => { x[n] = px[i] - box.x - w / 2 + cx; y[n] = py[i] - box.y - h / 2 + cy; });
}

/** Place only the new nodes that nothing joins to the rest, if they are few enough not to wait for. Returns a Set of them. */
export function arrangeApart(problem, most) {
  const apart = apartOf(nearOf(problem.count, problem.pairs), problem.known);
  if (apart.size > most) return new Set();
  putApart(apart, problem);
  return apart;
}

/** The leaves of a node that gets new ones are placed again with them, or the old ones would be in the way. */
function freeLeaves(near, known) {
  near.forEach((list, i) => {
    if (list.length !== 1 || known[i]) return;
    const host = list[0];
    if (known[host] !== 1) return;
    known[host] = 2; // seen
    for (const m of near[host]) if (near[m].length === 1) known[m] = 0;
  });
}

/** The nodes that are close to some of them, those included. */
function closeTo(some, nodes, x, y) {
  const key = (a, b) => a * 4_194_304 + b;
  const cells = new Set();
  for (const n of some) {
    const [a, b] = [Math.floor(x[n] / CLOSE), Math.floor(y[n] / CLOSE)];
    for (let i = -1; i <= 1; i++) for (let j = -1; j <= 1; j++) cells.add(key(a + i, b + j));
  }
  return nodes.filter((n) => cells.has(key(Math.floor(x[n] / CLOSE), Math.floor(y[n] / CLOSE))));
}

/** refine(), with the nodes sorted by where they are: much faster when they are many, as close ones are read together. */
function refineInOrder(x, y, near, size, known) {
  if (x.length < 2000) { refine(x, y, near, size, known); return; }
  const cell = (i) => Math.floor(y[i] / 400);
  const order = Array.from(x, (_, i) => i).sort((a, b) => cell(a) - cell(b) || (cell(a) % 2 ? x[b] - x[a] : x[a] - x[b]));
  const at = new Int32Array(order.length);
  order.forEach((n, i) => { at[n] = i; });
  const pick = (list) => list && list.constructor.from(order, (n) => list[n]);
  const [px, py] = [pick(x), pick(y)];
  refine(px, py, order.map((n) => near[n].map((m) => at[m])), pick(size), pick(known));
  order.forEach((n, i) => { x[n] = px[i]; y[n] = py[i]; });
}

/** Groups of nodes that are joined, and the nodes that are alone. */
function groupsOf(nodes, near, hung) {
  const seen = new Uint8Array(near.length);
  const groups = [];
  const alone = [];
  for (const n of nodes) {
    if (seen[n]) continue;
    seen[n] = 1;
    if (!near[n].length) { alone.push(n); continue; }
    const group = [n];
    for (const a of group) for (const b of near[a]) if (!hung[b] && !seen[b]) { seen[b] = 1; group.push(b); }
    groups.push(group);
  }
  return { groups, alone };
}

function boxOf(nodes, x, y) {
  let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
  for (const n of nodes) {
    x0 = Math.min(x0, x[n]);
    y0 = Math.min(y0, y[n]);
    x1 = Math.max(x1, x[n]);
    y1 = Math.max(y1, y[n]);
  }
  return { nodes, x: x0, y: y0, w: x1 - x0 + GAP, h: y1 - y0 + GAP };
}

/** Put the boxes side by side in rows, the tallest first. */
function pack(boxes, x, y) {
  boxes.sort((a, b) => b.h - a.h);
  const full = boxes.reduce((most, b) => Math.max(most, b.w), Math.sqrt(boxes.reduce((sum, b) => sum + b.w * b.h, 0) * WIDE));
  let top = 0;
  for (let i = 0; i < boxes.length;) {
    const row = [];
    let w = 0;
    while (i < boxes.length && (!row.length || w + boxes[i].w <= full)) { row.push(boxes[i]); w += boxes[i++].w; }
    let left = (full - w) / 2;
    for (const b of row) {
      for (const n of b.nodes) { x[n] += left - b.x; y[n] += top - b.y + (row[0].h - b.h) / 2; }
      left += b.w;
    }
    top += row[0].h;
  }
}
