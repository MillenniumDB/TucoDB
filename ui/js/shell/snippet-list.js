// The Snippets section of the Explorer: saved queries (snippets.js, kept across reloads).
//
// Collections first (one level, each with a color; clicking one opens or closes its folder): those for
// the database in use, then those for any, then those for other databases, folded. Then "No collection",
// with the snippets in none, if there are any. Each snippet row: its name (its bookmark in its
// collection's color); hovering it shows a card with the query, highlighted. The row itself is not
// clickable: on hover, a copy button and ▷, which (like Enter) opens it and runs it, in its tab if one is
// open, else in a new tab linked to it.
//
// It runs on its collection's database, whatever tab is active; if that one is not here, it opens
// without running. Any other snippet runs on the database in use (dbs.inUse), or asks if there is none.
//
// Right-click a snippet: Run on ... (each choice by its name), Open without running, Copy, Move to ▸,
// Rename (F2, in place), Delete (Del, asks). Drag a snippet onto a collection (or the list's free space,
// for none) to move it there. Right-click a collection: New collection, Database ▸, Color ▸, Rename
// (F2), Delete (asks; its snippets go too). Drag one onto a database to make it that one's. "No
// collection" moves (dragged onto a collection, or from its menu) or deletes all it has.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, confirmDialog, contextMenu, empty, h, toast } from "../dom.js";
import { icon } from "../icons.js";
import * as snippets from "../snippets.js";
import { databaseItems, DRAG_COLLECTION, linked, linkIcon } from "./collection-links.js";
import { ago, attachQueryCard, hideQueryCard } from "./query-card.js";
import { swapRows, treeKeys, treeNote, treeRow } from "./schema-tree.js";
import { newCollectionDialog } from "./snippet-dialog.js";
import { openOnly, run, runItems } from "./snippet-run.js";

const DRAG = "application/x-tucodb-snippet";
const DRAG_LOOSE = "application/x-tucodb-loose-snippets"; // "No collection": all it has

/** The header's New collection button, created before the section so it can sit in its header. */
const newBtn = button({ icon: "folderPlus", size: "sm", title: "New collection" });
export const newCollectionButton = () => newBtn;

/** A collection's color class (css: .coll-<color>), or "". */
const colorClass = (name) => {
  const color = name && snippets.collection(name)?.color;
  return color ? ` coll-${color}` : "";
};

const count1 = (n) => `${n} ${n === 1 ? "snippet" : "snippets"}`;

