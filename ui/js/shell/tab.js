// Tab renderer for dockview: icon, title, and a close button unless the panel is pinned (Home).
// Double-click the title (or Rename in its menu) to rename it in place. Right-click: Rename,
// Duplicate, Close, and a Close… submenu (others, to the left, to the right, all). Middle click closes.
// A tab whose query differs from its saved snippet shows a dot in place of its close button.

import * as actions from "../actions.js";
import { contextMenu, h } from "../dom.js";
import { icon } from "../icons.js";
import { tip } from "../platform.js";

const tabs = new Map(); // panel id -> Tab

/** Show or hide a tab's unsaved-changes dot. */
export function setTabDirty(id, dirty) {
  tabs.get(id)?.element.classList.toggle("dirty", !!dirty);
}

/** Start renaming a tab in place. */
export function renameTab(id) {
  tabs.get(id)?.startRename();
}

export class Tab {
  constructor() {
    this.element = h("div", { class: "tab" });
    this.disposables = [];
  }

  init({ api, params, title }) {
    this.api = api;
    this.pinned = !!params.pinned;
    this.label = h("span", { class: "tab-title", text: title });
    this.element.append(icon(params.icon ?? "file"), this.label);
    this.element.title = title;
    this.element.classList.toggle("pinned", this.pinned);
    tabs.set(api.id, this);

    if (!this.pinned) {
      const close = h("button", { type: "button", class: "x", title: tip("Close tab", "Alt+W"), "aria-label": `Close ${title}` }, icon("x"));
      close.addEventListener("pointerdown", (e) => e.stopPropagation()); // don't start a drag or activate
      close.addEventListener("click", (e) => { e.stopPropagation(); api.close(); });
      this.element.addEventListener("auxclick", (e) => { if (e.button === 1) api.close(); });
      this.element.addEventListener("dblclick", () => this.startRename());
      this.element.append(close);
    }
    this.element.addEventListener("contextmenu", (e) => this.menu(e));
    // The tooltip names the tab's database (read on hover: it can change).
    this.element.addEventListener("pointerenter", () => {
      const name = this.api.title ?? this.label.textContent;
      const db = this.pinned ? null : actions.run("tabDbName", this.api.id);
      this.element.title = db ? `${name} · ${db}` : name;
    });

    this.disposables.push(api.onDidTitleChange((e) => {
      this.label.textContent = e.title;
      this.element.title = e.title;
    }));
  }

  /** The other tabs of this tab's group, Home left out (it never closes). */
  siblings() {
    const panels = this.api.group?.panels ?? [];
    const i = panels.findIndex((p) => p.id === this.api.id);
    const closable = (p) => !p.params?.pinned;
    return {
      left: panels.slice(0, Math.max(0, i)).filter(closable),
      right: panels.slice(i + 1).filter(closable),
      all: panels.filter(closable),
    };
  }

  menu(e) {
    const { left, right, all } = this.siblings();
    const closeAll = (list) => { for (const p of list) p.api.close(); };
    if (this.pinned) {
      contextMenu(e, [
        { label: "Reopen closed tab", kbd: "Alt+Shift+W", onClick: () => actions.run("reopenTab") },
        { label: "Close all query tabs", disabled: !all.length, onClick: () => closeAll(all) },
      ]);
      return;
    }
    const others = all.filter((p) => p.id !== this.api.id);
    // The main entries with icons; closing several tabs is one submenu away.
    contextMenu(e, [
      { icon: "pencil", label: "Rename", kbd: "F2", onClick: () => this.startRename() },
      { icon: "copy", label: "Duplicate", onClick: () => actions.run("duplicateTab", this.api.id) },
      "-",
      { icon: "x", label: "Close", kbd: "Alt+W", onClick: () => this.api.close() },
      { icon: "undo", label: "Reopen closed tab", kbd: "Alt+Shift+W", onClick: () => actions.run("reopenTab") },
      { label: "Close…", items: [
        { label: "Others", disabled: !others.length, onClick: () => closeAll(others) },
        { label: "To the left", disabled: !left.length, onClick: () => closeAll(left) },
        { label: "To the right", disabled: !right.length, onClick: () => closeAll(right) },
        "-",
        { label: "All", onClick: () => closeAll(all) },
      ] },
    ]);
  }

  startRename() {
    if (this.pinned || this.element.querySelector(".tab-rename")) return;
    const old = this.api.title ?? this.label.textContent;
    const input = h("input", { class: "tab-rename", type: "text", value: old, spellcheck: "false", "aria-label": "Tab name" });
    input.style.width = `${Math.max(60, this.label.offsetWidth + 16)}px`;
    let done = false;
    const finish = (save) => {
      if (done) return;
      done = true;
      const name = input.value.trim();
      input.replaceWith(this.label);
      if (save && name && name !== old) this.api.setTitle(name);
    };
    // Typing in it must not start a drag, activate other tabs or reach the global shortcuts.
    for (const ev of ["pointerdown", "mousedown", "click", "dblclick"]) input.addEventListener(ev, (e) => e.stopPropagation());
    input.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key === "Enter") { e.preventDefault(); finish(true); actions.run("focusActiveTab"); }
      else if (e.key === "Escape") { e.preventDefault(); finish(false); actions.run("focusActiveTab"); }
    });
    input.addEventListener("input", () => { input.style.width = `${Math.max(60, input.value.length * 7.5 + 16)}px`; });
    // Double-clicking a tab that wasn't active activates it first, and it then focuses its editor:
    // take the focus back if that happens right away, instead of ending the rename.
    const started = performance.now();
    input.addEventListener("blur", () => {
      if (performance.now() - started < 300) setTimeout(() => { if (!done) { input.focus(); input.select(); } }, 0);
      else finish(true);
    });
    input.draggable = false;
    this.label.replaceWith(input);
    input.focus();
    input.select();
  }

  dispose() {
    tabs.delete(this.api?.id);
    for (const d of this.disposables) d.dispose();
  }
}
