// Local connection: the engine runs in this page, in a Web Worker, through @tucodb/wasm.
// conn/remote.js (tucodb-server) will offer the same interface, so views never import the engine:
//
//   const conn = await connect();
//   conn.cancelMidQuery                 true when Stop interrupts a batch that is running
//   const db = await conn.createMemory(name);
//   const db = await conn.openFile(name, file)          a .db File, read on demand, never copied
//   const { db, summary } = await conn.importQm(name, file)   a .qm File built into a memory database
//     summary: { nodeCount, edgeCount, parsingErrors, errorMessages, totalSecs, ... }
//   db.name (yours to change), db.storage   "memory" or "file" (changes to a file stay in this tab)
//   const res = await db.run(text, { timeoutMs, batchSize, signal });
//     res.kind === "rows"     res.columns, await res.next(n) -> { rows: value[][], done }, await res.close()
//     res.kind === "update"   res.summary   (already committed)
//     res.kind === "explain"  res.report    ({ text, totalTimeMs, ... })
//   await db.close(); await conn.close();
//   conn.terminate()                    stops the engine at once, dropping every database in it:
//                                       the last resort when Stop cannot interrupt a query
//
// Errors are thrown as ConnError: { code, message, cancelled, timedOut }.

const ENGINE = "../../vendor/tucodb/dist/index.js";

export class ConnError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
    this.cancelled = code === "ERR_TUCODB_INTERRUPTED" || code === "ERR_UI_TERMINATED";
    this.timedOut = code === "ERR_TUCODB_TIMEOUT";
  }
}

let terminated = null; // the client stopped by terminate(): its calls fail with a timeout error

/** Turn an engine error into a ConnError, without the "[CODE] " prefix in the message. */
function wrap(err, client) {
  if (err instanceof ConnError) return err;
  if (client && client === terminated) return new ConnError("ERR_UI_TERMINATED", "The engine was restarted");
  const code = err?.code ?? (err?.name === "AbortError" ? "ERR_TUCODB_INTERRUPTED" : "ERR_UI");
  const message = String(err?.message ?? err).replace(/^\[[A-Z_]+\]\s*/, "");
  return new ConnError(code, message);
}

// Where each database lives inside the engine. Not its name: names can change, paths cannot.
let pathCount = 0;
const nextPath = () => `/db-${++pathCount}`;

let pending = null;

/** The shared connection, started on first use. */
export function connect() {
  pending ??= start().catch((err) => {
    pending = null; // let the next call try again
    throw err;
  });
  return pending;
}

async function start() {
  let engine;
  try {
    engine = await import(ENGINE);
  } catch {
    throw new ConnError("ERR_UI_NO_ENGINE",
      "The engine is not in ui/vendor/tucodb. Run `node ui/scripts/vendor-wasm.mjs --build`, then reload.");
  }
  let client;
  try {
    client = await engine.createClient();
  } catch (err) {
    throw wrap(err);
  }

  return {
    kind: "local",
    cancelMidQuery: client.sabSupported,
    async createMemory(name) {
      try {
        return database(client, await client.create(nextPath(), { storage: "memory" }), name, "memory");
      } catch (err) {
        throw wrap(err, client);
      }
    },
    async openFile(name, file) {
      const path = `${nextPath()}/graph.db`;
      try {
        // "blob": the worker reads pages straight from the File; writes go to an overlay in memory.
        return database(client, await client.openFromFile(path, file, { storage: "blob" }), name, "file");
      } catch (err) {
        const e = wrap(err, client);
        e.message = e.message.replaceAll(path, file.name); // the user knows the file, not our path
        throw e;
      }
    },
    async importQm(name, file) {
      try {
        const text = await file.text();
        const { db, summary } = await client.importQmAndOpen(text, nextPath(), { storage: "memory" });
        return { db: database(client, db, name, "memory"), summary };
      } catch (err) {
        throw wrap(err, client);
      }
    },
    close: () => client.close(),
    terminate() {
      terminated = client;
      pending = null; // the next connect() starts a fresh engine
      client._terminateForTimeout(); // rejects every pending call, then kills the worker
    },
  };
}

function database(client, db, name, storage) {
  return {
    name,
    storage,
    async run(text, { timeoutMs, batchSize, signal } = {}) {
      let res;
      try {
        res = await db.run(text, undefined, { timeoutMs: timeoutMs || undefined, batchSize, signal });
      } catch (err) {
        throw wrap(err, client);
      }
      if (res.kind !== "rows") return res;
      return {
        kind: "rows",
        columns: res.columns,
        async next(n) {
          try {
            const rows = (await res.nextBatch(n)).map((r) => r.values());
            return { rows, done: res.isClosed };
          } catch (err) {
            throw wrap(err, client);
          }
        },
        close: () => res.close(),
      };
    },
    close: () => db.close(),
  };
}
