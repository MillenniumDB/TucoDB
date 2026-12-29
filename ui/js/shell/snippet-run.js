// Where a snippet runs: on its collection's database, whatever tab is active, or else on the one in use.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { contextMenu, toast } from "../dom.js";
import * as snippets from "../snippets.js";
import { linked } from "./collection-links.js";

/** The database a snippet belongs to, through its collection: a link, or null. */
const ownLink = (s) => snippets.collection(s.collection)?.db ?? null;
const runOn = (s, db) => actions.run("openSnippet", s, { run: true, db });
/** Open it without running, on its own database if that is here. */
export const openOnly = (s) => actions.run("openSnippet", s, { db: linked(ownLink(s)) });

/** ▷ and Enter. row: its row, where the menu shows if it has to ask on which database. */
export function run(s, row) {
  const link = ownLink(s);
  const db = link ? linked(link) : dbs.inUse();
  const all = dbs.all();
  if (link && (!db || dbs.trouble(db))) {
    openOnly(s);
    toast(`Not run: its database, ${link.name} (${snippets.placeName(link)}), is ${db ? dbs.trouble(db) : "not here"}`, "info", 4000);
  } else if (db) runOn(s, db);
  else if (all.length === 1) runOn(s, all[0]);
  else if (!all.length) {
    openOnly(s);
    toast("No database yet: import data or start an empty one first", "info", 3000);
  } else {
    contextMenu({ preventDefault() {}, currentTarget: row }, [{ heading: "Run on" }, ...all.map((d) => runItem(s, d))]);
  }
}

const runItem = (s, db, { label = db.name, note, kbd } = {}) => ({
  icon: note ? "play" : dbs.placeIcon(db), label, hint: [note, dbs.placeOf(db), dbs.trouble(db)].filter(Boolean).join(" · "),
  kbd, disabled: !!dbs.trouble(db), onClick: () => runOn(s, db),
});

/** The first entries of a snippet's menu: its own database, the one in use, and the rest. */
export function runItems(s) {
  const link = ownLink(s);
  const own = linked(link);
  const now = dbs.inUse();
  const rest = dbs.all().filter((d) => d !== own && d !== now);
  const items = [];
  if (own) items.push(runItem(s, own, { label: `Run on ${own.name}`, note: "Its database", kbd: "Enter" }));
  else if (link) items.push({ icon: "play", label: `Run on ${link.name}`, hint: `Its database · ${snippets.placeName(link)} · not here now`, disabled: true });
  if (now && now !== own) items.push(runItem(s, now, { label: `Run on ${now.name}`, note: "Current", kbd: link ? null : "Enter" }));
  if (rest.length) items.push({ icon: items.length ? "db" : "play", label: items.length ? "Run on another" : "Run on", items: rest.map((d) => runItem(s, d)) });
  return items.length ? items : [{ icon: "play", label: "Run", hint: "No database yet", disabled: true }];
}
