// After nodes were added one by one, as from a search: offers the edges between the nodes in view that are missing.

const MOST = 1000; // nodes in view: with more it takes too long to look on its own
const REST = 500;  // ms without another one added

export function createJoins(graph) {
  let timer = 0;

  async function look() {
    const { nodes } = graph;
    if (nodes.length < 2 || nodes.length > MOST) return;
    const edges = await graph.source.between(nodes).catch(() => []); // only an offer
    const left = () => edges.filter((e) => !graph.edges.has(e.id) && graph.node(e.from) && graph.node(e.to));
    graph.suggest({
      key: "join",
      read() {
        const n = left().length;
        return n ? { text: `${n.toLocaleString("en-US")} more ${n === 1 ? "edge" : "edges"} between these nodes`, label: "Show" } : null;
      },
      act: () => graph.add({ edges: left() }),
    });
  }

  return {
    offer() { clearTimeout(timer); timer = setTimeout(look, REST); },
    dispose: () => clearTimeout(timer),
  };
}
