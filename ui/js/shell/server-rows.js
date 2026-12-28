// The top level of the Explorer's tree: a row per place (saved in the browser, temporary, each server),
// opening to its databases. db-list.js draws what goes inside.
//
// The dot on a server's icon says how it is; what is wrong is in the grey text, with the details on
// hover. Its databases stay listed while it is offline, and it reconnects by itself (servers.js).

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { contextMenu, toast } from "../dom.js";
import { size } from "../files.js";
import * as servers from "../servers.js";
import { canDelete, removeAll } from "./db-actions.js";
import { placeMark, placeOfDb, placeTitle, serverTitle } from "./place.js";
import { treeNote, treeRow } from "./schema-tree.js";

const IMPORT = "Import or create a database here";
const TURN_MS = 700, DONE_MS = 1500; // how long Refresh turns at least, and shows its check

export function createServerRows({ redraw }) {
  const refreshing = new Map(); // server -> "busy" or "done", after the user asked to refresh it
  const closed = new Set(); // ids of the rows shown collapsed

  function group(id, props, inside) {
    const open = !closed.has(id);
    const row = treeRow({
      id, depth: 0, kind: "conn", expanded: open, ...props,
      onToggle: () => { if (open) closed.add(id); else closed.delete(id); redraw(); },
    });
    row._open = null; // Enter opens and closes it, like a click: its buttons are for the mouse and the menu
    return open ? [row, ...inside()] : [row];
  }

  /** The menu entry that deletes every database of a place. */
  const deleteAll = (place) => {
    const list = dbs.all().filter((db) => placeOfDb(db) === place);
    return { icon: "trash", label: "Delete all…", danger: true, disabled: !list.some(canDelete), onClick: () => removeAll(place, list) };
  };

  /** place: "saved" or "temp"; rows: those of its databases. */
  function browser(place, rows) {
    const importHere = () => actions.run("openImport", place);
    const used = dbs.savedBytes();
    const about = place === "saved" ? `Kept in this browser, for you only${used ? `: ${size(used)}` : ""}`
      : `Gone when you close this page${dbs.cantSave() ? `\nThis browser can't save databases: ${dbs.cantSave().toLowerCase()}` : ""}`;
    return group(`conn:${place}`, {
      icon: placeMark(place), name: placeTitle(place), title: `${placeTitle(place)}\n${about}`,
      onOpen: importHere, action: { icon: "plus", label: IMPORT },
      onMenu: (e) => contextMenu(e, [{ icon: "upload", label: "Import or create a database…", onClick: importHere }, "-", deleteAll(place)]),
    }, () => (rows.length ? rows : [treeNote(1, "No databases yet")]));
  }

  /** Refresh what the user asked for: the button turns, then shows a check, or a toast says it failed. */
  async function refreshNow(s) {
    if (refreshing.get(s) === "busy") return;
    const show = (state) => { if (state) refreshing.set(s, state); else refreshing.delete(s); redraw(); };
    show("busy");
    await Promise.all([servers.refresh(s, { again: true }), new Promise((r) => setTimeout(r, TURN_MS))]);
    if (s.state !== "ready") {
      show(null);
      toast(`${s.label}: ${servers.trouble(s) ?? "could not refresh"}`, "alert");
      return;
    }
    show("done");
    setTimeout(() => { if (refreshing.get(s) === "done") show(null); }, DONE_MS);
  }

  function server(s, inside) {
    const refresh = () => refreshNow(s);
    const state = refreshing.get(s);
    const importHere = () => actions.run("openImport", s);
    const more = servers.canCreate(s);
    return group(`conn:${s.url}`, {
      icon: placeMark(s), name: s.label, title: serverTitle(s), kind: `conn ${s.state}`,
      meta: servers.trouble(s) ?? (s.info.readOnly ? "read-only" : ""),
      onOpen: refresh, action: { icon: state === "done" ? "check" : "refresh", label: { busy: "Refreshing…", done: "Up to date" }[state] ?? "Refresh", state },
      extra: more ? [{ icon: "plus", label: IMPORT, onClick: importHere }] : [],
      onMenu: (e) => contextMenu(e, [
        { icon: "refresh", label: "Refresh", onClick: refresh },
        ...(more ? [{ icon: "upload", label: "Import or create a database…", onClick: importHere }] : []),
        ...(s.state === "auth" || s.info?.authEnabled ? [{ icon: "key", label: "Use another token…", onClick: () => actions.run("connectServer", s) }] : []),
        ...(s.own ? [] : ["-", { icon: "unplug", label: "Disconnect", hint: "Its databases stay on the server", onClick: () => {
          servers.remove(s);
          toast(`Disconnected from ${s.label}`, "unplug");
        } }]),
        ...(more ? ["-", deleteAll(s)] : []),
      ]),
    }, () => {
      const rows = inside();
      if (s.state === "auth") return [link(s.hasToken ? "Its token no longer works. Enter another" : "Enter its token", () => actions.run("connectServer", s)), ...rows];
      if (rows.length) return rows;
      if (s.state === "failed") return [treeNote(1, "Its databases show up when it answers")];
      return [treeNote(1, s.state === "connecting" ? "Connecting…" : "No databases yet", { spinner: s.state === "connecting" })];
    });
  }

  /** A row that does one thing. */
  const link = (name, fn) => {
    const el = treeRow({ id: `link:${name}`, depth: 1, kind: "link", name, onToggle: fn });
    el._open = fn; // Enter
    return el;
  };

  return { browser, server };
}
