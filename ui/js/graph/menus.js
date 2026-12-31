// The right-click menus of the stage: on a node, on an edge and on the background.

import { contextMenu } from "../dom.js";
import { plural } from "../format.js";
import { removeEdges } from "./ask.js";
import { typeColor } from "./colors.js";

const num = (n) => n.toLocaleString("en-US");
const WAYS = { in: ["arrowLeft", "incoming", "Incoming"], out: ["arrowRight", "outgoing", "Outgoing"], self: ["refresh", "to itself", "To itself"] };

/** What a menu needs of an event, for one that opens a bit later. */
function kept(e) {
  e.preventDefault();
  return { preventDefault() {}, clientX: e.clientX, clientY: e.clientY, currentTarget: e.currentTarget };
}

/** On a row of the legend. target: { label } or { type }. */
export async function legendMenu(event, { label, type }, { graph }) {
  const e = kept(event);
  if (type == null) {
    contextMenu(e, [{ icon: "trash", label: label ? `Remove all ${label}` : "Remove all without a label", danger: true, onClick: () => graph.removeLabel(label) }]);
    return;
  }
  if (graph.uncounted()) await graph.reads(graph.countAll);
  const left = graph.beyondAll().find(([t]) => t === type)?.[1] ?? 0;
  contextMenu(e, [
    { icon: "plus", label: `Expand all ${type}`, count: left ? `+${num(left)}` : null, disabled: !left, onClick: () => graph.expandAll(type) },
    "-",
    { icon: "trash", label: `Remove all ${type}`, danger: true, onClick: () => removeEdges(graph, () => graph.removeType(type)) },
  ]);
}

export async function stageMenu(event, x, { graph, stage, getDb }) {
  const e = kept(event);
  if (x?.node && !x.node.counts) await graph.reads(() => graph.count([x.node]));
  contextMenu(e, x?.node ? nodeItems(x.node, graph, stage, getDb()) : x?.edge ? edgeItems(x.edge, graph) : backItems(graph, stage));
}

function nodeItems(n, graph, stage, db) {
  const missing = graph.left(n);
  const has = (n.counts ?? []).length > 0;
  return [
    { icon: "plus", label: "Expand all", count: missing ? `+${num(missing)}` : has ? "all in view" : "no edges", kbd: missing ? "Double-click" : null, disabled: !missing, onClick: () => graph.expand(n) },
    { label: "Expand only", disabled: !missing, items: missing ? waysOf(n.counts, { db, count: (some) => graph.left(n, some), sign: "+", none: "", done: "in view", act: (some) => graph.expand(n, some) }) : [] },
    { label: "Expand two steps", onClick: () => graph.expandTwice(n) },
    "-",
    { icon: "graph", label: "Keep only its neighbors", onClick: () => { graph.keepNear(n); stage.fit(); } },
    { icon: "copy", label: "Copy node ID", onClick: () => navigator.clipboard.writeText(n.name).then(() => graph.say("Node ID copied"), () => graph.say("The browser didn't allow copying")) },
    "-",
    { icon: "edge", label: "Remove edges", disabled: !n.all.length, items: removable(n, graph, db) },
    { icon: "trash", label: "Remove from view", kbd: "Del", danger: true, onClick: () => graph.removeNode(n) },
  ];
}

/**
 * Entries for some of the edges of a node: incoming and outgoing, each with all of them first and then every type.
 * groups: [{ type, dir, count }]; count(some): how many act(some) is about; none: said after "No incoming edges";
 * done: where all of them are already.
 */
function waysOf(groups, { db, count, sign, none, done, act }) {
  return ["in", "out", "self"].flatMap((dir) => {
    const [icon, way, title] = WAYS[dir];
    const mine = groups.filter((g) => g.dir === dir);
    if (!mine.length) return dir === "self" ? [] : [{ heading: title }, { note: `No ${way} edges${none}` }];
    const some = mine.filter((g) => count(g) > 0);
    const total = mine.reduce((sum, g) => sum + g.count, 0);
    if (!some.length) return [{ heading: title }, { note: total === 1 ? `The only one is ${done}` : `All ${num(total)} are ${done}` }];
    const all = { icon, strong: true, label: `All ${way}`, count: `${sign}${num(count({ dir }))}`, onClick: () => act({ dir }) };
    return [{ heading: title }, all, ...some.map(({ type }) => ({ icon: "edge", ink: typeColor(db, type), label: type, count: `${sign}${num(count({ type, dir }))}`, onClick: () => act({ type, dir }) }))];
  });
}

function removable(n, graph, db) {
  const groups = new Map(); // "dir type" -> { type, dir, count }
  for (const e of n.all) {
    const dir = e.s === e.t ? "self" : e.s === n ? "out" : "in";
    const key = `${dir} ${e.type}`;
    if (!groups.has(key)) groups.set(key, { type: e.type, dir, count: 0 });
    groups.get(key).count += 1;
  }
  const list = [...groups.values()].sort((a, b) => b.count - a.count);
  const count = ({ type = null, dir = null }) => list.reduce((sum, g) => sum + ((type == null || g.type === type) && (dir == null || g.dir === dir) ? g.count : 0), 0);
  const remove = (some) => removeEdges(graph, () => graph.removeAround(n, some));
  return [{ icon: "edge", strong: true, label: "All edges", count: num(n.all.length), onClick: () => remove({}) }, ...waysOf(list, { db, count, sign: "", none: " in view", act: remove })];
}

const edgeItems = (e, graph) => [
  { icon: "ban", label: `Hide all ${e.type}`, onClick: () => { graph.ticks.hideType(e.type); graph.ticked(); } },
  { icon: "trash", label: `Remove all ${e.type}`, danger: true, onClick: () => removeEdges(graph, () => graph.removeType(e.type)) },
  "-",
  { icon: "trash", label: "Remove from view", kbd: "Del", danger: true, onClick: () => removeEdges(graph, () => graph.removeEdge(e)) },
];

function backItems(graph, stage) {
  const none = !graph.nodes.length;
  return [
    { icon: "fit", label: "Fit to view", kbd: "F", disabled: none, onClick: stage.fit },
    { icon: "graph", label: "Arrange again", disabled: none, onClick: () => graph.arrange() },
    { icon: "edge", label: "Show edges between them", disabled: graph.nodes.length < 1, onClick: async () => {
      const n = await graph.join();
      if (n != null) graph.say(n ? `${plural(n, "edge")} added` : "All their edges are in view already");
    } },
    "-",
    { icon: "broom", label: "Remove unconnected nodes", count: graph.unconnected().length ? num(graph.unconnected().length) : null, disabled: !graph.unconnected().length, onClick: () => graph.removeUnconnected() },
  ];
}
