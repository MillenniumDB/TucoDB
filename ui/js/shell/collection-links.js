// Which database a collection of snippets is for (snippets.js), as menus and drag and drop: from the
// collection's side (its Database submenu) and from the database's (its Collections submenu, or
// dropping a collection on it).

import * as dbs from "../dbs.js";
import { toast } from "../dom.js";
import * as snippets from "../snippets.js";
import { newCollectionDialog } from "./snippet-dialog.js";

export const DRAG_COLLECTION = "application/x-tucodb-collection";

/** The database a link points to, if it is here (it may be offline: see dbs.trouble). */
export const linked = (link) => (link ? dbs.all().find((d) => snippets.sameLink(snippets.linkTo(d), link)) ?? null : null);

export function setDatabase(name, db) {
  snippets.setCollection(name, { db: snippets.linkTo(db) });
  toast(db ? `${name} is now for ${db.name}` : `${name} is now for any database`, db ? "link" : "folder");
}

/** The entries of a collection's Database submenu: any, or one of those here. */
export function databaseItems(c) {
  const all = dbs.all();
  const items = [{ icon: "db", label: "Any database", checked: !c.db, onClick: () => setDatabase(c.name, null) }];
  if (all.length) items.push("-");
  for (const db of all) {
    const link = snippets.linkTo(db);
    items.push({
      icon: dbs.placeIcon(db), label: db.name, hint: snippets.placeName(link),
      checked: snippets.sameLink(c.db, link), onClick: () => setDatabase(c.name, db),
    });
  }
  // Its database is not here now: say which it is, so the link is never a mystery.
  if (c.db && !linked(c.db)) {
    items.push("-", { icon: c.db.place ? "server" : "window", label: c.db.name, hint: `${snippets.placeName(c.db)} · not here now`, checked: true, disabled: true });
  }
  return items;
}

/** The entries of a database's Collections submenu: every collection, with those for db checked. */
export function collectionItems(db) {
  const link = snippets.linkTo(db);
  const all = snippets.collections();
  return [
    ...all.map((c) => {
      const mine = snippets.sameLink(c.db, link);
      return {
        icon: "folder", color: c.color, label: c.name, hint: !mine && c.db ? `For ${c.db.name}` : null,
        checked: mine, onClick: () => setDatabase(c.name, mine ? null : db),
      };
    }),
    ...(all.length ? ["-"] : []),
    { icon: "folderPlus", label: `New collection for ${db.name}…`, onClick: () => newCollectionDialog(db) },
  ];
}

/** Let a collection be dropped on db's row in the Explorer, to make it that database's. */
export function acceptCollection(row, db) {
  const has = (e) => e.dataTransfer.types.includes(DRAG_COLLECTION);
  row.addEventListener("dragover", (e) => {
    if (!has(e)) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "link";
    row.classList.add("drop-over");
  });
  row.addEventListener("dragleave", () => row.classList.remove("drop-over"));
  row.addEventListener("drop", (e) => {
    row.classList.remove("drop-over");
    const name = e.dataTransfer.getData(DRAG_COLLECTION);
    if (!name) return;
    e.preventDefault();
    setDatabase(name, db);
  });
}
