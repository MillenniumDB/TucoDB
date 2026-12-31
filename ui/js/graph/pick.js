// The edge under the pointer in a large graph. sigma can tell too, but then it draws every edge twice.

const NEAR = 6;     // pixels
const FAR = 0.1;    // zoom: from further out, there is an edge under the pointer almost anywhere

/** The closest edge to a place on the stage, or null. */
export function edgeAt(graph, cam, x, y) {
  if (cam.k < FAR) return null;
  const { ox, oy, k } = cam.plane();
  const [px, py] = [(x - ox) / k, (y - oy) / k];
  let best = null;
  let least = (NEAR / k) ** 2;
  for (const e of graph.links) {
    const { s, t } = e;
    const [dx, dy] = [t.x - s.x, t.y - s.y];
    const at = Math.max(0, Math.min(1, ((px - s.x) * dx + (py - s.y) * dy) / (dx * dx + dy * dy || 1)));
    const d = (s.x + dx * at - px) ** 2 + (s.y + dy * at - py) ** 2;
    if (d < least) { least = d; best = e; }
  }
  return best;
}
