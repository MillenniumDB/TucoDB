// What is ticked in the legend. Edges have one type each, so theirs is the set of unticked types. Labels
// overlap: from everything ticked, unticking one leaves out its nodes even if they have other labels; from
// nothing ticked, ticking one brings its nodes in even if they do. So the labels are either "all but these"
// (without) or "only these" (with).

export function createTicks() {
  let labels = new Set();
  let without = true; // whether `labels` are the ones left out
  const types = new Set(); // unticked
  const hides = { node: false, edge: false }; // whether what is not ticked is hidden, or only faded

  const labelsOf = (n) => (n.labels.length ? n.labels : [""]);

  /** "All but every one" is only these: none. "Only every one" is all. */
  function settle(all) {
    if (labels.size && all.every((l) => labels.has(l))) {
      without = !without;
      labels = new Set();
    }
    if (ticks.allLabels()) hides.node = false;
  }

  const ticks = {
    hides,
    label: (l) => labels.has(l) !== without,
    type: (t) => !types.has(t),
    /** Whether a node is ticked. */
    node: (n) => labelsOf(n).some((l) => labels.has(l)) !== without,
    allLabels: () => without && !labels.size,
    allTypes: () => !types.size,

    /** Tick or untick a label; all: the labels there are. */
    flipLabel(label, all) {
      if (!without && !all.some(ticks.label)) labels = new Set([label]);
      else if (!labels.delete(label)) labels.add(label);
      settle(all);
    },
    flipType(type) {
      if (!types.delete(type)) types.add(type);
      if (!types.size) hides.edge = false;
    },
    /** The "All" rows: tick everything, or nothing if everything is. */
    flipAllLabels() {
      without = !ticks.allLabels();
      labels = new Set();
      if (without) hides.node = false;
    },
    flipAllTypes(all) {
      if (types.size) { types.clear(); hides.edge = false; }
      else for (const t of all) types.add(t);
    },
    hideType(type) {
      types.add(type);
      hides.edge = true;
    },
    /** Forget labels and types that are not there any more. */
    keep(allLabels, allTypes) {
      const had = labels.size;
      labels = new Set([...labels].filter((l) => allLabels.includes(l)));
      if (had && !labels.size) without = true;
      settle(allLabels);
      for (const t of types) if (!allTypes.includes(t)) types.delete(t);
      if (!types.size) hides.edge = false;
    },
    clear() {
      labels = new Set();
      without = true;
      types.clear();
      hides.node = hides.edge = false;
    },
  };
  return ticks;
}
