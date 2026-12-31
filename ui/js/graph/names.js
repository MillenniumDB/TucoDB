// What nodes and edges are called on the graph: an ordered list of properties for each. One uses the first
// property of the list it has, and else its ID (a node) or its type (an edge). Kept for each database.

const KEY = "tucodb-ui:graph-names:";
const MAX = 200; // characters of a value that are worth reading

/** Whether a value can be a name: text, a number, true or false. */
export const canName = (v) => ["string", "number", "bigint", "boolean"].includes(typeof v) && String(v).trim() !== "";

export const cut = (text, max) => {
  const s = text.slice(0, MAX).replace(/\s+/g, " ");
  return s.length <= max ? s : `${s.slice(0, max - 1).trimEnd()}…`;
};

export function createNames(ref) {
  const lists = { node: [], edge: [] };
  const shown = { node: true, edge: true };
  try {
    const saved = JSON.parse(localStorage.getItem(KEY + ref) ?? "{}");
    for (const kind of ["node", "edge"]) if (Array.isArray(saved[kind])) lists[kind] = saved[kind].filter((k) => typeof k === "string");
  } catch {
    // Unreadable or unavailable storage: IDs and types.
  }

  const names = {
    /** Whether names of a kind show on the graph. */
    shown,
    list: (kind) => [...lists[kind]],
    set(kind, list) {
      lists[kind] = [...list];
      try {
        if (lists.node.length || lists.edge.length) localStorage.setItem(KEY + ref, JSON.stringify(lists));
        else localStorage.removeItem(KEY + ref);
      } catch {
        // Kept for this tab only.
      }
    },
    /** The property a node or edge is called by, or null. */
    keyOf: (kind, x) => lists[kind].find((k) => canName(x.props[k])) ?? null,
    node(n) {
      const key = names.keyOf("node", n);
      return key == null ? n.name : String(n.props[key]);
    },
    edge(e) {
      const key = names.keyOf("edge", e);
      return key == null ? e.type : cut(String(e.props[key]), 26);
    },
  };
  return names;
}
