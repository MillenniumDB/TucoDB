// How nodes push each other away. A tree of squares over them (Barnes-Hut) lets a far group push as one, and not
// each of its nodes on its own.

const DEEPEST = 40;
const CLOSE = 75;  // and closer than this, harder
const PUSH = 1000;
const LEAST = 900; // as if they were 30 apart, for closer ones

/** x, y, size: arrays with a value for each node; size: the room it needs for what hangs from it. */
export function createTree(x, y, size) {
  const count = x.length;
  const many = count > 5000;
  const FAR = many ? 300 : 600; // nodes further apart than this don't push each other
  const weight = Float64Array.from(size, (r) => 1 + r / CLOSE);
  const wide = many ? 1.44 : 0.64; // how large a square can be for its distance, squared
  const stack = new Int32Array(4 * (DEEPEST + 60));
  let room = count * 2 + 64;
  let kids = new Int32Array(room * 4);   // 0: none; > 0: a square; < 0: the point -k - 1
  let [mass, mx, my, big, side] = [0, 0, 0, 0, 0].map(() => new Float64Array(room));
  const twin = new Int32Array(count);    // the next point in the same place, + 1
  let used = 1;

  function square(width) {
    if (used === room) {
      room *= 2;
      const more = new Int32Array(room * 4);
      more.set(kids);
      kids = more;
      [mass, mx, my, big, side] = [mass, mx, my, big, side].map((old) => { const a = new Float64Array(room); a.set(old); return a; });
    }
    kids.fill(0, used * 4, used * 4 + 4);
    side[used] = width;
    return used++;
  }

  const tree = {
    build() {
      let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
      for (let i = 0; i < count; i++) {
        x0 = Math.min(x0, x[i]);
        y0 = Math.min(y0, y[i]);
        x1 = Math.max(x1, x[i]);
        y1 = Math.max(y1, y[i]);
      }
      used = 1;
      twin.fill(0);
      const width = Math.max(x1 - x0, y1 - y0) + 1;
      square(width);
      for (let i = 0; i < count; i++) put(i, x0, y0, width);
      // Squares come after the one they are in: from the last, each adds up what is in it
      for (let s = used - 1; s > 0; s--) {
        let [m, sx, sy, b] = [0, 0, 0, 0];
        for (let k = s * 4; k < s * 4 + 4; k++) {
          const kid = kids[k];
          if (kid > 0) {
            m += mass[kid];
            sx += mx[kid] * mass[kid];
            sy += my[kid] * mass[kid];
            b = Math.max(b, big[kid]);
          }
          for (let p = kid < 0 ? -kid : 0; p; p = twin[p - 1]) {
            m += weight[p - 1];
            sx += x[p - 1] * weight[p - 1];
            sy += y[p - 1] * weight[p - 1];
            b = Math.max(b, size[p - 1]);
          }
        }
        mass[s] = m;
        mx[s] = sx / m;
        my[s] = sy / m;
        big[s] = b;
      }
    },

    /** Put in px and py what the others do to each node. */
    push(heat, px, py) {
      const [k, m, cx, cy, b, w, t] = [kids, mass, mx, my, big, side, twin];
      const push = PUSH * heat;
      for (let i = 0; i < count; i++) {
        const [xi, yi, ri, wi] = [x[i], y[i], size[i], weight[i]];
        let ax = 0;
        let ay = 0;
        let top = 0;
        stack[top++] = 1;
        while (top) {
          const s = stack[--top];
          const dx = cx[s] - xi;
          const dy = cy[s] - yi;
          const d2 = dx * dx + dy * dy;
          const reach = w[s] * 1.42 + ri + b[s];
          if (d2 > (FAR + reach) * (FAR + reach)) continue;
          if (w[s] * w[s] < d2 * wide && d2 > (CLOSE + reach) * (CLOSE + reach)) {
            const f = (push * m[s]) / Math.max(d2, LEAST);
            ax -= dx * f;
            ay -= dy * f;
            continue;
          }
          for (let q = s * 4; q < s * 4 + 4; q++) {
            if (k[q] > 0) { stack[top++] = k[q]; continue; }
            for (let p = -k[q]; p; p = t[p - 1]) {
              const j = p - 1;
              if (j === i) continue;
              let ex = x[j] - xi;
              let ey = y[j] - yi;
              if (!ex && !ey) { ex = 0.1 * (j - i); ey = 0.1; }
              const e2 = ex * ex + ey * ey;
              const room = CLOSE + ri + size[j];
              if (e2 > FAR * FAR && e2 > room * room) continue;
              let f = e2 > FAR * FAR ? 0 : (push * weight[j]) / Math.max(e2, LEAST);
              if (e2 < room * room) f += (room / Math.sqrt(e2) - 1) * 0.32 * (weight[j] / (wi + weight[j])); // the lighter one gives way
              ax -= ex * f;
              ay -= ey * f;
            }
          }
        }
        px[i] = ax;
        py[i] = ay;
      }
    },
  };

  function put(i, x0, y0, width) {
    let s = 1;
    for (let depth = 0; ; depth++) {
      width /= 2;
      const right = x[i] >= x0 + width ? 1 : 0;
      const low = y[i] >= y0 + width ? 1 : 0;
      x0 += right * width;
      y0 += low * width;
      const k = s * 4 + right + low * 2;
      const kid = kids[k];
      if (!kid) { kids[k] = -i - 1; return; }
      if (kid > 0) { s = kid; continue; }
      const j = -kid - 1;
      if (depth > DEEPEST || (x[i] === x[j] && y[i] === y[j])) { twin[i] = twin[j]; twin[j] = i + 1; return; }
      // Another is there: both go in a new square
      const inner = square(width);
      kids[k] = inner;
      const half = width / 2;
      kids[inner * 4 + (x[j] >= x0 + half ? 1 : 0) + (y[j] >= y0 + half ? 2 : 0)] = kid;
      s = inner;
    }
  }
  return tree;
}
