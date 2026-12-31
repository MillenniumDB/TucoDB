// What could be done next, in one list over the graph: each with a button that does it and one that closes it. Any
// part can suggest something, and it stays until it is used, closed or doesn't apply any more. Short messages show
// in the same place and go away on their own.
//
//   graph.suggest({ key, read, act, close })   read(): { text, label } for now (no label: nothing to press), or null
//                                              when it doesn't apply; act(): do it; close(): when it is closed.
//                                              Another one with the same key takes its place
//   graph.say(text)                            a message

import { button, h } from "../dom.js";

const SHOWN = 3;    // the last ones; the others fold
const SAID = 2600;  // ms a message stays

export function addSuggesting(graph, { tell }) {
  let list = [];
  let timer = 0;
  graph.suggestions = () => {
    list = list.filter((s) => s.read());
    return list;
  };
  graph.suggest = (one) => {
    list = [...list.filter((s) => s.key !== one.key), one];
    tell("suggest");
  };
  graph.unsuggest = (key) => {
    const was = list.length;
    list = list.filter((s) => s.key !== key);
    if (list.length < was) tell("suggest");
  };
  graph.say = (text) => {
    clearTimeout(timer);
    graph.suggest({ key: "said", read: () => ({ text }) });
    timer = setTimeout(() => graph.unsuggest("said"), SAID);
  };
}

export function createSuggestions({ graph }) {
  const el = h("div", { class: "g-tips", role: "status" });
  let all = false; // whether the folded ones show too
  let drawn = "";  // what is there: drawing the same again would lose the focus

  function row(one) {
    const { text, label } = one.read();
    const close = (e) => { e.currentTarget.closest(".g-stage").focus({ preventScroll: true }); graph.unsuggest(one.key); one.close?.(); };
    return h("div", { class: "g-tip g-glass", data: { key: one.key } }, h("span", { text }),
      label && h("button", { type: "button", class: "g-mini", disabled: graph.reading, text: label, onClick: (e) => { e.currentTarget.closest(".g-stage").focus({ preventScroll: true }); one.act(); } }),
      one.key !== "said" && button({ icon: "x", size: "sm", title: "Close", onClick: close }));
  }

  function draw() {
    const list = graph.suggestions();
    const folded = Math.max(0, list.length - SHOWN);
    if (!folded) all = false;
    const now = JSON.stringify([all, folded, graph.reading, list.map((s) => [s.key, s.read()])]);
    if (now === drawn) return;
    drawn = now;
    el.replaceChildren(...[
      folded > 0 && h("button", { type: "button", class: "g-tip g-glass g-fold", "aria-expanded": String(all), text: all ? "Show fewer" : `${folded} more`, onClick: () => { all = !all; draw(); } }),
      ...list.slice(all ? 0 : folded).map(row),
    ].filter(Boolean));
  }
  const off = graph.on((what) => { if (what === "suggest" || what === "graph" || what === "reading") draw(); });
  return { el, dispose: off };
}
