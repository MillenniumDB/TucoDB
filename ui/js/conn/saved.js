// The databases saved in this browser. Each one has a folder of its own in the browser's private file
// system (OPFS) and, once it is used, an engine of its own: so one can be open in this tab while another
// tab uses a different one, and restarting the engine of one leaves the rest alone. Their names are in
// localStorage. Nothing is opened until something is run on it.
//
//   init(onChange)          read the list; onChange() after every change, from here or another tab
//   list()                  the databases: the interface of conn/local.js, plus
//     db.storage              "saved"
//     db.away                 another tab has it open: only one can. take(db) brings it here
//     db.isOpen, db.epoch     epoch changes when its data may have changed elsewhere
//   problem()               why this browser can't save databases, or null
//   make({ kind, name, file, signal, onProgress })   build one: { db, summary }. Listed (and kept) only
//                             after keep(db)
//   buildTemporary(file, { signal, onProgress })     a .qm built on disk, for a database that is not
//                             saved: { file: a .db Blob, summary }
//   keep, discard, rename, take, restart
//
// Which tab has a database is known by the lock the engine holds on it (Web Locks).

import { buildFile, explain, importInto, withEngine } from "./build.js";
import { ConnError } from "./error.js";
import { cacheMb, stopClient, toDatabase } from "./local.js";

const KEY = "tucodb.saved.v1"; // [{ id, name, source, sample }]
const PREFIX = "tucodb-db-";
const PATH = "/db/graph.db";
const POOL_FILES = 8; // that an engine keeps ready in its folder

const dirOf = (id) => PREFIX + id;
const lockOf = (id) => `tucodb:${dirOf(id)}:/db`; // the engine's (bindings/wasm/js/worker_host.ts)
const makingLock = (id) => `tucodb-ui:making:${id}`;
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

let dbs = [];
let why = null;
let bytes = 0;
let notify = () => {};
const channel = "BroadcastChannel" in globalThis ? new BroadcastChannel("tucodb-ui:saved") : null;

export const list = () => [...dbs];
export const problem = () => why;
/** Bytes used by all of them, as last measured. */
export const used = () => bytes;

// ---------- The list ----------

function read() {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    return Array.isArray(raw) ? raw.filter((e) => typeof e?.id === "string" && typeof e.name === "string") : [];
  } catch {
    return [];
  }
}

/** Change the stored list. Read again first: another tab may have changed it. */
function write(change) {
  localStorage.setItem(KEY, JSON.stringify(change(read())));
}

/** Make the databases here match the stored list. */
function sync() {
  const entries = read();
  dbs = entries.map((e) => {
    const db = dbs.find((d) => d.id === e.id) ?? savedDatabase(e.id);
    return Object.assign(db, { name: e.name, source: e.source ?? null, sample: e.sample ?? null });
  });
}

async function look() {
  const { held } = await navigator.locks.query();
  const names = new Set(held.map((l) => l.name));
  for (const db of dbs) {
    const away = names.has(lockOf(db.id)) && !db.isOpen;
    if (away !== db.away) { db.away = away; db.epoch += 1; }
  }
  bytes = (await Promise.all(dbs.map((d) => sizeOf(d.id)))).reduce((a, b) => a + b, 0);
  notify();
}
const lookQuietly = () => look().catch(() => {});

/** Tell the other tabs that something opened or closed. */
const tell = () => channel?.postMessage({ changed: true });

export async function init(onChange) {
  notify = onChange;
  why = await findProblem();
  if (why) { notify(); return; }
  sync();
  await lookQuietly();
  clean().catch(() => {});

  window.addEventListener("storage", (e) => { if (e.key === KEY) { sync(); notify(); lookQuietly(); } });
  window.addEventListener("focus", lookQuietly); // the tab that had one may be gone
  window.addEventListener("pagehide", tell);
  channel?.addEventListener("message", ({ data }) => {
    const db = data.take && dbs.find((d) => d.id === data.take);
    if (db?.isOpen) db.release("moved").then(() => { db.away = true; notify(); });
    if (data.changed) { lookQuietly(); setTimeout(lookQuietly, 800); } // a closing page lets go a bit later
  });
}

