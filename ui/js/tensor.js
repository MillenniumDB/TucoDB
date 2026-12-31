// A tensor as small bars, and on hover a floating card with a bar for every number. Long ones are drawn in
// groups: each small bar is the strongest number of its group.

import { h } from "./dom.js";

/** With this many numbers or fewer, they are read better as they are. */
const FEW = 8;
const BARS = 72;
const GAP = 3;     // between the rows of the card
const ROW = 22;
const LISTED = 10; // numbers written out in the card

export const isTensor = (v) => v?.constructor?.name === "Tensor";
/** Whether it is better drawn as bars than written. */
export const hasBars = (v) => isTensor(v) && v.dim > FEW;

const short = (x) => String(+x.toFixed(4));
const count = (n) => n.toLocaleString("en-US");
const barsOf = (data) => Math.min(data.length, BARS);
/** The numbers that small bar i stands for: [from, to). */
const group = (data, i) => {
  const from = Math.floor((i * data.length) / barsOf(data));
  return [from, Math.max(Math.floor(((i + 1) * data.length) / barsOf(data)), from + 1)];
};
const strongest = (data, from, to) => {
  let best = 0;
  for (let i = from; i < to; i++) if (Math.abs(data[i]) > Math.abs(best)) best = data[i];
  return best;
};

/** One bar as a path; with negatives, it grows from the middle. */
function bar(x, y, width, height, share, signed) {
  const size = Math.max(0.7, Math.abs(share) * (signed ? height / 2 : height));
  const top = signed ? (share < 0 ? height / 2 : height / 2 - size) : height - size;
  return `M${x} ${(y + top).toFixed(1)}h${width}v${size.toFixed(1)}h-${width}z`;
}

let card = null;

export function hideTensor() {
  if (card) card.hidden = true;
}

const drawings = new WeakMap(); // tensor → the path of its small bars: rows come and go as the results scroll

function drawingOf(tensor) {
  if (drawings.has(tensor)) return drawings.get(tensor);
  const data = tensor.toTypedArray();
  const n = barsOf(data);
  const values = Array.from({ length: n }, (_, i) => strongest(data, ...group(data, i)));
  const max = Math.max(...values.map(Math.abs)) || 1;
  const signed = values.some((v) => v < 0);
  const path = values.map((v, i) => bar(i * 4 + 0.5, 2, 3, 30, v / max, signed)).join("");
  drawings.set(tensor, path);
  return path;
}

/** The small bars of a tensor. name: what the card is titled. */
export function tensorBars(tensor, name) {
  const n = Math.min(tensor.dim, BARS);
  const el = h("div", { class: "tensor", role: "img", "aria-label": `${name}: ${count(tensor.dim)} numbers` });
  el.innerHTML = `<svg viewBox="0 0 ${n * 4} 34" preserveAspectRatio="none"><rect y="0" width="4" height="34" x="-9"/><path d="${drawingOf(tensor)}"/></svg>`;
  const mark = el.querySelector("rect");
  let shown = -1;
  const leave = () => { shown = -1; mark.setAttribute("x", -9); hideTensor(); };
  el.addEventListener("pointermove", (e) => {
    const r = el.getBoundingClientRect();
    const i = Math.max(0, Math.min(n - 1, Math.floor(((e.clientX - r.left) / r.width) * n)));
    if (i === shown) return;
    shown = i;
    mark.setAttribute("x", i * 4);
    showCard(el, tensor, tensor.toTypedArray(), name, i);
  });
  el.addEventListener("pointerleave", leave);
  return el;
}

function showCard(el, tensor, data, name, i) {
  if (!card) document.body.append(card = h("div", { class: "tensor-card", role: "tooltip", hidden: true }));
  const [from, to] = group(data, i);
  const across = data.length > 1024 ? 128 : data.length > 256 ? 64 : 32;
  const wide = across === 128 ? 4 : 6;
  const rows = Math.ceil(data.length / across);
  const fit = Math.max(3, Math.min(rows, 16, Math.floor((innerHeight - 134) / (ROW + GAP))));
  const first = Math.max(0, Math.min(rows - fit, Math.floor(from / across) - (fit >> 1)));
  const start = first * across;
  const end = Math.min(data.length, start + fit * across);

  let [max, low, high] = [0, Infinity, -Infinity];
  for (const v of data) {
    max = Math.max(max, Math.abs(v));
    low = Math.min(low, v);
    high = Math.max(high, v);
  }
  let [others, now, text] = ["", "", ""];
  for (let j = start; j < end; j++) {
    const column = (j - start) % across;
    const y = Math.floor((j - start) / across) * (ROW + GAP);
    const path = bar(44 + column * wide, y, wide - 1, ROW, data[j] / (max || 1), low < 0);
    if (j >= from && j < to) now += path;
    else others += path;
    if (!column) text += `<text x="36" y="${y + ROW / 2 + 3.5}" text-anchor="end">${count(j + 1)}</text>`;
  }
  const width = 46 + across * wide;
  const drawing = h("div");
  drawing.innerHTML = `<svg width="${width}" height="${Math.ceil((end - start) / across) * (ROW + GAP)}">${text}<path d="${others}"/><path class="now" d="${now}"/></svg>`;
  const list = Array.from(data.slice(from, Math.min(to, from + LISTED)), short).join(", ");
  card.style.width = `${width + 24}px`;
  card.replaceChildren(
    h("div", { class: "tensor-head" }, h("b", { text: name }), h("small", { text: `${count(data.length)} × ${tensor.dtype} · ${short(low)} to ${short(high)}` })),
    drawing.firstChild,
    h("div", { class: "tensor-foot" }, to - from > 1 ? `Numbers ${count(from + 1)} to ${count(to)}: ` : `Number ${count(from + 1)}: `,
      h("code", { text: `${list}${to - from > LISTED ? ", …" : ""}` }),
      end - start < data.length && h("div", { text: `Showing ${count(start + 1)} to ${count(end)} of ${count(data.length)}` })));
  card.hidden = false;
  // At the left of what it is in (the card of a node), so it covers neither the bars nor the other values
  const side = el.closest("[data-beside]")?.getBoundingClientRect();
  const r = el.getBoundingClientRect();
  card.style.left = `${Math.max(8, side ? side.left - card.offsetWidth - 10 : Math.min(r.left, innerWidth - card.offsetWidth - 8))}px`;
  // Under it otherwise, or over it if there is no room: never on it
  const under = r.bottom + 6 + card.offsetHeight < innerHeight - 8 ? r.bottom + 6 : r.top - 6 - card.offsetHeight;
  card.style.top = `${Math.max(8, side ? Math.min(r.top - 20, innerHeight - card.offsetHeight - 8) : under)}px`;
}
