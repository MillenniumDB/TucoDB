// The Snippets section of the Explorer: saved queries (snippets.js, kept across reloads).
//
// Folders first (one level, collapsible like databases), then General: the snippets in no folder, at
// the top level. Each snippet row: its name; hovering it shows a card with the query, highlighted.
// On hover, a copy button and ▷, which (like Enter) opens it and runs it: its tab if one is open, else
// a new tab linked to it, on that tab's database. The row itself is not clickable.
// Right-click a snippet: Open (without running), Run, Copy, Move to ▸, Rename (F2, in place), Delete
// (Del, asks). Drag a snippet onto a folder to move it there, or onto the list's free space for
// General. Right-click a folder: New snippet folder, Rename (F2), Delete (asks; its snippets move to
// General). The header's button makes a new folder.

import * as actions from "../actions.js";
import { button, confirmDialog, contextMenu, empty, h, promptDialog, toast } from "../dom.js";
import { icon } from "../icons.js";
import * as snippets from "../snippets.js";
import { ago, attachQueryCard, hideQueryCard } from "./query-card.js";
import { swapRows, treeKeys, treeNote, treeRow } from "./schema-tree.js";

const DRAG = "application/x-tucodb-snippet";

/** The header's New folder button, created before the section so it can sit in its header. */
const folderBtn = button({ icon: "folderPlus", size: "sm", title: "New folder" });
export const newFolderButton = () => folderBtn;