async function findProblem() {
  if (!globalThis.isSecureContext) return "Needs HTTPS or localhost";
  if (!navigator.storage?.getDirectory || !navigator.locks) return "This browser can't";
  try {
    await navigator.storage.getDirectory();
    localStorage.setItem(`${KEY}.test`, "1");
    localStorage.removeItem(`${KEY}.test`);
    return null;
  } catch {
    return "Not in a private window";
  }
}

// ---------- Folders ----------

async function sizeOf(id) {
  let size = 0;
  try {
    const dir = await (await navigator.storage.getDirectory()).getDirectoryHandle(dirOf(id));
    for await (const file of dir.values()) size += (await file.getFile()).size;
  } catch { /* gone, or being written: what could be read counts */ }
  return size;
}

/** Delete a folder. The engine that had it lets go of its files a moment after it stops: try for a while. */
async function removeDir(id) {
  const root = await navigator.storage.getDirectory();
  for (let i = 0; ; i++) {
    try {
      await root.removeEntry(dirOf(id), { recursive: true });
      return;
    } catch (err) {
      if (err.name === "NotFoundError") return;
      if (i >= 100) throw err;
      await wait(100);
    }
  }
}

/** Remove what an interrupted import or delete left: folders not in the list that no tab is using. */
async function clean() {
  const root = await navigator.storage.getDirectory();
  const ids = [];
  for await (const name of root.keys()) if (name.startsWith(PREFIX)) ids.push(name.slice(PREFIX.length));
  // In this order: one being made elsewhere holds a lock until it is open, and is open until it is listed.
  const { held } = await navigator.locks.query();
  const locks = new Set(held.map((l) => l.name));
  const known = new Set(read().map((e) => e.id));
  for (const id of ids) if (!known.has(id) && !locks.has(lockOf(id)) && !locks.has(makingLock(id))) await removeDir(id);
}

// ---------- One database ----------

const engineOptions = (id) => ({ opfsPoolDir: dirOf(id), opfsPoolCapacity: POOL_FILES });

/** Start an engine on a folder and open the database with open(client, options). */
async function start(id, name, open, signal) {
  const bufferPoolMb = cacheMb(await sizeOf(id));
  return withEngine(engineOptions(id), signal, async (client) => ({
    client, db: toDatabase(client, await open(client, { storage: "opfs", bufferPoolMb }), name, "saved"),
  }));
}

/** engine: the one that has it open, when it was just made. */
function savedDatabase(id, engine = null) {
  let opening = engine && Promise.resolve(engine);
  let restarted = false;

  async function open() {
    for (let tries = restarted ? 10 : 1; ; ) {
      try {
        const root = await navigator.storage.getDirectory();
        await root.getDirectoryHandle(dirOf(id));
        const e = await start(id, db.name, (client, options) => client.open(PATH, options));
        restarted = false;
        tell();
        return e;
      } catch (err) {
        if (err.name === "NotFoundError") throw new ConnError("ERR_UI_GONE", `The data of ${db.name} is no longer in this browser: its storage was cleared`);
        if (err.code !== "ERR_TUCODB_LOCKED") throw err;
        if (--tries > 0) { await wait(150); continue; } // the engine just stopped is still letting go
        db.away = true;
        setTimeout(notify);
        throw new ConnError("ERR_UI_AWAY", `${db.name} is open in another tab`);
      }
    }
  }
  function engineOf() {
    opening ??= open().catch((err) => { opening = null; throw err; });
    return opening;
  }

  const db = {
    id,
    name: "",
    source: null,
    sample: null,
    storage: "saved",
    server: null,
    readOnly: false,
    away: false,
    epoch: 0,
    get ref() { return db.name; },
    get isOpen() { return !!opening; },
    cancelMidQuery: globalThis.crossOriginIsolated === true,
    async run(text, options) {
      const e = await engineOf();
      try {
        return await e.db.run(text, options);
      } catch (err) {
        throw explain(err);
      }
    },
    stats: async () => (await engineOf()).db.stats(),
    exportFile: async () => (await engineOf()).db.exportFile(),
    /** Let go of it. A query still running after a second is cut. reason: for its open results. */
    async release(reason) {
      const e = await opening?.catch(() => null);
      opening = null;
      if (!e) return;
      const message = reason === "moved" ? `${db.name} moved to another tab` : undefined;
      const idle = e.db.evictAll(reason).then(() => e.client.close()).then(() => true, () => false);
      if (!(await Promise.race([idle, wait(1000)]))) stopClient(e.client, message);
      restarted = true;
      tell();
    },
    /** Stop its engine at once. What was not finished is undone when it opens again. */
    async stop() {
      const e = await opening;
      opening = null;
      restarted = true;
      if (e) stopClient(e.client);
    },
    close: () => db.release(),
  };
  return db;
}

