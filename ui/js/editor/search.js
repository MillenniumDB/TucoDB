// Find and replace widget for the editor (Ctrl+F), built from our components instead of
// CodeMirror's default panel. A small card floating at the editor's top right:
//   › [Find ········· Aa ab .*]  2/5  ↑ ↓ ×
//     [Replace ···············]  ⇄ ⇉            (the second row opens with ›)

import {
  SearchQuery, closeSearchPanel, findNext, findPrevious, getSearchQuery, replaceAll, replaceNext, search,
  selectMatches, setSearchQuery,
} from "../../vendor/codemirror/codemirror.js";
import { button, h } from "../dom.js";
import { icon } from "../icons.js";
import { tip } from "../platform.js";

const COUNT_MAX = 999; // counting stops here, shown as "999+"

export const findBar = search({ top: true, createPanel });

function createPanel(view) {
  const input = (label) => h("input", { type: "text", placeholder: label, "aria-label": label, spellcheck: "false" });
  const find = input("Find");
  find.setAttribute("main-field", "true"); // CodeMirror focuses it when the widget opens
  const replace = input("Replace");

  const toggle = (text, title, cls) => {
    const b = h("button", { type: "button", class: `find-opt ${cls ?? ""}`.trim(), title, "aria-label": title, "aria-pressed": "false", text,
      onClick: () => { b.setAttribute("aria-pressed", String(b.getAttribute("aria-pressed") !== "true")); commit(); find.focus(); } });
    return b;
  };
  const caseBtn = toggle("Aa", "Match case");
  const wordBtn = toggle("ab", "Whole word", "word");
  const reBtn = toggle(".*", "Regular expression", "re");
  const pressed = (b) => b.getAttribute("aria-pressed") === "true";

  const findField = h("label", { class: "find-field" }, find, caseBtn, wordBtn, reBtn);
  const count = h("span", { class: "find-count", "aria-live": "polite" });
  const tool = (name, title, onClick) => button({ icon: name, size: "sm", title, onClick });

  const replaceRow = h("div", { class: "find-row", hidden: true },
    h("label", { class: "find-field" }, replace),
    tool("replace", "Replace (Enter)", () => replaceNext(view)),
    tool("replaceAll", tip("Replace all", "Ctrl+Alt+Enter"), () => replaceAll(view)));
  const expand = h("button", { type: "button", class: "find-expand", title: "Toggle replace", "aria-label": "Toggle replace", "aria-expanded": "false",
    onClick: () => {
      replaceRow.hidden = !replaceRow.hidden;
      expand.setAttribute("aria-expanded", String(!replaceRow.hidden));
      (replaceRow.hidden ? find : replace).focus();
    } }, icon("chevR"));

  const dom = h("div", { class: "find-bar" },
    expand,
    h("div", { class: "find-rows" },
      h("div", { class: "find-row" },
        findField, count,
        tool("arrowUp", "Previous match (Shift+Enter)", () => findPrevious(view)),
        tool("arrowDown", "Next match (Enter)", () => findNext(view)),
        tool("x", "Close (Esc)", close)),
      replaceRow));

  function close() {
    closeSearchPanel(view);
    view.focus();
  }

  function commit() {
    const query = new SearchQuery({
      search: find.value, replace: replace.value,
      caseSensitive: pressed(caseBtn), wholeWord: pressed(wordBtn), regexp: pressed(reBtn),
    });
    if (!query.eq(getSearchQuery(view.state))) view.dispatch({ effects: setSearchQuery.of(query) });
  }

  /** Show the inputs and toggles for query (when Ctrl+F opens with a selection, say). */
  function show(query) {
    if (document.activeElement !== find) find.value = query.search;
    if (document.activeElement !== replace) replace.value = query.replace;
    caseBtn.setAttribute("aria-pressed", String(query.caseSensitive));
    wordBtn.setAttribute("aria-pressed", String(query.wholeWord));
    reBtn.setAttribute("aria-pressed", String(query.regexp));
  }

  /** "2/5", "5", "No results", "Bad regex", or nothing while the field is empty. */
  function recount(state) {
    const query = getSearchQuery(state);
    findField.classList.toggle("bad", !!query.search && !query.valid);
    if (!query.search || !query.valid) {
      count.textContent = query.search ? "Bad regex" : "";
      return;
    }
    const sel = state.selection.main;
    let n = 0;
    let current = 0;
    const cursor = query.getCursor(state);
    for (let m = cursor.next(); !m.done && n < COUNT_MAX; m = cursor.next()) {
      n += 1;
      if (m.value.from === sel.from && m.value.to === sel.to) current = n;
    }
    const total = `${n}${n >= COUNT_MAX ? "+" : ""}`;
    // "2/5" on a match; just the total ("5") when the cursor is not on one.
    count.textContent = n === 0 ? "No results" : current ? `${current}/${total}` : total;
    count.classList.toggle("none", n === 0);
  }

  for (const input of [find, replace]) {
    input.addEventListener("input", commit);
    input.addEventListener("keydown", (e) => {
      if (e.key === "Escape") { e.preventDefault(); close(); }
      else if (e.key === "Enter" && e.altKey && input === find) { e.preventDefault(); selectMatches(view); }
      else if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && e.altKey) { e.preventDefault(); replaceAll(view); }
      else if (e.key === "Enter" && input === replace) { e.preventDefault(); replaceNext(view); }
      else if (e.key === "Enter") { e.preventDefault(); (e.shiftKey ? findPrevious : findNext)(view); }
    });
  }

  show(getSearchQuery(view.state));
  recount(view.state);

  return {
    dom,
    top: true,
    mount: () => find.select(),
    update(u) {
      for (const tr of u.transactions) {
        for (const effect of tr.effects) if (effect.is(setSearchQuery)) show(effect.value);
      }
      if (u.docChanged || u.selectionSet || u.transactions.some((tr) => tr.effects.some((e) => e.is(setSearchQuery)))) recount(u.state);
    },
  };
}
