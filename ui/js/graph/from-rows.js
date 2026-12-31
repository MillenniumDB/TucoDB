// The nodes and edges in the rows of a query, to open them as a graph.

import { MAX_EDGES, MAX_NODES } from "./graph.js";

const nameOf = (v) => v?.constructor?.name;

/** Whether some value in these rows is a node, an edge or a path. Looks at the first rows only. */
export const hasGraph = (rows) => rows.slice(0, 50).some((row) => row.some((v) => find(v, () => true)));

/** Call fn with each node, edge and path in a value; stops when it returns true. */
function find(v, fn) {
  const kind = nameOf(v);
  if (kind === "GraphNode" || kind === "GraphEdge" || kind === "GraphPath") return fn(v, kind);
  if (Array.isArray(v)) return v.some((x) => find(x, fn));
  return false;
}

/** { nodes: GraphNode[], edges: ids, more: whether some did not fit }. */
export function collect(rows) {
  const nodes = new Map();
  const edges = new Set();
  let more = false;
  const addNode = (n) => {
    const id = String(n.id);
    if (nodes.has(id)) return;
    if (nodes.size < MAX_NODES) nodes.set(id, n);
    else more = true;
  };
  const addEdge = (id) => {
    if (edges.size < MAX_EDGES) edges.add(String(id));
    else more ||= !edges.has(String(id));
  };
  const take = (v, kind) => {
    if (kind === "GraphNode") addNode(v);
    else if (kind === "GraphEdge") addEdge(v.id);
    else {
      v.nodes.forEach(addNode);
      for (const step of v.steps) addEdge(step.edge.id);
    }
    return false;
  };
  for (const row of rows) {
    for (const v of row) find(v, take);
    if (more) break;
  }
  return { nodes: [...nodes.values()], edges: [...edges], more };
}

/** Read what collect() found, as { nodes, edges, more } for the graph (graph.js). */
export async function read(source, { nodes, edges, more }) {
  const joined = edges.length ? await source.edges(edges) : { nodes: [], edges: [] };
  const known = new Map(joined.nodes.map((n) => [n.id, n]));
  const rest = nodes.filter((n) => !known.has(String(n.id)));
  for (const n of rest.length ? await source.nodes(rest) : []) known.set(n.id, n);
  const kept = new Map([...known].slice(0, MAX_NODES));
  return {
    nodes: [...kept.values()],
    edges: joined.edges.filter((e) => kept.has(e.from) && kept.has(e.to)),
    more: more || kept.size < known.size,
  };
}
