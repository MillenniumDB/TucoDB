// Removing edges, as the menus, the card and the keys do it: nodes that are left with none stay, and the list of
// suggestions offers to remove them too.

import { plural } from "../format.js";

/** remove(): one of the ways of the graph to take edges out. */
export function removeEdges(graph, remove) {
  const before = new Set(graph.unconnected());
  const count = graph.edges.size;
  remove();
  const loose = graph.unconnected().filter((n) => !before.has(n));
  if (!loose.length) { graph.say(`${plural(count - graph.edges.size, "edge")} removed from view`); return; }
  // Those of the last times too, if they are still so
  const nodes = new Set([...graph.suggestions().find((s) => s.key === "loose")?.nodes ?? [], ...loose]);
  const still = () => [...nodes].filter((n) => graph.node(n.id) === n && !n.all.length);
  graph.suggest({
    key: "loose",
    nodes,
    read() {
      const left = still().length;
      return left ? { text: `${plural(left, "node")} left unconnected`, label: left === 1 ? "Remove it" : "Remove them" } : null;
    },
    act: () => graph.removeNodes(still()),
  });
}
