import {
  ConnectionError,
  DatabaseError,
  QueryCancelledError,
  QueryTimeoutError,
  raiseApiError,
} from "./errors.js";
import {
  ColumnarBatch,
  IPC_MIME_TYPE,
  IpcResult,
  IpcStreamDecoder,
  decodeIpcStream,
} from "./ipc.js";
import { formatTable } from "./table.js";
import { Tensor } from "./tensor.js";
import type {
  AbortSignalLike,
  ConnectOptions,
  DatabaseEntry,
  DatabaseStats,
  ExplainOptions,
  ExplainReport,
  ImportQmOptions,
  ListDatabasesOptions,
  MintedToken,
  MutationSummary,
  NamespaceEntry,
  Params,
  QueryOptions,
  QueryValue,
  SchemaSummary,
  ToObjectOptions,
  TokenMetadata,
  TokenRole,
} from "./types.js";
import { decodeValue, encodeParams } from "./values.js";

const PROTOCOL_VERSION = 1;
const DEFAULT_TIMEOUT_MS = 30_000;

function columnKey(col: string, stripPrefix: boolean): string {
  return stripPrefix && col.startsWith("?") ? col.slice(1) : col;
}

function findColumn(columns: string[], name: string): number {
  const stripped = name.startsWith("?") ? name.slice(1) : name;
  const idx = columns.findIndex((c) => c === name || (c.startsWith("?") && c.slice(1) === stripped));
  if (idx < 0) throw new DatabaseError(`Unknown column '${name}'`, "ERR_TUCODB_COLUMN");
  return idx;
}

/** A single materialized result row (API parity with the embedded bindings' `Row`). */
export class Row implements Iterable<QueryValue> {
  constructor(
    private readonly _columns: string[],
    private readonly _values: QueryValue[],
  ) {}

  get columns(): string[] {
    return [...this._columns];
  }

  get length(): number {
    return this._values.length;
  }

  at(index: number): QueryValue {
    const i = index < 0 ? this._values.length + index : index;
    if (i < 0 || i >= this._values.length) {
      throw new RangeError(`Row index ${index} out of range`);
    }
    return this._values[i];
  }

  get(name: string): QueryValue {
    return this._values[findColumn(this._columns, name)];
  }

  values(): QueryValue[] {
    return [...this._values];
  }

  toObject(options: ToObjectOptions = {}): Record<string, QueryValue> {
    const strip = options.stripPrefix ?? true;
    const out: Record<string, QueryValue> = {};
    this._columns.forEach((c, i) => {
      out[columnKey(c, strip)] = this._values[i];
    });
    return out;
  }

  toString(): string {
    const parts = this._columns.map((c, i) => `${c}=${String(this._values[i])}`);
    return `Row(${parts.join(", ")})`;
  }

  [Symbol.iterator](): IterableIterator<QueryValue> {
    return this._values[Symbol.iterator]();
  }
}

/** A materialized result set (API parity with the embedded bindings' `QueryResult`). */
export class QueryResult implements Iterable<Row> {
  constructor(
    private readonly _columns: string[],
    private readonly _rows: QueryValue[][],
  ) {}

  get columns(): string[] {
    return [...this._columns];
  }

  get length(): number {
    return this._rows.length;
  }

  at(index: number): Row {
    const i = index < 0 ? this._rows.length + index : index;
    if (i < 0 || i >= this._rows.length) {
      throw new RangeError(`QueryResult index ${index} out of range`);
    }
    return new Row(this._columns, this._rows[i]);
  }

  rows(): Row[] {
    return this._rows.map((r) => new Row(this._columns, r));
  }

  toObjects(options: ToObjectOptions = {}): Record<string, QueryValue>[] {
    const strip = options.stripPrefix ?? true;
    return this._rows.map((row) => {
      const out: Record<string, QueryValue> = {};
      this._columns.forEach((c, i) => {
        out[columnKey(c, strip)] = row[i];
      });
      return out;
    });
  }

  toString(): string {
    return formatTable(this._columns, this._rows);
  }

  [Symbol.iterator](): IterableIterator<Row> {
    return this.rows()[Symbol.iterator]();
  }
}

interface Frame {
  type: string;
  columns?: string[];
  rows?: unknown[][];
  row_count?: number;
  elapsed_ms?: number;
  code?: string;
  message?: string;
}

