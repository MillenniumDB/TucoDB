// Simple interactive graph canvas for query results containing nodes/edges/paths.
// Extracts typed node/path envelopes from the raw wire JSON, lays them out with a small
// Fruchterman–Reingold force simulation, and renders draggable SVG with pan/zoom.

interface RawNode {
  $t: "node";
  id: number;
  kind: string;
  v: string;
}
interface RawStep {
  edge_id: number;
  label: string;
  inverse: boolean;
}
interface RawPath {
  $t: "path";
  nodes: RawNode[];
  steps: RawStep[];
}

interface GEdge {
  source: string;
  target: string;
  label: string;
}

const SVG_NS = "http://www.w3.org/2000/svg";

function nodeName(n: RawNode): string {
  return n.kind === "uint64" ? `_n${n.v}` : n.v;
}

function extractGraph(rows: unknown[][]): { nodes: Map<string, string>; edges: GEdge[] } {
  const nodes = new Map<string, string>();
  const edges: GEdge[] = [];
  const seenEdge = new Set<string>();

  const addNode = (n: RawNode): string => {
    const id = String(n.id);
    nodes.set(id, nodeName(n));
    return id;
  };
  const addEdge = (s: string, t: string, label: string): void => {
    const key = `${s}->${t}:${label}`;
    if (s === t || seenEdge.has(key)) return;
    seenEdge.add(key);
    edges.push({ source: s, target: t, label });
  };
  const walk = (v: unknown): void => {
    if (Array.isArray(v)) {
      v.forEach(walk);
      return;
    }
    if (v && typeof v === "object") {
      const obj = v as Record<string, unknown>;
      if (obj.$t === "node") {
        addNode(v as RawNode);
      } else if (obj.$t === "path") {
        const p = v as RawPath;
        const ids = p.nodes.map(addNode);
        p.steps.forEach((step, i) => {
          const a = ids[i];
          const b = ids[i + 1];
          if (a === undefined || b === undefined) return;
          const [s, t] = step.inverse ? [b, a] : [a, b];
          addEdge(s, t, step.label);
        });
      } else if (obj.$t === "dict") {
        Object.values(obj.v as Record<string, unknown>).forEach(walk);
      }
    }
  };
  rows.forEach((r) => r.forEach(walk));
  return { nodes, edges };
}

function layout(ids: string[], edges: GEdge[]): Map<string, { x: number; y: number }> {
  const pos = new Map<string, { x: number; y: number }>();
  const n = ids.length;
  ids.forEach((id, i) => {
    const angle = (2 * Math.PI * i) / Math.max(n, 1);
    pos.set(id, { x: Math.cos(angle) * 120, y: Math.sin(angle) * 120 });
  });
  if (n === 0) return pos;

  const k = 90;
  const iterations = 250;
  for (let it = 0; it < iterations; it++) {
    const disp = new Map<string, { x: number; y: number }>(ids.map((id) => [id, { x: 0, y: 0 }]));
    for (let i = 0; i < n; i++) {
      for (let j = i + 1; j < n; j++) {
        const a = pos.get(ids[i])!;
        const b = pos.get(ids[j])!;
        let dx = a.x - b.x;
        let dy = a.y - b.y;
        let dist = Math.sqrt(dx * dx + dy * dy);
        if (dist < 0.01) {
          dx = Math.random() - 0.5;
          dy = Math.random() - 0.5;
          dist = 0.01;
        }
        const force = (k * k) / dist;
        const fx = (dx / dist) * force;
        const fy = (dy / dist) * force;
        disp.get(ids[i])!.x += fx;
        disp.get(ids[i])!.y += fy;
        disp.get(ids[j])!.x -= fx;
        disp.get(ids[j])!.y -= fy;
      }
    }
    for (const e of edges) {
      const a = pos.get(e.source);
      const b = pos.get(e.target);
      if (!a || !b) continue;
      const dx = a.x - b.x;
      const dy = a.y - b.y;
      const dist = Math.max(Math.sqrt(dx * dx + dy * dy), 0.01);
      const force = (dist * dist) / k;
      const fx = (dx / dist) * force;
      const fy = (dy / dist) * force;
      disp.get(e.source)!.x -= fx;
      disp.get(e.source)!.y -= fy;
      disp.get(e.target)!.x += fx;
      disp.get(e.target)!.y += fy;
    }
    const temp = 12 * (1 - it / iterations) + 0.5;
    for (const id of ids) {
      const d = disp.get(id)!;
      const len = Math.max(Math.sqrt(d.x * d.x + d.y * d.y), 0.01);
      const p = pos.get(id)!;
      p.x += (d.x / len) * Math.min(len, temp);
      p.y += (d.y / len) * Math.min(len, temp);
    }
  }
  return pos;
}

function el(tag: string, attrs: Record<string, string | number> = {}): SVGElement {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, String(v));
  return node;
}

