// Where the graph is looked at from: sigma's camera, in our terms. k is the zoom (1 is 100%), and places are
// those of the nodes.

/** The least and the most; of many, without the few that are far from the rest. */
function ends(values) {
  const list = Float64Array.from(values).sort();
  const skip = list.length > 2000 ? Math.floor(list.length * 0.004) : 0;
  return [list[skip], list[list.length - 1 - skip]];
}

const GLIDE = { easing: "cubicInOut" };

/**
 * size() gives { w, h } of the stage; covered(), how many pixels the card hides at its right; beside(), how
 * many the legend takes at its left, which only fit() minds.
 */
export function createCamera({ sigma, size, covered, beside }) {
  const camera = sigma.getCamera();
  const screen = (x, y) => sigma.graphToViewport({ x, y: -y });
  /** The state of sigma's camera that has a place in the middle of the stage. */
  const stateAt = (x, y, k) => ({ ...sigma.viewportToFramedGraph(screen(x, y)), ratio: 1 / k });

  const cam = {
    get k() { return 1 / camera.ratio; },
    /** [x, y] in the stage, of a place. */
    screen(x, y) { const p = screen(x, y); return [p.x, p.y]; },
    /** The same for many: a place is at ox + x * k, oy + y * k. */
    plane() { const p = screen(0, 0); return { ox: p.x, oy: p.y, k: cam.k }; },
    /** The place in the middle of the stage. */
    middle() { const { w, h } = size(); const p = sigma.viewportToGraph({ x: w / 2, y: h / 2 }); return [p.x, -p.y]; },
    look(x, y, k = cam.k, ms = 420) {
      const state = stateAt(x, y, k);
      if (ms) camera.animate(state, { duration: ms, ...GLIDE });
      else camera.setState(state);
    },
    /** Zoom on the middle of what can be seen. */
    zoom(factor) {
      const k = camera.getBoundedRatio(1 / (cam.k * factor)) ** -1;
      const [x, y] = cam.middle();
      const half = covered() / 2;
      cam.look(x - half / cam.k + half / k, y, k, 220);
    },
    /** Show all these places: [[x, y]]. */
    fit(places, ms = 520) {
      if (!places.length) return;
      const [x0, x1] = ends(places.map((p) => p[0]));
      const [y0, y1] = ends(places.map((p) => p[1]));
      const { w, h } = size();
      const left = w - covered() > 700 ? beside() : 0; // in a narrow stage there is no room to spare
      const k = Math.min(Math.max(80, w - covered() - left - 170) / Math.max(x1 - x0, 1), Math.max(80, h - 150) / Math.max(y1 - y0, 1), 1.25);
      camera.maxRatio = Math.max(12, 2 / k); // as a setting, sigma would read the whole graph again
      cam.look((x0 + x1) / 2 + (covered() - left) / 2 / k, (y0 + y1) / 2, k, ms);
    },
    /** Whether a place can't be seen: out of the stage, or under the card. */
    outside([x, y]) {
      const { w, h } = size();
      const [a, b] = cam.screen(x, y);
      return a < 50 || b < 50 || a > w - 50 - covered() || b > h - 50;
    },
  };
  return cam;
}
