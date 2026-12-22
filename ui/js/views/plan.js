// The Plan tab: the physical plan of an EXPLAIN as a tree of operators, with the timings and row
// counts of EXPLAIN ANALYZE beside each one. The slowest operator is highlighted, and estimates
// that missed by 10x or more are flagged. "Text" shows the report as the engine wrote it.
//
// Click a row (or Enter / Space) to collapse it; arrows move like a file tree. Hovering a row shows
// a card with its full arguments and every stat the engine gave for it.
//
// Times under the engine's resolution (0.1 ms) read "<0.1 ms", muted and without a bar. When the
// whole execution took under 1 ms, per-operator times are noise: the bars then show rows instead.
//
// createPlanView(report, { onAnalyze }) -> element. report: { text, analyze, parseTimeMs, ... }.

import { badge, h, segmented } from "../dom.js";
import { duration, plural } from "../format.js";
import { icon } from "../icons.js";
import { parsePlan } from "./plan-parse.js";

const MISS = 10;  // an estimate this many times off (either way) is flagged
const TINY = 0.1; // ms: the engine's resolution
const FAST = 1;   // ms: an execution under this is too fast to time per operator

let mode = "tree"; // remembered across plans: "tree" | "text"

export function createPlanView(report, { onAnalyze } = {}) {
  const plan = parsePlan(report.text);
  const tree = plan.physical ? treeView(plan, report) : null;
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
  const reveal = (n) => { show("tree"); toggle.set("tree"); tree.reveal(n); };

  return h("div", { class: "plan" },
    h("div", { class: "plan-bar" }, summary(report, onAnalyze, tree, reveal), h("div", { class: "grow" }), toggle),
    !tree && h("p", { class: "plan-note", text: "This plan could not be read as a tree, so it is shown as text." }),
    body);
}

/** Rows, total time and where the time went (parse, optimize, execute). */
function summary(r, onAnalyze, tree, reveal) {
  if (!r.analyze) {
    return h("div", { class: "plan-sum" },
      h("span", { class: "plan-big", text: "Estimates only" }),
      h("span", { text: `parse ${time(r.parseTimeMs)} · optimize ${time(r.optimizeTimeMs)}` }),
      onAnalyze && h("span", { class: "plan-hint" },
        h("button", { type: "button", class: "plan-link", text: "Analyze", onClick: onAnalyze }),
        " runs the query and shows actual rows and times."));
  }
  const parts = [["parse", r.parseTimeMs], ["optimize", r.optimizeTimeMs], ["execute", r.executionTimeMs ?? 0]];
  // Segments share the bar by their sum, so it is always full. If every part is under the engine's
  // resolution there is nothing to split: no bar, just the times.
  const sum = parts.reduce((a, [, ms]) => a + ms, 0);
  return h("div", { class: "plan-sum" },
    h("span", { class: "plan-big", text: plural(r.resultRows ?? 0, "row") }),
    h("span", { class: "plan-big", text: time(r.totalTimeMs) }),
    sum >= TINY && h("div", { class: "plan-split", title: parts.map(([k, ms]) => `${k} ${time(ms)}`).join(" · ") },
      parts.filter(([, ms]) => ms > 0).map(([k, ms]) => h("span", { class: `seg-${k}`, style: { width: `${(ms / sum) * 100}%` } }))),
    h("span", { class: "plan-legend" }, parts.map(([k, ms]) => h("span", { class: `seg-${k}` }, h("i"), `${k} ${time(ms)}`))),
    tree?.fast && h("span", { class: "plan-hint", text: "Too fast to time: bars show rows", title: "The execution took under 1 ms, so the per-operator times are below what the engine can measure." }),
    tree?.slowest && h("button", { type: "button", class: "plan-slow", title: "Show it in the tree", onClick: () => reveal(tree.slowest) },
      icon("gauge"), "Slowest: ", h("b", { text: tree.slowest.name }), ` ${time(tree.slowest.stats.selfMs)}`));
}