/** Fills the Snippets section (sections.js). */
export function initSnippetList(section) {
  const list = h("div", { class: "tree snips", role: "tree", "aria-label": "Snippets", onKeydown: treeKeys });
  const none = empty({ icon: "bookmark", text: "No saved queries" });
  section.body.replaceChildren(list, none);
  section.body.classList.add("snips-body"); // fills the section: its free space is a drop target (no collection)
  let editing = null; // { key, row } while a name is being edited (key: a row id)
  const toggled = new Map(); // collection name -> open, for those the user opened or closed
  let count = snippets.all().length;

  const isInUse = (c) => !!c.db && snippets.sameLink(c.db, snippets.linkTo(dbs.inUse()));
  /** 0: for the database in use, 1: for any, 2: for another one, 3: for one that is not here. */
  const rank = (c) => (!c.db ? 1 : isInUse(c) ? 0 : linked(c.db) ? 2 : 3);
  const isOpen = (c) => toggled.get(c.name) ?? (rank(c) < 2 || !dbs.inUse());

  function draw() {
    const all = snippets.all();
    const colls = snippets.collections().sort((a, b) => rank(a) - rank(b)); // stable: by name within each
    if (all.length > count && !section.isOpen()) section.setOpen(true); // the first save shows where it went
    count = all.length;
    section.setCount(all.length || null);
    none.hidden = all.length > 0 || colls.length > 0;

    const rows = [];
    const snip = (s, depth) => rows.push(editing?.key === `snip:${s.id}` ? editing.row : snipRow(s, depth));
    for (const c of colls) {
      const items = snippets.inCollection(c.name);
      const open = isOpen(c);
      rows.push(editing?.key === `coll:${c.name}` ? editing.row : collectionRow(c, items.length, open));
      if (!open) continue;
      if (!items.length) rows.push(treeNote(1, "No snippets"));
      for (const s of items) snip(s, 1);
    }
    const loose = snippets.inCollection(null);
    if (loose.length) {
      const open = toggled.get(null) ?? true;
      rows.push(looseRow(loose.length, open));
      if (open) for (const s of loose) snip(s, 1);
    }

    const focused = document.activeElement?.closest?.(".tree-row")?.dataset.id;
    if (editing) list.replaceChildren(...rows); // the field keeps its focus: no animation
    else swapRows(list, rows, focused);
  }

  // ---------- Rows ----------

  function collectionRow(c, n, open) {
    const link = c.db && h("span", { class: `coll-db${isInUse(c) ? " now" : ""}${linked(c.db) ? "" : " gone"}` }, icon(linkIcon(c.db)), c.db.name);
    const el = treeRow({
      id: `coll:${c.name}`, depth: 0, kind: `coll${colorClass(c.name)}`, icon: open ? "folder" : "folderShut",
      name: c.name, meta: link ?? String(n), expanded: open,
      title: [`${c.name}: ${count1(n)}`,
        c.db ? `For ${c.db.name} · ${snippets.placeName(c.db)}${linked(c.db) ? "" : " (not here now)"}` : "For any database"].join("\n"),
      onToggle: () => { toggled.set(c.name, !open); draw(); },
      onMenu: (e) => contextMenu(e, [
        { icon: "folderPlus", label: "New collection", onClick: () => newCollection() },
        "-",
        { icon: "db", label: `Database: ${c.db?.name ?? "any"}`, items: databaseItems(c) },
        { icon: "palette", label: "Color", items: snippets.COLORS.map((k) => ({
          swatch: k, label: k[0].toUpperCase() + k.slice(1), checked: c.color === k, onClick: () => snippets.setCollection(c.name, { color: k }),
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
    draggable(el, DRAG_COLLECTION, c.name, "link");
    return el;
  }

  /** "No collection": it can be opened, moved and deleted like a collection, but has no name or color of its own. */
  function looseRow(n, open) {
    const removeAll = () => removeCollection(null, n);
    const el = treeRow({
      id: "loose", depth: 0, kind: "coll loose", icon: open ? "folder" : "folderShut",
      name: snippets.NO_COLLECTION, meta: String(n), expanded: open,
      title: `${count1(n)} in no collection\nDrag it onto a collection to move them all`,
      onToggle: () => { toggled.set(null, !open); draw(); },
      onMenu: (e) => contextMenu(e, [
        { icon: "folder", label: "Move all to", items: [
          ...snippets.collections().map((c) => ({ icon: "folder", color: c.color, label: c.name, onClick: () => moveLoose(c.name) })),
          ...(snippets.collections().length ? ["-"] : []),
          { icon: "folderPlus", label: "New collection…", onClick: async () => {
            const name = await newCollectionDialog(null);
            if (name) moveLoose(name);
          } },
        ] },
        { icon: "trash", label: "Delete all", kbd: "Del", danger: true, onClick: removeAll },
      ]),
      onKeydown: (e) => { if (e.key === "Delete") { e.preventDefault(); removeAll(); } },
    });
    el.dataset.collection = "";
    draggable(el, DRAG_LOOSE, "all", "move");
    return el;
  }

  function snipRow(s, depth) {
    const el = treeRow({
      id: `snip:${s.id}`, depth, kind: `snip${colorClass(s.collection)}`, icon: "bookmark", name: s.name,
      onOpen: () => run(s, el), action: { icon: "play", label: "Run it" },
      extra: [{ icon: "copy", label: "Copy query", onClick: () => copy(s.text) }],
      onMenu: (e) => contextMenu(e, [
        ...runItems(s),
        "-",
        { icon: "terminal", label: "Open without running", onClick: () => openOnly(s) },
        { icon: "copy", label: "Copy query", onClick: () => copy(s.text) },
        "-",
        { icon: "folder", label: "Move to", items: [
          { icon: "bookmark", label: snippets.NO_COLLECTION, checked: !s.collection, onClick: () => move(s, null) },
          ...snippets.collections().map((c) => ({ icon: "folder", color: c.color, label: c.name, checked: s.collection === c.name, onClick: () => move(s, c.name) })),
          "-",
          { icon: "folderPlus", label: "New collection…", onClick: () => newCollection(s) },
        ] },
        { icon: "pencil", label: "Rename", kbd: "F2", onClick: () => renameSnippet(s) },
        { icon: "trash", label: "Delete", kbd: "Del", danger: true, onClick: () => remove(s) },
      ]),
      onKeydown: (e) => {
        if (e.key === "F2") { e.preventDefault(); renameSnippet(s); }
        else if (e.key === "Delete") { e.preventDefault(); remove(s); }
      },
    });
    el.dataset.collection = s.collection ?? "";
    draggable(el, DRAG, s.id, "move");
    attachQueryCard(el, () => ({ name: s.name, when: `Saved ${ago(s.at)}`, text: s.text }));
    return el;
  }

  // ---------- Drag a snippet onto a collection (or the free space, for none) ----------

  function draggable(el, type, value, effect) {
    el.draggable = true;
    el.addEventListener("dragstart", (e) => {
      hideQueryCard();
      e.dataTransfer.setData(type, value);
      e.dataTransfer.effectAllowed = effect;
      el.classList.add("dragging");
    });
    el.addEventListener("dragend", () => { el.classList.remove("dragging"); clearDrop(); });
  }

  let dropAt; // the collection being hovered ("" for none), to highlight it
  const clearDrop = () => {
    dropAt = undefined;
    list.classList.remove("drop-over");
    list.querySelectorAll(".drop-over").forEach((r) => r.classList.remove("drop-over"));
  };
  /** The collection a drop at this target goes to: its row or a row in it, else none (""). */
  const collectionAt = (target) => target.closest?.(".tree-row")?.dataset.collection
    ?? target.closest?.(".tree-note")?.previousElementSibling?.dataset.collection ?? "";
  list.addEventListener("dragover", (e) => {
    const all = e.dataTransfer.types.includes(DRAG_LOOSE);
    if (!all && !e.dataTransfer.types.includes(DRAG)) return;
    const c = collectionAt(e.target);
    if (all && !c) { clearDrop(); return; } // they are there already
    e.preventDefault();
    e.dataTransfer.dropEffect = "move";
    if (c === dropAt) return;
    clearDrop();
    dropAt = c;
    (c ? list.querySelector(`.tree-row[data-id="${CSS.escape(`coll:${c}`)}"]`) : list)?.classList.add("drop-over");
  });
  list.addEventListener("dragleave", (e) => { if (!list.contains(e.relatedTarget)) clearDrop(); });
  list.addEventListener("drop", (e) => {
    const id = e.dataTransfer.getData(DRAG);
    const all = e.dataTransfer.getData(DRAG_LOOSE);
    if (!id && !all) return;
    e.preventDefault();
    const c = collectionAt(e.target) || null;
    clearDrop();
    if (all) {
      if (c) moveLoose(c);
      return;
    }
    const s = snippets.get(id);
    if (s && (s.collection ?? null) !== c) move(s, c);
  });

  // ---------- Actions ----------

  function move(s, name) {
    toggled.set(name, true); // show where it went
    snippets.update(s.id, { collection: name });
    toast(name ? `Moved "${s.name}" to ${name}` : `"${s.name}" is in no collection`, name ? "folder" : "bookmark");
  }

  function moveLoose(name) {
    const n = snippets.inCollection(null).length;
    toggled.set(name, true);
    snippets.moveAll(null, name);
    toast(`Moved ${count1(n)} to ${name}`, "folder");
  }

  async function newCollection(s = null) {
    const name = await newCollectionDialog(s ? null : dbs.inUse());
    if (!name) return;
    toggled.set(name, true);
    section.setOpen(true);
    if (s) move(s, name);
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
      if (toggled.has(old)) toggled.set(name, toggled.get(old));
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

  /** Delete a collection and the n snippets in it. name null: the snippets in none. */
  async function removeCollection(name, n) {
    const text = n ? `${name ? "Its " : ""}${count1(n)} ${n === 1 ? "is" : "are"} deleted${name ? " too" : ""}, and can't be recovered. Open tabs keep their text.` : "It is empty.";
    const title = name ? `Delete the collection "${name}"?` : `Delete the ${count1(n)} in no collection?`;
    if (!(await confirmDialog({ title, text, confirm: n ? `Delete ${count1(n)}` : "Delete collection", danger: true }))) return;
    snippets.removeCollection(name);
    toast(name ? `Deleted the collection "${name}"` : `Deleted ${count1(n)}`, "trash");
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
