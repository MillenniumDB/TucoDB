// Local connection: the engine runs in this page, in a Web Worker, through @tucodb/wasm.
// Its databases have the same interface as those of a server (conn/remote.js), so views never know
// which one they use. The ones here are temporary: they go when the page closes. conn/saved.js uses the
// same engine for the ones that stay.
//
//   const conn = await connect();
//   conn.cancelMidQuery                 true when Stop interrupts a batch that is running
//   const db = await conn.createMemory(name);
//   const db = await conn.openFile(name, file)          a .db File, read on demand, never copied
//   const db = await conn.openBuilt(name, blob)         one just built from a .qm (conn/build.js)
//   db.name (yours to change), db.storage   "memory" or "file" (changes to a file stay in this tab)
//   db.ref, db.readOnly, db.server (null here), db.cancelMidQuery
//   const res = await db.run(text, { timeoutMs, batchSize, signal });
//     res.kind === "rows"     res.columns, await res.next(n) -> { rows: value[][], done }, await res.close()
//                             The stream may stay open between batches. A write to the same database
//                             closes it first (the engine allows no write while one is open): then
//                             res.evicted is true and res.onEvict(reason) is called ("evicted", or
//                             "moved" when the database itself went elsewhere).
//     res.kind === "update"   res.summary   (already committed)
//     res.kind === "explain"  res.report    ({ text, totalTimeMs, ... })
//   db.edits                            how many updates ran on it
//   await db.stats()                    { nodeCount, edgeCount, ... }
//   await db.exportFile()               a Blob with its .db file, edits included
//                                       A server's also takes { signal, onProgress }, and has exportQm and
//                                       checkIntegrity; conn/copy.js does those for the browser's
//   await db.evictAll(reason)           closes its open streams
//   await db.close(); await conn.close();
//   conn.terminate()                    stops the engine at once, dropping every database in it:
//                                       the last resort when Stop cannot interrupt a query
//
// Errors are thrown as ConnError (conn/error.js): { code, message, cancelled, timedOut }.

import { ConnError } from "./error.js";

const MB = 1024 * 1024;
const CACHE_MB = { min: 8, max: 64 };
const ENGINE = "../../vendor/tucodb/dist/index.js";

const stopped = new WeakMap(); // client -> why it was stopped: its calls fail with a timeout error

/** Turn an engine error into a ConnError, without the "[CODE] " prefix in the message. */
export function wrap(err, client) {
  if (err instanceof ConnError) return err;
  if (stopped.has(client)) return new ConnError("ERR_UI_TERMINATED", stopped.get(client));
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

/** Start an engine. options: those of createClient. */
export async function startClient(options) {
  let engine;
  try {
    engine = await import(ENGINE);
  } catch {
    throw new ConnError("ERR_UI_NO_ENGINE",
      "This build has no browser engine. Use a database on a server, or see ui/README.md to add the engine.");
  }
  try {
    return await engine.createClient(options);
  } catch (err) {
    throw wrap(err);
  }
}

/** Kill an engine: every pending call is rejected, with this message. */
export function stopClient(client, message = "The engine was restarted") {
  stopped.set(client, message);
  client._terminateForTimeout();
}

/** The page cache for a database of that size: 1.5 times it, within limits. Reading a file again and again is slow. */
export const cacheMb = (bytes) => Math.min(CACHE_MB.max, Math.max(CACHE_MB.min, Math.ceil((bytes * 1.5) / MB)));

async function start() {
  const client = await startClient();

  async function open(name, file, storage) {
    const path = `${nextPath()}/graph.db`;
    try {
      // "blob": the worker reads pages straight from the File; writes go to an overlay in memory.
      return toDatabase(client, await client.openFromFile(path, file, { storage: "blob", bufferPoolMb: cacheMb(file.size) }), name, storage);
    } catch (err) {
      const e = wrap(err, client);
      e.message = e.message.replaceAll(path, file.name ?? name); // the user knows the file, not our path
      throw e;
    }
  }

  return {
    kind: "local",
    cancelMidQuery: client.sabSupported,
    async createMemory(name) {
      try {
        return toDatabase(client, await client.create(nextPath(), { storage: "memory" }), name, "memory");
      } catch (err) {
        throw wrap(err, client);
      }
    },
    openFile: (name, file) => open(name, file, "file"),
    openBuilt: (name, blob) => open(name, blob, "memory"),
    close: () => client.close(),
    terminate() {
      pending = null; // the next connect() starts a fresh engine
      stopClient(client);
    },
  };
}

// The engine refuses a write while a result stream is open on the same database.
const STREAM_BLOCKS_WRITE = /stream is still open/i;

/** The interface above over a database of the engine's client. */
export function toDatabase(client, db, name, storage) {
  const open = new Set(); // result streams not yet exhausted or closed

  async function start(text, { timeoutMs, batchSize, signal }) {
    for (let tries = 5; ; tries--) {
      try {
        return await db.run(text, undefined, { timeoutMs: timeoutMs || undefined, batchSize, signal });
      } catch (err) {
        if (!STREAM_BLOCKS_WRITE.test(err?.message ?? "") || !tries || signal?.aborted) throw wrap(err, client);
      }
      // A write: close the open results on this database (their views say why), then try again. If none is
      // listed, one is just opening (the Explorer reads the schema on its own): give it a moment.
      if (!open.size) await new Promise((r) => setTimeout(r, 40));
      await Promise.all([...open].map((s) => s.evict()));
    }
  }

  /** Pass a call on, with its errors as ConnErrors. */
  const pass = (method) => () => db[method]().catch((err) => { throw wrap(err, client); });

  return {
    name,
    edits: 0,
    /** What tells this database from every other, for the history: here, its name. */
    get ref() { return this.name; },
    storage,
    server: null,
    readOnly: false,
    cancelMidQuery: client.sabSupported,
    async run(text, options = {}) {
      const res = await start(text, options);
      if (res.kind === "update") this.edits += 1;
      if (res.kind !== "rows") return res;
      const stream = {
        kind: "rows",
        columns: res.columns,
        evicted: false,
        /** Called once if a write closes this stream early. */
        onEvict: null,
        async next(n) {
          try {
            const rows = (await res.nextBatch(n)).map((r) => r.values());
            if (res.isClosed) open.delete(stream);
            return { rows, done: res.isClosed };
          } catch (err) {
            open.delete(stream);
            throw wrap(err, client);
          }
        },
        async close() {
          open.delete(stream);
          await res.close();
        },
        async evict(reason = "evicted") {
          stream.evicted = true;
          const closed = stream.close().catch(() => {});
          stream.onEvict?.(reason);
          await closed;
        },
      };
      if (!res.isClosed) open.add(stream);
      return stream;
    },
    stats: pass("stats"),
    exportFile: pass("exportFile"),
    evictAll: async (reason) => { await Promise.all([...open].map((s) => s.evict(reason))); },
    close: () => db.close(),
  };
}
