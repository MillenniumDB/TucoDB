// The Plan tab: the physical plan of an EXPLAIN as a tree of operators, with the timings and row
// counts of EXPLAIN ANALYZE beside each one. The slowest operator is highlighted, and estimates
// that missed by 10x or more are flagged. "Text" shows the report as the engine wrote it.
//
// createPlanView(report, { onAnalyze }) -> element. report: { text, analyze, parseTimeMs, ... }.

import { badge, button, h, segmented } from "../dom.js";
import { duration, plural } from "../format.js";
import { icon } from "../icons.js";
import { parsePlan } from "./plan-parse.js";

const MISS = 10; // an estimate this many times off (either way) is flagged

let mode = "tree"; // remembered across plans: "tree" | "text"

export function createPlanView(report, { onAnalyze } = {}) {
  const plan = parsePlan(report.text);
  const tree = plan.physical ? treeView(plan) : null;
  const text = h("pre", { class: "plan-text", text: report.text });
  const body = h("div", { class: "plan-body" });

  const show = (m) => {
    mode = tree ? m : "text";
    body.replaceChildren(mode === "tree" ? tree.el : text);
  };
  const toggle = segmented({
    label: "Plan view",
    value: tree ? mode : "text",
    options: [{ value: "tree", label: "Tree", icon: "tree", disabled: !tree }, { value: "text", label: "Text", icon: "align" }],
    onChange: show,
  });
  show(mode);

  return h("div", { class: "plan" },
    h("div", { class: "plan-bar" }, summary(report, onAnalyze, tree && { ...tree, reveal: (n) => { show("tree"); toggle.set("tree"); tree.reveal(n); } }), h("div", { class: "grow" }), toggle),
    !tree && h("p", { class: "plan-note", text: "This plan could not be read as a tree, so it is shown as text." }),
    body);
}

/** Rows, total time and where the time went (parse, optimize, execute). */
function summary(r, onAnalyze, tree) {
  if (!r.analyze) {
    return h("div", { class: "plan-sum" },
      h("span", { class: "plan-big", text: "Not executed" }),
      h("span", { text: `parse ${duration(r.parseTimeMs)} · optimize ${duration(r.optimizeTimeMs)}` }),
      onAnalyze && button({ label: "Run Explain analyze", icon: "gauge", size: "sm", onClick: onAnalyze }));
  }
  const parts = [["parse", r.parseTimeMs], ["optimize", r.optimizeTimeMs], ["execute", r.executionTimeMs ?? 0]];
  const total = r.totalTimeMs || parts.reduce((a, [, ms]) => a + ms, 0) || 1;
  return h("div", { class: "plan-sum" },
    h("span", { class: "plan-big", text: plural(r.resultRows ?? 0, "row") }),
    h("span", { class: "plan-big", text: duration(r.totalTimeMs) }),
    h("div", { class: "plan-split", title: parts.map(([k, ms]) => `${k} ${duration(ms)}`).join(" · ") },
      parts.map(([k, ms]) => h("span", { class: `seg-${k}`, style: { width: `${(ms / total) * 100}%` } }))),
    h("span", { class: "plan-legend" }, parts.map(([k, ms]) => h("span", { class: `seg-${k}` }, h("i"), `${k} ${duration(ms)}`))),
    tree?.slowest && h("button", { type: "button", class: "plan-slow", title: "Show it in the tree", onClick: () => tree.reveal(tree.slowest) },
      icon("gauge"), "Slowest: ", h("b", { text: tree.slowest.name }), ` ${duration(tree.slowest.stats.selfMs)}`));
}

