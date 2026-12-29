// The History section of the Explorer: the queries run (history.js: kept across reloads), newest
// first; a query run again on the same database is one entry that counts its runs.
//
// Each row: how it went last (✓ / ✗ / stopped), the query's first line, its run count when more than
// one, and how long ago it last ran. Hovering it shows a card (query-card.js) with the whole query
// highlighted, its database and what came of it. On hover, a copy button and ▷, which (like
// Enter) opens it in a new tab and runs it; the row itself is not clickable. The tab runs against
// the database it ran on if that one is still loaded, else as a new tab would.
// Right-click: Open without running, Run, Copy query, Delete. The header's trash button clears it all.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, confirmDialog, contextMenu, empty, h, toast } from "../dom.js";
import * as history from "../history.js";
import { duration } from "../format.js";
import { ago as agoLong, attachQueryCard } from "./query-card.js";
import { treeKeys, treeRow } from "./schema-tree.js";

const STATUS_ICON = { ok: "check", bad: "alert", warn: "ban" };

/** Fills the History section (sections.js), created with this module's clearButton() in its header. */
export function initHistoryList(section) {
  const list = h("div", { class: "tree hist", role: "tree", "aria-label": "History", onKeydown: treeKeys });
  const none = empty({ icon: "history", text: "No queries run yet" });
  section.body.replaceChildren(list, none);

  function draw() {
    const entries = history.all();
    section.setCount(entries.length || null);
    clearBtn.hidden = !entries.length;
    none.hidden = entries.length > 0;
    const focused = document.activeElement?.closest?.(".tree-row")?.dataset.id;
    list.replaceChildren(...entries.map(row));
    if (focused) list.querySelector(`.tree-row[data-id="${CSS.escape(focused)}"]`)?.focus();
  }

  function row(e) {
    const open = (run = false) => reopen(e, run);
    const first = e.text.split("\n").find((l) => l.trim()) ?? e.text;
    const el = treeRow({
      id: `hist:${e.id}`, depth: 0, kind: `hist ${e.status}`, icon: STATUS_ICON[e.status] ?? "check",
      name: first.trim(), meta: (e.runs ?? 1) > 1 ? `${e.runs}× · ${ago(e.at)}` : ago(e.at),
      onOpen: () => open(true), action: { icon: "play", label: "Run it again" }, // only the buttons (and Enter) act
      extra: [{ icon: "copy", label: "Copy query", onClick: () => copy(e.text) }],
      onMenu: (ev) => contextMenu(ev, [
        { icon: "terminal", label: "Open in a new tab", onClick: () => open(false) },
        { icon: "play", label: "Run it again", kbd: "Enter", onClick: () => open(true) },
        { icon: "copy", label: "Copy query", onClick: () => copy(e.text) },
        "-",
        { icon: "trash", label: "Delete from history", kbd: "Del", danger: true, onClick: () => history.remove(e.id) },
      ]),
      onKeydown: (ev) => { if (ev.key === "Delete") { ev.preventDefault(); history.remove(e.id); } },
    });
    // The card: its database and when, the whole query, then what came of it and how long it took.
    attachQueryCard(el, () => ({
      name: e.db, when: agoLong(e.at), text: e.text,
      // One run: what came of it and how long. Several: the last ones, one line each.
      ...((e.runs ?? 1) > 1
        ? { runs: runsCard(e) }
        : { details: [{ text: e.note, cls: e.status }, e.ms != null && { text: duration(e.ms) }].filter(Boolean) }),
    }));
    return el;
  }

  async function clearAll() {
    const n = history.all().length;
    if (!(await confirmDialog({ title: "Clear the history?", text: `This removes ${n.toLocaleString("en-US")} ${n === 1 ? "query" : "queries"} from the history.`, confirm: "Clear", danger: true }))) return;
    history.clear();
    toast("History cleared", "trash");
  }
  clearBtn.onclick = (ev) => { ev.preventDefault(); ev.stopPropagation(); clearAll(); }; // not a toggle of the section

  draw();
  history.onChange(draw);
  setInterval(() => { if (section.isOpen()) draw(); }, 60_000); // keep "5m ago" current
}

/** The card's list of an entry's last runs. */
function runsCard(e) {
  const runs = history.runsOf(e);
  const title = runs.length < e.runs ? `Last ${runs.length} of ${e.runs} runs · first ${agoLong(e.first ?? e.at)}` : `${e.runs} runs`;
  return { title, items: runs.map((r) => ({ status: r.status, when: ago(r.at), note: r.note, ms: r.ms != null ? duration(r.ms) : "" })) };
}

/** The header's Clear button, created before the section so it can sit in its header. */
const clearBtn = button({ icon: "trash", size: "sm", title: "Clear history", hidden: true });
export const clearButton = () => clearBtn;

/** Open an entry's query in a new tab, on its database. If that one is not here, it is never run on another. */
export function reopen(e, run) {
  const db = dbs.byRef(e.db);
  if (run && !db) toast(`${e.db} is not open: pick a database to run it on`, "info", 3000);
  actions.run("openQueryOn", db, { text: e.text, run: run && !!db });
}

/** "now", "5m", "3h", "2d", then a date ("Dec 3"): short, for the row's grey text. */
export function ago(at) {
  const s = (Date.now() - at) / 1000;
  if (s < 60) return "now";
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  if (s < 7 * 86400) return `${Math.floor(s / 86400)}d`;
  return new Date(at).toLocaleDateString("en-US", { month: "short", day: "numeric" });
}

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    toast("Copied", "check");
  } catch {
    toast("Could not copy", "alert");
  }
}