/** Renders an interactive graph of the nodes/paths found in `rows` into `container`. */
export function renderGraph(container: HTMLElement, rows: unknown[][]): void {
  container.innerHTML = "";
  const { nodes, edges } = extractGraph(rows);
  if (nodes.size === 0) {
    container.innerHTML =
      '<pre class="muted">No nodes or paths in this result. Return node variables or a path (e.g. RETURN ?p) to visualize.</pre>';
    return;
  }

  const ids = [...nodes.keys()];
  const pos = layout(ids, edges);

  // Normalize positions into a padded viewBox.
  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
  for (const p of pos.values()) {
    minX = Math.min(minX, p.x);
    minY = Math.min(minY, p.y);
    maxX = Math.max(maxX, p.x);
    maxY = Math.max(maxY, p.y);
  }
  const pad = 60;
  const width = Math.max(maxX - minX, 1) + pad * 2;
  const height = Math.max(maxY - minY, 1) + pad * 2;
  for (const p of pos.values()) {
    p.x = p.x - minX + pad;
    p.y = p.y - minY + pad;
  }

  const svg = el("svg", { class: "graph-canvas", viewBox: `0 0 ${width} ${height}` });
  const defs = el("defs");
  const marker = el("marker", {
    id: "arrow",
    viewBox: "0 0 10 10",
    refX: 22,
    refY: 5,
    markerWidth: 7,
    markerHeight: 7,
    orient: "auto-start-reverse",
  });
  marker.append(el("path", { d: "M 0 0 L 10 5 L 0 10 z", fill: "#8b98a5" }));
  defs.append(marker);
  svg.append(defs);

  const viewport = el("g", { class: "graph-viewport" });
  svg.append(viewport);

  const edgeEls: { line: SVGElement; text: SVGElement; e: GEdge }[] = [];
  for (const e of edges) {
    const line = el("line", { class: "graph-edge", "marker-end": "url(#arrow)" });
    const text = el("text", { class: "graph-edge-label" });
    text.textContent = e.label;
    viewport.append(line, text);
    edgeEls.push({ line, text, e });
  }

  const nodeEls = new Map<string, { g: SVGElement; circle: SVGElement }>();
  for (const id of ids) {
    const g = el("g", { class: "graph-node", "data-id": id });
    const circle = el("circle", { r: 14 });
    const label = el("text", { class: "graph-node-label", dy: -20, "text-anchor": "middle" });
    label.textContent = nodes.get(id)!;
    g.append(circle, label);
    viewport.append(g);
    nodeEls.set(id, { g, circle });
  }

  function updatePositions(): void {
    for (const { line, text, e } of edgeEls) {
      const a = pos.get(e.source)!;
      const b = pos.get(e.target)!;
      line.setAttribute("x1", String(a.x));
      line.setAttribute("y1", String(a.y));
      line.setAttribute("x2", String(b.x));
      line.setAttribute("y2", String(b.y));
      text.setAttribute("x", String((a.x + b.x) / 2));
      text.setAttribute("y", String((a.y + b.y) / 2 - 4));
    }
    for (const [id, { g }] of nodeEls) {
      const p = pos.get(id)!;
      g.setAttribute("transform", `translate(${p.x},${p.y})`);
    }
  }
  updatePositions();

  // --- pan / zoom / drag ---
  const transform = { x: 0, y: 0, k: 1 };
  function applyTransform(): void {
    viewport.setAttribute("transform", `translate(${transform.x},${transform.y}) scale(${transform.k})`);
  }
  applyTransform();

  function toGraphPoint(evt: PointerEvent | WheelEvent): { x: number; y: number } {
    const rect = svg.getBoundingClientRect();
    const sx = ((evt.clientX - rect.left) / rect.width) * width;
    const sy = ((evt.clientY - rect.top) / rect.height) * height;
    return { x: (sx - transform.x) / transform.k, y: (sy - transform.y) / transform.k };
  }

  let dragNode: string | null = null;
  let panning = false;
  let last = { x: 0, y: 0 };

  svg.addEventListener("pointerdown", (evt) => {
    const target = (evt.target as Element).closest(".graph-node") as SVGElement | null;
    svg.setPointerCapture(evt.pointerId);
    last = { x: evt.clientX, y: evt.clientY };
    if (target) {
      dragNode = target.getAttribute("data-id");
    } else {
      panning = true;
    }
  });
  svg.addEventListener("pointermove", (evt) => {
    if (dragNode) {
      const p = toGraphPoint(evt);
      pos.set(dragNode, { x: p.x, y: p.y });
      updatePositions();
    } else if (panning) {
      const rect = svg.getBoundingClientRect();
      transform.x += ((evt.clientX - last.x) / rect.width) * width;
      transform.y += ((evt.clientY - last.y) / rect.height) * height;
      last = { x: evt.clientX, y: evt.clientY };
      applyTransform();
    }
  });
  const endDrag = (): void => {
    dragNode = null;
    panning = false;
  };
  svg.addEventListener("pointerup", endDrag);
  svg.addEventListener("pointercancel", endDrag);
  svg.addEventListener("wheel", (evt) => {
    evt.preventDefault();
    const factor = evt.deltaY < 0 ? 1.1 : 1 / 1.1;
    const rect = svg.getBoundingClientRect();
    const sx = ((evt.clientX - rect.left) / rect.width) * width;
    const sy = ((evt.clientY - rect.top) / rect.height) * height;
    const newK = Math.min(Math.max(transform.k * factor, 0.2), 5);
    transform.x = sx - ((sx - transform.x) / transform.k) * newK;
    transform.y = sy - ((sy - transform.y) / transform.k) * newK;
    transform.k = newK;
    applyTransform();
  }, { passive: false });

  const hint = document.createElement("div");
  hint.className = "graph-hint muted";
  hint.textContent = `${nodes.size} node(s), ${edges.length} edge(s) · drag nodes · scroll to zoom · drag background to pan`;
  container.append(svg, hint);
}