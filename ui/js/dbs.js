// Databases loaded in this page, and the one new queries run against.
// Views read them here and redraw on onChange; only this module talks to the connection.

import { connect } from "./conn/local.js";

const loaded = [];
let current = null;
let memoryCount = 0;
let conn = null;
const listeners = new Set();

function changed() {
  for (const fn of listeners) fn();
}

/** Call fn() whenever the list or the current database changes. Returns an unsubscribe function. */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export const all = () => [...loaded];
export const getCurrent = () => current;
/** The connection once started, else null: tells views whether Stop is instant. */
export const connection = () => conn;

export function setCurrent(db) {
  if (current === db) return;
  current = db;
  changed();
}

function add(db) {
  loaded.push(db);
  current = db;
  changed();
  return db;
}

/** Create an empty in-memory database and make it current. */
export async function newMemory() {
  conn = await connect();
  let name;
  do name = `memory-${++memoryCount}`; while (taken(name));
  return add(await conn.createMemory(name));
}

// ---------- Files: .db opens in place, .qm is imported ----------

const loading = []; // { name, file, kind: "db" | "qm" } still being opened or imported

/** Files being opened or imported right now, for the Explorer to show. */
export const pending = () => [...loading];

const taken = (name) => loaded.some((d) => d.name === name) || loading.some((l) => l.name === name);

/** "movies" from movies.qm; "movies-2" when that name is in use. */
function nameFor(file) {
  const base = file.name.replace(/\.(db|qm)$/i, "").replace(/[^\w.-]+/g, "-").replace(/^-+|-+$/g, "") || "data";
  let name = base;
  for (let i = 2; taken(name); i++) name = `${base}-${i}`;
  return name;
}

/**
 * Open .db files and import .qm files, one after another; each becomes current when ready.
 * report(file, result) is called once per file with { db, summary? } or { error }.
 */
export async function openFiles(files, report) {
  const jobs = files.map((file) => ({ file, kind: file.name.toLowerCase().endsWith(".qm") ? "qm" : "db", name: "" }));
  for (const job of jobs) {
    job.name = nameFor(job.file);
    loading.push(job);
  }
  changed();
  for (const job of jobs) {
    try {
      conn = await connect();
      if (job.kind === "db") {
        const db = await conn.openFile(job.name, job.file);
        loading.splice(loading.indexOf(job), 1);
        report(job.file, { db: add(db) });
      } else {
        const { db, summary } = await conn.importQm(job.name, job.file);
        loading.splice(loading.indexOf(job), 1);
        report(job.file, { db: add(db), summary });
      }
    } catch (error) {
      loading.splice(loading.indexOf(job), 1);
      changed();
      report(job.file, { error });
    }
  }
}

// ---------- Schema: labels and property keys, for completions now and the schema tree in M6 ----------

const schemas = new WeakMap(); // db -> Promise<{ nodeLabels, edgeLabels, keys }>

/** Run a read query and return all its rows. */
async function rowsOf(db, text) {
  const res = await db.run(text, { batchSize: 10_000 });
  const rows = [];
  try {
    for (let b = await res.next(10_000); b.rows.length; b = await res.next(10_000)) {
      rows.push(...b.rows);
      if (b.done) break;
    }
  } finally {
    await res.close();
  }
  return rows;
}

async function loadSchema(db) {
  const list = async (proc) => (await rowsOf(db, `CALL ${proc}()`))
    .map(([name, count]) => ({ name, count: Number(count) }))
    .sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
  // One at a time: the engine runs one call at a time anyway.
  const nodeLabels = await list("NODE_LABELS");
  const edgeLabels = await list("EDGE_LABELS");
  const keys = await list("PROPERTY_KEYS");
  return { nodeLabels, edgeLabels, keys };
}

/** The labels and property keys of db, loaded once and kept until schemaChanged(db). */
export function schema(db) {
  if (!schemas.has(db)) {
    const p = loadSchema(db);
    p.catch(() => schemas.delete(db)); // try again next time
    schemas.set(db, p);
  }
  return schemas.get(db);
}

/** Forget db's schema after a write, so the next request reloads it. */
export function schemaChanged(db) {
  schemas.delete(db);
}

/** Kill the engine to end a query Stop cannot reach. Every loaded database is dropped. */
export function restartEngine() {
  conn?.terminate();
  conn = null;
  loaded.length = 0;
  loading.length = 0;
  current = null;
  changed();
}
