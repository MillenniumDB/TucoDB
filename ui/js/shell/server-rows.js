// The top level of the Explorer's tree once there is a server: one row for the browser's own databases
// and one per server, each opening to its databases. db-list.js draws what goes inside.
//
// The dot on a server's icon says how it is; what is wrong is in the grey text, with the details on
// hover. Its databases stay listed while it is offline, and it reconnects by itself (servers.js).

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { contextMenu, toast } from "../dom.js";
import { size } from "../files.js";
import * as servers from "../servers.js";
import { placeMark, serverTitle } from "./place.js";
import { treeNote, treeRow } from "./schema-tree.js";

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

  /** inside() returns the rows of its databases. */
  function browser(inside) {
    const importHere = () => actions.run("openImport", dbs.cantSave() ? "temp" : "saved");
    const used = dbs.savedBytes();
    return group("conn:browser", {
      icon: placeMark("saved"), name: "This browser", meta: dbs.cantSave() ? "temporary only" : used ? `${size(used)} saved` : "",
      title: `This browser\n${dbs.cantSave() ? `It can't save databases: ${dbs.cantSave().toLowerCase()}. They are gone when the page closes.` : "Its databases are saved here, for you only, except the temporary ones."}`,
      onOpen: importHere, action: { icon: "plus", label: "Import or create a database here" },
      onMenu: (e) => contextMenu(e, [{ icon: "upload", label: "Import or create a database…", onClick: importHere }]),
    }, () => {
      const rows = inside();
      return rows.length ? rows : [treeNote(1, "Nothing loaded")];
    });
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
      onMenu: (e) => contextMenu(e, [
        { icon: "refresh", label: "Refresh", onClick: refresh },
        ...(more ? [{ icon: "upload", label: "Import or create a database…", onClick: importHere }] : []),
        ...(s.state === "auth" || s.info?.authEnabled ? [{ icon: "key", label: "Use another token…", onClick: () => actions.run("connectServer", s) }] : []),
        ...(s.own ? [] : ["-", { icon: "unplug", label: "Disconnect", hint: "Its databases stay on the server", onClick: () => {
          servers.remove(s);
          toast(`Disconnected from ${s.label}`, "unplug");
        } }]),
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
