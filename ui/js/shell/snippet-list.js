// The Snippets section of the Explorer: saved queries (snippets.js, kept across reloads), by name.
//
// Each row: the snippet's name; hovering it shows a card with the query, highlighted. On hover, a copy button and ▷, which
// (like Enter) opens it and runs it: its tab if one is open, else a new tab linked to it, on that
// tab's database. The row itself is not clickable. Right-click: Open (without running), Run, Copy,
// Rename (F2, in place), Delete (Del, after asking).

import * as actions from "../actions.js";
import { createPreview } from "../editor/editor.js";
import { confirmDialog, contextMenu, empty, h, toast } from "../dom.js";
import { icon } from "../icons.js";
import * as snippets from "../snippets.js";
import { treeKeys, treeRow } from "./schema-tree.js";

/** Fills the Snippets section (sections.js). */
export function initSnippetList(section) {
  const list = h("div", { class: "tree snips", role: "tree", "aria-label": "Snippets", onKeydown: treeKeys });
  const none = empty({ icon: "bookmark", text: "No saved queries" });
  section.body.replaceChildren(list, none);
  let editing = null; // { id, row } while a name is being edited
  let count = snippets.all().length;

  function draw() {
    const all = snippets.all();
    if (all.length > count && !section.isOpen()) section.setOpen(true); // the first save shows where it went
    count = all.length;
    section.setCount(all.length || null);
    none.hidden = all.length > 0;
    const focused = document.activeElement?.closest?.(".tree-row")?.dataset.id;
    list.replaceChildren(...all.map((s) => (editing?.id === s.id ? editing.row : row(s))));
    if (focused) list.querySelector(`.tree-row[data-id="${CSS.escape(focused)}"]`)?.focus();
  }

  function row(s) {
    const open = (run = false) => actions.run("openSnippet", s, { run });
    const el = treeRow({
      id: `snip:${s.id}`, depth: 0, kind: "snip", icon: "bookmark", name: s.name,
      onOpen: () => open(true), action: { icon: "play", label: "Run it" },
      extra: [{ icon: "copy", label: "Copy query", onClick: () => copy(s.text) }],
      onMenu: (e) => contextMenu(e, [
        { icon: "terminal", label: "Open", onClick: () => open(false) },
        { icon: "play", label: "Run it", kbd: "Enter", onClick: () => open(true) },
        { icon: "copy", label: "Copy query", onClick: () => copy(s.text) },
        "-",
        { icon: "pencil", label: "Rename", kbd: "F2", onClick: () => startRename(s) },
        "-",
        { icon: "trash", label: "Delete", kbd: "Del", danger: true, onClick: () => remove(s) },
      ]),
      onKeydown: (e) => {
        if (e.key === "F2") { e.preventDefault(); startRename(s); }
        else if (e.key === "Delete") { e.preventDefault(); remove(s); }
      },
    });
    el.addEventListener("pointerenter", () => card.hover(el, s));
    el.addEventListener("pointerleave", () => card.leave());
    for (const ev of ["pointerdown", "contextmenu"]) el.addEventListener(ev, () => card.hide());
    return el;
  }

  const card = previewCard();
  list.addEventListener("scroll", () => card.hide(), true);

  function startRename(s) {
    const input = h("input", { class: "input", type: "text", value: s.name, spellcheck: "false", "aria-label": `Rename ${s.name}` });
    const row = h("div", { class: "item editing" }, icon("bookmark"), input);
    editing = { id: s.id, row };
    const finish = (save) => {
      if (editing?.row !== row) return;
      editing = null;
      const name = input.value.trim();
      if (save && name && name !== s.name) snippets.update(s.id, { name }); // redraws, and renames its tab
      else draw();
      list.querySelector(`.tree-row[data-id="${CSS.escape(`snip:${s.id}`)}"]`)?.focus();
    };
    input.addEventListener("keydown", (e) => {
      e.stopPropagation(); // Esc belongs to the field, not the global shortcuts
      if (e.key === "Enter") { e.preventDefault(); finish(true); }
      else if (e.key === "Escape") { e.preventDefault(); finish(false); }
    });
    input.addEventListener("blur", () => finish(true));
    draw();
    input.focus();
    input.select();
  }

  async function remove(s) {
    if (!(await confirmDialog({ title: `Delete "${s.name}"?`, text: "The saved query is removed from this browser. Open tabs keep their text.", confirm: "Delete", danger: true }))) return;
    snippets.remove(s.id);
    toast(`Deleted "${s.name}"`, "trash");
  }

  draw();
  snippets.onChange(draw);
  actions.register("showSnippets", () => section.setOpen(true));
}

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    toast("Copied", "check");
  } catch {
    toast("Could not copy", "alert");
  }
}

/**
 * The snippet preview: a card to the right of the row (over the main area, never over the list),
 * after a short hover; once open it follows the pointer from row to row right away.
 */
function previewCard() {
  const name = h("b");
  const when = h("small");
  const code = h("div", { class: "snip-card-code" });
  const el = h("div", { class: "snip-card", role: "tooltip", hidden: true }, h("div", { class: "snip-card-head" }, name, when), code);
  document.body.append(el);
  let timer = 0;
  let view = null;

  function show(row, s) {
    name.textContent = s.name;
    when.textContent = `Saved ${ago(s.at)}`;
    view?.destroy();
    code.replaceChildren();
    view = createPreview(code, s.text);
    el.hidden = false;
    const r = row.getBoundingClientRect();
    const side = row.closest("#side")?.getBoundingClientRect() ?? r;
    el.style.left = `${side.right + 8}px`;
    el.style.top = `${Math.max(8, Math.min(r.top - 6, innerHeight - el.offsetHeight - 8))}px`;
  }
  return {
    hover(row, s) {
      clearTimeout(timer);
      timer = setTimeout(() => show(row, s), el.hidden ? 400 : 0);
    },
    leave() {
      clearTimeout(timer);
      timer = setTimeout(() => { el.hidden = true; }, 120);
    },
    hide() {
      clearTimeout(timer);
      el.hidden = true;
    },
  };
}

/** "just now", "5 min ago", "3 h ago", then the date. */
function ago(at) {
  const s = (Date.now() - at) / 1000;
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return new Date(at).toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric" });
}
