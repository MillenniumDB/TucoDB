// The top level of the Explorer's tree once there is a server: one row for the browser's own databases
// and one per server, each opening to its databases. db-list.js draws what goes inside.

import * as actions from "../actions.js";
import { contextMenu, toast } from "../dom.js";
import * as servers from "../servers.js";
import { treeNote, treeRow } from "./schema-tree.js";

export function createServerRows({ redraw }) {
  const closed = new Set(); // ids of the rows shown collapsed

  function group(id, props, inside) {
    const open = !closed.has(id);
    const row = treeRow({
      id, depth: 0, kind: "conn", expanded: open, ...props,
      onToggle: () => { if (open) closed.add(id); else closed.delete(id); redraw(); },
    });
    return open ? [row, ...inside()] : [row];
  }

  /** inside() returns the rows of its databases. */
  function browser(inside) {
    return group("conn:browser", { icon: "monitor", name: "This browser", title: "This browser\nDatabases that live in this tab: gone when the page closes." }, () => {
      const rows = inside();
      return rows.length ? rows : [treeNote(1, "Nothing loaded")];
    });
  }

  function server(s, inside) {
    const refresh = () => servers.refresh(s);
    const importTo = () => actions.run("openImport", s);
    const META = { connecting: s.dbs.length ? "" : "connecting…", ready: s.info?.readOnly ? "read-only" : "", auth: "needs a token", failed: "offline" };
    const more = servers.canCreate(s);
    return group(`conn:${s.url}`, {
      icon: "server", name: s.label, meta: META[s.state],
      title: [s.url, s.info && `TucoDB ${s.info.version}${s.info.readOnly ? " · read-only" : ""}`].filter(Boolean).join("\n"),
      kind: `conn ${s.state}`,
      // ↻ is the row's main button; Enter opens and closes it like a click.
      onOpen: refresh, action: { icon: "refresh", label: "Refresh" },
      extra: more ? [{ icon: "plus", label: "Import or create a database here", onClick: importTo }] : [],
      onMenu: (e) => contextMenu(e, [
        { icon: "refresh", label: "Refresh", onClick: refresh },
        ...(more ? [{ icon: "upload", label: "Import or create a database…", onClick: importTo }] : []),
        ...(s.state === "auth" || s.info?.authEnabled ? [{ icon: "key", label: "Use another token…", onClick: () => actions.run("connectServer", s) }] : []),
        ...(s.own ? [] : ["-", { icon: "unplug", label: "Disconnect", hint: "Its databases stay on the server", onClick: () => {
          servers.remove(s);
          toast(`Disconnected from ${s.label}`, "unplug");
        } }]),
      ]),
    }, () => {
      if (s.state === "auth") return [link(s.hasToken ? "Its token no longer works. Enter another" : "Enter its token", () => actions.run("connectServer", s))];
      if (s.state === "failed") return [note(s.error.message), link("Try again", refresh)];
      const rows = inside();
      if (rows.length) return rows;
      return [treeNote(1, s.state === "connecting" ? "Connecting…" : "No databases yet", { spinner: s.state === "connecting" })];
    });
  }

  function note(text) {
    const el = treeNote(1, text);
    el.classList.add("wrap");
    return el;
  }

  /** A row that does one thing. */
  const link = (name, fn) => {
    const el = treeRow({ id: `link:${name}`, depth: 1, kind: "link", name, onToggle: fn });
    el._open = fn; // Enter
    return el;
  };

  return { browser, server };
}