function treeView(plan, report) {
  const analyze = plan.analyze;
  const fast = analyze && (report.executionTimeMs ?? 0) < FAST;
  const rows = [];            // every node in order, with its depth
  const parent = new Map();
  let slowest = null;
  let maxCost = 0;
  let maxRows = 0;
  (function walk(node, depth) {
    rows.push({ node, depth });
    node.children.forEach((c) => parent.set(c, node));
    if (analyze && (slowest == null || (node.stats.selfMs ?? 0) > (slowest.stats.selfMs ?? 0))) slowest = node;
    maxCost = Math.max(maxCost, node.stats.estCost ?? 0);
    maxRows = Math.max(maxRows, node.stats.results ?? 0);
    node.children.forEach((c) => walk(c, depth + 1));
  })(plan.physical, 0);
  if (fast || (slowest && (slowest.stats.selfMs ?? 0) < TINY)) slowest = null; // nothing stands out

  const collapsed = new Set();
  const elements = new Map(); // node -> its row, as last drawn
  const depthOf = new Map(rows.map(({ node, depth }) => [node, depth]));
  let shown = [];             // nodes visible right now, in order
  let cursor = plan.physical; // keyboard position

  const list = h("div", { class: "plan-rows", role: "tree", tabindex: 0, "aria-label": "Plan operators", onKeydown: keys });
  const head = h("div", { class: "plan-row plan-head" },
    h("span", { text: "Operator" }),
    ...(analyze ? ["Rows", "Estimate", "Self time", "Total"] : ["Estimate", "Cost"]).map((t) => h("span", { text: t })));
  const card = h("div", { class: "plan-card", hidden: true, role: "tooltip" });
  const el = h("div", { class: `plan-tree${analyze ? " analyze" : ""}${fast ? " fast" : ""}` }, head, list, card);

  function draw() {
    const out = [];
    shown = [];
    let hideBelow = Infinity; // depth under a collapsed node
    for (const { node, depth } of rows) {
      if (depth > hideBelow) continue;
      hideBelow = collapsed.has(node) ? depth : Infinity;
      shown.push(node);
      out.push(row(node, depth));
    }
    if (!shown.includes(cursor)) cursor = shown[0];
    list.replaceChildren(...out);
  }

  function row(node, depth) {
    const s = node.stats;
    const open = !collapsed.has(node);
    const kids = node.children.length > 0;
    const op = h("span", { class: "plan-op", style: { "--depth": depth } },
      h("span", { class: `plan-caret${open ? " open" : ""}` }, kids && icon("chevR")),
      h("b", { text: node.name }),
      node.args && h("span", { class: "plan-args", text: node.args }),
      node === slowest && badge("slowest", "acc"));
    const cells = !analyze
      ? [h("span", { class: "plan-num", text: fmt(s.estRows) }),
        s.estCost == null ? timeCell(null, true) : share(s.estCost, maxCost, fmt(s.estCost))]
      : fast
        ? [share(s.results ?? 0, maxRows, fmt(s.results)), estimate(s), timeCell(s.selfMs), timeCell(s.totalMs)]
        : [num(s.results), estimate(s),
          (s.selfMs ?? 0) < TINY ? timeCell(s.selfMs, true) : share(s.selfPct ?? 0, 100, time(s.selfMs)),
          timeCell(s.totalMs)];
    const el = h("div", {
      class: `plan-row${node === slowest ? " hot" : ""}${kids ? " branch" : ""}`,
      role: "treeitem", "aria-level": depth + 1, "aria-expanded": kids ? String(open) : null, "aria-selected": String(node === cursor),
      onClick: () => { cursor = node; if (kids) toggleNode(node); else draw(); hideCard(); },
      onPointerenter: () => hoverCard(node),
    }, op, ...cells);
    elements.set(node, el);
    return el;
  }

  function toggleNode(node) {
    if (collapsed.has(node)) collapsed.delete(node);
    else collapsed.add(node);
    draw();
  }

  // ---------- Keyboard: like a file tree ----------

  function keys(e) {
    const i = shown.indexOf(cursor);
    const kids = cursor.children.length > 0;
    let next = null;
    if (e.key === "ArrowDown") next = shown[i + 1];
    else if (e.key === "ArrowUp") next = shown[i - 1];
    else if (e.key === "Home") next = shown[0];
    else if (e.key === "End") next = shown.at(-1);
    else if (e.key === "ArrowRight") {
      if (kids && collapsed.has(cursor)) toggleNode(cursor);
      else if (kids) next = cursor.children[0];
    } else if (e.key === "ArrowLeft") {
      if (kids && !collapsed.has(cursor)) toggleNode(cursor);
      else next = parent.get(cursor);
    } else if (e.key === "Enter" || e.key === " ") {
      if (kids) toggleNode(cursor);
    } else if (e.key === "Escape" && !card.hidden) hideCard();
    else return;
    e.preventDefault();
    e.stopPropagation();
    if (next) cursor = next;
    draw();
    elements.get(cursor)?.scrollIntoView({ block: "nearest" });
    showCard(cursor);
  }

  // ---------- Hover card: full arguments and every stat ----------

  let timer = 0;
  function hoverCard(node) {
    clearTimeout(timer);
    timer = setTimeout(() => showCard(node), card.hidden ? 450 : 0); // once one is open, follow the pointer
  }
  function hideCard() {
    clearTimeout(timer);
    card.hidden = true;
  }
  list.addEventListener("pointerleave", hideCard);

  function showCard(node) {
    const row = elements.get(node);
    if (!row?.isConnected) return hideCard();
    const s = node.stats;
    const stats = [
      ["Rows", s.results != null && fmt(s.results)],
      ["Estimated rows", s.estRows != null && `${fmt(s.estRows)}${missedBy(s) ? ` (off by ${missedBy(s)}x)` : ""}`],
      ["Estimated cost", s.estCost != null && fmt(s.estCost)],
      ["Self time", s.selfMs != null && `${time(s.selfMs)}${s.selfPct != null ? ` (${s.selfPct}% of the execution)` : ""}`],
      ["Total time", s.totalMs != null && time(s.totalMs)],
      ...(s.extra ?? []).map(([k, v]) => [k.replace(/_/g, " ").replace(/^./, (c) => c.toUpperCase()), v]),
    ].filter(([, v]) => v);
    card.replaceChildren(
      h("b", { text: node.name }),
      node.args && h("code", { text: node.args }),
      stats.length > 0 && h("dl", {}, stats.flatMap(([k, v]) => [h("dt", { text: k }), h("dd", { text: v })])));
    card.hidden = false;
    // Below the row, or above it if it would go past the bottom of the visible area.
    const scroller = el.parentElement;
    const below = row.offsetTop + row.offsetHeight + 4;
    const fits = !scroller || below + card.offsetHeight <= scroller.scrollTop + scroller.clientHeight;
    card.style.top = `${fits ? below : Math.max(0, row.offsetTop - card.offsetHeight - 4)}px`;
    card.style.left = `${26 + depthOf.get(node) * 18}px`;
  }

  /** Expand everything above `node`, then scroll to it and flash it. */
  function reveal(node) {
    for (let p = parent.get(node); p; p = parent.get(p)) collapsed.delete(p);
    cursor = node;
    draw();
    const row = elements.get(node);
    row?.scrollIntoView({ block: "center", behavior: "smooth" });
    row?.animate([{ outline: "2px solid var(--acc)" }, { outline: "2px solid transparent" }], { duration: 1200 });
  }

  draw();
  return { el, slowest, fast, reveal };
}

