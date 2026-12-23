// The Snippets section of the Explorer: saved queries (snippets.js, kept across reloads).
//
// Collections (one level, collapsible like databases, each with a color), then the "No collection"
// group, always shown and last: the snippets in no collection (a tray icon, no color; it can't be
// renamed, recolored or deleted). Each snippet row: its name (its bookmark in its
// collection's color); hovering it shows a card with the query, highlighted. On hover, a copy button
// and ▷, which (like Enter) opens it and runs it: its tab if one is open, else a new tab linked to
// it, on that tab's database. The row itself is not clickable.
// Right-click a snippet: Open (without running), Run, Copy, Move to ▸, Rename (F2, in place), Delete
// (Del, asks). Drag a snippet onto a collection (or No collection, or the list's free space) to move
// it there. Right-click a collection: New collection, Color ▸, Rename (F2), Delete (asks; its
// snippets move to No collection). The header's button makes a new collection.

import * as actions from "../actions.js";
import { button, confirmDialog, contextMenu, empty, h, promptDialog, toast } from "../dom.js";
import { icon } from "../icons.js";
import * as snippets from "../snippets.js";
import { ago, attachQueryCard, hideQueryCard } from "./query-card.js";
import { swapRows, treeKeys, treeNote, treeRow } from "./schema-tree.js";

const DRAG = "application/x-tucodb-snippet";

/** The header's New collection button, created before the section so it can sit in its header. */
const newBtn = button({ icon: "folderPlus", size: "sm", title: "New collection" });
export const newCollectionButton = () => newBtn;

/** A collection's color class (css: .coll-<color>), or "". */
const colorClass = (name) => {
  const color = name && snippets.collection(name)?.color;
  return color ? ` coll-${color}` : "";
};

/** Ask for a new collection: a name (unique, not empty) and a color. Creates it; resolves to its name, or null. */
async function askNewCollection() {
  const got = await promptDialog({
    title: "New collection", label: "Name", confirm: "Create",
    validate: (v) => snippets.collectionNameError(v),
    swatches: { label: "Color", options: snippets.COLORS, value: snippets.nextColor() },
  });
  return got ? snippets.addCollection(got.text, got.swatch) : null;
}