// ---------- Making and changing them ----------

/** Run fn(id) for a new folder, which other tabs leave alone meanwhile. The folder goes if it fails. */
function withFolder(file, fn) {
  const id = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
  return navigator.locks.request(makingLock(id), async () => {
    try {
      return await fn(id);
    } catch (err) {
      removeDir(id).catch(() => {}); // a busy engine takes some seconds to stop: don't wait for it
      if (file) err.message = err.message.replaceAll(PATH, file.name ?? "the file");
      throw err;
    }
  });
}

export function make({ kind, name, file, signal, onProgress }) {
  return withFolder(file, async (id) => {
    let engine = null, summary;
    if (kind === "qm") {
      // The engine that builds it is not the one that uses it: see build.js.
      summary = await withEngine(engineOptions(id), signal, async (client) => {
        const done = await importInto(client, file, PATH, { storage: "opfs", onProgress });
        await client.close();
        return done;
      });
    } else {
      const bufferPoolMb = cacheMb(file?.size ?? 0); // for the file about to be copied
      engine = await start(id, name, (client, options) => (kind === "db"
        ? client.openFromFile(PATH, file, { ...options, bufferPoolMb }) : client.create(PATH, options)), signal);
    }
    const db = savedDatabase(id, engine);
    db.name = name;
    if (!engine) await db.stats(); // open it: that marks its folder as in use, for the other tabs
    return { db, summary };
  });
}

export const buildTemporary = (file, options) => withFolder(file, async (id) => {
  const built = await buildFile(engineOptions(id), "opfs", file, options);
  await removeDir(id).catch(() => {}); // clean() tries again next time
  return built;
});

/** Add one that was just made to the list, so it is here next time. */
export function keep(db) {
  write((all) => [...all, { id: db.id, name: db.name, source: db.source, sample: db.sample }]);
  dbs.push(db);
  notify();
  navigator.storage.persist?.().catch(() => {}); // ask the browser not to clear it when space runs low
  lookQuietly();
}

/** Delete one, or drop one that was made but not kept. */
export async function discard(db) {
  await db.release();
  write((all) => all.filter((e) => e.id !== db.id));
  dbs = dbs.filter((d) => d !== db);
  notify();
  await removeDir(db.id).catch(() => {}); // clean() tries again next time
  lookQuietly();
}

export function rename(db, name) {
  write((all) => all.map((e) => (e.id === db.id ? { ...e, name } : e)));
  db.name = name;
  notify();
}

/** Ask the tab that has it to let go, and open it here. */
export async function take(db) {
  channel?.postMessage({ take: db.id });
  for (let i = 0; ; i++) {
    try {
      await db.stats(); // opens it
      break;
    } catch (err) {
      if (err.code !== "ERR_UI_AWAY" || i >= 40) throw err;
      await wait(200);
    }
  }
  db.away = false;
  db.epoch += 1;
  notify();
}

export const restart = (db) => db.stop();