function mutationSummary(data: Record<string, unknown>): MutationSummary {
  const num = (k: string) => Number(data[k] ?? 0);
  const s = {
    nodesCreated: num("nodes_created"),
    nodesDeleted: num("nodes_deleted"),
    edgesCreated: num("edges_created"),
    edgesDeleted: num("edges_deleted"),
    labelsAdded: num("labels_added"),
    labelsRemoved: num("labels_removed"),
    propertiesSet: num("properties_set"),
    propertiesRemoved: num("properties_removed"),
    indexesCreated: num("indexes_created"),
    indexesDropped: num("indexes_dropped"),
  };
  return { ...s, isEmpty: Object.values(s).every((v) => v === 0) };
}

function databaseStats(data: Record<string, unknown>): DatabaseStats {
  const num = (k: string) => Number(data[k] ?? 0);
  return {
    nodeCount: num("node_count"),
    edgeCount: num("edge_count"),
    nodeLabelCount: num("node_label_count"),
    nodeKeyCount: num("node_key_count"),
    edgeKeyCount: num("edge_key_count"),
    labelCount: num("label_count"),
    keyCount: num("key_count"),
    secondaryIndexCount: num("secondary_index_count"),
    pageCount: num("page_count"),
  };
}

function explainReport(data: Record<string, unknown>): ExplainReport {
  return {
    analyze: Boolean(data.analyze),
    parseTimeMs: Number(data.parse_time_ms ?? 0),
    optimizeTimeMs: Number(data.optimize_time_ms ?? 0),
    executionTimeMs: data.execution_time_ms == null ? undefined : Number(data.execution_time_ms),
    totalTimeMs: Number(data.total_time_ms ?? 0),
    resultRows: data.result_rows == null ? undefined : Number(data.result_rows),
    totalVars: Number(data.total_vars ?? 0),
    namedVars: Number(data.named_vars ?? 0),
    anonymousVars: Number(data.anonymous_vars ?? 0),
    text: String(data.text ?? ""),
  };
}

function schemaSummary(data: Record<string, unknown>): SchemaSummary {
  const arr = (k: string) => (data[k] as Record<string, unknown>[]) ?? [];
  return {
    formatVersion: String(data.format_version ?? ""),
    stats: databaseStats((data.stats as Record<string, unknown>) ?? {}),
    labels: arr("labels").map((l) => ({
      id: Number(l.id),
      name: String(l.name),
      nodeCount: Number(l.node_count),
      edgeCount: Number(l.edge_count),
    })),
    propertyKeys: arr("property_keys").map((k) => ({
      id: Number(k.id),
      name: String(k.name),
      nodeCount: Number(k.node_count),
      edgeCount: Number(k.edge_count),
    })),
    tensors: arr("tensors").map((t) => ({
      keyId: Number(t.key_id),
      keyName: String(t.key_name),
      dtype: String(t.dtype),
      dim: Number(t.dim),
      nodeCount: Number(t.node_count),
      edgeCount: Number(t.edge_count),
    })),
    secondaryIndexes: arr("secondary_indexes").map((i) => ({
      id: Number(i.id),
      name: String(i.name),
      kind: String(i.kind),
      target: String(i.target),
      keyOrLabel: String(i.key_or_label),
      rootPage: Number(i.root_page),
      auxPage: Number(i.aux_page),
    })),
  };
}

/** Lazy NDJSON row stream (API parity with the embedded bindings' `RowStream`, async-only). */
export class RowStream implements AsyncIterable<Row>, Disposable {
  private _columns: string[] = [];
  private _closed = false;
  private _cancelled = false;
  private _rowCount = 0;
  private _elapsedMs?: number;
  private readonly _gen: AsyncGenerator<Frame>;
  private readonly _ready: Promise<void>;
  private _iter?: AsyncIterator<Row>;

  constructor(
    private readonly _responsePromise: Promise<Response>,
    private readonly _controller: AbortController,
    private readonly _cleanup: () => void = () => {},
    private readonly _ipc: boolean = false,
  ) {
    this._gen = this._ipc ? this._ipcFrames() : this._frames();
    this._ready = this._readMeta();
  }

