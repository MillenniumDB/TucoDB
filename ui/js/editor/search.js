// Find and replace bar for the editor (Ctrl+F), built from our components instead of
// CodeMirror's default panel:  [Find] Aa ab .*  3 of 12  ↑ ↓ All  ⌄  ×   and, when opened, [Replace] Replace All

import {
  SearchQuery, closeSearchPanel, findNext, findPrevious, getSearchQuery, replaceAll, replaceNext, search,
  selectMatches, setSearchQuery,
} from "../../vendor/codemirror/codemirror.js";
import { button, h } from "../dom.js";

const COUNT_MAX = 999; // counting stops here, shown as "999+"

export const findBar = search({ top: true, createPanel });

function createPanel(view) {
  const field = (label) => h("input", { class: "input sm", type: "text", placeholder: label, "aria-label": label, spellcheck: "false" });
  const find = field("Find");
  find.setAttribute("main-field", "true"); // CodeMirror focuses it when the bar opens
  const replace = field("Replace");

  const toggle = (text, title, cls) => {
    const b = button({ label: text, size: "sm", title, class: `btn sm toggle ${cls ?? ""}`, "aria-pressed": "false",
      onClick: () => { b.setAttribute("aria-pressed", String(b.getAttribute("aria-pressed") !== "true")); commit(); } });
    return b;
  };
  const caseBtn = toggle("Aa", "Match case");
  const wordBtn = toggle("ab", "Whole word", "word");
  const reBtn = toggle(".*", "Regular expression", "mono");
  const pressed = (b) => b.getAttribute("aria-pressed") === "true";

  const count = h("span", { class: "find-count", "aria-live": "polite" });
  const replaceRow = h("div", { class: "find-row", hidden: true }, replace,
    button({ label: "Replace", size: "sm", title: "Replace this match (Enter)", onClick: () => replaceNext(view) }),
    button({ label: "All", size: "sm", title: "Replace all (Ctrl+Alt+Enter)", onClick: () => replaceAll(view) }));
  const expand = button({ icon: "chevR", size: "sm", title: "Show replace", class: "btn sm icon expand", onClick: () => {
    replaceRow.hidden = !replaceRow.hidden;
    expand.classList.toggle("open", !replaceRow.hidden);
    expand.title = replaceRow.hidden ? "Show replace" : "Hide replace";
    (replaceRow.hidden ? find : replace).focus();
  } });

  const dom = h("div", { class: "find-bar" },
    h("div", { class: "find-row" },
      expand, find,
      h("div", { class: "find-toggles" }, caseBtn, wordBtn, reBtn),
      count,
      button({ icon: "arrowUp", size: "sm", title: "Previous match (Shift+Enter)", onClick: () => findPrevious(view) }),
      button({ icon: "arrowDown", size: "sm", title: "Next match (Enter)", onClick: () => findNext(view) }),
      button({ label: "All", size: "sm", title: "Select all matches (Alt+Enter)", onClick: () => selectMatches(view) }),
      h("div", { class: "grow" }),
      button({ icon: "x", size: "sm", title: "Close (Esc)", onClick: close })),
    replaceRow);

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

  /** "3 of 12", "No results", or nothing while the field is empty. */
  function recount(state) {
    const query = getSearchQuery(state);
    find.classList.toggle("bad", !!query.search && !query.valid);
    if (!query.search || !query.valid) {
      count.textContent = query.search ? "Invalid pattern" : "";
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
    count.textContent = n === 0 ? "No results" : `${current ? `${current} of ` : ""}${n}${n >= COUNT_MAX ? "+" : ""}`;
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
