// How many edges nodes have in the database. In a small graph all are counted as they come, as their size depends on
// it. In a larger one the ones on screen go first, when names fit, and the rest is counted in the background.

/** With more nodes than this, they are counted in the background. */
export const COUNTED = 1000;
const WAIT = 150; // ms: what goes by while moving is not counted
const LATER = 600; // ms after the graph changes, before counting the rest
const PART = 1000; // nodes counted at once, so other queries can go in between

/** Give a graph (graph.js) its counts. onCounted() before they are told. */
export function addCounting(graph, { source, tell, onError, onCounted }) {
  let timer = 0;

  /** Read how many edges these nodes have, if it is not known. */
  graph.count = async (nodes) => {
    const some = nodes.filter((n) => !n.counts);
    if (!some.length) return;
    const counts = await source.counts(some);
    for (const n of some) n.counts ??= counts.get(n.id) ?? [];
    onCounted();
    tell("counts");
  };

  /** These nodes are on screen, large enough to say what they have. */
  graph.seen = (nodes) => {
    clearTimeout(timer);
    if (nodes.some((n) => !n.counts)) timer = setTimeout(() => graph.count(nodes).catch(onError), WAIT);
  };

  let going = null;
  /** Count all that are left, a part at a time. The same promise for all who ask meanwhile. */
  graph.countAll = () => {
    clearTimeout(later);
    going ??= (async () => {
      for (let left = uncounted(); left.length; left = uncounted()) {
        await graph.count(await source.countsAtOnce(left.length) ? left : left.slice(0, PART));
      }
    })().finally(() => { going = null; });
    return going;
  };
  const uncounted = () => graph.nodes.filter((n) => !n.counts);
  graph.uncounted = () => uncounted().length;

  let later = 0;
  /** Count the rest when nothing else has happened for a while. */
  graph.countLater = () => {
    clearTimeout(later);
    later = setTimeout(() => {
      if (graph.reading || graph.placing) graph.countLater();
      else graph.countAll().catch(() => {}); // whoever needs them asks again, and says what is wrong
    }, LATER);
  };
  graph.stopCounting = () => { clearTimeout(later); clearTimeout(timer); };

  /** How many edges of a node are not in view; 0 until it is counted. */
  graph.missing = (n) => (n.counts ? Math.max(0, n.counts.reduce((sum, c) => sum + c.count, 0) - n.all.length) : 0);
}
