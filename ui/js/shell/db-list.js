// The Databases section of the Explorer: a tree, not a selection (each tab picks its own database).
// Each database expands to its node labels and edge types, and those to their properties
// (schema-tree.js). Click expands; on hover, ▷ (or Enter) opens a new tab that runs the row's query
// (a database's default query, or one on a label, edge type or property) and copy copies it.
// Right-click a database to run or copy its query, choose its collections of snippets, Rename or
// Delete; F2 renames, Delete deletes. A collection dragged onto a database becomes its own.
//
// Once there is a server, a level goes on top: "This browser", then each server (server-rows.js).

import * as dbs from "../dbs.js";
import { confirmDialog, contextMenu, h, promptDialog, toast } from "../dom.js";
import { icon } from "../icons.js";
import * as servers from "../servers.js";
import * as snippets from "../snippets.js";
import { DEFAULT_QUERY } from "../views/query.js";
import { acceptCollection, collectionItems } from "./collection-links.js";
import { createSchemaRows, queryActions, swapRows, treeKeys, treeNote, treeRow } from "./schema-tree.js";
import { createServerRows } from "./server-rows.js";

const LOADING = { qm: "Importing…", db: "Opening…", empty: "Creating…" };
const LOADING_ON_SERVER = { ...LOADING, db: "Uploading…" };