  private async *_ipcFrames(): AsyncGenerator<Frame> {
    const response = await this._responsePromise;
    if (response.status >= 400) {
      const text = await response.text();
      raiseApiError(response.status, text);
    }
    if (!response.body) return;
    const reader = response.body.getReader();
    const decoder = new IpcStreamDecoder();
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        for (const f of decoder.push(value)) {
          if (f.type === "schema") {
            yield { type: "meta", columns: f.columns };
          } else if (f.type === "batch") {
            yield { type: "ipc_rows", rows: f.batch.toRows() };
          } else if (f.type === "eos") {
            yield { type: "done", row_count: f.totalRows, elapsed_ms: f.elapsedMs };
          } else if (f.type === "error") {
            yield { type: "error", code: f.code, message: f.message };
          }
        }
      }
      decoder.finish();
    } finally {
      reader.releaseLock();
    }
  }

  private async *_frames(): AsyncGenerator<Frame> {
    const response = await this._responsePromise;
    if (response.status >= 400) {
      const text = await response.text();
      raiseApiError(response.status, text);
    }
    if (!response.body) return;
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buf = "";
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += decoder.decode(value, { stream: true });
        let idx: number;
        while ((idx = buf.indexOf("\n")) >= 0) {
          const line = buf.slice(0, idx).trim();
          buf = buf.slice(idx + 1);
          if (line) yield JSON.parse(line) as Frame;
        }
      }
      const tail = buf.trim();
      if (tail) yield JSON.parse(tail) as Frame;
    } finally {
      reader.releaseLock();
    }
  }

  private async _readMeta(): Promise<void> {
    const { value, done } = await this._gen.next();
    if (done) {
      this._closed = true;
      return;
    }
    if (value.type === "error") {
      this._closed = true;
      raiseApiError(400, JSON.stringify({ error: value }));
    }
    if (value.type === "meta") this._columns = value.columns ?? [];
  }

  /** Resolves once the stream's column metadata has been received. */
  ready(): Promise<void> {
    return this._ready;
  }

  get columns(): string[] {
    return [...this._columns];
  }

  get isClosed(): boolean {
    return this._closed;
  }

  get isCancelled(): boolean {
    return this._cancelled || this._controller.signal.aborted;
  }

  get rowCount(): number {
    return this._rowCount;
  }

  get elapsedMs(): number | undefined {
    return this._elapsedMs;
  }

  private _mapError(e: unknown): unknown {
    if (this._cancelled || (e instanceof DOMException && e.name === "AbortError")) {
      return new QueryCancelledError("Query cancelled", "CANCELLED");
    }
    if (e instanceof DatabaseError) return e;
    return new ConnectionError(`Stream failed: ${String(e)}`, "ERR_TUCODB_CONNECTION");
  }

  async *[Symbol.asyncIterator](): AsyncIterableIterator<Row> {
    try {
      await this._ready;
      while (!this._closed) {
        if (this._controller.signal.aborted) {
          throw new QueryCancelledError("Query cancelled", "CANCELLED");
        }
        const { value, done } = await this._gen.next();
        if (done) break;
        if (value.type === "rows") {
          for (const r of value.rows ?? []) {
            if (this._controller.signal.aborted) {
              throw new QueryCancelledError("Query cancelled", "CANCELLED");
            }
            yield new Row(this._columns, r.map(decodeValue));
          }
        } else if (value.type === "ipc_rows") {
          for (const r of (value.rows ?? []) as QueryValue[][]) {
            if (this._controller.signal.aborted) {
              throw new QueryCancelledError("Query cancelled", "CANCELLED");
            }
            yield new Row(this._columns, r);
          }
        } else if (value.type === "done") {
          this._rowCount = value.row_count ?? this._rowCount;
          this._elapsedMs = value.elapsed_ms;
          break;
        } else if (value.type === "error") {
          raiseApiError(400, JSON.stringify({ error: value }));
        }
      }
    } catch (e) {
      throw this._mapError(e);
    } finally {
      this.close();
    }
  }

  async nextAsync(): Promise<Row | null> {
    this._iter ??= this[Symbol.asyncIterator]();
    const { value, done } = await this._iter.next();
    return done ? null : value;
  }

  async collectAsync(): Promise<QueryResult> {
    const rows: QueryValue[][] = [];
    for (;;) {
      const row = await this.nextAsync();
      if (row === null) break;
      rows.push(row.values());
    }
    return new QueryResult(this._columns, rows);
  }

  /** Signals cancellation; closing the connection aborts the server-side query. */
  cancel(): void {
    this._cancelled = true;
    this.close();
  }

  close(): void {
    if (!this._closed) {
      this._closed = true;
      this._controller.abort();
      this._cleanup();
    }
  }

  [Symbol.dispose](): void {
    this.close();
  }
}

