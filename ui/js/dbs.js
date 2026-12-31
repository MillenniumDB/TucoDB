// The databases a tab can run against, and which one the active tab does (for the status bar): the ones
// saved in this browser (conn/saved.js), the temporary ones of this page (conn/local.js) and the ones on
// servers (servers.js). Views read them here and redraw on onChange. db.server tells a server's apart
// (null for the browser's) and db.storage the browser's: "saved", or "memory" and "file", temporary.

import { buildFile } from "./conn/build.js";
import * as copy from "./conn/copy.js";
import { connect } from "./conn/local.js";
import * as saved from "./conn/saved.js";
import { isPlain, matchLabel } from "./mql-names.js";
import * as servers from "./servers.js";

const loaded = []; // the temporary ones
const moved = new WeakMap(); // a temporary one -> the saved one it became
let current = null;
let last = null; // the last database that was current
let conn = null;
const listeners = new Set();

function changed() {
  if (current && !all().includes(current)) current = null;
  for (const fn of listeners) fn();
}

/** Call fn() whenever the list or the active tab's database changes. Returns an unsubscribe function. */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** The browser's: the saved ones first. */
export const local = () => [...saved.list(), ...loaded];
/** Every database: the browser's own first. */
export const all = () => [...local(), ...servers.all().flatMap((s) => s.dbs)];
/** The one that took db's place when it was saved, or db. */
export const latest = (db) => moved.get(db) ?? db;
/** The database with this ref (what the history keeps), if it is here now. */
export const byRef = (ref) => all().find((d) => d.ref === ref);
/** The active tab's database, or on Home the last one a tab was on; null if there is none yet. */
export const inUse = () => current ?? (all().includes(last) ? last : null);
servers.onChange(changed);

/** Why db can't be used now ("offline", "needs a token"...), or null if it can. */
export const trouble = (db) => (db.server ? servers.trouble(db.server) : db.away ? "open in another tab" : null);
/** In this page only: gone when it closes. */
export const isTemporary = (db) => !db.server && db.storage !== "saved";
/** Where it lives, in a word: its server's address, "browser" or "temporary". */
export const placeOf = (db) => db.server?.label ?? (isTemporary(db) ? "temporary" : "browser");
/** The icon of that place: a server, a browser window, or a clock for the temporary ones. */
export const placeIcon = (db) => (db.server ? "server" : isTemporary(db) ? "clock" : "window");

/** Find the saved ones. */
export const init = () => saved.init(changed);
/** Why databases can't be saved in this browser, or null if they can. */
export const cantSave = saved.problem;
export const savedBytes = saved.used;

/** Set by the dock when the active tab, or the active tab's database, changes. */
export function setCurrent(db) {
  if (current === db) return;
  current = db;
  last = db ?? last;
  changed();
}

// ---------- Names ----------
// A name is how users tell databases apart, so two may not share one, ignoring case. Each server has its
// own names.

const NAME_MAX = 64;
const loading = []; // { kind, file?, name } being opened, imported or created right now
const key = (name) => name.trim().toLowerCase();

/** Every name in use there: loaded databases and ones still loading, minus `except` (a db being renamed). */
function namesInUse(except, server = null) {
  const there = server ? server.dbs.map((d) => ({ name: d.path })) : local().filter((d) => d !== except);
  return [...there, ...loading.filter((j) => (j.server ?? null) === server)].map((d) => key(d.name));
}

/** A server's names may have folders: "org/team/people". Same rules as the server's own check. */
const SERVER_NAME = /^[a-z0-9][\w.-]{0,63}(\/[a-z0-9][\w.-]{0,63}){0,7}$/i;

/**
 * Why `name` cannot be used, or null if it can. `others` are names claimed elsewhere (the other
 * rows of the import list); `except` is the database being renamed; `server`, where it will be
 * created (null for the browser).
 */
export function nameError(name, { others = [], except, server = null } = {}) {
  const n = name.trim();
  if (!n) return "Name is required";
  if (server) {
    if (!SERVER_NAME.test(n) || /\.\.|\.(\/|$)/.test(n)) return "Use letters, digits, - _ . and / for folders";
  } else {
    if (n.length > NAME_MAX) return `At most ${NAME_MAX} characters`;
    if (!/^[\w.-]+$/.test(n)) return "Use letters, digits, - _ .";
  }
  if (namesInUse(except, server).includes(key(n))) return server ? `${n} already exists on ${server.label}` : `A database named ${n} is already loaded`;
  if (others.map(key).includes(key(n))) return "Another database in this list has this name";
  return null;
}