/** Fills the Snippets section (sections.js). */
export function initSnippetList(section) {
  const list = h("div", { class: "tree snips", role: "tree", "aria-label": "Snippets", onKeydown: treeKeys });
  const none = empty({ icon: "bookmark", text: "No saved queries" });
  section.body.replaceChildren(list, none);
  let editing = null; // { key, row } while a name is being edited (key: a row id)
  const closed = new Set(); // folders shown collapsed
  let count = snippets.all().length;

  function draw() {
    const all = snippets.all();
    const folders = snippets.folders();
    if (all.length > count && !section.isOpen()) section.setOpen(true); // the first save shows where it went
    count = all.length;
    section.setCount(all.length || null);
    none.hidden = all.length > 0 || folders.length > 0;

    const rows = [];
    for (const f of folders) {
      const items = snippets.inFolder(f);
      const open = !closed.has(f);
      rows.push(editing?.key === `folder:${f}` ? editing.row : folderRow(f, items.length, open));
      if (!open) continue;
      if (!items.length) rows.push(treeNote(1, "Empty: drag snippets here"));
      for (const s of items) rows.push(editing?.key === `snip:${s.id}` ? editing.row : snipRow(s, 1));
    }
    for (const s of snippets.inFolder(null)) rows.push(editing?.key === `snip:${s.id}` ? editing.row : snipRow(s, 0));

    const focused = document.activeElement?.closest?.(".tree-row")?.dataset.id;
    if (editing) list.replaceChildren(...rows); // the field keeps its focus: no animation
    else swapRows(list, rows, focused);
  }

  // ---------- Rows ----------

  function folderRow(f, n, open) {
    const el = treeRow({
      id: `folder:${f}`, depth: 0, kind: "folder", icon: "folder", name: f, meta: String(n), expanded: open,
      title: `${f}: ${n} ${n === 1 ? "snippet" : "snippets"}`,
      onToggle: () => { if (open) closed.add(f); else closed.delete(f); draw(); },
      onMenu: (e) => contextMenu(e, [
        { icon: "folderPlus", label: "New folder", onClick: newFolder },
        "-",
        { icon: "pencil", label: "Rename", kbd: "F2", onClick: () => renameFolder(f) },
        { icon: "trash", label: "Delete", kbd: "Del", danger: true, onClick: () => removeFolder(f, n) },
      ]),
      onKeydown: (e) => {
        if (e.key === "F2") { e.preventDefault(); renameFolder(f); }
        else if (e.key === "Delete") { e.preventDefault(); removeFolder(f, n); }
      },
    });
    el.dataset.folder = f;
    return el;
  }

  function snipRow(s, depth) {
    const open = (run = false) => actions.run("openSnippet", s, { run });
    const el = treeRow({
      id: `snip:${s.id}`, depth, kind: "snip", icon: "bookmark", name: s.name,
      onOpen: () => open(true), action: { icon: "play", label: "Run it" },
      extra: [{ icon: "copy", label: "Copy query", onClick: () => copy(s.text) }],
      onMenu: (e) => contextMenu(e, [
        { icon: "terminal", label: "Open", onClick: () => open(false) },
        { icon: "play", label: "Run it", kbd: "Enter", onClick: () => open(true) },
        { icon: "copy", label: "Copy query", onClick: () => copy(s.text) },
        "-",
        { icon: "folder", label: "Move to", items: [
          { label: "General", checked: !s.folder, onClick: () => move(s, null) },
          ...snippets.folders().map((f) => ({ label: f, checked: s.folder === f, onClick: () => move(s, f) })),
          "-",
          { icon: "folderPlus", label: "New folder…", onClick: () => newFolder(s) },
        ] },
        { icon: "pencil", label: "Rename", kbd: "F2", onClick: () => renameSnippet(s) },
        "-",
        { icon: "trash", label: "Delete", kbd: "Del", danger: true, onClick: () => remove(s) },
      ]),
      onKeydown: (e) => {
        if (e.key === "F2") { e.preventDefault(); renameSnippet(s); }
        else if (e.key === "Delete") { e.preventDefault(); remove(s); }
      },
    });
    el.dataset.folder = s.folder ?? "";
    el.draggable = true;
    el.addEventListener("dragstart", (e) => {
      hideQueryCard();
      e.dataTransfer.setData(DRAG, s.id);
      e.dataTransfer.effectAllowed = "move";
      el.classList.add("dragging");
    });
    el.addEventListener("dragend", () => { el.classList.remove("dragging"); clearDrop(); });
    attachQueryCard(el, () => ({ name: s.name, when: `Saved ${ago(s.at)}`, text: s.text }));
    return el;
  }

  // ---------- Drag a snippet onto a folder (or the free space: General) ----------

  let dropAt; // the folder name being hovered ("" for General), to highlight it
  const clearDrop = () => {
    dropAt = undefined;
    list.querySelectorAll(".drop-over").forEach((r) => r.classList.remove("drop-over"));
    list.classList.remove("drop-general");
  };
  /** The folder a drop at this target goes to: a folder row or a row in it, else General (""). */
  const folderAt = (target) => target.closest?.(".tree-row, .tree-note")?.dataset.folder
    ?? target.closest?.(".tree-note")?.previousElementSibling?.dataset.folder ?? "";
  list.addEventListener("dragover", (e) => {
    if (!e.dataTransfer.types.includes(DRAG)) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "move";
    const f = folderAt(e.target);
    if (f === dropAt) return;
    clearDrop();
    dropAt = f;
    if (f) list.querySelector(`.tree-row[data-id="${CSS.escape(`folder:${f}`)}"]`)?.classList.add("drop-over");
    else list.classList.add("drop-general");
  });
  list.addEventListener("dragleave", (e) => { if (!list.contains(e.relatedTarget)) clearDrop(); });
  list.addEventListener("drop", (e) => {
    const id = e.dataTransfer.getData(DRAG);
    if (!id) return;
    e.preventDefault();
    const f = folderAt(e.target) || null;
    clearDrop();
    const s = snippets.get(id);
    if (s && (s.folder ?? null) !== f) move(s, f);
  });
  // The list fills the section (css: .sec-body.snips-body), so its free space below the rows is
  // a drop target for General.
  section.body.classList.add("snips-body");

  // ---------- Actions ----------

  function move(s, folder) {
    if (folder) closed.delete(folder); // show where it went
    snippets.update(s.id, { folder });
    toast(`Moved "${s.name}" to ${folder ?? "General"}`, "folder");
  }

  async function newFolder(s = null) {
    const name = await promptDialog({ title: "New folder", label: "Name", value: "", confirm: "Create", validate: (v) => snippets.folderNameError(v) });
    if (!name) return;
    const f = snippets.addFolder(name);
    closed.delete(f);
    section.setOpen(true);
    if (s?.id) move(s, f);
    else draw();
  }

  function renameSnippet(s) {
    startEdit(`snip:${s.id}`, s.name, "bookmark", (name) => {
      if (name !== s.name) snippets.update(s.id, { name }); // redraws, and renames its tab
    });
  }

  function renameFolder(f) {
    startEdit(`folder:${f}`, f, "folder", (name) => {
      if (name === f) return;
      const err = snippets.folderNameError(name, f);
      if (err) { toast(err, "alert"); return; }
      if (closed.delete(f)) closed.add(name);
      snippets.renameFolder(f, name);
    });
  }

  /** Edit a row's name in place; save(name) runs on Enter or blur with a non-empty name. */
  function startEdit(key, value, iconName, save) {
    const input = h("input", { class: "input", type: "text", value, spellcheck: "false", "aria-label": `Rename ${value}` });
    const row = h("div", { class: "item editing" }, icon(iconName), input);
    editing = { key, row };
    const finish = (ok) => {
      if (editing?.row !== row) return;
      editing = null;
      const name = input.value.trim();
      if (ok && name) save(name);
      draw();
      const newKey = key.startsWith("folder:") && ok && name ? `folder:${name}` : key;
      list.querySelector(`.tree-row[data-id="${CSS.escape(newKey)}"]`)?.focus();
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

  async function removeFolder(f, n) {
    const text = n ? `Its ${n === 1 ? "snippet moves" : `${n} snippets move`} to General; ${n === 1 ? "it is" : "they are"} not deleted.` : "It is empty.";
    if (!(await confirmDialog({ title: `Delete the folder "${f}"?`, text, confirm: "Delete folder", danger: true }))) return;
    snippets.removeFolder(f);
    toast(`Deleted the folder "${f}"`, "trash");
  }

  folderBtn.onclick = (e) => { e.preventDefault(); e.stopPropagation(); newFolder(); }; // not a toggle of the section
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
