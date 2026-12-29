// Connection to a TucoDB server (`tucodb serve`), over HTTP (docs/reference/http-api.md). Rows come as
// TIPC, the binary format the browser's engine uses too, so both give the same values.
//
//   const conn = createConnection(url, () => token);
//   await conn.info()                   { version, mode: "single" | "multi", readOnly, authEnabled }
//   await conn.list()                   [{ name, file, readOnly }]
//   conn.database(entry)                the same interface as a local database (conn/local.js)
//   await conn.create(name)
//   await conn.importQm(name, file, { signal, onProgress })   a .qm file, also compressed; returns its summary
//   await conn.restore(name, file, { signal, onProgress })    a .db file
//                                       onProgress({ phase: "upload", done, total }) in bytes
//   await conn.drop(name)               deletes it on the server
//
// Errors are ConnErrors with the server's code ("PARSE_ERROR", "UNAUTHORIZED"...), or
// "ERR_UI_UNREACHABLE" when it does not answer.

import { IPC_MIME_TYPE, IpcStreamDecoder } from "../../vendor/tipc/ipc.js";
import { ConnError } from "./error.js";

const PROTOCOL = 1;
const ANSWER_MS = 8000; // a server that takes longer to say it is there counts as offline
const PIECE = 8 * 1024 * 1024; // bytes of a download joined at a time: the browser keeps them out of memory
const NO_LIMIT = 2 ** 31; // ms: more than any server allows, so it applies its own maximum

