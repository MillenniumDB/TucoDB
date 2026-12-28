// Home tab: what you can do from here (Import data first, then New query), sample databases with
// example queries (shell/samples.js), the latest queries run, and the keyboard shortcuts.
//
// Recent: the last RECENT history entries; like the Explorer's History, only ▷ acts (runs it again
// in a new tab, on its database when that one is loaded).

import * as actions from "../actions.js";
import { button, h } from "../dom.js";
import * as history from "../history.js";
import { icon } from "../icons.js";
import { ago, reopen } from "../shell/history-list.js";
import { menuKeys } from "../platform.js";
import { createSampleCards } from "../shell/samples.js";
import { createShortcutList } from "../shell/shortcuts.js";

const RECENT = 5;
const STATUS_ICON = { ok: "check", bad: "alert", warn: "ban" };

const CARDS = [
  { act: "openImport", icon: "upload", title: "Import data", text: "Your .db or .qm files, a sample or an empty database", kbd: "Alt+I", primary: true },
  { act: "connectServer", icon: "server", title: "Connect to a server", text: "Work with the databases of a TucoDB server" },
  { act: "newQuery", icon: "terminal", title: "New query", text: "Start writing MQL", kbd: "Alt+N" },
];

export function create() {
  const sampleCards = createSampleCards();

  // ---------- Recent ----------
  const recent = h("div", { class: "recent" });
  const drawRecent = () => {
    const entries = history.all().slice(0, RECENT);
    recent.replaceChildren(...(entries.length ? entries.map(recentRow) : [h("p", { class: "recent-none", text: "Queries you run show up here." })]));
  };
  function recentRow(e) {
    const first = (e.text.split("\n").find((l) => l.trim()) ?? e.text).trim();
    const run = () => reopen(e, true);
    const runs = (e.runs ?? 1) > 1 ? `${e.runs}× · ` : "";
    return h("div", { class: `recent-row ${e.status ?? ""}`, title: e.text },
      icon(STATUS_ICON[e.status] ?? "check", "st"),
      h("code", { text: first }),
      h("span", { class: "recent-meta", text: `${e.db} · ${runs}${ago(e.at)}` }),
      button({ icon: "play", size: "sm", title: "Run it again", onClick: run }));
  }

  const element = h("div", { class: "home-view" },
    h("div", { class: "home" },
      h("div", { class: "hero" },
        h("img", { class: "logo", src: "icons/icon-192.png", alt: "" }),
        h("div", {},
          h("h1", {}, "Dig into your ", h("em", { text: "graph" }), "."),
          h("p", { text: "Open a database, write MQL and see what turns up. It runs right here in your browser, or on a TucoDB server." }))),
      h("div", { class: "cards three" },
        CARDS.map((c) => h("button", { type: "button", class: c.primary ? "card primary" : "card", onClick: () => actions.run(c.act) },
          h("div", { class: "ci" }, icon(c.icon)), c.kbd && h("kbd", { text: menuKeys(c.kbd) }), h("b", { text: c.title }), h("span", { text: c.text })))),
      h("div", { class: "h3" }, icon("graph"), "Quick samples · run in this browser"),
      sampleCards.el,
      h("div", { class: "h3" }, icon("history"), "Recent"),
      recent,
      h("div", { class: "h3" }, icon("keyboard"), "Shortcuts"),
      createShortcutList()));

  drawRecent();
  const offHist = history.onChange(drawRecent);
  const tick = setInterval(drawRecent, 60_000); // keep "5m" current
  return { element, dispose: () => { sampleCards.dispose(); offHist?.(); clearInterval(tick); } };
}
