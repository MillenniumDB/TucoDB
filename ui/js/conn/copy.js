// Long work on a whole database of the browser, done on a copy of it in an engine of its own. So the
// database can be used meanwhile, Cancel can stop the work at once, and if it doesn't fit in memory (the
// integrity check reads every record into it) nothing open is lost.
//
//   db.exportFile() gives the copy; signal stops it. Rejects with a ConnError.

import { noMemory, withEngine } from "./build.js";
import { ConnError } from "./error.js";
import { cacheMb } from "./local.js";

const PATH = "/db/graph.db";

/** What promise gives, unless signal comes first: a copy that has started can't be stopped, but needn't be waited for. */
function until(signal, promise) {
  return new Promise((resolve, reject) => {
    const stop = () => reject(new ConnError("CANCELLED", "Cancelled"));
    if (signal?.aborted) stop();
    signal?.addEventListener("abort", stop, { once: true });
    promise.then(resolve, reject);
  });
}

async function onCopy(db, signal, text, use) {
  const file = await until(signal, db.exportFile());
  return withEngine({}, signal, async (client) => {
    try {
      const copy = await client.openFromFile(PATH, file, { storage: "blob", readOnly: true, bufferPoolMb: cacheMb(file.size) });
      const result = await use(copy);
      await client.close();
      return result;
    } catch (err) {
      throw noMemory(err, client, text);
    }
  });
}

/** Its .db file, in a Blob. */
export const exportFile = (db, { signal } = {}) => until(signal, db.exportFile());

/** The graph as .qm text, in a Blob. onProgress({ done }): bytes written. */
export const exportQm = (db, { signal, onProgress } = {}) =>
  onCopy(db, signal, "It doesn't fit in this browser's memory", (copy) => copy.exportQm({ onProgress }));

/** The problems found in its structure: none if it is intact. */
export const checkIntegrity = (db, { signal } = {}) =>
  onCopy(db, signal, "Checking it doesn't fit in this browser's memory. Download it and run: tucodb inspect --check", (copy) => copy.checkIntegrity());