/** Atomic multi-statement write transaction over a single `POST /v1/tx` round-trip. */
export class RemoteBatchTx implements Disposable {
  private _statements: Record<string, unknown>[] = [];
  private _active = true;
  results: (MutationSummary | QueryResult)[] = [];

  constructor(private readonly _db: RemoteDatabase) {}

  private _checkActive(): void {
    if (!this._active) throw new DatabaseError("Transaction is no longer active");
  }

  execute(mql: string, params?: Params): void {
    this._checkActive();
    this._statements.push({ mql, params: encodeParams(params), mode: "execute" });
  }

  query(mql: string, params?: Params): void {
    this._checkActive();
    this._statements.push({ mql, params: encodeParams(params), mode: "query" });
  }

  async commit(): Promise<void> {
    this._checkActive();
    this._active = false;
    if (this._statements.length === 0) return;
    const resp = await this._db._post(this._db._graphPath("tx"), {
      statements: this._statements,
      format: "typed",
    });
    this.results = (resp.results as Record<string, unknown>[]).map((r) =>
      r.type === "query"
        ? new QueryResult(
            (r.columns as string[]) ?? [],
            ((r.rows as unknown[][]) ?? []).map((row) => row.map(decodeValue)),
          )
        : mutationSummary((r.summary as Record<string, unknown>) ?? {}),
    );
  }

  rollback(): void {
    this._checkActive();
    this._active = false;
    this._statements = [];
  }

  get isActive(): boolean {
    return this._active;
  }

  [Symbol.dispose](): void {
    if (this._active) this.rollback();
  }
}

interface RequestOptions {
  timeoutMs?: number;
  signal?: AbortSignalLike;
  rawBody?: Uint8Array | Blob;
  contentType?: string;
}

/** Remote graph handle backed by a TucoDB HTTP server (API parity with the embedded `Database`). */
export class RemoteDatabase implements Disposable {
  private readonly _scheme: string;
  private readonly _host: string;
  private readonly _port: number;
  private readonly _database: string;
  private readonly _token?: string;
  private readonly _timeoutMs: number;
  private readonly _protocol: "json" | "ipc";
  private _closed = false;
  private _readOnly = false;
  private _serverVersion = "";
  private readonly _ready: Promise<void>;