/** Fills `list`; onEmpty(isEmpty) lets the section show its empty state and ping the import button. */
export function initDbList(list, onEmpty) {
  let editing = null; // { db, row, error } while a name is being edited
  const expanded = new WeakSet(); // databases shown open
  let known = new Set();          // a database loaded since the last draw starts open
  const schema = createSchemaRows({ redraw: () => draw() });
  const groups = createServerRows({ redraw: () => draw() });
  list.classList.add("tree");
  list.setAttribute("role", "tree");
  list.setAttribute("aria-label", "Databases");
  list.addEventListener("keydown", treeKeys);

  function draw() {
    const loaded = dbs.all();
    const pending = dbs.pending();
    const connected = servers.all();
    // On a server, only if it is the only one there: opening a database reads its schema.
    for (const db of loaded) if (!known.has(db) && (!db.server || db.server.dbs.length === 1)) expanded.add(db);
    known = new Set(loaded);
    if (editing && !loaded.includes(editing.db)) editing = null; // deleted meanwhile
    onEmpty(!loaded.length && !pending.length && !connected.length);
    const focused = document.activeElement?.closest?.(".tree-row")?.dataset.id;
    // Animated: what a toggle hides folds away, what it shows unfolds (swapRows).
    const inside = (server, depth) => [
      ...loaded.filter((db) => db.server === server).flatMap((db) => {
        const rows = [
          ...(editing?.db === db ? [editing.row, editing.error] : [item(db, depth)]),
          ...(expanded.has(db) ? schema.rows(db, depth + 1) : []),
        ];
        if (dbs.trouble(db)) for (const r of rows) r.classList.add("away"); // offline: listed, but dimmed
        return rows;
      }),
      ...pending.filter((job) => (job.server ?? null) === server)
        .map((job) => treeNote(depth, `${job.name} · ${(server ? LOADING_ON_SERVER : LOADING)[job.kind]}`, { spinner: true })),
    ];
    const rows = !connected.length ? inside(null, 0)
      : [groups.browser(() => inside(null, 1)), ...connected.map((s) => groups.server(s, () => inside(s, 1)))].flat();
    if (editing) { list.replaceChildren(...rows); return; } // the field keeps its focus: no animation
    swapRows(list, rows, focused);
  }

  function item(db, depth) {
    const open = expanded.has(db);
    // Like every row: ▷ opens a new tab that runs its query (here the default one, every edge),
    // copy copies it.
    const acts = queryActions(db, () => DEFAULT_QUERY, db.name, "All edges");
    const row = treeRow({
      // The icon says the kind (a file opened from disk, or a database in memory); the grey text
      // says where it lives (the file's name, or "memory").
      id: `db:${db.ref}`, depth, kind: "db", name: db.name, ...where(db),
      expanded: open,
      onToggle: () => { if (open) expanded.delete(db); else expanded.add(db); draw(); },
      onOpen: acts.onOpen, action: acts.action, extra: acts.extra,
      onMenu: (e) => contextMenu(e, [
        { icon: "play", label: "Run a query on it", kbd: "Enter", disabled: !!dbs.trouble(db), onClick: acts.onOpen },
        { icon: "copy", label: "Copy query", onClick: acts.extra[0].onClick },
        "-",
        { icon: "folder", label: "Collections", items: collectionItems(db) },
        "-",
        ...(db.server ? [] : [{ icon: "pencil", label: "Rename", kbd: "F2", onClick: () => startRename(db) }, "-"]),
        { icon: "trash", label: db.server ? "Delete from the server…" : "Delete", disabled: !canDelete(db), kbd: "Del", danger: true, onClick: () => remove(db) },
      ]),
      onKeydown: (e) => {
        if (e.key === "F2" && !db.server) { e.preventDefault(); startRename(db); }
        else if (e.key === "Delete" && canDelete(db)) { e.preventDefault(); remove(db); }
      },
    });
    acceptCollection(row, db);
    return row;
  }

  function startRename(db) {
    const input = h("input", { class: "input", type: "text", value: db.name, spellcheck: "false", "aria-label": `Rename ${db.name}` });
    const row = h("div", { class: "item editing" }, icon(where(db).icon), input);
    const error = h("div", { class: "item-error", hidden: true });
    editing = { db, row, error };

    const check = () => {
      const msg = input.value.trim() === db.name ? null : dbs.nameError(input.value, { except: db });
      row.classList.toggle("bad", !!msg);
      error.hidden = !msg;
      error.textContent = msg ?? "";
      return !msg;
    };
    const finish = (save) => {
      if (editing?.row !== row) return;
      if (save && !check()) return; // stay in the field until the name is fixed or Esc
      editing = null;
      if (save && input.value.trim() !== db.name) {
        const from = snippets.linkTo(db);
        dbs.rename(db, input.value); // redraws
        snippets.databaseRenamed(from, snippets.linkTo(db));
      } else draw();
      list.querySelector(`.tree-row[data-id="${CSS.escape(`db:${db.ref}`)}"]`)?.focus();
    };
    input.addEventListener("input", check);
    input.addEventListener("keydown", (e) => {
      e.stopPropagation(); // Esc belongs to the field, not the global shortcuts
      if (e.key === "Enter") { e.preventDefault(); finish(true); }
      else if (e.key === "Escape") { e.preventDefault(); finish(false); }
    });
    input.addEventListener("blur", () => { if (!check()) finish(false); else finish(true); });

    draw();
    input.focus();
    input.select();
  }

  async function removeFromServer(db) {
    const typed = await promptDialog({
      title: `Delete ${db.path} from the server?`, danger: true, confirm: "Delete", required: "Type its name",
      text: `This deletes it on ${db.server.label}, for everyone who uses that server. It cannot be undone.`,
      label: `Type ${db.path} to confirm`,
      validate: (v) => (v.trim() === db.path ? null : `Type ${db.path}`),
    });
    if (!typed) return;
    try {
      await dbs.remove(db);
      toast(`Deleted ${db.path}`, "trash");
    } catch (err) {
      toast(`Could not delete ${db.path}: ${err.message}`, "alert", 5000);
    }
  }

  async function remove(db) {
    if (db.server) { await removeFromServer(db); return; }
    const text = db.storage === "file"
      ? `This closes it here. ${db.source ?? "The file"} on your computer is not touched, but changes made in this tab are lost.`
      : "It lives only in this tab, so its data will be gone for good.";
    if (!(await confirmDialog({ title: `Delete ${db.name}?`, text, confirm: "Delete", danger: true }))) return;
    await dbs.remove(db);
    toast(`Deleted ${db.name}`, "trash");
  }

  draw();
  dbs.onChange(draw);
}

/** A server made for one database keeps it. */
const canDelete = (db) => !db.server || servers.canCreate(db.server);

/** Icon, grey text and tooltip for where a database lives: File, In memory or on a server. */
function where(db) {
  if (db.server) {
    const trouble = dbs.trouble(db);
    return { icon: "db", meta: db.readOnly ? "read-only" : "", title: trouble ? `${db.path} · ${db.server.label}: ${trouble}` : `${db.path} · On ${db.server.label}${db.readOnly ? "\nRead-only: it can't be changed from here." : "\nChanges are saved on the server."}` };
  }
  if (db.storage === "file") {
    const file = db.source ?? "a .db file";
    return { icon: "file", meta: db.source ?? "file", title: `${db.name} · File\nOpened from ${file}. Your file is never changed; edits stay in this tab.` };
  }
  const from = db.source ? `Imported from ${db.source}. ` : "";
  return { icon: "db", meta: "memory", title: `${db.name} · In memory\n${from}Lives only in this tab: gone when the page closes.` };
}