/** A free name close to `base`: "family", else "family-2", "family-3"... `others` count as taken. */
export function suggestName(base, others = [], server = null) {
  const clean = base.replace(/[^\w.-]+/g, "-").replace(/^-+|-+$/g, "").slice(0, NAME_MAX - 4) || "data";
  const used = new Set([...namesInUse(null, server), ...others.map(key)]);
  let name = clean;
  for (let i = 2; used.has(key(name)); i++) name = `${clean}-${i}`;
  return name;
}

/** The default name for a file: movies.qm -> "movies". */
export const baseName = (file) => file.name.replace(/\.(db|qm(\.(gz|bz2|zst|xz))?)$/i, "");

export function rename(db, name) {
  const error = nameError(name, { except: db });
  if (error) throw new Error(error);
  if (db.storage === "saved") { saved.rename(db, name.trim()); return; }
  db.name = name.trim();
  changed();
}

// ---------- Loading and removing ----------

/** Databases being opened, imported or created right now, for the Explorer to show. */
export const pending = () => [...loading];

/**
 * Bring one database in. job: { kind: "db" | "qm" | "empty", file?, name, server?, temporary?, sample?,
 * setup?, signal?, onProgress? }.
 * server is where to create it; without one, it is saved in the browser, or kept in this page only if
 * temporary (or if the browser can't save).
 * signal cancels it. onProgress({ phase, done, total }): "upload" to a server, in bytes; in the browser,
 * "read" (bytes of the .qm) and then "build".
 * sample is the id of the sample it comes from; setup, statements to run before it is listed.
 * Resolves to { db, summary? } (summary for .qm imports); throws ConnError if it fails.
 */
export async function load(job) {
  const error = nameError(job.name, { server: job.server });
  if (error) throw new Error(error);
  const entry = { ...job, name: job.name.trim() };
  loading.push(entry);
  changed();
  try {
    let result;
    const save = !entry.server && !entry.temporary && !saved.problem();
    if (entry.server) {
      result = await servers.create(entry.server, entry);
    } else if (save) {
      result = await saved.make(entry);
    } else {
      conn = await connect();
      if (entry.kind === "qm") {
        const { file, summary } = await (saved.problem() ? buildFile({}, "memory", entry.file, entry) : saved.buildTemporary(entry.file, entry));
        result = { db: await conn.openBuilt(entry.name, file), summary };
      }
      else if (entry.kind === "db") result = { db: await conn.openFile(entry.name, entry.file) };
      else result = { db: await conn.createMemory(entry.name) };
    }
    try {
      for (const text of entry.setup ?? []) await result.db.run(text);
    } catch (err) {
      await (entry.server ? servers.drop(result.db) : save ? saved.discard(result.db) : result.db.close()).catch(() => {}); // not left half made
      throw err;
    }
    if (entry.server) return result;
    result.db.sample = entry.sample ?? null;
    result.db.source = entry.file?.name ?? null; // the file it came from, for messages
    result.db.edits = 0;
    if (save) saved.keep(result.db);
    else loaded.push(result.db);
    return result;
  } finally {
    loading.splice(loading.indexOf(entry), 1);
    changed();
  }
}

/** Save a temporary database in this browser, with its edits. Tabs on it go on with the saved one. */
export async function save(db) {
  const file = new File([await db.exportFile()], `${db.name}.db`);
  const { db: kept } = await saved.make({ kind: "db", name: db.name, file });
  Object.assign(kept, { sample: db.sample, source: db.source });
  moved.set(db, kept);
  loaded.splice(loaded.indexOf(db), 1);
  if (current === db) current = kept;
  if (last === db) last = kept;
  saved.keep(kept);
  await db.evictAll("moved").then(() => db.close()).catch(() => {});
}

/** Its .db file, in a Blob. options: { signal, onProgress({ done }) in bytes, only for a server's }. */
export const exportFile = (db, options) => (db.server ? db.exportFile(options) : copy.exportFile(db, options));

/** Its graph as .qm text, in a Blob. options: { signal, onProgress({ done }) in bytes }. */
export const exportQm = (db, options) => (db.server ? db.exportQm(options) : copy.exportQm(db, options));

/** The problems in its structure, none if it is intact. options: { signal }. */
export const checkIntegrity = (db, options) => (db.server ? db.checkIntegrity(options) : copy.checkIntegrity(db, options));

/** Use here a saved database that another tab has open. */
export const take = saved.take;

/**
 * Close db and forget it, or delete it if it is saved or on a server. Tabs that ran against it are left with no
 * database until one is loaded. Throws only if a server refuses.
 */