  constructor(url: string, options: ConnectOptions = {}) {
    const protocol = options.protocol ?? "json";
    if (protocol !== "json" && protocol !== "ipc") {
      throw new DatabaseError(`Unsupported protocol '${String(protocol)}' (expected 'json' or 'ipc')`);
    }
    const parsed = new URL(url.includes("://") ? url : `http://${url}`);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      throw new DatabaseError(`Unsupported URL scheme '${parsed.protocol}'`);
    }
    this._scheme = parsed.protocol.replace(":", "");
    this._host = parsed.hostname || "127.0.0.1";
    this._port = parsed.port ? Number(parsed.port) : this._scheme === "https" ? 443 : 80;
    const rawDb = (options.database ?? "default").replace(/^\/+|\/+$/g, "");
    const rawNs = (options.namespace ?? "").replace(/^\/+|\/+$/g, "");
    this._database = rawNs && rawDb !== "default" ? `${rawNs}/${rawDb}` : rawDb;
    const envToken = (globalThis as { process?: { env?: Record<string, string> } }).process?.env
      ?.TUCODB_TOKEN;
    this._token = options.authToken ?? envToken;
    this._timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
    this._protocol = protocol;
    this._ready = this._checkHealth();
  }

  /** Resolves once the server health/protocol check has completed. */
  ready(): Promise<void> {
    return this._ready;
  }

  private _url(): string {
    return `${this._scheme}://${this._host}:${this._port}`;
  }

  _graphPath(suffix: string): string {
    return this._database === "default" ? `/v1/${suffix}` : `/v1/dbs/${this._database}/${suffix}`;
  }

  private _headers(body?: Uint8Array | Blob | string, contentType?: string): Record<string, string> {
    const headers: Record<string, string> = { Accept: "application/json" };
    if (this._token) headers.Authorization = `Bearer ${this._token}`;
    if (body !== undefined) {
      headers["Content-Type"] = contentType ?? "application/json";
    }
    return headers;
  }

  private async _checkHealth(): Promise<void> {
    let info: Record<string, unknown>;
    try {
      const resp = await fetch(`${this._url()}/v1/health`, { headers: this._headers() });
      if (resp.status >= 400) raiseApiError(resp.status, await resp.text());
      info = (await resp.json()) as Record<string, unknown>;
    } catch (e) {
      if (e instanceof DatabaseError) throw e;
      throw new ConnectionError(`Cannot reach TucoDB server at ${this._url()}: ${String(e)}`);
    }
    if (info.protocol !== PROTOCOL_VERSION) {
      throw new DatabaseError(
        `Unsupported server protocol ${String(info.protocol)} (client speaks ${PROTOCOL_VERSION})`,
        "ERR_TUCODB_PROTOCOL",
      );
    }
    this._readOnly = Boolean(info.read_only);
    this._serverVersion = String(info.version ?? "");
  }

  private _linkSignal(
    controller: AbortController,
    timeoutMs: number,
    signal?: AbortSignalLike,
  ): () => void {
    const timer = setTimeout(() => controller.abort(new QueryTimeoutError("Request timed out", "TIMEOUT")), timeoutMs);
    const onAbort = () => controller.abort(signal?.reason);
    if (signal) {
      if (signal.aborted) onAbort();
      else signal.addEventListener("abort", onAbort, { once: true });
    }
    return () => {
      clearTimeout(timer);
      signal?.removeEventListener?.("abort", onAbort);
    };
  }

  private _mapFetchError(e: unknown, signal?: AbortSignalLike): unknown {
    if (e instanceof DatabaseError) return e;
    if (signal?.aborted) return new QueryCancelledError("Query cancelled", "CANCELLED");
    if (e instanceof DOMException && e.name === "AbortError") {
      return new QueryTimeoutError("Request timed out", "TIMEOUT");
    }
    return new ConnectionError(`Request failed: ${String(e)}`, "ERR_TUCODB_CONNECTION");
  }

  private async _request(
    method: string,
    path: string,
    body?: unknown,
    options: RequestOptions = {},
  ): Promise<Record<string, unknown>> {
    if (this._closed) throw new DatabaseError("Database is closed");
    await this._ready;
    const payload =
      options.rawBody !== undefined
        ? options.rawBody
        : body !== undefined
          ? JSON.stringify(body)
          : undefined;
    const controller = new AbortController();
    const timeoutMs = options.timeoutMs ?? this._timeoutMs;
    const cleanup = this._linkSignal(controller, timeoutMs + 5000, options.signal);
    let resp: Response;
    try {
      resp = await fetch(`${this._url()}${path}`, {
        method,
        headers: this._headers(payload, options.contentType),
        body: payload as BodyInit | undefined,
        signal: controller.signal,
      });
    } catch (e) {
      cleanup();
      throw this._mapFetchError(e, options.signal);
    }
    cleanup();
    if (resp.status >= 400) raiseApiError(resp.status, await resp.text());
    const text = await resp.text();
    return text ? (JSON.parse(text) as Record<string, unknown>) : {};
  }

  async _post(path: string, body: unknown, options: RequestOptions = {}): Promise<Record<string, unknown>> {
    return this._request("POST", path, body, options);
  }

  private async _get(path: string, options: RequestOptions = {}): Promise<Record<string, unknown>> {
    return this._request("GET", path, undefined, options);
  }

  async query(mql: string, params?: Params, options: QueryOptions = {}): Promise<QueryResult> {
    if (this._protocol === "ipc") {
      const ipc = await this.queryIpc(mql, params, options);
      return new QueryResult([...ipc.columns], ipc.toRows());
    }
    const raw = await this.queryRaw(mql, params, options);
    return new QueryResult(raw.columns, raw.rows.map((row) => row.map(decodeValue)));
  }

  /** Like {@link query}, but returns the raw `typed` wire JSON (envelopes intact). Useful for
   * consumers that need to distinguish node/edge/path values, e.g. a graph visualization. */
  async queryRaw(
    mql: string,
    params?: Params,
    options: QueryOptions = {},
  ): Promise<{ columns: string[]; rows: unknown[][] }> {
    const resp = await this._post(
      this._graphPath("query"),
      { mql, params: encodeParams(params), timeout_ms: options.timeoutMs ?? this._timeoutMs, format: "typed" },
      options,
    );
    return {
      columns: (resp.columns as string[]) ?? [],
      rows: (resp.rows as unknown[][]) ?? [],
    };
  }

  /**
   * Executes a read query using TIPC (`Accept: application/vnd.tucodb.ipc`) and returns the
   * raw binary stream bytes (`Uint8Array`).
   */
  async queryIpcRaw(mql: string, params?: Params, options: QueryOptions = {}): Promise<Uint8Array> {
    if (this._closed) throw new DatabaseError("Database is closed");
    await this._ready;
    const body = JSON.stringify({
      mql,
      params: encodeParams(params),
      timeout_ms: options.timeoutMs ?? this._timeoutMs,
      batch_size: options.batchSize,
    });
    const controller = new AbortController();
    const timeoutMs = options.timeoutMs ?? this._timeoutMs;
    const cleanup = this._linkSignal(controller, timeoutMs + 5000, options.signal);
    const headers = this._headers(body);
    headers.Accept = IPC_MIME_TYPE;
    let resp: Response;
    try {
      resp = await fetch(`${this._url()}${this._graphPath("query")}`, {
        method: "POST",
        headers,
        body,
        signal: controller.signal,
      });
    } catch (e) {
      cleanup();
      throw this._mapFetchError(e, options.signal);
    }
    cleanup();
    if (resp.status >= 400) raiseApiError(resp.status, await resp.text());
    return new Uint8Array(await resp.arrayBuffer());
  }

  /**
   * Executes a read query and decodes the response using the columnar binary TIPC protocol
   * (`Accept: application/vnd.tucodb.ipc`), returning zero-copy typed column views.
   */
  async queryIpc(mql: string, params?: Params, options: QueryOptions = {}): Promise<IpcResult> {
    return decodeIpcStream(await this.queryIpcRaw(mql, params, options));
  }

  /** Alias for {@link queryIpc} (API parity with embedded Node/WASM/Python `queryColumnar`). */
  async queryColumnar(mql: string, params?: Params, options: QueryOptions = {}): Promise<IpcResult> {
    return this.queryIpc(mql, params, options);
  }

  /**
   * Streams columnar {@link ColumnarBatch} frames over HTTP using TIPC
   * (`POST /v1/query/stream` with `Accept: application/vnd.tucodb.ipc`).
   */
  async *queryIpcStream(
    mql: string,
    params?: Params,
    options: QueryOptions = {},
  ): AsyncGenerator<ColumnarBatch> {
    if (this._closed) throw new DatabaseError("Database is closed");
    await this._ready;
    const controller = new AbortController();
    const signal = options.signal;
    const onAbort = () => controller.abort(signal?.reason);
    if (signal) {
      if (signal.aborted) onAbort();
      else signal.addEventListener("abort", onAbort, { once: true });
    }
    const cleanup = () => signal?.removeEventListener?.("abort", onAbort);
    const body = JSON.stringify({
      mql,
      params: encodeParams(params),
      timeout_ms: options.timeoutMs ?? this._timeoutMs,
      batch_size: options.batchSize ?? 256,
    });
    const headers = this._headers(body);
    headers.Accept = IPC_MIME_TYPE;
    let resp: Response;
    try {
      resp = await fetch(`${this._url()}${this._graphPath("query/stream")}`, {
        method: "POST",
        headers,
        body,
        signal: controller.signal,
      });
    } catch (e) {
      cleanup();
      throw this._mapFetchError(e, signal);
    }
    if (resp.status >= 400) {
      cleanup();
      raiseApiError(resp.status, await resp.text());
    }
    if (!resp.body) {
      cleanup();
      return;
    }
    const reader = resp.body.getReader();
    const decoder = new IpcStreamDecoder();
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        for (const frame of decoder.push(value)) {
          if (frame.type === "batch") {
            yield frame.batch;
          } else if (frame.type === "error") {
            raiseApiError(400, JSON.stringify({ error: { code: frame.code, message: frame.message } }));
          }
        }
      }
      decoder.finish();
    } catch (e) {
      throw this._mapFetchError(e, signal);
    } finally {
      reader.releaseLock();
      controller.abort();
      cleanup();
    }
  }

  queryStream(mql: string, params?: Params, options: QueryOptions = {}): RowStream {
    if (this._closed) throw new DatabaseError("Database is closed");
    const controller = new AbortController();
    // Keep the user-signal link alive for the whole stream (not just until headers arrive); the
    // server enforces the query timeout, so no client-side timer aborts a long-running stream.
    const signal = options.signal;
    const onAbort = () => controller.abort(signal?.reason);
    if (signal) {
      if (signal.aborted) onAbort();
      else signal.addEventListener("abort", onAbort, { once: true });
    }
    const cleanup = () => signal?.removeEventListener?.("abort", onAbort);
    const body = JSON.stringify({
      mql,
      params: encodeParams(params),
      timeout_ms: options.timeoutMs ?? this._timeoutMs,
      batch_size: options.batchSize ?? 256,
      format: "typed",
    });
    const useIpc = this._protocol === "ipc";
    const headers = this._headers(body);
    if (useIpc) headers.Accept = IPC_MIME_TYPE;
    const responsePromise = (async () => {
      await this._ready;
      try {
        return await fetch(`${this._url()}${this._graphPath("query/stream")}`, {
          method: "POST",
          headers,
          body,
          signal: controller.signal,
        });
      } catch (e) {
        throw this._mapFetchError(e, signal);
      }
    })();
    return new RowStream(responsePromise, controller, cleanup, useIpc);
  }

  /** Alias for {@link queryStream}. */
  stream(mql: string, params?: Params, options: QueryOptions = {}): RowStream {
    return this.queryStream(mql, params, options);
  }

  async execute(mql: string, params?: Params, options: QueryOptions = {}): Promise<MutationSummary> {
    const resp = await this._post(
      this._graphPath("execute"),
      { mql, params: encodeParams(params), timeout_ms: options.timeoutMs ?? this._timeoutMs },
      options,
    );
    return mutationSummary((resp.summary as Record<string, unknown>) ?? {});
  }

  batchTx(): RemoteBatchTx {
    if (this._closed) throw new DatabaseError("Database is closed");
    return new RemoteBatchTx(this);
  }

  /** Runs `fn` inside a batch transaction, committing on success and rolling back on throw. */
  async transaction<T>(fn: (tx: RemoteBatchTx) => T | Promise<T>): Promise<T> {
    const tx = this.batchTx();
    try {
      const result = await fn(tx);
      await tx.commit();
      return result;
    } catch (e) {
      if (tx.isActive) tx.rollback();
      throw e;
    }
  }

  async explain(mql: string, params?: Params, options: ExplainOptions = {}): Promise<ExplainReport> {
    const resp = await this._post(
      this._graphPath("explain"),
      { mql, params: encodeParams(params), analyze: options.analyze ?? false },
      options,
    );
    return explainReport((resp.report as Record<string, unknown>) ?? {});
  }

  async flush(): Promise<void> {
    await this._post(this._graphPath("flush"), {});
  }

  async stats(): Promise<DatabaseStats> {
    return databaseStats(await this._get(this._graphPath("stats")));
  }

  async schema(): Promise<SchemaSummary> {
    return schemaSummary(await this._get(this._graphPath("schema")));
  }

  async checkIntegrity(): Promise<string[]> {
    const resp = await this._post(this._graphPath("check-integrity"), {});
    return (resp.problems as string[]) ?? [];
  }

  // --- admin & namespace helpers ---

  async listNamespaces(prefix?: string): Promise<NamespaceEntry[]> {
    const q = prefix ? `?prefix=${encodeURIComponent(prefix)}` : "";
    const resp = await this._get(`/v1/namespaces${q}`);
    return ((resp.namespaces as Record<string, unknown>[]) ?? []).map((n) => ({
      name: String(n.name),
      graphCount: Number(n.graph_count ?? 0),
      directGraphCount: Number(n.direct_graph_count ?? n.graph_count ?? 0),
    }));
  }

  async createNamespace(name: string): Promise<void> {
    await this._request("POST", "/v1/namespaces", { name });
  }

  async deleteNamespace(name: string, options: { force?: boolean } = {}): Promise<number> {
    const clean = name.replace(/^\/+|\/+$/g, "");
    const q = options.force ? "?force=true" : "";
    const resp = await this._request("DELETE", `/v1/namespaces/${clean}${q}`);
    return Number(resp.deleted_graphs ?? 0);
  }

  async listDatabases(options: ListDatabasesOptions = {}): Promise<DatabaseEntry[]> {
    const params = new URLSearchParams();
    if (options.namespace !== undefined) params.set("namespace", options.namespace);
    if (options.recursive !== undefined) params.set("recursive", String(options.recursive));
    const q = params.toString() ? `?${params.toString()}` : "";
    const resp = await this._get(`/v1/dbs${q}`);
    return ((resp.databases as Record<string, unknown>[]) ?? []).map((d) => ({
      name: String(d.name),
      namespace: String(d.namespace ?? ""),
      loaded: Boolean(d.loaded),
      readOnly: Boolean(d.read_only),
    }));
  }

  async createDatabase(name: string, namespace?: string): Promise<void> {
    const body: Record<string, unknown> = { name };
    if (namespace) body.namespace = namespace;
    await this._request("POST", "/v1/dbs", body);
  }

  async deleteDatabase(name: string): Promise<void> {
    await this._request("DELETE", `/v1/dbs/${name.replace(/^\/+|\/+$/g, "")}`);
  }

  async importQm(
    name: string,
    data: Uint8Array | ArrayBuffer | Blob,
    options: ImportQmOptions = {},
  ): Promise<Record<string, unknown>> {
    const rawNs = (options.namespace ?? "").replace(/^\/+|\/+$/g, "");
    const cleanName = name.replace(/^\/+|\/+$/g, "");
    const target = rawNs ? `${rawNs}/${cleanName}` : cleanName;
    const payload = data instanceof ArrayBuffer ? new Uint8Array(data) : data;
    return this._request("POST", `/v1/dbs/${target}/import`, undefined, {
      rawBody: payload,
      contentType: "application/octet-stream",
      timeoutMs: options.timeoutMs ?? Math.max(this._timeoutMs, 300_000),
    });
  }

  async exportQm(name?: string): Promise<string> {
    if (this._closed) throw new DatabaseError("Database is closed");
    await this._ready;
    const target = (name ?? this._database).replace(/^\/+|\/+$/g, "");
    const controller = new AbortController();
    const cleanup = this._linkSignal(controller, Math.max(this._timeoutMs, 300_000));
    try {
      const resp = await fetch(`${this._url()}/v1/dbs/${target}/export`, {
        headers: this._headers(),
        signal: controller.signal,
      });
      if (resp.status >= 400) raiseApiError(resp.status, await resp.text());
      return await resp.text();
    } catch (e) {
      throw this._mapFetchError(e);
    } finally {
      cleanup();
    }
  }

  async downloadSnapshot(name?: string): Promise<Uint8Array> {
    if (this._closed) throw new DatabaseError("Database is closed");
    await this._ready;
    const target = (name ?? this._database).replace(/^\/+|\/+$/g, "");
    const controller = new AbortController();
    const cleanup = this._linkSignal(controller, Math.max(this._timeoutMs, 300_000));
    try {
      const resp = await fetch(`${this._url()}/v1/dbs/${target}/snapshot`, {
        headers: this._headers(),
        signal: controller.signal,
      });
      if (resp.status >= 400) raiseApiError(resp.status, await resp.text());
      return new Uint8Array(await resp.arrayBuffer());
    } catch (e) {
      throw this._mapFetchError(e);
    } finally {
      cleanup();
    }
  }

  async uploadSnapshot(name: string, data: Uint8Array | ArrayBuffer | Blob): Promise<void> {
    const cleanName = name.replace(/^\/+|\/+$/g, "");
    const payload = data instanceof ArrayBuffer ? new Uint8Array(data) : data;
    await this._request("POST", `/v1/dbs/${cleanName}/snapshot`, undefined, {
      rawBody: payload,
      contentType: "application/octet-stream",
      timeoutMs: Math.max(this._timeoutMs, 300_000),
    });
  }

  async listTokens(): Promise<TokenMetadata[]> {
    const resp = await this._get("/v1/tokens");
    return (resp.tokens as TokenMetadata[]) ?? [];
  }

  async mintToken(label: string, role: TokenRole, graphs: string[] = []): Promise<MintedToken> {
    return (await this._request("POST", "/v1/tokens", { label, role, graphs })) as unknown as MintedToken;
  }

  async revokeToken(tokenId: string): Promise<void> {
    await this._request("DELETE", `/v1/tokens/${tokenId}`);
  }

  // --- lifecycle ---

  close(): void {
    this._closed = true;
  }

  get url(): string {
    return this._url();
  }

  get database(): string {
    return this._database;
  }

  get readOnly(): boolean {
    return this._readOnly;
  }

  get isClosed(): boolean {
    return this._closed;
  }

  get protocol(): "json" | "ipc" {
    return this._protocol;
  }

  get serverVersion(): string {
    return this._serverVersion;
  }

  [Symbol.dispose](): void {
    this.close();
  }
}

/** Connects to a remote TucoDB server (remote counterpart of the embedded `open`). */
export function connect(url: string, options: ConnectOptions = {}): RemoteDatabase {
  return new RemoteDatabase(url, options);
}

export { Tensor };