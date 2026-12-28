// The one way to build UI. Panels use these helpers and the classes in css/components.css;
// a new kind of widget is added here first.

import { icon } from "./icons.js";
import { menuKeys, tip } from "./platform.js";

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
    else if (key === "style") for (const [k, v] of Object.entries(value)) el.style.setProperty(k.startsWith("--") ? k : k.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`), v);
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
    name && icon(name), label, kbd && h("kbd", { text: menuKeys(kbd) }));
}

/** A small pill. variant: "acc". */
export function badge(text, variant) {
  return h("span", { class: `badge ${variant ?? ""}`.trim(), text });
}

/** Segmented control. options: [{ value, label, icon }]. Returns the element with .set(value). */
export function segmented({ options, value, onChange, label }) {
  const el = h("div", { class: "seg", role: "group", "aria-label": label },
    options.map((o) => h("button", { type: "button", disabled: o.disabled, data: { value: o.value }, onClick: () => { el.set(o.value); onChange?.(o.value); } },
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
 * Dropdown menu attached to a trigger button.
 * items: [{ icon, label, hint, kbd, onClick, act, checked, disabled }] or "-". act names an action
 * that frame.js runs on click (data-act), the same as any other button for it. checked marks the
 * chosen item of a list. align: "right" opens towards the left.
 * Returns the wrapper element, with .setItems(items) to rebuild the list.
 */
export function menu(trigger, items, { align } = {}) {
  const list = h("div", { class: `menu ${align ?? ""}`.trim(), role: "menu" });
  const wrap = h("div", { class: "menu-wrap" }, trigger, list);
  wrap.setItems = (next) => list.replaceChildren(...menuItems(next, () => wrap.classList.remove("open")));
  wrap.setItems(items);
  trigger.setAttribute("aria-haspopup", "menu");
  trigger.addEventListener("click", (e) => {
    e.stopPropagation();
    const open = !wrap.classList.contains("open");
    closeMenus();
    wrap.classList.toggle("open", open);
  });
  return wrap;
}

/**
 * Menu entries: { icon, label, hint, kbd, act, checked, disabled, danger, onClick } or "-".
 * kbd: its shortcut, written "Ctrl+Shift+Enter" (platform.js).
 * An entry with items: [...] is a submenu, opened on hover, click or Right arrow (Left closes it).
 * swatch: a color key (css .coll-<key>) shown as a dot in the icon's place; color: one for the icon.
 */
function menuItems(items, close) {
  // If any entry has an icon, the others get an empty slot, so all labels line up.
  const slot = items.some((it) => it !== "-" && (it.icon || it.swatch)) ? () => h("i", { class: "ic", "aria-hidden": "true" }) : () => null; // an <i>: menu spans stretch
  const lead = (it) => (it.icon ? icon(it.icon, it.color ? `coll-${it.color}` : "") : it.swatch ? h("i", { class: `ic swatch coll-${it.swatch}`, "aria-hidden": "true" }) : slot());
  return items.map((it) => it === "-" ? h("hr") : it.items ? submenu(it, slot, close) : h("button", {
    type: "button", role: it.checked == null ? "menuitem" : "menuitemradio", "aria-checked": it.checked == null ? null : String(it.checked),
    class: it.danger ? "danger" : null, disabled: it.disabled, data: it.act ? { act: it.act } : null,
    onClick: () => { close(); it.onClick?.(); },
  }, lead(it), h("span", {}, it.label, it.hint && h("small", { text: it.hint })), it.kbd && h("kbd", { text: menuKeys(it.kbd) }),
    it.checked && icon("check", "tick")));
}

function submenu(it, slot, close) {
  const list = h("div", { class: "menu sub", role: "menu" }, menuItems(it.items, close));
  const btn = h("button", { type: "button", role: "menuitem", "aria-haspopup": "menu", "aria-expanded": "false", disabled: it.disabled },
    it.icon ? icon(it.icon) : slot(), h("span", {}, it.label), icon("chevR", "sub-chev"));
  const wrap = h("div", { class: "menu-sub" }, btn, list);
  const open = (on) => {
    wrap.classList.toggle("open", on);
    btn.setAttribute("aria-expanded", String(on));
    if (!on) return;
    // Keep it on screen: to the left of the menu if there is no room on the right, and moved up if
    // it would run past the bottom.
    wrap.classList.remove("flip");
    list.style.top = "";
    const r = list.getBoundingClientRect();
    if (r.right > innerWidth - 8) wrap.classList.add("flip");
    if (r.bottom > innerHeight - 8) list.style.top = `${-5 - (r.bottom - innerHeight + 8)}px`;
  };
  wrap.addEventListener("pointerenter", () => open(true));
  wrap.addEventListener("pointerleave", () => open(false));
  btn.addEventListener("click", (e) => { e.stopPropagation(); open(true); list.querySelector("button:not([disabled])")?.focus(); });
  btn.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowRight") return;
    e.preventDefault();
    open(true);
    list.querySelector("button:not([disabled])")?.focus();
  });
  list.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowLeft") return;
    e.preventDefault();
    e.stopPropagation();
    open(false);
    btn.focus();
  });
  return wrap;
}

/** A menu at the pointer, for a right click (or at the element, for the context-menu key). */
export function contextMenu(e, items) {
  e.preventDefault();
  closeMenus();
  const list = h("div", { class: "menu", role: "menu" });
  const wrap = h("div", { class: "menu-wrap open ctx" }, list);
  const back = e.currentTarget instanceof HTMLElement && e.currentTarget.tabIndex >= 0 ? e.currentTarget : document.activeElement;
  // After a choice, keys go back to where they were (the grid, a list item).
  list.append(...menuItems(items, () => { wrap.remove(); back?.focus?.({ preventScroll: true }); }));
  document.body.append(wrap);
  const at = e.clientX || e.clientY ? { x: e.clientX, y: e.clientY } : (() => {
    const r = e.currentTarget.getBoundingClientRect();
    return { x: r.left + 24, y: r.bottom };
  })();
  // Keep it on screen.
  const { width, height } = list.getBoundingClientRect();
  wrap.style.left = `${Math.min(at.x, innerWidth - width - 8)}px`;
  wrap.style.top = `${Math.min(at.y, innerHeight - height - 8)}px`;
  list.querySelector("button:not([disabled])")?.focus();
}

export function closeMenus() {
  document.querySelectorAll(".menu-wrap.open").forEach((w) => (w.classList.contains("ctx") ? w.remove() : w.classList.remove("open")));
}
document.addEventListener("click", closeMenus);
document.addEventListener("contextmenu", (e) => { if (!e.target.closest(".menu-wrap.ctx")) closeMenus(); }, true);
window.addEventListener("blur", closeMenus);

/**
 * Ask before something that cannot be undone. Resolves true on confirm, false on cancel or Esc.
 * danger: the confirm button is red.
 */
export function confirmDialog({ title, text, confirm = "OK", danger }) {
  return new Promise((resolve) => {
    const ok = button({ label: confirm, variant: danger ? "danger" : "primary" });
    const cancel = button({ label: "Cancel", class: "btn outline" });
    const dlg = h("dialog", { class: "dialog", "aria-label": title },
      h("h2", { text: title }), text && h("p", { text }), h("div", { class: "dialog-foot" }, cancel, ok));
    const done = (value) => { dlg.close(); dlg.remove(); resolve(value); };
    ok.addEventListener("click", () => done(true));
    cancel.addEventListener("click", () => done(false));
    dlg.addEventListener("cancel", (e) => { e.preventDefault(); done(false); }); // Esc
    dlg.addEventListener("keydown", (e) => e.stopPropagation()); // keep Esc from the global shortcuts
    dlg.addEventListener("click", (e) => { if (e.target === dlg) done(false); }); // the backdrop
    document.body.append(dlg);
    dlg.showModal();
    cancel.focus(); // the safe choice by default
  });
}

/** A row of color swatches (css .coll-<key>): one picked, arrows move. .value is the picked key. */
function swatchRow(options, value, label) {
  const el = h("div", { class: "swatches", role: "radiogroup", "aria-label": label },
    options.map((k) => h("button", {
      type: "button", class: `swatch-pick coll-${k}`, role: "radio", title: k[0].toUpperCase() + k.slice(1), "aria-label": k,
      onClick: () => pick(k),
    })));
  function pick(k, focus = false) {
    el.value = k;
    for (const b of el.children) {
      const on = b.classList.contains(`coll-${k}`);
      b.setAttribute("aria-checked", String(on));
      b.tabIndex = on ? 0 : -1;
      if (on && focus) b.focus();
    }
  }
  pick(value ?? options[0]);
  el.addEventListener("keydown", (e) => {
    const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
    if (!step) return;
    e.preventDefault();
    const i = options.indexOf(el.value);
    pick(options[(i + step + options.length) % options.length], true);
  });
  return el;
}

/**
 * Ask for a line of text (text: a paragraph over it; danger: a red confirm button). Resolves to the trimmed text, or null if cancelled. It can't be confirmed
 * empty ("required" says so once the field was touched), nor while validate(text) returns a message
 * (shown under the field).
 * select: { label, options: [{ value, label, icon, color }], value, create } adds a dropdown whose
 *   entries show their icon (in a collection color, css .coll-<color>).
 *   create: { name, placeholder, validate, colors: { options, value } } adds an Existing / New toggle;
 *   New shows a name field (checked like the main one) and, with colors, swatches. Then choice is
 *   { create: name, color }.
 * swatches: { label, options: [color keys], value } adds a row of colors; it resolves to .swatch.
 * With select or swatches it resolves to { text, choice, swatch }.
 */
export function promptDialog({ title, text, label, value = "", confirm = "OK", danger, required = "Give it a name", validate, select, swatches }) {
  return new Promise((resolve) => {
    const input = h("input", { class: "input", type: "text", value, spellcheck: "false", "aria-label": label ?? title });
    const error = h("div", { class: "dialog-error", role: "alert", hidden: true });
    const ok = button({ label: confirm, variant: danger ? "danger" : "primary" });
    const cancel = button({ label: "Cancel", class: "btn outline" });

    // A dropdown (a menu under a field-like button, so entries can show an icon and a color).
    const options = select ? [...select.options] : [];
    let chosen = select ? (options.find((o) => o.value === select.value) ?? options[0])?.value : undefined;
    const face = h("span", { class: "pick-face" });
    const trigger = select && h("button", { type: "button", class: "input pick", "aria-label": select.label }, face, icon("chevD", "pick-chev"));
    const picker = select && menu(trigger, []);
    const drawPicker = () => {
      const cur = options.find((o) => o.value === chosen) ?? options[0];
      face.replaceChildren(icon(cur.icon ?? "folder", cur.color ? `coll-${cur.color}` : ""), h("span", { text: cur.label }));
      picker.setItems(options.map((o) => ({
        icon: o.icon ?? "folder", color: o.color, label: o.label, checked: o.value === chosen,
        onClick: () => { chosen = o.value; drawPicker(); trigger.focus(); },
      })));
    };
    if (select) {
      drawPicker();
      picker.classList.add("pick-wrap");
      const items = () => [...picker.querySelectorAll(".menu > button")];
      trigger.addEventListener("click", () => {
        if (picker.classList.contains("open")) (picker.querySelector('.menu > button[aria-checked="true"]') ?? items()[0])?.focus();
      });
      trigger.addEventListener("keydown", (e) => {
        if ((e.key === "ArrowDown" || e.key === "ArrowUp") && !picker.classList.contains("open")) { e.preventDefault(); trigger.click(); }
      });
      picker.querySelector(".menu").addEventListener("keydown", (e) => {
        const all = items();
        const i = all.indexOf(document.activeElement);
        if (e.key === "ArrowDown" || e.key === "ArrowUp") {
          e.preventDefault();
          all[(i + (e.key === "ArrowDown" ? 1 : -1) + all.length) % all.length]?.focus();
        } else if (e.key === "Escape" || e.key === "Tab") {
          if (e.key === "Escape") e.preventDefault(); // closes the list, not the dialog
          picker.classList.remove("open");
          trigger.focus();
        }
      });
    }

    // Existing / New: New swaps the dropdown for a name field and colors.
    const create = select?.create;
    let making = false;
    const newName = create && h("input", { class: "input", type: "text", spellcheck: "false", placeholder: create.placeholder ?? "", "aria-label": create.name ?? "New" });
    const newColors = create?.colors && swatchRow(create.colors.options, create.colors.value, "Color");
    const newPanel = create && h("div", { class: "dialog-new", hidden: true }, newName, newColors);
    const mode = create && segmented({
      label: select.label, value: "existing",
      options: [{ value: "existing", label: "Existing" }, { value: "new", label: "New" }],
      onChange: (v) => {
        making = v === "new";
        picker.hidden = making;
        newPanel.hidden = !making;
        (making ? newName : trigger).focus();
        valid();
      },
    });
    const dots = swatches && swatchRow(swatches.options, swatches.value, swatches.label);

    const dlg = h("dialog", { class: "dialog", "aria-label": title },
      h("h2", { text: title }), text && h("p", { text }), label && h("label", { class: "dialog-label", text: label }), input,
      select && h("div", { class: "dialog-label dialog-label-row" }, h("span", { text: select.label }), mode), picker, newPanel,
      swatches && h("div", { class: "dialog-label", text: swatches.label }), dots,
      error,
      h("div", { class: "dialog-foot" }, cancel, ok));

    const result = () => {
      const text = input.value.trim();
      if (!select && !swatches) return text;
      const choice = !select ? undefined : making ? { create: newName.value.trim(), color: newColors?.value ?? null } : chosen ?? null;
      return { text, choice, swatch: dots?.value };
    };
    const done = (v) => { dlg.close(); dlg.remove(); resolve(v); };
    let touched = false;
    let newTouched = false;
    const valid = () => {
      const empty = !input.value.trim();
      const msg = empty ? (touched ? required : null) : validate?.(input.value) ?? null;
      input.classList.toggle("bad", !!msg);
      let newMsg = null;
      const newEmpty = making && !newName.value.trim();
      if (making) newMsg = newEmpty ? (newTouched ? required : null) : create.validate?.(newName.value) ?? null;
      newName?.classList.toggle("bad", !!newMsg);
      error.hidden = !(msg || newMsg);
      error.textContent = msg ?? newMsg ?? "";
      ok.disabled = empty || !!msg || newEmpty || !!newMsg;
      return !ok.disabled;
    };
    const enter = (e) => { if (e.key === "Enter") { e.preventDefault(); touched = true; if (making) newTouched = true; if (valid()) done(result()); } };
    input.addEventListener("input", () => { touched = true; valid(); });
    input.addEventListener("keydown", enter);
    newName?.addEventListener("input", () => { newTouched = true; valid(); });
    newName?.addEventListener("keydown", enter);
    ok.addEventListener("click", () => { if (valid()) done(result()); });
    cancel.addEventListener("click", () => done(null));
    dlg.addEventListener("cancel", (e) => { e.preventDefault(); done(null); }); // Esc
    dlg.addEventListener("keydown", (e) => e.stopPropagation()); // keep Esc from the global shortcuts
    dlg.addEventListener("click", (e) => { if (e.target === dlg) done(null); }); // the backdrop
    document.body.append(dlg);
    dlg.showModal();
    valid();
    input.focus();
    input.select();
  });
}

export function empty({ icon: name, title, text, big, action }) {
  return h("div", { class: big ? "empty big" : "empty" }, name && icon(name), title && h("b", { text: title }), text && h("span", { text }), action);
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

/**
 * File drop zone: the whole zone opens the file picker, and files can be dropped on it.
 * title: text or nodes; label: accessible name when title is not plain text; lines: text under the title; accept: e.g. ".db,.qm"; onFiles(File[]).
 */
export function dropZone({ title, label, lines = [], accept, big, onFiles }) {
  const input = h("input", { type: "file", multiple: true, accept, hidden: true,
    onChange: () => { if (input.files.length) onFiles([...input.files]); input.value = ""; } });
  const el = h("div", { class: big ? "drop big" : "drop", role: "button", tabindex: 0, "aria-label": label ?? title,
    onClick: () => input.click(),
    onKeydown: (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); input.click(); } },
    onDragover: (e) => { e.preventDefault(); el.classList.add("over"); },
    onDragleave: (e) => { if (!el.contains(e.relatedTarget)) el.classList.remove("over"); },
    onDrop: (e) => { e.preventDefault(); el.classList.remove("over"); if (e.dataTransfer.files.length) onFiles([...e.dataTransfer.files]); },
  }, icon("upload"), h("div", { class: "drop-title" }, title), lines.map((l) => h("small", {}, l)), input);
  return el;
}

let openDrawer = null;

/**
 * Side drawer over the page (Settings, Import data). Only one is open at a time; Esc and a click
 * outside close it. toggles: selector of the buttons that open it, so clicking them again closes it.
 * Returns { el, open, close, toggle }.
 */
export function drawer({ title, body, foot, toggles }) {
  const closeBtn = button({ icon: "x", title: tip("Close", "Esc") });
  const el = h("aside", { class: "drawer", "aria-label": title, inert: true },
    h("div", { class: "drawer-head" }, h("h2", { text: title }), closeBtn),
    h("div", { class: "drawer-body" }, body),
    foot && h("div", { class: "drawer-foot" }, foot));
  document.body.append(el);

  let opener = null;
  const api = {
    el,
    open() {
      if (openDrawer === api) return;
      openDrawer?.close();
      opener = document.activeElement;
      openDrawer = api;
      el.inert = false;
      el.classList.add("on");
      setBackdrop(true);
      closeBtn.focus();
    },
    close() {
      if (openDrawer !== api) return false;
      openDrawer = null;
      el.classList.remove("on");
      el.inert = true;
      setBackdrop(false);
      opener?.focus?.();
      return true;
    },
    toggle: () => (openDrawer === api ? api.close() : api.open()),
  };
  closeBtn.addEventListener("click", api.close);
  document.addEventListener("pointerdown", (e) => {
    if (openDrawer === api && !el.contains(e.target) && !(toggles && e.target.closest(toggles))) api.close();
  });
  return api;
}

// One scrim behind every drawer: it dims and blurs the page, and a click on it closes the drawer
// (through the outside-click check above). body.drawer-open lets the app sink back a little.
let scrim = null;
function setBackdrop(on) {
  scrim ??= document.body.appendChild(h("div", { class: "scrim", "aria-hidden": "true" }));
  scrim.classList.toggle("on", on);
  document.body.classList.toggle("drawer-open", on);
}

/** Close whichever drawer is open. Returns whether one was. */
export function closeDrawer() {
  return openDrawer?.close() ?? false;
}

let toastTimer;
/** Short confirmation at the bottom of the screen. */
export function toast(message, name = "check", ms = 1800) {
  let el = document.querySelector(".toast");
  if (!el) document.body.append(el = h("div", { class: "toast", role: "status" }));
  el.replaceChildren(icon(name), message);
  el.classList.add("on");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove("on"), ms);
}
