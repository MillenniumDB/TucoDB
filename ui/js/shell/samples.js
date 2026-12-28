// The sample databases (js/samples.js) on Home: a card per sample, with a drawing of its graph, its
// questions and Open. A question opens in a new tab and runs; hovering it shows the whole query. Both use
// the copy named at the foot of the card, where another one can be chosen; with none yet, they make one
// in this browser, with its queries as snippets. Copies elsewhere are made in the import (shell/import.js).

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, contextMenu, h, toast } from "../dom.js";
import { icon } from "../icons.js";
import * as samples from "../samples.js";
import * as snippets from "../snippets.js";
import { placeMark, placeOfDb, placeTitle } from "./place.js";
import { attachQueryCard } from "./query-card.js";

/** Open a query tab on the sample, loading it if needed. Resolves to false (and says why) if that fails. */
async function open(sample, opts = {}) {
  try {
    actions.run("openQueryOn", await samples.load(sample), opts);
    return true;
  } catch (err) {
    toast(`Could not load ${sample.title}: ${err.message ?? err}`, "alert", 4000);
    return false;
  }
}

/** The foot of a card: its size, or the copy its questions run on, to choose another. */
function copyPicker(sample, redraw) {
  const db = samples.find(sample);
  if (!db) return h("span", { class: "sample-size", text: sample.size });
  const items = () => [
    { heading: "Run its questions on" },
    ...samples.copies(sample).map((d) => ({
      icon: dbs.placeIcon(d), label: d.name, hint: [placeTitle(placeOfDb(d)), dbs.trouble(d)].filter(Boolean).join(" · "), checked: d === db,
      onClick: () => { samples.choose(sample, d); redraw(); },
    })),
    "-",
    { icon: "upload", label: "Import another copy…", onClick: () => actions.run("openImport") },
  ];
  const el = button({ size: "sm", class: "btn sm sample-on", title: `Its questions run on ${db.name} · ${placeTitle(placeOfDb(db))}\nClick to choose another copy`,
    onClick: (e) => { e.stopPropagation(); contextMenu(e, items()); } });
  el.replaceChildren(placeMark(placeOfDb(db)), h("span", { text: "On " }, h("b", { text: db.name })), icon("chevD"));
  return el;
}

/** The drawing of the graph's shape. Decorative, so hidden from screen readers. */
function drawing({ nodes, edges }) {
  const lit = (on) => (on ? ' class="lit"' : "");
  const lines = edges.map(([a, b]) => ({ a: nodes[a], b: nodes[b], on: nodes[a][2] && nodes[b][2] }))
    .sort((x, y) => (x.on ? 1 : 0) - (y.on ? 1 : 0)); // lit ones on top
  const el = h("div", { class: "sample-art", "aria-hidden": "true" });
  el.innerHTML = `<svg viewBox="0 0 300 96">${
    lines.map(({ a, b, on }) => `<line${lit(on)} x1="${a[0]}" y1="${a[1]}" x2="${b[0]}" y2="${b[1]}"/>`).join("")}${
    nodes.map(([x, y, on]) => `<circle${lit(on)} cx="${x}" cy="${y}" r="${on ? 6 : 5}"/>`).join("")}</svg>`;
  return el;
}

function question(sample, ex) {
  const row = h("button", { type: "button", class: "sample-q", "aria-description": ex.text,
    onClick: () => open(sample, { text: ex.query, run: true, title: ex.title }) }, icon("play"), ex.title);
  attachQueryCard(row, () => ({ name: ex.title, text: ex.query, details: [{ text: ex.text }] }));
  return row;
}

/** Home's cards: { el, dispose }. */
export function createSampleCards() {
  const draws = [];
  const el = h("div", { class: "sample-cards" }, samples.SAMPLES.map((sample) => {
    const openBtn = button({ label: "Open", size: "sm", class: "btn sm sample-open", "aria-label": `Open ${sample.title}`, onClick: () => open(sample) });
    const foot = h("div", { class: "sample-foot" });
    const drawFoot = () => {
      const busy = samples.isLoading(sample);
      openBtn.title = busy ? "Loading…" : samples.find(sample) ? "Open a query tab on it" : "Saves a copy in this browser and opens a query tab on it";
      openBtn.replaceChildren(busy ? h("span", { class: "spinner" }) : "", "Open");
      foot.replaceChildren(copyPicker(sample, drawFoot), openBtn);
    };
    draws.push(drawFoot);
    return h("div", { class: "sample-card" },
      drawing(sample.art),
      h("div", { class: "sample-head" }, h("b", { text: sample.title }), h("span", { class: "sample-tag", text: sample.tag })),
      h("p", { text: sample.text }),
      h("div", { class: "sample-qs" }, sample.examples.map((ex) => question(sample, ex))),
      foot);
  }));
  const draw = () => draws.forEach((fn) => fn());
  draw();
  const offs = [dbs.onChange(draw), snippets.onChange(draw)];
  return { el, dispose: () => offs.forEach((off) => off()) };
}
