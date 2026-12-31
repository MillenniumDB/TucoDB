// The legend: a checklist of the labels and edge types in view, with their colors and how many there are.
// What is not ticked fades, or hides; the choice shows only when something is unticked. Pointing at a row
// fades the rest, and a right click has what can be done with all of its kind.

import { h } from "../dom.js";
import { icon } from "../icons.js";
import { labelColor, typeColor } from "./colors.js";
import { legendMenu } from "./menus.js";

export function createLegend({ graph, getDb }) {
  const { ticks } = graph;
  const el = h("div", { class: "g-legend g-glass", role: "group", "aria-label": "Legend", hidden: true });

  /** state: true, false or "mixed". */
  function row({ key, state, name, color, count, onTick, target, all }) {
    return h("button", {
      type: "button", class: `g-tick${state === false ? " off" : ""}${all ? " all" : ""}`, role: "checkbox", "aria-checked": String(state),
      data: { key }, style: { "--c": color },
      onClick: () => { onTick(); graph.ticked(); el.querySelector(`[data-key="${CSS.escape(key)}"]`)?.focus(); },
      onPointerenter: () => graph.hover(target ?? null),
      onContextmenu: (e) => { if (target) legendMenu(e, target, { graph }); },
    }, h("i", { class: "g-check" }, state === "mixed" ? h("b") : icon("check")),
      target && h("i", { class: target.type != null ? "g-key line" : "g-key" }),
      h("span", { text: name }), h("small", { text: count.toLocaleString("en-US") }));
  }

  function section({ kind, title, items, isOn, flip, flipAll, colorOf, target, total }) {
    if (!items.length) return [];
    const on = items.filter(([v]) => isOn(v)).length;
    const hide = (value) => () => { ticks.hides[kind] = value; graph.ticked(); };
    const choice = on < items.length && h("span", { class: "g-hide" },
      h("button", { type: "button", "aria-pressed": String(!ticks.hides[kind]), onClick: hide(false) }, "Fade"),
      h("button", { type: "button", "aria-pressed": String(ticks.hides[kind]), onClick: hide(true) }, "Hide"));
    return [
      h("h5", {}, h("span", { text: title }), choice),
      row({ key: `${kind}*`, state: on === items.length ? true : on ? "mixed" : false, name: "All", color: "var(--tx2)", count: total, all: true, onTick: flipAll }),
      ...items.map(([v, count]) => row({
        key: `${kind}:${v}`, state: isOn(v), name: v || "No label", color: colorOf(v), count, target: target(v), onTick: () => flip(v),
      })),
    ];
  }

  function draw() {
    const db = getDb();
    const labels = graph.labels();
    const types = graph.types();
    const top = el.scrollTop;
    el.hidden = !graph.nodes.length;
    el.replaceChildren(
      ...section({
        kind: "node", title: "Nodes", items: labels, total: graph.nodes.length, isOn: ticks.label, colorOf: (l) => labelColor(db, l), target: (label) => ({ label }),
        flip: (l) => ticks.flipLabel(l, labels.map(([x]) => x)), flipAll: ticks.flipAllLabels,
      }),
      ...section({
        kind: "edge", title: "Edges", items: types, total: graph.edges.size, isOn: ticks.type, colorOf: (t) => typeColor(db, t), target: (type) => ({ type }),
        flip: ticks.flipType, flipAll: () => ticks.flipAllTypes(types.map(([x]) => x)),
      }));
    el.scrollTop = top;
  }
  el.addEventListener("pointerleave", () => graph.hover(null));

  const off = graph.on((what) => { if (what === "graph" || what === "colors") draw(); });
  draw();
  return { el, dispose: off };
}