function treeView(plan) {
  const analyze = plan.analyze;
  const rows = [];
  let slowest = null;
  let maxCost = 0;
  (function walk(node, depth) {
    rows.push({ node, depth });
    if (analyze && (slowest == null || (node.stats.selfMs ?? 0) > (slowest.stats.selfMs ?? 0))) slowest = node;
    maxCost = Math.max(maxCost, node.stats.estCost ?? 0);
    node.children.forEach((c) => walk(c, depth + 1));
  })(plan.physical, 0);
  if (slowest && !slowest.stats.selfMs) slowest = null; // all zero: nothing stands out

  const collapsed = new Set();
  const elements = new Map(); // node -> its row, as last drawn
  const list = h("div", { class: "plan-rows", role: "tree" });
  const head = h("div", { class: "plan-row plan-head" },
    h("span", { text: "Operator" }),
    ...(analyze ? ["Rows", "Estimate", "Self time", "Total"] : ["Estimate", "Cost"]).map((t) => h("span", { text: t })));

  function draw() {
    const out = [];
    let hideBelow = Infinity; // depth under a collapsed node
    for (const { node, depth } of rows) {
      if (depth > hideBelow) continue;
      hideBelow = collapsed.has(node) ? depth : Infinity;
      out.push(row(node, depth));
    }
    list.replaceChildren(...out);
  }

  function row(node, depth) {
    const s = node.stats;
    const open = !collapsed.has(node);
    const caret = node.children.length
      ? h("button", { type: "button", class: `plan-caret${open ? " open" : ""}`, "aria-label": open ? "Collapse" : "Expand",
        onClick: () => { (open ? collapsed.add(node) : collapsed.delete(node)); draw(); } }, icon("chevR"))
      : h("span", { class: "plan-caret" });
    const extra = s.extra?.length ? s.extra.map(([k, v]) => `${k}=${v}`).join(", ") : "";
    const op = h("span", { class: "plan-op", style: { "--depth": depth } },
      caret,
      h("b", { text: node.name }),
      node.args && h("span", { class: "plan-args", text: node.args, title: node.args }),
      node === slowest && badge("slowest", "acc"));
    const cells = analyze
      ? [num(s.results), estimate(s), share(s.selfPct ?? 0, 100, ms(s.selfMs), s.selfPct != null ? `${s.selfPct}% of the execution` : null),
        h("span", { class: "plan-num", text: ms(s.totalMs) })]
      : [h("span", { class: "plan-num", text: fmt(s.estRows) }),
        share(s.estCost ?? 0, maxCost, fmt(s.estCost), "Estimated cost, relative to the most expensive operator")];
    const el = h("div", { class: `plan-row${node === slowest ? " hot" : ""}`, role: "treeitem", "aria-expanded": node.children.length ? String(open) : null,
      title: extra || null }, op, ...cells);
    elements.set(node, el);
    return el;
  }

  /** Expand everything above `node`, then scroll to it and flash it. */
  function reveal(node) {
    for (const { node: n } of rows) if (contains(n, node) && n !== node) collapsed.delete(n);
    draw();
    const el = elements.get(node);
    el?.scrollIntoView({ block: "center", behavior: "smooth" });
    el?.animate([{ outline: "2px solid var(--acc)" }, { outline: "2px solid transparent" }], { duration: 1200 });
  }
  const contains = (a, b) => a === b || a.children.some((c) => contains(c, b));

  draw();
  return { el: h("div", { class: "plan-tree" }, head, list), slowest, reveal };
}

const fmt = (n) => (n == null ? "—" : Number.isInteger(n) ? n.toLocaleString("en-US") : n.toLocaleString("en-US", { maximumFractionDigits: 2 }));
const ms = (n) => (n == null ? "—" : duration(n));
const num = (n) => h("span", { class: "plan-num", text: fmt(n) });

/** The estimate, flagged when it missed the actual rows by MISS times or more. */
function estimate(s) {
  const el = h("span", { class: "plan-num", text: fmt(s.estRows) });
  if (s.estRows == null || s.results == null) return el;
  const hi = Math.max(s.estRows, s.results);
  const lo = Math.max(Math.min(s.estRows, s.results), 1);
  if (hi >= 10 && hi / lo >= MISS) {
    el.classList.add("miss");
    el.title = `Estimated ${fmt(s.estRows)} rows, got ${fmt(s.results)}`;
  }
  return el;
}

/** A number with a small bar before it showing value / max (self time, cost). */
function share(value, max, text, title) {
  return h("span", { class: "plan-time", title },
    h("span", { class: "plan-share" }, h("i", { style: { width: `${max ? Math.min(100, (value / max) * 100) : 0}%` } })),
    h("span", { class: "plan-num", text }));
}
