// The properties of a node or an edge, for its card. DRAWINGS has one entry for each kind of value:
// { is(v), draw(v, ctx) }, the first that fits. draw gives { el, wide, kind }: wide values go under their
// name and not beside it; kind is the look (css .g-v.<kind>).

import { typeName } from "../dbs.js";
import { button, h } from "../dom.js";
import { copyText, formatValue, plainValue } from "../format.js";
import { icon } from "../icons.js";
import { tensorBars } from "./tensor.js";

const LONG = 220; // characters shown before "Show all"
const ITEMS = 5;  // and items of a list

const isTensor = (v) => v?.constructor?.name === "Tensor";
const isDict = (v) => v !== null && typeof v === "object" && [Object.prototype, null].includes(Object.getPrototypeOf(v));
const none = (text) => h("i", { class: "g-none", text });
const inline = (v) => (v === null ? none("null") : Array.isArray(v) || isDict(v) ? JSON.stringify(plainValue(v)) : copyText(v));

/** A button that shows all of a value, or less of it. */
const fold = ({ open, toggle }, more) => h("button", { type: "button", class: "g-more", text: open ? "Show less" : more, onClick: toggle });

const DRAWINGS = [
  { is: isTensor, draw: (v, { name }) => ({ el: v.dim <= 8 ? h("code", { class: "g-few", text: `[${v.toArray().map((x) => +x.toFixed(4)).join(", ")}]` }) : tensorBars(v, name), wide: true }) },
  { is: Array.isArray, draw: drawList },
  { is: isDict, draw: (v) => (Object.keys(v).length ? { el: tree(v), wide: true } : { el: none("empty") }) },
  { is: (v) => typeof v === "string", draw: drawText },
  { is: () => true, draw: (v) => { const { text, kind } = formatValue(v); return { el: h("span", { text }), kind }; } },
];

function drawList(v, ctx) {
  if (!v.length) return { el: none("empty list") };
  const all = ctx.open || v.length <= ITEMS + 1;
  return {
    wide: true,
    el: h("div", {}, h("ol", { class: "g-list" }, (all ? v : v.slice(0, ITEMS)).map((x) => h("li", {}, h("span", {}, inline(x))))),
      v.length > ITEMS + 1 && fold(ctx, `Show all ${v.length.toLocaleString("en-US")}`)),
  };
}

function drawText(v, ctx) {
  if (!v) return { el: none("empty text") };
  if (/^https?:\/\/\S+$/.test(v)) return { el: h("a", { href: v, target: "_blank", rel: "noopener noreferrer", text: v.replace(/^https?:\/\//, "") }), wide: v.length > 34 };
  if (v.length <= LONG) return { el: h("span", { text: v }), wide: v.length > 44, kind: /^[\w+/=-]{32,}$/.test(v) ? "mono" : "" };
  return { wide: true, el: h("div", {}, h("div", { class: ctx.open ? "g-text open" : "g-text", text: v }), fold(ctx, `Show all ${v.length.toLocaleString("en-US")} characters`)) };
}

const tree = (v) => h("div", { class: "g-tree" }, Object.entries(v).map(([k, x]) => (isDict(x) && Object.keys(x).length
  ? [h("div", {}, h("span", { text: k })), tree(x)]
  : h("div", {}, h("span", { text: k }), inline(x)))));

/** The type of a value, with how many things it has. */
function typeText(v) {
  if (isTensor(v)) return `tensor · ${v.dim.toLocaleString("en-US")}`;
  if (Array.isArray(v)) return `list · ${v.length.toLocaleString("en-US")}`;
  return typeName(v);
}

const copyOf = (v) => (Array.isArray(v) || isDict(v) || isTensor(v) ? JSON.stringify(plainValue(v), null, isTensor(v) ? 0 : 1) : copyText(v));

/** Put text in the clipboard, and say so on the button. */
export async function copyWith(btn, text) {
  try {
    await navigator.clipboard.writeText(text);
    btn.replaceChildren(icon("check"));
    setTimeout(() => btn.replaceChildren(icon("copy")), 1200);
  } catch {
    btn.title = "The browser didn't allow it";
  }
}

/**
 * The rows of props. called: the property it is named by; opened: Set of the ones shown whole; redraw().
 */
export function propertyRows(props, { called, opened, redraw }) {
  return Object.entries(props).map(([name, v]) => {
    const { draw } = DRAWINGS.find((d) => d.is(v));
    const toggle = () => { if (!opened.delete(name)) opened.add(name); redraw(); };
    const { el, wide, kind: look } = draw(v, { name, open: opened.has(name), toggle });
    const isName = name === called;
    return h("div", { class: wide ? "g-prop wide" : "g-prop", data: { name } },
      h("div", { class: "g-k", title: isName ? `${name}: its name on the graph` : name }, isName && icon("tag"), h("span", { text: name }), h("small", { text: typeText(v) })),
      h("div", { class: `g-v ${look ?? ""}` }, el),
      h("div", { class: "g-acts" },
        button({ icon: "copy", size: "sm", title: "Copy", onClick: (e) => copyWith(e.currentTarget, copyOf(v)) })));
  });
}
