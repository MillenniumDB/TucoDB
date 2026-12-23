// The Explorer's sections (Databases, History, Snippets), VS Code style, on dockview's Paneview:
// together they fill the Explorer's height and each scrolls inside. Drag the line between two to
// resize them, drag a header to reorder them; a collapsed one shrinks to its header (animated).
// Sizes, order and which are open are kept in localStorage.

import { createPaneview } from "../../vendor/dockview/dockview-core.js";
import { h } from "../dom.js";
import { icon } from "../icons.js";

const KEY = "tucodb.explorer.v1";
const HEADER = 30; // px, matches .sec-head
const MIN_BODY = 84; // about three rows: below that a section stops shrinking

/**
 * One section. Returns { body, setCount(n), isOpen(), setOpen(b) }; mount it with stackSections().
 * weight: its share of the height by default (before the user resizes anything).
 */
export function section({ id, title, open = true, weight = 1, actions = [], body = [] }) {
  const count = h("span", { class: "count" });
  const head = h("div", { class: "sec-head" }, icon("chevR", "chev"), h("span", { class: "sec-title", text: title }), count, actions);
  const content = h("div", { class: "sec-body" }, body);
  let api = null;
  return {
    id, title, open, weight, head, body: content,
    setCount: (n) => { count.textContent = n ?? ""; },
    isOpen: () => api?.isExpanded ?? open,
    setOpen: (b) => api?.setExpanded(b),
    attach(a) { api = a; },
  };
}

/** Mount the sections in container, as one Paneview. */
export function stackSections(container, sections) {
  container.classList.add("dockview-theme-tuco", "sections");
  const byId = new Map(sections.map((s) => [s.id, s]));
  const part = (element, onInit) => ({ element, init: (p) => onInit?.(p), update() {}, dispose() {} });

  const view = createPaneview(container, {
    createComponent: ({ id }) => part(byId.get(id).body),
    createHeaderComponent: ({ id }) => {
      const s = byId.get(id);
      return part(s.head, ({ api }) => {
        s.attach(api);
        // Ours: the whole header toggles, but not a click on its own buttons (History's Clear...).
        s.head.onclick = (e) => { if (!e.target.closest(".btn")) api.setExpanded(!api.isExpanded); };
        api.onDidExpansionChange(({ isExpanded }) => {
          s.head.parentElement?.setAttribute("aria-expanded", String(isExpanded));
          s.head.classList.toggle("open", isExpanded);
        });
      });
    },
  });

  // dockview's header element is the focusable one (tabindex 0): make it a button for keys and readers.
  container.addEventListener("keydown", (e) => {
    const head = e.target.closest?.(".dv-pane-header");
    if (!head || e.target !== head || (e.key !== "Enter" && e.key !== " ")) return;
    e.preventDefault();
    head.querySelector(".sec-head")?.click();
  });

  const saved = load();
  const order = [...(saved?.order ?? []).filter((id) => byId.has(id)), ...sections.map((s) => s.id).filter((id) => !saved?.order?.includes(id))];
  for (const id of order) {
    const s = byId.get(id);
    view.addPanel({
      id, component: "body", headerComponent: "head", title: s.title,
      headerSize: HEADER, minimumBodySize: MIN_BODY,
      isExpanded: saved?.open?.[id] ?? s.open,
    });
    const header = s.head.parentElement;
    header?.setAttribute("role", "button");
    header?.setAttribute("aria-label", s.title);
  }

  // Sizes: the saved ones, else each open section's weight share. Applied once the view has a height.
  // dockview lays itself out on its own resize observer: apply ours a frame after it has a height.
  // setSize takes the space from the last section, so the last open one just gets what is left.
  let ready = false;
  const sized = () => {
    if (!view.height) return false;
    const panes = view.panels;
    const open = panes.filter((p) => p.api.isExpanded);
    const free = view.height - panes.length * HEADER;
    const weights = open.reduce((n, q) => n + byId.get(q.id).weight, 0);
    const share = (p) => saved?.sizes?.[p.id] ?? (free * byId.get(p.id).weight) / weights;
    for (const p of open.slice(0, -1)) p.api.setSize({ size: HEADER + share(p) });
    return true;
  };
  const ro = new ResizeObserver(() => requestAnimationFrame(() => {
    if (ready || !sized()) return;
    ready = true;
    ro.disconnect();
    requestAnimationFrame(() => container.classList.add("sections-ready")); // no animation on the first layout
  }));
  ro.observe(container);

  view.onDidLayoutChange(() => {
    if (!ready) return;
    const sizes = {}, open = {};
    for (const p of view.panels) {
      open[p.id] = p.api.isExpanded;
      if (p.api.isExpanded) sizes[p.id] = p.api.height - HEADER;
    }
    save({ order: view.panels.map((p) => p.id), sizes, open });
  });

  return view;
}

function load() {
  try {
    return JSON.parse(localStorage.getItem(KEY) ?? "null");
  } catch {
    return null;
  }
}

function save(state) {
  try {
    localStorage.setItem(KEY, JSON.stringify(state));
  } catch { /* storage off or full: the layout just isn't remembered */ }
}