export function createConnection(url, getToken) {
  /** A request; resolves to its Response, or throws what went wrong. json: a body to encode. */
  async function call(method, path, { json, body, accept = "application/json", signal } = {}) {
    const headers = { Accept: accept };
    const token = getToken();
    if (token) headers.Authorization = `Bearer ${token}`;
    if (json) headers["Content-Type"] = "application/json";
    let res;
    try {
      res = await fetch(`${url}/v1${path}`, { method, headers, body: json ? JSON.stringify(json) : body, signal });
    } catch (err) {
      throw failure(err, signal);
    }
    if (res.ok) return res;
    throw answered(res.status, res.statusText, await res.json().catch(() => null));
  }

  /** POST a file; resolves to the answer's JSON. With XMLHttpRequest: fetch doesn't tell how far an upload is. */
  function upload(path, file, { signal, onProgress } = {}) {
    return new Promise((resolve, reject) => {
      const xhr = new XMLHttpRequest();
      const abort = () => xhr.abort();
      const fail = () => reject(failure(new Error("no answer"), signal));
      xhr.open("POST", `${url}/v1${path}`);
      xhr.responseType = "json";
      xhr.setRequestHeader("Accept", "application/json");
      const token = getToken();
      if (token) xhr.setRequestHeader("Authorization", `Bearer ${token}`);
      if (onProgress) xhr.upload.onprogress = (e) => onProgress({ phase: "upload", done: e.loaded, total: e.total });
      xhr.onload = () => {
        if (xhr.status >= 200 && xhr.status < 300) resolve(xhr.response);
        else reject(answered(xhr.status, xhr.statusText, xhr.response));
      };
      xhr.onerror = xhr.onabort = fail;
      xhr.onloadend = () => signal?.removeEventListener("abort", abort);
      if (signal?.aborted) { fail(); return; }
      signal?.addEventListener("abort", abort);
      xhr.send(file);
    });
  }

  /** GET a file as a Blob. The server breaks the connection if it can't finish it, so it is never cut short. */
  async function download(path, { signal, onProgress } = {}) {
    const res = await call("GET", path, { accept: "*/*", signal });
    const parts = [];
    let piece = [], held = 0, done = 0;
    const join = () => { parts.push(new Blob(piece)); piece = []; held = 0; };
    try {
      const reader = res.body.getReader();
      for (let r = await reader.read(); !r.done; r = await reader.read()) {
        piece.push(r.value);
        held += r.value.length;
        done += r.value.length;
        if (held >= PIECE) join();
        onProgress?.({ done });
      }
    } catch (err) {
      if (signal?.aborted) throw failure(err, signal);
      throw new ConnError("ERR_UI_CUT", `The server stopped before the end, after ${Math.round(done / 1024 / 1024)} MB`);
    }
    join();
    return new Blob(parts);
  }

  /** What a server's refusal says. */
  const answered = (status, text, body) =>
    new ConnError(body?.error?.code ?? "ERR_UI_HTTP", body?.error?.message ?? `The server answered ${status} ${text}`.trim());

  /** Why a request, or reading its answer, failed. */
  function failure(err, signal) {
    if (err instanceof ConnError) return err;
    if (signal?.aborted || err?.name === "AbortError") return new ConnError("CANCELLED", "Cancelled");
    if (String(err?.code).startsWith("ERR_TUCODB_IPC")) return new ConnError(err.code, err.message);
    const other = url !== location.origin
      ? ` If it is running, it has to allow this page: start it with\n--cors-origin ${location.origin}` : "";
    return new ConnError("ERR_UI_UNREACHABLE", `No answer from ${url}.${other}`);
  }

  const at = (name) => `/dbs/${name.split("/").map(encodeURIComponent).join("/")}`;
  const getJson = async (...args) => camel(await (await call(...args)).json());

  /** Read something small: no answer within ANSWER_MS counts as unreachable. */
  const soon = (path) => {
    const signal = AbortSignal.timeout(ANSWER_MS);
    return getJson("GET", path, { signal }).catch((err) => {
      throw signal.aborted ? new ConnError("ERR_UI_UNREACHABLE", `No answer from ${url}`) : err;
    });
  };

  let single = false;

  return {
    url,
    async info() {
      const health = await soon("/health");
      if (health?.protocol !== PROTOCOL) {
        throw new ConnError("ERR_UI_PROTOCOL", health?.protocol
          ? `The server speaks version ${health.protocol} of the protocol and this page version ${PROTOCOL}`
          : `${url} is not a TucoDB server`);
      }
      single = health.mode === "single";
      return health;
    },
    list: async () => (await soon("/dbs")).databases,
    create: (name) => call("POST", "/dbs", { json: { name } }),
    importQm: async (name, file, options) => camel(await upload(`${at(name)}/import`, file, options)).summary,
    restore: (name, file, options) => upload(`${at(name)}/snapshot`, file, options),
    drop: (name) => call("DELETE", at(name)),

    database({ name, file, readOnly }) {
      const base = single ? "" : at(name);
      return {
        path: name, // its name on the server
        name: file ? file.replace(/\.db$/i, "") : name,
        storage: "server",
        readOnly,
        cancelMidQuery: true,
        /**
         * Like a local database's run(). limitMs: how long the server may take in all; 0 for as long
         * as it allows, undefined for its default. Its stream is never evicted: closing it (or signal)
         * closes the connection, which stops the query.
         */
        async run(text, { batchSize, signal, limitMs } = {}) {
          const stop = new AbortController();
          const onAbort = () => stop.abort();
          if (signal?.aborted) stop.abort();
          signal?.addEventListener("abort", onAbort);
          const done = () => signal?.removeEventListener("abort", onAbort);
          try {
            const res = await call("POST", `${base}/run`, {
              json: { mql: text, batch_size: batchSize, timeout_ms: limitMs === undefined ? undefined : limitMs || NO_LIMIT },
              accept: `${IPC_MIME_TYPE}, application/json;q=0.5`,
              signal: stop.signal,
            });
            if (!res.headers.get("content-type")?.startsWith(IPC_MIME_TYPE)) {
              const answer = camel(await res.json());
              done();
              return answer; // { kind: "update", summary } or { kind: "explain", report }
            }
            return await openStream(res.body.getReader(), { stop, done });
          } catch (err) {
            done();
            throw failure(err, stop.signal);
          }
        },
        async stats() {
          const s = await getJson("GET", single ? "/stats" : `${at(name)}/stats`);
          return s.stats ?? s;
        },
        exportFile: (options) => download(`${base}/snapshot`, options),
        exportQm: (options) => download(`${base}/export`, options),
        checkIntegrity: async ({ signal } = {}) => (await getJson("POST", `${base}/check-integrity`, { json: {}, signal })).problems,
        close: async () => {}, // nothing is held open on the server
      };
    },
  };

  /** A stream of rows over the body of an answer; resolves once its columns arrive. */
  async function openStream(reader, { stop, done }) {
    const decoder = new IpcStreamDecoder();
    let rows = [];
    let columns = null;
    let ended = false;

    /** Read until there are rows (or, at first, columns), or the end. */
    async function pull(enough) {
      while (!ended && !enough()) {
        const chunk = await reader.read();
        // The server always says when it has finished: without that, some rows are missing.
        if (chunk.done) throw new ConnError("ERR_UI_UNREACHABLE", `The connection to ${url} closed before the end of the result`);
        for (const frame of decoder.push(chunk.value)) {
          if (frame.type === "schema") columns = frame.columns;
          else if (frame.type === "batch") rows = rows.length ? rows.concat(frame.batch.toRows()) : frame.batch.toRows();
          else if (frame.type === "error") throw new ConnError(frame.code, frame.message);
          else ended = true;
        }
      }
      if (ended) done();
    }

    await pull(() => columns);
    return {
      kind: "rows",
      columns,
      evicted: false,
      onEvict: null,
      async next(n) {
        try {
          await pull(() => rows.length);
        } catch (err) {
          const reason = failure(err, stop.signal); // before abort(), which would look like a Stop
          done();
          stop.abort();
          throw reason;
        }
        const batch = rows.length > n ? rows.splice(0, n) : rows;
        if (batch === rows) rows = [];
        return { rows: batch, done: ended && !rows.length };
      },
      async close() {
        done();
        if (!ended) stop.abort();
        ended = true;
      },
    };
  }
}

/** The server's snake_case keys as the engine's camelCase ones, all the way down. */
function camel(v) {
  if (Array.isArray(v)) return v.map(camel);
  if (v === null || typeof v !== "object") return v;
  return Object.fromEntries(Object.entries(v).map(([k, x]) => [k.replace(/_([a-z])/g, (_, c) => c.toUpperCase()), camel(x)]));
}
