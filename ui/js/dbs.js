// Databases loaded in this page, and which one the active tab runs against (for the status bar).
// Views read them here and redraw on onChange; only this module talks to the connection.

import { connect } from "./conn/local.js";

const loaded = [];
let current = null;
let conn = null;
const listeners = new Set();

function changed() {
  for (const fn of listeners) fn();
}

/** Call fn() whenever the list or the active tab's database changes. Returns an unsubscribe function. */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export const all = () => [...loaded];
export const getCurrent = () => current;
/** The connection once started, else null: tells views whether Stop is instant. */
export const connection = () => conn;

/** Set by the dock when the active tab, or the active tab's database, changes. */
export function setCurrent(db) {
  if (current === db) return;
  current = db;
  changed();
}

// ---------- Names ----------
// A name is how users tell databases apart, so two may not share one, ignoring case.

const NAME_MAX = 64;
const loading = []; // { kind, file?, name } being opened, imported or created right now
const key = (name) => name.trim().toLowerCase();

/** Every name in use: loaded databases and ones still loading, minus `except` (a db being renamed). */
function namesInUse(except) {
  return [...loaded.filter((d) => d !== except), ...loading].map((d) => key(d.name));
}

/**
 * Why `name` cannot be used, or null if it can. `others` are names claimed elsewhere (the other
 * rows of the import list); `except` is the database being renamed.
 */
export function nameError(name, { others = [], except } = {}) {
  const n = name.trim();
  if (!n) return "Name is required";
  if (n.length > NAME_MAX) return `At most ${NAME_MAX} characters`;
  if (!/^[\w.-]+$/.test(n)) return "Use letters, digits, - _ .";
  if (namesInUse(except).includes(key(n))) return `A database named ${n} is already loaded`;
  if (others.map(key).includes(key(n))) return "Another database in this list has this name";
  return null;
}

/** A free name close to `base`: "family", else "family-2", "family-3"... `others` count as taken. */
export function suggestName(base, others = []) {
  const clean = base.replace(/[^\w.-]+/g, "-").replace(/^-+|-+$/g, "").slice(0, NAME_MAX - 4) || "data";
  const used = new Set([...namesInUse(), ...others.map(key)]);
  let name = clean;
  for (let i = 2; used.has(key(name)); i++) name = `${clean}-${i}`;
  return name;
}

/** The default name for a file: movies.qm -> "movies". */
export const baseName = (file) => file.name.replace(/\.(db|qm)$/i, "");

export function rename(db, name) {
  const error = nameError(name, { except: db });
  if (error) throw new Error(error);
  db.name = name.trim();
  changed();
}

// ---------- Loading and removing ----------

/** Databases being opened, imported or created right now, for the Explorer to show. */
export const pending = () => [...loading];

/**
 * Bring one database in. job: { kind: "db" | "qm" | "empty", file?, name, sample?, setup? }.
 * sample is the id of the sample it comes from; setup, statements to run before it is listed.
 * Resolves to { db, summary? } (summary for .qm imports); throws ConnError if it fails.
 */
export async function load(job) {
  const error = nameError(job.name);
  if (error) throw new Error(error);
  const entry = { ...job, name: job.name.trim() };
  loading.push(entry);
  changed();
  try {
    conn = await connect();
    let result;
    if (entry.kind === "qm") result = await conn.importQm(entry.name, entry.file);
    else if (entry.kind === "db") result = { db: await conn.openFile(entry.name, entry.file) };
    else result = { db: await conn.createMemory(entry.name) };
    try {
      for (const text of entry.setup ?? []) await result.db.run(text);
    } catch (err) {
      await result.db.close().catch(() => {});
      throw err;
    }
    result.db.sample = entry.sample ?? null;
    result.db.source = entry.file?.name ?? null; // the file it came from, for messages
    loaded.push(result.db);
    return result;
  } finally {
    loading.splice(loading.indexOf(entry), 1);
    changed();
  }
}

/** Close db and forget it. Tabs that ran against it are left with no database until one is loaded. */
export async function remove(db) {
  const i = loaded.indexOf(db);
  if (i < 0) return;
  loaded.splice(i, 1);
  schemas.delete(db);
  if (current === db) current = null;
  changed();
  try {
    await db.close();
  } catch {
    // Already gone with a restarted engine: nothing left to free.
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
  return { nodeLabels, edgeLabels, keys, samples: new Map() };
}

const SAMPLE = 200; // nodes or edges read to find the properties of one label

/**
 * The properties of nodes with `label` (kind "node") or edges of that type (kind "edge"), from a
 * sample of SAMPLE of them: [{ key, types: ["int", ...], share: 0..1 }], most common first.
 * Kept with the schema, so it is read again only after a write.
 */
export async function sampleProperties(db, kind, label) {
  const s = await schema(db);
  const id = `${kind}:${label}`;
  if (!s.samples.has(id)) {
    const text = kind === "node"
      ? `MATCH (?x :${label}) RETURN PROPERTIES(?x) LIMIT ${SAMPLE}`
      : `MATCH ()-[?x :${label}]->() RETURN PROPERTIES(?x) LIMIT ${SAMPLE}`;
    const p = rowsOf(db, text).then((rows) => {
      const seen = new Map(); // key -> { n, types:Set }
      for (const [props] of rows) {
        for (const [key, value] of Object.entries(props ?? {})) {
          const entry = seen.get(key) ?? { n: 0, types: new Set() };
          entry.n += 1;
          entry.types.add(typeName(value));
          seen.set(key, entry);
        }
      }
      return [...seen].map(([key, { n, types }]) => ({ key, types: [...types], share: rows.length ? n / rows.length : 0 }))
        .sort((a, b) => b.share - a.share || a.key.localeCompare(b.key));
    });
    p.catch(() => s.samples.delete(id));
    s.samples.set(id, p);
  }
  return s.samples.get(id);
}

function typeName(v) {
  if (v == null) return "null";
  if (typeof v === "bigint") return "int";
  if (typeof v === "number") return Number.isInteger(v) ? "int" : "float";
  if (typeof v === "string") return "string";
  if (typeof v === "boolean") return "bool";
  if (Array.isArray(v)) return "list";
  if (v instanceof Date) return "datetime";
  if (v instanceof Uint8Array) return "bytes";
  return { GraphNode: "node", GraphEdge: "edge", GraphPath: "path", Tensor: "tensor" }[v.constructor?.name] ?? "dict";
}

/** The labels, keys and indexes of db, loaded once and kept until schemaChanged(db). */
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
  changed(); // the schema tree reloads it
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
