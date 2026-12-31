// Dragging a node: those around it come along, less the more edges away they are. Each node moves, a bit on
// every step, to where its neighbors would have it, so nothing can fly off. No node is held to a place: when the
// dragged one is dropped, it and its neighbors come together where it is.

const REACH = 400;  // nodes that can move, the closest to the dragged one by edges
const STAY = [0, 0.12, 0.6, 2.5]; // how much a node keeps to its place, by how many edges away it is
const HEAVY = 8;    // once dropped, a node with this many edges or more hardly leaves where it was put
const FAR = STAY.length; // from this many edges away, they don't move
const ROOM = 58;    // around the dragged node and those that come along
const ALONG = 60;   // how many of those make room
const RATE = 0.2;   // the part of the way made on each step
const STEP = 16;    // ms of each step
const REST = 1200;  // ms it goes on for, once dropped or held still

export function createDrag({ graph }) {
  let held = null;
  let goal = [0, 0];
  let body = null; // { all: points, front: those that make room }
  let left = 0;    // ms until it rests
  let late = 0;

  /** The nodes around one, the closest first: Map of node to how many edges away it is. */
  function around(node, steps) {
    const away = new Map([[node, 0]]);
    for (const [n, d] of away) {
      if (d >= steps) break;
      for (const m of n.near) if (!m.off && !away.has(m) && away.size < REACH) away.set(m, d + 1);
    }
    return away;
  }

  /** near: only its neighbors come along (in a large graph the others are not drawn again meanwhile). */
  function start(node, near = false) {
    graph.motion = null;
    const away = around(node, near ? 1 : FAR - 1);
    // In a small graph the rest makes room too
    if (graph.nodes.length <= REACH) for (const n of graph.nodes) if (!n.off && !away.has(n)) away.set(n, FAR - 1);
    const at = new Map([...away].map(([n, d]) => [n, { n, x: n.x, y: n.y, x0: n.x, y0: n.y, stay: STAY[d], links: [] }]));
    for (const p of at.values()) {
      for (const m of p.n.near) {
        if (m.off) continue;
        const [dx, dy] = [p.x - m.x, p.y - m.y];
        // Around the dragged node, if it has fewer edges than the other one, only the length counts: it can go round
        const turns = (p.n === node && node.near.size <= m.near.size) || (m === node && node.near.size <= p.n.near.size);
        p.links.push({ to: at.get(m) ?? { x: m.x, y: m.y }, dx, dy, length: turns ? Math.max(Math.hypot(dx, dy), ROOM) : 0 });
      }
    }
    const all = [...at.values()];
    body = { node, all, front: all.filter((p) => p.n === node || node.near.has(p.n)).slice(0, ALONG) };
    held = node;
    goal = [node.x, node.y];
    left = 0;
    late = 0;
  }

  /** Where the neighbors of a point would have it, and its own place. */
  function wanted(p) {
    let x = 0;
    let y = 0;
    for (const { to, dx, dy, length } of p.links) {
      if (length) {
        const [ux, uy] = [p.x - to.x, p.y - to.y];
        const d = Math.hypot(ux, uy) || 1;
        x += to.x + (ux / d) * length;
        y += to.y + (uy / d) * length;
      } else {
        x += to.x + dx;
        y += to.y + dy;
      }
    }
    const count = p.links.length;
    const stay = count ? p.stay : 1;
    const whole = (count ? 1 : 0) + stay;
    return [((count ? x / count : 0) + p.x0 * stay) / whole, ((count ? y / count : 0) + p.y0 * stay) / whole];
  }

  function once() {
    const { all, front } = body;
    for (const p of all) {
      const [x, y] = p.n === held ? goal : wanted(p);
      const rate = p.n === held ? 1 : RATE;
      p.x += (x - p.x) * rate;
      p.y += (y - p.y) * rate;
    }
    for (const a of front) {
      for (const b of all) {
        if (a === b) continue;
        const [dx, dy] = [b.x - a.x, b.y - a.y];
        const d = Math.hypot(dx, dy);
        if (d >= ROOM) continue;
        const room = Math.min(ROOM, Math.hypot(b.x0 - a.x0, b.y0 - a.y0) || ROOM); // some were closer already
        if (d >= room) continue;
        const k = ((room - d) / (d || 1)) * 0.25;
        if (b.n !== held) { b.x += (dx || 1) * k; b.y += dy * k; }
        if (a.n !== held) { a.x -= (dx || 1) * k; a.y -= dy * k; }
      }
    }
  }

  return {
    get node() { return held; },
    /** The one that is dragged, or that was and still settles. */
    get busy() { return body?.node ?? null; },
    start,
    move(x, y) {
      if (!held) return;
      goal = [x, y];
      left = REST;
    },
    end() {
      if (held && body && left > 0) {
        // From here on, their places are the ones they have now
        for (const p of body.all) {
          p.x0 = p.x;
          p.y0 = p.y;
          if (p.n === held) p.stay = (Math.min(held.near.size, HEAVY) / HEAVY) * 3;
        }
        left = REST;
      }
      held = null;
    },
    stop() { held = null; body = null; },
    /** One frame, of dt ms. Returns the nodes that moved. */
    step(dt) {
      if (!body || left <= 0) {
        if (!held) body = null;
        return [];
      }
      for (late += dt; late >= STEP; late -= STEP) {
        once();
        left -= STEP;
      }
      const moved = [];
      for (const p of body.all) {
        if (Math.abs(p.x - p.n.x) + Math.abs(p.y - p.n.y) < 0.05) continue;
        [p.n.x, p.n.y] = [p.x, p.y];
        moved.push(p.n);
      }
      return moved;
    },
  };
}
