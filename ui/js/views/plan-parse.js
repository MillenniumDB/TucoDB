// Reads the text of an EXPLAIN report (src/query/explain.rs, ExplainReport's Display) into data
// for the plan view. The engine has no structured plan output, and this text is regular:
//
//   === Physical Plan (Analyzed) ===
//   OrderBy(?.6 DESC)                                    the root: no prefix
//     [results=4, begin=1, ..., self=0.400 ms (8.3%), total=4.800 ms]    with ANALYZE
//   `-- HashGroupBy(...)                                 children: 4 characters per level,
//       |-- IndexScan(...) [est_rows=7.20, est_cost=7.20]   estimates inline without ANALYZE
//
// parsePlan(text) -> { analyze, physical: node | null, logical: string, summary: [[label, value]] }
//   node: { name, args, stats: { results, estRows, estCost, selfMs, selfPct, totalMs, extra: [[k, v]] },
//           children: node[] }
// physical is null if the text has no physical plan this parser understands; show the text then.

const STATS = /\s\[((?:[a-z_/]+=[^,\]]*)(?:,\s*[a-z_/]+=[^,\]]*)*)\]$/; // a trailing [key=value, ...]

export function parsePlan(text) {
  const sections = {};
  let name = null;
  for (const line of text.split("\n")) {
    const head = /^=== (.+) ===$/.exec(line);
    if (head) { name = head[1]; sections[name] = []; }
    else if (name) sections[name].push(line);
  }
  const analyze = "Physical Plan (Analyzed)" in sections;
  const physicalLines = sections["Physical Plan (Analyzed)"] ?? sections["Physical Plan"] ?? [];
  let physical = null;
  try {
    physical = parseTree(physicalLines);
  } catch {
    physical = null;
  }
  const summaryLines = sections["Execution Summary"] ?? sections["Plan Info"] ?? [];
  const summary = summaryLines
    .map((l) => /^([^:]+):\s+(.*)$/.exec(l))
    .filter(Boolean)
    .map((m) => [m[1].trim(), m[2].trim()]);
  const logical = (sections["Logical Plan"] ?? []).join("\n").trimEnd();
  return { analyze, physical, logical, summary };
}

function parseTree(lines) {
  const stack = []; // [depth, node]
  let root = null;
  let last = null;
  for (const raw of lines) {
    if (!raw.trim()) continue;
    const start = raw.search(/[^ |`-]/);
    if (start < 0) continue;
    const body = raw.slice(start);
    if (body.startsWith("[")) {
      // The stats line under an operator (EXPLAIN ANALYZE).
      if (!last) throw new Error("stats before any operator");
      last.stats = { ...last.stats, ...parseStats(body.slice(1, body.lastIndexOf("]"))) };
      continue;
    }
    if (start % 4 !== 0) throw new Error(`unexpected indent: ${raw}`);
    const depth = start / 4;
    const node = parseHeader(body);
    if (depth === 0) {
      if (root) throw new Error("two roots");
      root = node;
    } else {
      while (stack.length && stack[stack.length - 1][0] >= depth) stack.pop();
      const parent = stack[stack.length - 1]?.[1];
      if (!parent) throw new Error(`no parent for: ${raw}`);
      parent.children.push(node);
    }
    stack.push([depth, node]);
    last = node;
  }
  return root;
}

/** "IndexScan(node_label: ...) [est_rows=0.75, est_cost=0.75]" -> { name, args, stats } */
function parseHeader(text) {
  let stats = {};
  const inline = STATS.exec(text);
  if (inline) {
    stats = parseStats(inline[1]);
    text = text.slice(0, inline.index);
  }
  const paren = text.indexOf("(");
  const name = (paren < 0 ? text : text.slice(0, paren)).trim();
  const args = paren < 0 ? "" : text.slice(paren + 1, text.endsWith(")") ? -1 : undefined).trim();
  return { name, args, stats, children: [] };
}

/** "results=4, est_rows=7.20, self=0.400 ms (8.3%), total=4.800 ms" -> numbers we know, the rest as is. */
function parseStats(text) {
  const stats = { extra: [] };
  for (const part of text.split(/,\s*/)) {
    const eq = part.indexOf("=");
    if (eq < 0) continue;
    const key = part.slice(0, eq).trim();
    const value = part.slice(eq + 1).trim();
    const num = parseFloat(value);
    if (key === "results") stats.results = num;
    else if (key === "est_rows") stats.estRows = num;
    else if (key === "est_cost") stats.estCost = num;
    else if (key === "total") stats.totalMs = num;
    else if (key === "self") {
      stats.selfMs = num;
      const pct = /\(([\d.]+)%\)/.exec(value);
      if (pct) stats.selfPct = parseFloat(pct[1]);
    } else stats.extra.push([key, value]);
  }
  return stats;
}
