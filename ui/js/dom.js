// The one way to build UI. Panels use these helpers and the classes in css/components.css;
// a new kind of widget is added here first.

import { icon } from "./icons.js";

/**
 * Create an element. props: class, text, style (object), data (object), on<Event> handlers,
 * anything else becomes an attribute (false/null skip it, true sets it empty).
 * Children: nodes, strings, arrays, or null/false (skipped).
 */
export function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(props ?? {})) {
    if (value == null || value === false) continue;
    if (key === "class") el.className = value;
    else if (key === "text") el.textContent = value;
    else if (key === "style") Object.assign(el.style, value);
    else if (key === "data") Object.assign(el.dataset, value);
    else if (key.startsWith("on") && typeof value === "function") el.addEventListener(key.slice(2).toLowerCase(), value);
    else el.setAttribute(key, value === true ? "" : value);
  }
  append(el, children);
  return el;
}

function append(el, children) {
  for (const child of children.flat(Infinity)) {
    if (child == null || child === false) continue;
    el.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
}

/** A button. variant: "primary" | "danger" | "outline"; size: "sm"; label omitted = icon-only. */
export function button({ label, icon: name, variant, size, title, kbd, disabled, onClick, ...rest } = {}) {
  const classes = ["btn", variant, size, label ? null : "icon"].filter(Boolean).join(" ");
  return h("button", { type: "button", class: classes, title, "aria-label": label ? null : title, disabled, onClick, ...rest },
    name && icon(name), label, kbd && h("kbd", { text: kbd }));
}

/** A small pill. variant: "acc". */
export function badge(text, variant) {
  return h("span", { class: `badge ${variant ?? ""}`.trim(), text });
}

/** Segmented control. options: [{ value, label, icon }]. Returns the element with .set(value). */
export function segmented({ options, value, onChange, label }) {
  const el = h("div", { class: "seg", role: "group", "aria-label": label },
    options.map((o) => h("button", { type: "button", data: { value: o.value }, onClick: () => { el.set(o.value); onChange?.(o.value); } },
      o.icon && icon(o.icon), o.label)));
  el.set = (v) => el.querySelectorAll("button").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.value === v)));
  el.set(value);
  return el;
}

/**
 * Small tab bar inside a panel. items: [{ id, label, icon, badge }].
 * Returns { el, select(id), setBadge(id, text) }.
 */
export function tabs({ items, active, onChange }) {
  const badges = {};
  const el = h("div", { class: "tabs", role: "tablist" },
    items.map((t) => h("button", { type: "button", role: "tab", data: { id: t.id }, onClick: () => { api.select(t.id); onChange?.(t.id); } },
      t.icon && icon(t.icon), t.label, t.badge != null && (badges[t.id] = badge(t.badge, t.badgeVariant)))));
  const api = {
    el,
    select: (id) => el.querySelectorAll("[role=tab]").forEach((b) => b.setAttribute("aria-selected", String(b.dataset.id === id))),
    setBadge: (id, text) => { if (badges[id]) badges[id].textContent = text; },
  };
  api.select(active ?? items[0].id);
  return api;
}

/**
 * Dropdown menu attached to a trigger button. items: [{ icon, label, hint, kbd, onClick, disabled }] or "-".
 * align: "right" opens towards the left.
 */
export function menu(trigger, items, { align } = {}) {
  const list = h("div", { class: `menu ${align ?? ""}`.trim(), role: "menu" },
    items.map((it) => it === "-" ? h("hr") : h("button", {
      type: "button", role: "menuitem", disabled: it.disabled,
      onClick: () => { wrap.classList.remove("open"); it.onClick?.(); },
    }, it.icon && icon(it.icon), h("span", {}, it.label, it.hint && h("small", { text: it.hint })), it.kbd && h("kbd", { text: it.kbd }))));
  const wrap = h("div", { class: "menu-wrap" }, trigger, list);
  trigger.setAttribute("aria-haspopup", "menu");
  trigger.addEventListener("click", (e) => {
    e.stopPropagation();
    const open = !wrap.classList.contains("open");
    closeMenus();
    wrap.classList.toggle("open", open);
  });
  return wrap;
}

export function closeMenus() {
  document.querySelectorAll(".menu-wrap.open").forEach((w) => w.classList.remove("open"));
}
document.addEventListener("click", closeMenus);

/** Collapsible sidebar section. Returns { el, body, setCount(n) }. */
export function section({ title, open = true, actions = [], body = [] }) {
  const count = h("span", { class: "count" });
  const content = h("div", { class: "sec-body" }, body);
  const el = h("details", { class: "sec", open },
    h("summary", {}, icon("chevR", "chev"), title, count, actions), content);
  return { el, body: content, setCount: (n) => { count.textContent = n ?? ""; } };
}

/** Empty-state placeholder. */
export function empty({ icon: name, title, text, big }) {
  return h("div", { class: big ? "empty big" : "empty" }, name && icon(name), title && h("b", { text: title }), text && h("span", { text }));
}

/**
 * Inline notice, such as a query error. variant: "bad" | "warn" | "ok" | "info";
 * detail is shown as code; actions are buttons placed under the text.
 */
export function notice({ variant = "info", icon: name, title, text, detail, actions }) {
  const icons = { bad: "alert", warn: "ban", ok: "check", info: "info" };
  return h("div", { class: `notice ${variant}`, role: variant === "bad" ? "alert" : "status" },
    icon(name ?? icons[variant]),
    h("div", {}, title && h("b", { text: title }), text && h("span", { text }), detail && h("pre", { text: detail }),
      actions?.length && h("div", { class: "notice-actions" }, actions)));
}

let toastTimer;
/** Short confirmation at the bottom of the screen. */
export function toast(message, name = "check") {
  let el = document.querySelector(".toast");
  if (!el) document.body.append(el = h("div", { class: "toast", role: "status" }));
  el.replaceChildren(icon(name), message);
  el.classList.add("on");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove("on"), 1800);
}
