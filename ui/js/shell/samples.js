// The sample databases (js/samples.js) as UI, in two places:
//   Home                a card per sample: a drawing of its graph, its questions, its size and Open.
//                       A question opens in a new tab and runs, loading the sample first if needed;
//                       hovering it shows the whole query.
//   Import data drawer  a row per sample.
// Open, like a row, loads the sample and opens a query tab on it. A check marks the loaded ones.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, h, toast } from "../dom.js";
import { icon } from "../icons.js";
import * as samples from "../samples.js";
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

/** How a sample stands: a mark (check, spinner or nothing) and what opening it does. */
function state(sample) {
  const db = samples.find(sample);
  if (db) return { mark: icon("check"), title: `Loaded as "${db.name}". Opens a query tab on it` };
  if (samples.isLoading(sample)) return { mark: h("span", { class: "spinner" }), title: "Loading…" };
  return { mark: "", title: "Loads it and opens a query tab" };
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
    draws.push(() => {
      const { mark, title } = state(sample);
      openBtn.title = title;
      openBtn.replaceChildren(mark, "Open");
    });
    return h("div", { class: "sample-card" },
      drawing(sample.art),
      h("div", { class: "sample-head" }, h("b", { text: sample.title }), h("span", { class: "sample-tag", text: sample.tag })),
      h("p", { text: sample.text }),
      h("div", { class: "sample-qs" }, sample.examples.map((ex) => question(sample, ex))),
      h("div", { class: "sample-foot" }, h("span", { text: sample.size }), openBtn));
  }));
  const draw = () => draws.forEach((fn) => fn());
  draw();
  return { el, dispose: dbs.onChange(draw) };
}

/** The drawer's rows. onOpen() is called once a sample is loaded and its tab is open. */
export function createSampleList({ onOpen }) {
  const el = h("div", { class: "sample-list" });
  const draws = samples.SAMPLES.map((sample) => {
    const end = h("span", { class: "sample-end" });
    const row = h("button", { type: "button", class: "sample-row",
      onClick: async () => { if (await open(sample)) onOpen(); } },
    h("span", { class: "sample-icon" }, icon(sample.icon)),
    h("span", { class: "sample-title" }, h("b", { text: sample.title }), h("small", { text: sample.size })), end);
    el.append(row);
    return () => {
      const { mark, title } = state(sample);
      row.title = `${sample.text}\n${title}`;
      end.replaceChildren(mark);
    };
  });
  const draw = () => draws.forEach((fn) => fn());
  dbs.onChange(draw);
  draw();
  return el;
}
