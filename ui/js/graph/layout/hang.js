// What hangs from a node: leaves (nodes with one edge) and tails (lines of nodes that end). They are left out while
// the rest is arranged, and then go around it: tails where there is most room, and leaves in a disc that flows
// around everything that is there, so no edge has to be longer than it needs.

const APART = 56;    // between leaves
const INNER = 120;   // from a node to its first leaves
const RING = 24;     // leaves that go in one circle; more fill a disc
const FIRST = 110;   // from a node to the first of its tail
const LANE = 20;     // kept free at each side of an edge
const TURN = 2.39996; // the angle between a leaf and the next, that fills a disc evenly
const AREA = (APART * APART) / Math.PI;

const ringOf = (leaves) => Math.max(INNER, (leaves * APART) / (2 * Math.PI));

/** The room that a node with so many leaves needs around it. */
export const roomFor = (leaves) => (!leaves ? 0 : leaves <= RING ? ringOf(leaves) : Math.sqrt(INNER * INNER + leaves * AREA));

/**
 * Find what hangs in a graph. near: the neighbors of each node; fixed(i): whether it has its place already.
 * Returns { hung: 1 for each node left out, lines: Map of node to the lines that hang from it, each from it outwards }.
 */
export function findHanging(near, fixed) {
  const hung = new Uint8Array(near.length);
  const lines = new Map();
  for (let i = 0; i < near.length; i++) {
    if (near[i].length !== 1 || fixed(i)) continue;
    const line = [i];
    let before = i;
    let at = near[i][0];
    while (near[at].length === 2 && !fixed(at)) {
      line.push(at);
      [before, at] = [at, near[at][0] === before ? near[at][1] : near[at][0]];
    }
    if (near[at].length === 1 && !fixed(at)) continue; // the whole group is one line: it hangs from nothing
    for (const n of line) hung[n] = 1;
    if (!lines.has(at)) lines.set(at, []);
    lines.get(at).push(line.reverse());
  }
  return { hung, lines };
}

/** The places that are taken. */
function createSpots() {
  const cells = new Map();
  const key = (cx, cy) => cx * 4_194_304 + cy;
  return {
    add(x, y) {
      const k = key(Math.floor(x / APART), Math.floor(y / APART));
      if (cells.has(k)) cells.get(k).push(x, y);
      else cells.set(k, [x, y]);
    },
    free(x, y, d) {
      const [cx, cy] = [Math.floor(x / APART), Math.floor(y / APART)];
      for (let a = cx - 1; a <= cx + 1; a++) {
        for (let b = cy - 1; b <= cy + 1; b++) {
          const cell = cells.get(key(a, b));
          if (cell) for (let i = 0; i < cell.length; i += 2) if ((cell[i] - x) ** 2 + (cell[i + 1] - y) ** 2 < d * d) return false;
        }
      }
      return true;
    },
  };
}