export async function remove(db) {
  if (db.server) {
    await servers.drop(db);
    return;
  }
  if (db.storage === "saved") {
    await saved.discard(db);
    return;
  }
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

const schemas = new WeakMap(); // db -> { p: Promise<{ nodeLabels, edgeLabels, keys }>, epoch: its server's then }

/** Run a read query and return all its rows. */
export async function rowsOf(db, text, options) {
  const rows = [];
  await eachRow(db, text, (row) => rows.push(row), options);
  return rows;
}

/** Call fn with every row of a statement, without keeping them. options: { signal }. */
export async function eachRow(db, text, fn, { signal } = {}) {
  const res = await db.run(text, { batchSize: 10_000, signal });
  try {
    for (let b = await res.next(10_000); b.rows.length; b = await res.next(10_000)) {
      b.rows.forEach(fn);
      if (b.done) break;
    }
  } finally {
    await res.close();
  }
}

async function loadSchema(db) {
  const list = async (proc) => (await rowsOf(db, `CALL ${proc}()`))
    .map(([name, count]) => ({ name, count: Number(count) }))
    .sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
  // One at a time: the engine runs one call at a time anyway.
  const nodeLabels = await list("NODE_LABELS");
  const edgeLabels = await list("EDGE_LABELS");
  const keys = await list("PROPERTY_KEYS");
  const indexes = (await rowsOf(db, "SHOW INDEX")).map(([name, type, target, property, options, stats]) =>
    ({ name, type, target, property, options, count: stats?.indexed_elements }));
  return { nodeLabels, edgeLabels, keys, indexes, stats: await db.stats(), samples: new Map() };
}

/** A word in that property of some node or edge (target), or null: to try a search with. */
export async function sampleWord(db, target, key) {
  if (!isPlain(key)) return null;
  const x = target === "edge" ? "()-[?x]->()" : "(?x)";
  const [row] = await rowsOf(db, `MATCH ${x} WHERE ?x.${key} IS NOT NULL RETURN ?x.${key} LIMIT 1`);
  return typeof row?.[0] === "string" ? (row[0].match(/[\p{L}\p{N}]{3,}/u)?.[0] ?? null) : null;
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
    const text = `${matchLabel(kind, label, "?x")} RETURN PROPERTIES(?x) LIMIT ${SAMPLE}`;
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

// Dates come as text (TIPC): told apart by their format.
const DATES = [["date", /^\d{4}-\d\d-\d\d$/], ["time", /^\d\d:\d\d:\d\d(\.\d+)?$/], ["datetime", /^\d{4}-\d\d-\d\dT\d\d:\d\d/]];

/** The type of a value, in a word: "int", "list", "tensor[768]". */
export function typeName(v) {
  if (v == null) return "null";
  if (typeof v === "bigint") return "int";
  if (typeof v === "number") return Number.isInteger(v) ? "int" : "float";
  if (typeof v === "string") return DATES.find(([, format]) => format.test(v))?.[0] ?? "string";
  if (typeof v === "boolean") return "bool";
  if (Array.isArray(v)) return "list";
  if (v instanceof Date) return "datetime";
  if (v instanceof Uint8Array) return "bytes";
  if (v.constructor?.name === "Tensor") return `tensor[${v.dim}]`;
  return { GraphNode: "node", GraphEdge: "edge", GraphPath: "path" }[v.constructor?.name] ?? "dict";
}

/** The labels, keys and indexes of db, loaded once and kept until schemaChanged(db). */
export function schema(db) {
  const epoch = db.server?.epoch ?? db.epoch;
  if (schemas.get(db)?.epoch !== epoch) schemas.delete(db); // its server came back or was refreshed, or another tab had it
  if (!schemas.has(db)) {
    const p = loadSchema(db);
    p.catch(() => {}); // a failure is kept too: asking again on every redraw would never end
    schemas.set(db, { p, epoch });
  }
  return schemas.get(db).p;
}

/** Run a statement that changes db, with no time limit of ours. options: { signal }. */
export async function execute(db, text, { signal } = {}) {
  await db.run(text, { signal, limitMs: 0 });
  schemaChanged(db);
}

const writes = new WeakMap(); // db -> how many times it changed

/** Something that is different after db changes, as far as this tab knows. */
export const version = (db) => `${writes.get(db) ?? 0} ${db.server?.epoch ?? db.epoch ?? 0}`;

/** Forget db's schema after a write, so the next request reloads it. */
export function schemaChanged(db) {
  writes.set(db, (writes.get(db) ?? 0) + 1);
  schemas.delete(db);
  changed(); // the schema tree reloads it
}

/**
 * Kill the engine db runs in, to end a query Stop cannot reach. A saved database opens again by itself;
 * the temporary ones share an engine, and are all dropped.
 */
export function restartEngine(db) {
  if (db.storage === "saved") { saved.restart(db); return; }
  conn?.terminate();
  conn = null;
  loaded.length = 0;
  loading.splice(0, loading.length, ...loading.filter((j) => j.server));
  changed();
}
