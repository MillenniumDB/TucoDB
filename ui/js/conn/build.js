// Builds a database from a .qm file in an engine of its own, made for it and closed after it. So Cancel
// can stop it at once without touching other databases, and the memory it took is given back (an engine
// never shrinks).
//
//   progress: { phase: "read" | "build", done, total }    from the engine (bindings/wasm ImportProgress)

import { ConnError } from "./error.js";
import { startClient, stopClient, wrap } from "./local.js";

/** Say plainly what the browser's storage and memory errors mean. */
export function explain(err) {
  const e = wrap(err);
  if (/quota|no space/i.test(e.message)) return new ConnError("ERR_UI_NO_SPACE", "This browser has no space left for it");
  return e;
}

/** How an engine that ran out of memory dies, as text; any other error as it is. */
export function noMemory(err, client, text) {
  const e = wrap(err, client);
  return /unreachable|out of (memory|bounds)|allocation/i.test(e.message) ? new ConnError("ERR_UI_NO_MEMORY", text) : e;
}

/** Start an engine that signal stops, and use it: use(client). It is stopped if that fails. */
export async function withEngine(options, signal, use) {
  if (signal?.aborted) throw new ConnError("CANCELLED", "Cancelled");
  const client = await startClient(options);
  const stop = () => stopClient(client, "Cancelled");
  signal?.addEventListener("abort", stop);
  try {
    if (signal?.aborted) stop();
    return await use(client);
  } catch (err) {
    const e = wrap(err, client);
    stopClient(client);
    throw explain(e);
  } finally {
    signal?.removeEventListener("abort", stop);
  }
}

/** Import file at path. Resolves to its summary. */
export async function importInto(client, file, path, { storage, onProgress }) {
  try {
    return await client.importQm(file, path, { storage, onProgress });
  } catch (err) {
    throw noMemory(err, client, "It doesn't fit in this browser's memory. Import it on a server");
  }
}

/** Build it, and resolve to { file, summary }: a .db as a Blob, for an engine to open. */
export const buildFile = (options, storage, file, { signal, onProgress }) => withEngine(options, signal, async (client) => {
  const summary = await importInto(client, file, "/db", { storage, onProgress });
  const db = await client.open("/db", { storage });
  const built = await db.exportFile();
  await client.close();
  return { file: built, summary };
});