/** Give their places to what hangs from these nodes. x, y: of all nodes, by number; near: as for findHanging(). */
export function placeHanging(nodes, lines, x, y, near, hung) {
  const spots = createSpots();
  for (const n of nodes) spots.add(x[n], y[n]);
  const hosts = nodes.filter((n) => lines.has(n)).sort((a, b) => lines.get(b).length - lines.get(a).length);
  for (const n of hosts) {
    const mine = lines.get(n);
    const leaves = mine.filter((l) => l.length === 1).map((l) => l[0]);
    const taken = near[n].filter((m) => !hung[m]).map((m) => Math.atan2(y[m] - y[n], x[m] - x[n]));
    const lanes = near[n].length - mine.length <= 60 ? near[n].filter((m) => !hung[m]).map((m) => [x[m] - x[n], y[m] - y[n]]) : [];
    for (const line of mine.filter((l) => l.length > 1).sort((a, b) => b.length - a.length)) taken.push(tail(n, line, taken, roomFor(leaves.length)));
    if (leaves.length <= RING) ring(n, leaves, taken);
    else disc(n, leaves, lanes);
  }

  function put(n, px, py) {
    x[n] = px;
    y[n] = py;
    spots.add(px, py);
  }

  /** A line of nodes: straight through the leaves of its node, and then in waves, so it takes less room. */
  function tail(n, line, taken, room) {
    let best = 0;
    let least = Infinity;
    const length = Math.min(line.length * 60 + FIRST, 3000);
    for (let i = 0; i < 48; i++) {
      const a = (i / 48) * Math.PI * 2;
      let cost = 0;
      for (const t of taken) cost += Math.max(0, 0.9 - Math.abs(Math.atan2(Math.sin(a - t), Math.cos(a - t)))) * 6;
      for (let d = FIRST; d < length; d += APART) if (!spots.free(x[n] + Math.cos(a) * d, y[n] + Math.sin(a) * d, APART)) cost += 1;
      if (cost < least) { least = cost; best = a; }
    }
    const [ux, uy] = [Math.cos(best), Math.sin(best)];
    let d = FIRST;
    let waves = 0;
    let [bx, by] = [x[n], y[n]];
    for (const m of line) {
      const side = line.length > 8 ? Math.sin(waves * 0.75) * 95 * Math.min(1, waves / 4) : 0;
      put(m, x[n] + ux * d - uy * side, y[n] + uy * d + ux * side);
      spots.add((bx + x[m]) / 2, (by + y[m]) / 2); // its edge
      [bx, by] = [x[m], y[m]];
      if (line.length > 8 && d > room) waves += 1;
      d += waves ? 62 : 95;
    }
    return best;
  }

  /** Few leaves: in a circle, spread over the gaps between the other edges. */
  function ring(n, leaves, taken) {
    if (!leaves.length) return;
    const edges = [...taken].sort((a, b) => a - b);
    const gaps = edges.length ? edges.map((a, i) => ({ from: a, size: i + 1 < edges.length ? edges[i + 1] - a : edges[0] + Math.PI * 2 - a, count: 0 })) : [{ from: 0, size: Math.PI * 2, count: 0, whole: true }];
    const part = (g) => g.size / (g.count + (g.whole ? 0 : 1) || 0.5);
    for (let i = 0; i < leaves.length; i++) {
      const widest = gaps.reduce((a, b) => (part({ ...b, count: b.count + 1 }) > part({ ...a, count: a.count + 1 }) ? b : a));
      widest.count += 1;
    }
    let i = 0;
    for (const g of gaps) {
      for (let k = 1; k <= g.count; k++) {
        const a = g.from + part(g) * k;
        let r = ringOf(leaves.length);
        for (let tries = 0; tries < 8 && !spots.free(x[n] + Math.cos(a) * r, y[n] + Math.sin(a) * r, APART * 0.7); tries++) r += APART / 2;
        put(leaves[i++], x[n] + Math.cos(a) * r, y[n] + Math.sin(a) * r);
      }
    }
  }

  /** Many leaves: a disc that is filled from the inside, but for what is there and the edges that cross it. */
  function disc(n, leaves, lanes) {
    let i = 0;
    const most = leaves.length * 6 + 500;
    for (const leaf of leaves) {
      for (; ; i++) {
        const r = Math.sqrt(INNER * INNER + i * AREA);
        const [dx, dy] = [Math.cos(i * TURN) * r, Math.sin(i * TURN) * r];
        if (i < most && (!spots.free(x[n] + dx, y[n] + dy, APART * 0.72) || lanes.some(([lx, ly]) => crosses(dx, dy, lx, ly)))) continue;
        i += 1;
        put(leaf, x[n] + dx, y[n] + dy);
        break;
      }
    }
  }
}

/** Whether a place is on the way to another, both from the same node. */
function crosses(dx, dy, lx, ly) {
  const length = Math.hypot(lx, ly) || 1;
  const along = (dx * lx + dy * ly) / length;
  return along > 0 && along < length && Math.abs(dx * ly - dy * lx) / length < LANE;
}