/** Fills the Snippets section (sections.js). */
export function initSnippetList(section) {
  const list = h("div", { class: "tree snips", role: "tree", "aria-label": "Snippets", onKeydown: treeKeys });
  const none = empty({ icon: "bookmark", text: "No saved queries" });
  section.body.replaceChildren(list, none);
  section.body.classList.add("snips-body"); // fills the section: its free space is a drop target (No collection)
  let editing = null; // { key, row } while a name is being edited (key: a row id)
  const closed = new Set(); // collections shown collapsed ("" for No collection)
  let count = snippets.all().length;

  function draw() {
    const all = snippets.all();
    const colls = snippets.collections();
    if (all.length > count && !section.isOpen()) section.setOpen(true); // the first save shows where it went
    count = all.length;
    section.setCount(all.length || null);
    none.hidden = all.length > 0 || colls.length > 0;

    const rows = [];
    for (const c of colls) {
      const items = snippets.inCollection(c.name);
      const open = !closed.has(c.name);
      rows.push(editing?.key === `coll:${c.name}` ? editing.row : collectionRow(c, items.length, open));
      if (!open) continue;
      if (!items.length) rows.push(treeNote(1, "Empty: drag snippets here"));
      for (const s of items) rows.push(editing?.key === `snip:${s.id}` ? editing.row : snipRow(s, 1));
    }
    const loose = snippets.inCollection(null);
    const looseOpen = !closed.has("");
    rows.push(noneRow(loose.length, looseOpen));
    if (looseOpen) {
      if (!loose.length) rows.push(treeNote(1, "Empty"));
      for (const s of loose) rows.push(editing?.key === `snip:${s.id}` ? editing.row : snipRow(s, 1));
    }

    const focused = document.activeElement?.closest?.(".tree-row")?.dataset.id;
    if (editing) list.replaceChildren(...rows); // the field keeps its focus: no animation
    else swapRows(list, rows, focused);
  }

  // ---------- Rows ----------

  function collectionRow(c, n, open) {
    const el = treeRow({
      id: `coll:${c.name}`, depth: 0, kind: `coll${colorClass(c.name)}`, icon: "folder", name: c.name, meta: String(n), expanded: open,
      title: `${c.name}: ${n} ${n === 1 ? "snippet" : "snippets"}`,
      onToggle: () => { if (open) closed.add(c.name); else closed.delete(c.name); draw(); },
      onMenu: (e) => contextMenu(e, [
        { icon: "folderPlus", label: "New collection", onClick: () => newCollection() },
        "-",
        { icon: "palette", label: "Color", items: snippets.COLORS.map((k) => ({
          swatch: k, label: k[0].toUpperCase() + k.slice(1), checked: c.color === k, onClick: () => snippets.setCollectionColor(c.name, k),
        })) },
        { icon: "pencil", label: "Rename", kbd: "F2", onClick: () => renameCollection(c.name) },
        { icon: "trash", label: "Delete", kbd: "Del", danger: true, onClick: () => removeCollection(c.name, n) },
      ]),
      onKeydown: (e) => {
        if (e.key === "F2") { e.preventDefault(); renameCollection(c.name); }
        else if (e.key === "Delete") { e.preventDefault(); removeCollection(c.name, n); }
      },
    });
    el.dataset.collection = c.name;
    return el;
  }

  /** The group of snippets in no collection: like a collection, but it can't be renamed, recolored or deleted. */
  function noneRow(n, open) {
    const el = treeRow({
      id: "none", depth: 0, kind: "coll none", icon: "inbox", name: snippets.NO_COLLECTION, meta: String(n), expanded: open,
      title: `${n} ${n === 1 ? "snippet" : "snippets"} in no collection`,
      onToggle: () => { if (open) closed.add(""); else closed.delete(""); draw(); },
      onMenu: (e) => contextMenu(e, [{ icon: "folderPlus", label: "New collection", onClick: () => newCollection() }]),
    });
    el.dataset.collection = "";
    return el;
  }

  function snipRow(s, depth) {
    const open = (run = false) => actions.run("openSnippet", s, { run });
    const el = treeRow({
      id: `snip:${s.id}`, depth, kind: `snip${colorClass(s.collection)}`, icon: "bookmark", name: s.name,
      onOpen: () => open(true), action: { icon: "play", label: "Run it" },
      extra: [{ icon: "copy", label: "Copy query", onClick: () => copy(s.text) }],
      onMenu: (e) => contextMenu(e, [
        { icon: "terminal", label: "Open", onClick: () => open(false) },
        { icon: "play", label: "Run it", kbd: "Enter", onClick: () => open(true) },
        { icon: "copy", label: "Copy query", onClick: () => copy(s.text) },
        "-",
        { icon: "folder", label: "Move to", items: [
          { icon: "inbox", label: snippets.NO_COLLECTION, checked: !s.collection, onClick: () => move(s, null) },
          ...snippets.collections().map((c) => ({ icon: "folder", color: c.color, label: c.name, checked: s.collection === c.name, onClick: () => move(s, c.name) })),
          "-",
          { icon: "folderPlus", label: "New collection…", onClick: () => newCollection(s) },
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
    el.dataset.collection = s.collection ?? "";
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

  // ---------- Drag a snippet onto a collection (or No collection, or the free space) ----------

  let dropAt; // the collection being hovered ("" for No collection), to highlight it
  const clearDrop = () => {
    dropAt = undefined;
    list.querySelectorAll(".drop-over").forEach((r) => r.classList.remove("drop-over"));
  };
  /** The collection a drop at this target goes to: its row or a row in it, else none (""). */
  const collectionAt = (target) => target.closest?.(".tree-row")?.dataset.collection
    ?? target.closest?.(".tree-note")?.previousElementSibling?.dataset.collection ?? "";
  list.addEventListener("dragover", (e) => {
    if (!e.dataTransfer.types.includes(DRAG)) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "move";
    const c = collectionAt(e.target);
    if (c === dropAt) return;
    clearDrop();
    dropAt = c;
    list.querySelector(`.tree-row[data-id="${CSS.escape(c ? `coll:${c}` : "none")}"]`)?.classList.add("drop-over");
  });
  list.addEventListener("dragleave", (e) => { if (!list.contains(e.relatedTarget)) clearDrop(); });
  list.addEventListener("drop", (e) => {
    const id = e.dataTransfer.getData(DRAG);
    if (!id) return;
    e.preventDefault();
    const c = collectionAt(e.target) || null;
    clearDrop();
    const s = snippets.get(id);
    if (s && (s.collection ?? null) !== c) move(s, c);
  });

  // ---------- Actions ----------

  function move(s, name) {
    closed.delete(name ?? ""); // show where it went
    snippets.update(s.id, { collection: name });
    toast(`Moved "${s.name}" to ${name ?? snippets.NO_COLLECTION}`, name ? "folder" : "inbox");
  }

  async function newCollection(s = null) {
    const name = await askNewCollection();
    if (!name) return;
    closed.delete(name);
    section.setOpen(true);
    if (s?.id) move(s, name);
    else draw();
  }

  function renameSnippet(s) {
    startEdit(`snip:${s.id}`, s.name, "bookmark", null, (name) => {
      if (name !== s.name) snippets.update(s.id, { name }); // redraws, and renames its tab
    });
  }

  function renameCollection(old) {
    startEdit(`coll:${old}`, old, "folder", (name) => snippets.collectionNameError(name, old), (name) => {
      if (name === old) return;
      if (closed.delete(old)) closed.add(name);
      snippets.renameCollection(old, name);
    });
  }

  /**
   * Edit a row's name in place. Enter saves (save(name)) unless the name is empty or check(name) gives
   * a message, shown under the field; Esc, or leaving the field while it is wrong, cancels.
   */
  function startEdit(key, value, iconName, check, save) {
    const input = h("input", { class: "input", type: "text", value, spellcheck: "false", "aria-label": `Rename ${value}` });
    const error = h("div", { class: "item-error", hidden: true });
    const row = h("div", { class: "item-edit" }, h("div", { class: "item editing" }, icon(iconName), input), error);
    editing = { key, row };
    const problem = () => {
      const name = input.value.trim();
      const msg = !name ? "Give it a name" : name === value ? null : check?.(name) ?? null;
      row.firstChild.classList.toggle("bad", !!msg);
      error.hidden = !msg;
      error.textContent = msg ?? "";
      return msg;
    };
    const finish = (ok) => {
      if (editing?.row !== row) return;
      if (ok && problem()) return; // stay in the field until it is fixed, or Esc
      editing = null;
      if (ok) save(input.value.trim());
      draw();
      const newKey = key.startsWith("coll:") && ok ? `coll:${input.value.trim()}` : key;
      list.querySelector(`.tree-row[data-id="${CSS.escape(newKey)}"]`)?.focus();
    };
    input.addEventListener("input", problem);
    input.addEventListener("keydown", (e) => {
      e.stopPropagation(); // Esc belongs to the field, not the global shortcuts
      if (e.key === "Enter") { e.preventDefault(); finish(true); }
      else if (e.key === "Escape") { e.preventDefault(); finish(false); }
    });
    input.addEventListener("blur", () => finish(!problem()));
    draw();
    input.focus();
    input.select();
  }

  async function remove(s) {
    if (!(await confirmDialog({ title: `Delete "${s.name}"?`, text: "The saved query is removed from this browser. Open tabs keep their text.", confirm: "Delete", danger: true }))) return;
    snippets.remove(s.id);
    toast(`Deleted "${s.name}"`, "trash");
  }

  async function removeCollection(name, n) {
    const text = n ? `Its ${n === 1 ? "snippet moves" : `${n} snippets move`} to ${snippets.NO_COLLECTION}; ${n === 1 ? "it is" : "they are"} not deleted.` : "It is empty.";
    if (!(await confirmDialog({ title: `Delete the collection "${name}"?`, text, confirm: "Delete collection", danger: true }))) return;
    snippets.removeCollection(name);
    toast(`Deleted the collection "${name}"`, "trash");
  }

  newBtn.onclick = (e) => { e.preventDefault(); e.stopPropagation(); newCollection(); }; // not a toggle of the section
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
