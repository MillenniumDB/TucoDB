// One run of a query in a tab: it opens the result and fetches every row, BATCH at a time, until
// the rows run out, reach the cap, or it is stopped. start() resolves after the first batch, so the
// first rows show at once; the rest keep loading in the background (onChange after each batch).
//
//   const set = createResultSet(db, text, { cap, timeoutMs });
//   set.onChange(fn); await set.start();
//   set.kind      "rows" | "update" | "explain", once known
//   set.state     "running"  opening it or fetching rows
//                 "done"     every row is loaded
//                 "capped"   stopped at the max-rows setting
//                 "stopped" | "timedout" | "evicted" (a write closed it) | "moved" (its database
//                 went to another tab, or was saved) | "failed" (set.error)
//   set.columns, set.rows, set.summary (update), set.report (explain)
//   set.activeMs  time spent running, which is what the timeout counts
//   set.stop(), set.close()

const ENDED = new Set(["done", "capped", "stopped", "timedout", "evicted", "moved", "failed"]);

/** Rows fetched from the engine at a time: how often the count and the grid catch up. */
const BATCH = 4096;

export function createResultSet(db, text, { cap, timeoutMs }) {
  const controller = new AbortController();
  const listeners = new Set();
  let stream = null;
  let timedOut = false;
  let since = 0; // performance.now() when the running step began

  const set = {
    db,
    text,
    kind: null,
    state: "running",
    columns: [],
    rows: [],
    summary: null,
    report: null,
    error: null,
    activeMs: 0,
    stoppedAt: null, // when Stop or the timeout fired, for the force-stop offer
    get running() { return set.state === "running"; },
    get ended() { return ENDED.has(set.state); },
    /** Milliseconds spent running so far, including the step in progress. */
    elapsed: () => set.activeMs + (set.running ? performance.now() - since : 0),
    onChange(fn) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    start,
    stop,
    close,
  };

  const changed = () => { for (const fn of listeners) fn(set); };

  /** Run step() with the timer on: the timeout counts only these steps, added up. */
  async function timed(step) {
    since = performance.now();
    set.state = "running";
    changed();
    const left = timeoutMs ? timeoutMs - set.activeMs : 0;
    const timer = timeoutMs ? setTimeout(() => {
      timedOut = true;
      set.stoppedAt = performance.now();
      controller.abort();
    }, Math.max(left, 0)) : 0;
    try {
      return await step();
    } finally {
      clearTimeout(timer);
      set.activeMs += performance.now() - since;
    }
  }

  async function start() {
    try {
      const res = await timed(() => db.run(text, { batchSize: BATCH, signal: controller.signal, limitMs: timeoutMs }));
      set.kind = res.kind;
      if (res.kind === "update") { set.summary = res.summary; return end("done"); }
      if (res.kind === "explain") { set.report = res.report; return end("done"); }
      stream = res;
      set.columns = res.columns;
      stream.onEvict = (reason) => { if (!set.ended) end(reason); };
      if (await fetchBatch()) loadRest(); // not awaited: start() resolves with the first rows
    } catch (err) {
      fail(err);
    }
  }

  async function loadRest() {
    try {
      while (await fetchBatch());
    } catch (err) {
      fail(err);
    }
  }

  /** Fetch one batch. Returns true if there are more rows to fetch. */
  async function fetchBatch() {
    if (set.ended) return false;
    if (controller.signal.aborted) { end(timedOut ? "timedout" : "stopped"); return false; } // between batches
    const want = Math.min(BATCH, cap - set.rows.length);
    const batch = await timed(() => stream.next(want));
    if (set.ended) return false; // evicted meanwhile
    for (const row of batch.rows) set.rows.push(row);
    if (batch.done || !batch.rows.length) { end("done"); return false; }
    if (set.rows.length >= cap) { end("capped"); return false; }
    changed();
    return true;
  }

  function fail(err) {
    if (set.ended) return;
    set.serverLimit = err.timedOut && !timedOut; // the server's own limit, not our setting
    if (err.cancelled || err.timedOut) return end(timedOut || err.timedOut ? "timedout" : "stopped");
    set.error = err;
    end("failed");
  }

  function end(state) {
    set.state = state;
    stream?.close().catch(() => {}); // a no-op once the rows ran out
    stream = null;
    changed();
  }

  /** Cancel the step running now; if none is, end the result where it is. Returns true if it did something. */
  function stop() {
    if (set.ended) return false;
    if (!set.running) { end("stopped"); return true; }
    if (controller.signal.aborted) return false;
    set.stoppedAt = performance.now();
    controller.abort();
    return true;
  }

  /** Free the stream without reporting anything: the tab is running something else or closing. */
  function close() {
    listeners.clear();
    if (!set.ended) {
      controller.abort();
      set.state = "stopped";
    }
    stream?.close().catch(() => {});
    stream = null;
  }

  return set;
}