const fmt = (n) => (n == null ? "—" : Number.isInteger(n) ? n.toLocaleString("en-US") : n.toLocaleString("en-US", { maximumFractionDigits: 2 }));
const time = (n) => (n == null ? "—" : n < TINY ? "<0.1 ms" : duration(n));
const num = (n) => h("span", { class: "plan-num", text: fmt(n) });

/** A time, muted under the engine's resolution; `spacer` keeps the bar's room so columns line up. */
function timeCell(n, spacer = false) {
  const text = h("span", { class: `plan-num${n != null && n < TINY ? " tiny" : ""}`, text: time(n) });
  return spacer ? h("span", { class: "plan-time" }, h("span", { class: "plan-share", style: { visibility: "hidden" } }), text) : text;
}

/** The estimate, flagged when it missed the actual rows by MISS times or more. */
function estimate(s) {
  return h("span", { class: `plan-num${missedBy(s) ? " miss" : ""}`, text: fmt(s.estRows) });
}

/** How many times the estimate missed the actual rows (either way), if by MISS or more; else 0. */
function missedBy(s) {
  if (s.estRows == null || s.results == null) return 0;
  const hi = Math.max(s.estRows, s.results);
  const lo = Math.max(Math.min(s.estRows, s.results), 1);
  return hi >= 10 && hi / lo >= MISS ? Math.round(hi / lo) : 0;
}

/** A number with a small bar before it showing value / max (self time, cost, rows). */
function share(value, max, text) {
  return h("span", { class: "plan-time" },
    h("span", { class: "plan-share" }, h("i", { style: { width: `${max ? Math.min(100, (value / max) * 100) : 0}%` } })),
    h("span", { class: "plan-num", text }));
}
