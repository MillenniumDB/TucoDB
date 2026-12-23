// The History section of the Explorer: every query run, newest first, grouped by day.
//
// Each row: how it went (✓ / ✗ / stopped), the query's first line, and how long ago. Its tooltip has
// the whole query, its database and what came of it. The ▷ button (or Enter) opens it in a new tab
// and runs it; the row itself is not clickable. Right-click also offers opening it without running.
// The tab runs against the database it ran on if that one is still loaded, else as a new tab would.
// Right-click: Open, Run, Copy query, Delete. The trash button on the header clears it all.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, confirmDialog, contextMenu, empty, h, toast } from "../dom.js";
import * as history from "../history.js";
import { duration } from "../format.js";
import { treeKeys, treeRow } from "./schema-tree.js";

const STATUS_ICON = { ok: "check", bad: "alert", warn: "ban" };
const DAY = 86_400_000;

/** Fills the History section (sections.js), created with this module's clearButton() in its header. */
export function initHistoryList(section) {
  const list = h("div", { class: "tree hist", role: "tree", "aria-label": "History", onKeydown: treeKeys });
  const none = empty({ icon: "history", text: "Queries you run appear here." });
  section.body.replaceChildren(list, none);

  function draw() {
    const entries = history.all();
    section.setCount(entries.length || null);
    clearBtn.hidden = !entries.length;
    none.hidden = entries.length > 0;
    const focused = document.activeElement?.closest?.(".tree-row")?.dataset.id;
    const rows = [];
    let day = null;
    for (const e of entries) {
      const d = dayLabel(e.at);
      if (d !== day) rows.push(h("div", { class: "hist-day", text: (day = d) }));
      rows.push(row(e));
    }
    list.replaceChildren(...rows);
    if (focused) list.querySelector(`.tree-row[data-id="${CSS.escape(focused)}"]`)?.focus();
  }

  function row(e) {
    const open = (run = false) => {
      const db = dbs.all().find((d) => d.name === e.db); // else the tab picks as a new tab would
      actions.run("openQueryOn", db, { text: e.text, run });
    };
    const first = e.text.split("\n").find((l) => l.trim()) ?? e.text;
    return treeRow({
      id: `hist:${e.id}`, depth: 0, kind: `hist ${e.status}`, icon: STATUS_ICON[e.status] ?? "check",
      name: first.trim(), meta: ago(e.at),
      title: `${e.text}\n\n${e.db} · ${e.note}${e.ms != null ? ` · ${duration(e.ms)}` : ""} · ${new Date(e.at).toLocaleString()}`,
      onOpen: () => open(true), action: { icon: "play", label: "Run it again" }, // only ▷ (or Enter) acts: a row is not a button
      onMenu: (ev) => contextMenu(ev, [
        { icon: "terminal", label: "Open in a new tab", onClick: () => open(false) },
        { icon: "play", label: "Run it again", kbd: "Enter", onClick: () => open(true) },
        { icon: "copy", label: "Copy query", onClick: () => copy(e.text) },
        "-",
        { icon: "trash", label: "Delete from history", kbd: "Del", danger: true, onClick: () => history.remove(e.id) },
      ]),
      onKeydown: (ev) => { if (ev.key === "Delete") { ev.preventDefault(); history.remove(e.id); } },
    });
  }

  async function clearAll() {
    const n = history.all().length;
    if (!(await confirmDialog({ title: "Clear the history?", text: `This removes ${n.toLocaleString("en-US")} ${n === 1 ? "query" : "queries"} from this browser.`, confirm: "Clear", danger: true }))) return;
    history.clear();
    toast("History cleared", "trash");
  }
  clearBtn.onclick = (ev) => { ev.preventDefault(); ev.stopPropagation(); clearAll(); }; // not a toggle of the section

  draw();
  history.onChange(draw);
  setInterval(() => { if (section.isOpen()) draw(); }, 60_000); // keep "5m ago" current
}

/** The header's Clear button, created before the section so it can sit in its header. */
const clearBtn = button({ icon: "trash", size: "sm", title: "Clear history", hidden: true });
export const clearButton = () => clearBtn;

function dayLabel(at) {
  const start = new Date().setHours(0, 0, 0, 0);
  if (at >= start) return "Today";
  if (at >= start - DAY) return "Yesterday";
  return new Date(at).toLocaleDateString(undefined, { weekday: "long", month: "short", day: "numeric" });
}

/** "now", "5m", "3h", then the time or date: short, for the row's grey text. */
function ago(at) {
  const s = (Date.now() - at) / 1000;
  if (s < 60) return "now";
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 6 * 3600) return `${Math.floor(s / 3600)}h`;
  const d = new Date(at);
  return at >= new Date().setHours(0, 0, 0, 0) || at >= Date.now() - DAY
    ? d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })
    : d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    toast("Copied", "check");
  } catch {
    toast("Could not copy", "alert");
  }
}
