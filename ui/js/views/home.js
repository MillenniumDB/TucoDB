// Home tab: what you can do from here, and the keyboard shortcuts.

import * as actions from "../actions.js";
import { empty, h } from "../dom.js";
import { icon } from "../icons.js";

const CARDS = [
  { act: "newQuery", icon: "terminal", title: "New query", text: "Start writing MQL", kbd: "Alt N", primary: true },
  { act: "newMemory", icon: "zap", title: "In-memory database", text: "An empty playground, gone when you close the tab" },
  { act: "openDb", icon: "folder", title: "Open a .db file", text: "Read locally, never uploaded anywhere" },
  { act: "importQm", icon: "upload", title: "Import QM", text: "Bulk-load nodes and edges from a QM file" },
];

export const SHORTCUTS = [
  ["Run query", ["Ctrl", "Enter"]],
  ["Explain analyze", ["Ctrl", "Shift", "Enter"]],
  ["Stop query", ["Esc"]],
  ["Suggestions", ["Ctrl", "Space"]],
  ["Comment line", ["Ctrl", "/"]],
  ["New query tab", ["Alt", "N"]],
  ["Toggle sidebar", ["Ctrl", "B"]],
  ["Settings", ["Ctrl", ","]],
];

export function create() {
  const logo = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  logo.setAttribute("class", "logo");
  logo.innerHTML = '<use href="#logo"/>';

  const element = h("div", { class: "home-view" },
    h("div", { class: "home" },
      h("div", { class: "hero" }, logo,
        h("div", {},
          h("h1", {}, "Dig into your ", h("em", { text: "graph" }), "."),
          h("p", { text: "Open a database, write MQL and see what turns up. Everything runs right here in your browser." }))),
      h("div", { class: "cards" },
        CARDS.map((c) => h("button", { type: "button", class: c.primary ? "card primary" : "card", onClick: () => actions.run(c.act) },
          h("div", { class: "ci" }, icon(c.icon)), c.kbd && h("kbd", { text: c.kbd }), h("b", { text: c.title }), h("span", { text: c.text })))),
      h("div", { class: "h3" }, icon("db"), "Loaded databases"),
      empty({ icon: "db", text: "No databases yet. Create one in memory or open a file." }),
      h("div", { class: "h3" }, icon("keyboard"), "Shortcuts"),
      h("div", { class: "keys" },
        SHORTCUTS.map(([label, keys]) => h("div", {}, label, h("span", {}, keys.map((k, i) => [i ? " " : null, h("kbd", { text: k })])))))));

  return { element };
}
