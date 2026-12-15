export type QueryValue =
  | null
  | boolean
  | number
  | bigint
  | string
  | Date
  | Uint8Array
  | Float32Array
  | Float64Array
  | QueryValue[]
  | { [key: string]: QueryValue };

export type ParamValue =
  | null
  | undefined
  | boolean
  | number
  | bigint
  | string
  | Date
  | Float32Array
  | Float64Array
  | ParamValue[]
  | { [key: string]: ParamValue };

export type Params = Record<string, ParamValue>;

/** Mapping of database folder file names (`graph.db`, `tensor_k*_*.vec`, `tensor_k*_*.meta`) to bytes. */
export type GraphBundle = Record<string, Uint8Array>;

/** Plain mapping of file names (`graph.db`, `tensor_k*_node.vec`, ...) to browser `File`/`Blob` handles. */
export type GraphFileMap = Record<string, Blob>;

/** Accepted input for `openFromFiles()`: a `{ [name]: Blob }` map, `FileList`, or `File[]`. */
export type GraphFilesInput = GraphFileMap | Iterable<File> | ArrayLike<File>;

/** Backing storage backend used inside the Dedicated Web Worker. */
export type StorageMode = "opfs" | "memory" | "blob";

export interface OpenOptions {
  /** Storage backend (`"opfs"` for persistent browser storage, `"memory"` for ephemeral graphs). Default: `"opfs"`. */
  storage?: "opfs" | "memory";
  /** Open the database in read-only mode (acquires a shared Web Lock when `lockFile` is enabled). */
  readOnly?: boolean;
  /** Size of the in-memory page buffer pool in megabytes (default: 8 on WASM). */
  bufferPoolMb?: number;
  /** Acquire an advisory lock (Web Locks API for OPFS, in-memory lock for Memory VFS). Default: `true`. */
  lockFile?: boolean;
}

export interface OpenFileOptions {
  /**
   * How to back the opened `File`/`Blob`:
   * - `"blob"` (default in Web Workers): instant zero-copy open via `FileReaderSync` with a 4 KB
   *   Copy-On-Write overlay (or pure read-only when `readOnly: true`). Copies 0 bytes upfront.
   * - `"opfs"`: streams the file in 8 MiB chunks into persistent browser OPFS storage (survives reloads).
   * - `"memory"`: copies the file into in-memory storage (for files <= 512 MB).
   */
  storage?: StorageMode;
  /** Open read-only (disables Copy-On-Write writes when `storage: "blob"`). Default: `false`. */
  readOnly?: boolean;
  /** Size of the in-memory page buffer pool in megabytes (default: 8 on WASM). */
  bufferPoolMb?: number;
  /** Acquire an advisory lock (applies when `storage: "opfs"` or `"memory"`). Default: `true`. */
  lockFile?: boolean;
}

export interface CreateOptions {
  /** Storage backend (`"opfs"` for persistent browser storage, `"memory"` for ephemeral graphs). Default: `"opfs"`. */
  storage?: "opfs" | "memory";
  /** Size of the in-memory page buffer pool in megabytes (default: 8 on WASM). */
  bufferPoolMb?: number;
  /** Acquire an advisory lock (Web Locks API for OPFS, in-memory lock for Memory VFS). Default: `true`. */
  lockFile?: boolean;
}

export interface ImportQmOptions {
  /** Storage backend (`"opfs"` or `"memory"`). Defaults to `"opfs"` when available, else `"memory"`. */
  storage?: "opfs" | "memory";
  /** Acquire an exclusive Web Lock on the target directory during OPFS import (default: `true`). */
  lockFile?: boolean;
  /** Buffer pool size in megabytes when immediately opening via `importQmAndOpen()`. */
  bufferPoolMb?: number;
}

export interface ImportSummary {
  nodeCount: number;
  edgeCount: number;
  nodeLabelCount: number;
  nodeKeyCount: number;
  edgeKeyCount: number;
  totalPages: number;
  parsingErrors: number;
  errorMessages: string[];
  totalSecs: number;
}

export interface ExplainOptions {
  /** Execute the query and include operator-level runtime profiling counters (`EXPLAIN ANALYZE`). */
  analyze?: boolean;
}

/** Structural subset of the standard Web/Node `AbortSignal` interface. */
export interface AbortSignalLike {
  readonly aborted: boolean;
  addEventListener(type: "abort", listener: () => void, options?: { once?: boolean }): void;
  removeEventListener?(type: "abort", listener: () => void): void;
}

export interface QueryOptions {
  /** Abort execution if it exceeds this wall-clock duration in milliseconds. */
  timeoutMs?: number;
  /** Standard `AbortSignal` (e.g. from `AbortController` or `AbortSignal.timeout()`) to cancel execution. */
  signal?: AbortSignalLike;
  /** Reusable cooperative `CancelToken` to cancel execution from JS. */
  cancelToken?: CancelToken;
  /**
   * When `SharedArrayBuffer` is unavailable (page is not cross-origin isolated) and `timeoutMs`
   * expires while a synchronous query is running in the Worker, terminate the Worker to avoid
   * hanging forever (the client will reject with `ERR_HUPALUDB_TIMEOUT`). Default: `false`.
   */
  terminateOnTimeout?: boolean;
}

export interface StreamOptions extends QueryOptions {
  /** Number of rows fetched per Worker RPC round-trip (default: 512). */
  batchSize?: number;
}

export interface ToObjectOptions {
  /** Strip leading `?` prefixes from variable column names (default: true). */
  stripPrefix?: boolean;
}

export interface MutationSummary {
  nodesCreated: number;
  nodesDeleted: number;
  edgesCreated: number;
  edgesDeleted: number;
  labelsAdded: number;
  labelsRemoved: number;
  propertiesSet: number;
  propertiesRemoved: number;
  indexesCreated: number;
  indexesDropped: number;
  isEmpty: boolean;
}

export interface DatabaseStats {
  nodeCount: number;
  edgeCount: number;
  nodeLabelCount: number;
  nodeKeyCount: number;
  edgeKeyCount: number;
  labelCount: number;
  keyCount: number;
  secondaryIndexCount: number;
  pageCount: number;
}

export interface ExplainReport {
  analyze: boolean;
  parseTimeMs: number;
  optimizeTimeMs: number;
  executionTimeMs?: number;
  totalTimeMs: number;
  resultRows?: number;
  totalVars: number;
  namedVars: number;
  anonymousVars: number;
  text: string;
}

/** Error thrown by HupaluDB WASM operations with a structured `code` (`ERR_HUPALUDB_*`). */
export class HupaluError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    const formatted = message.startsWith(`[${code}]`) ? message : `[${code}] ${message}`;
    super(formatted);
    this.name = "HupaluError";
    this.code = code;
  }
}

/** Reusable cooperative cancellation handle for queries, streams, and updates. */
export class CancelToken {
  #cancelled = false;
  #listeners = new Set<() => void>();

  get isCancelled(): boolean {
    return this.#cancelled;
  }

  cancel(): void {
    if (this.#cancelled) return;
    this.#cancelled = true;
    for (const listener of this.#listeners) {
      try {
        listener();
      } catch {
        // Ignore listener errors during cancellation fan-out.
      }
    }
    this.#listeners.clear();
  }

  /** @internal Registers a one-shot callback invoked if/when `cancel()` is called. */
  _subscribe(listener: () => void): () => void {
    if (this.#cancelled) {
      listener();
      return () => {};
    }
    this.#listeners.add(listener);
    return () => {
      this.#listeners.delete(listener);
    };
  }
}

const MIN_TENSOR_DIM = 1;
const MAX_TENSOR_DIM = 65_535;

/** Validate and create a 32-bit float tensor (`Float32Array`) for `$param` bindings. */
export function tensorF32(values: ArrayLike<number>): Float32Array {
  const arr = Float32Array.from(values);
  if (arr.length < MIN_TENSOR_DIM || arr.length > MAX_TENSOR_DIM) {
    throw new HupaluError(
      "ERR_HUPALUDB_PARAMETER",
      `Tensor dimension ${arr.length} out of supported range (${MIN_TENSOR_DIM}..=${MAX_TENSOR_DIM})`,
    );
  }
  for (let i = 0; i < arr.length; i += 1) {
    if (!Number.isFinite(arr[i])) {
      throw new HupaluError(
        "ERR_HUPALUDB_PARAMETER",
        `Tensor contains non-finite value ${arr[i]} at index ${i}`,
      );
    }
  }
  return arr;
}

/** Validate and create a 64-bit float tensor (`Float64Array`) for `$param` bindings. */
export function tensorF64(values: ArrayLike<number>): Float64Array {
  const arr = Float64Array.from(values);
  if (arr.length < MIN_TENSOR_DIM || arr.length > MAX_TENSOR_DIM) {
    throw new HupaluError(
      "ERR_HUPALUDB_PARAMETER",
      `Tensor dimension ${arr.length} out of supported range (${MIN_TENSOR_DIM}..=${MAX_TENSOR_DIM})`,
    );
  }
  for (let i = 0; i < arr.length; i += 1) {
    if (!Number.isFinite(arr[i])) {
      throw new HupaluError(
        "ERR_HUPALUDB_PARAMETER",
        `Tensor contains non-finite value ${arr[i]} at index ${i}`,
      );
    }
  }
  return arr;
}

function columnKey(col: string, stripPrefix: boolean): string {
  return stripPrefix && col.startsWith("?") ? col.slice(1) : col;
}

function formatSliceCompact(arr: Float32Array | Float64Array, maxShown = 6): string {
  if (arr.length <= maxShown) {
    return `[${Array.from(arr).join(", ")}]`;
  }
  const head = `${arr[0]}, ${arr[1]}, ${arr[2]}`;
  const tail = `${arr[arr.length - 1]}`;
  return `[${head}, ..., ${tail}] (${arr.length}d)`;
}

function formatHexBytes(bytes: Uint8Array): string {
  let out = "0x";
  for (let i = 0; i < bytes.length; i += 1) {
    out += bytes[i]!.toString(16).padStart(2, "0");
  }
  return out;
}

function formatCell(val: QueryValue): string {
  if (val === null || val === undefined) return "NULL";
  if (typeof val === "string") return val;
  if (typeof val === "number" || typeof val === "bigint" || typeof val === "boolean") {
    return String(val);
  }
  if (val instanceof Date) return val.toISOString();
  if (val instanceof Uint8Array) return formatHexBytes(val);
  if (val instanceof Float32Array || val instanceof Float64Array) {
    return formatSliceCompact(val);
  }
  if (Array.isArray(val)) {
    return `[${val.map(formatNested).join(", ")}]`;
  }
  const entries = Object.entries(val).map(([k, v]) => `${k}: ${formatNested(v)}`);
  return `{${entries.join(", ")}}`;
}

function formatNested(val: QueryValue): string {
  return typeof val === "string" ? `"${val}"` : formatCell(val);
}

/** Formats materialized rows into an ASCII table matching the CLI, Python, and Node bindings. */
export function formatAsciiTable(columns: readonly string[], rows: readonly QueryValue[][]): string {
  if (columns.length === 0) return "(Empty result set)";
  const formattedRows = rows.map((row) => row.map(formatCell));
  const widths = columns.map((h) => [...h].length);
  for (const row of formattedRows) {
    for (let i = 0; i < row.length; i += 1) {
      const len = [...row[i]!].length;
      if (len > widths[i]!) widths[i] = len;
    }
  }
  const border = (fill: string) =>
    `+${widths.map((w) => fill.repeat(w + 2)).join("+")}+\n`;

  let out = border("-");
  out += `|${columns.map((h, i) => ` ${h.padEnd(widths[i]!)} `).join("|")}|\n`;
  out += border("=");
  for (const row of formattedRows) {
    out += `|${row.map((cell, i) => ` ${cell.padEnd(widths[i]!)} `).join("|")}|\n`;
  }
  out += border("-");
  out += `(${rows.length} row${rows.length === 1 ? "" : "s"})`;
  return out;
}

/** A single materialized result row from an MQL query. */
export class Row implements Iterable<QueryValue> {
  readonly #columns: readonly string[];
  readonly #values: readonly QueryValue[];

  constructor(columns: readonly string[], values: readonly QueryValue[]) {
    this.#columns = columns;
    this.#values = values;
  }

  get columns(): string[] {
    return [...this.#columns];
  }

  get length(): number {
    return this.#values.length;
  }

  /** Access a cell by 0-based (or negative) column index. */
  at(index: number): QueryValue {
    const resolved = index < 0 ? this.#values.length + index : index;
    if (resolved < 0 || resolved >= this.#values.length) {
      throw new HupaluError("ERR_HUPALUDB_PARAMETER", "Row index out of range");
    }
    return this.#values[resolved]!;
  }

  /** Access a cell by column name (with or without leading `?`). */
  get(name: string): QueryValue {
    const stripped = name.startsWith("?") ? name.slice(1) : name;
    const idx = this.#columns.findIndex(
      (col) => col === name || (col.startsWith("?") ? col.slice(1) : col) === stripped,
    );
    if (idx === -1) {
      throw new HupaluError("ERR_HUPALUDB_PARAMETER", `Unknown column '${name}'`);
    }
    return this.#values[idx]!;
  }

  /** Return all cell values in projection order. */
  values(): QueryValue[] {
    return [...this.#values];
  }

  /** Convert this row into a plain JS object (strips leading `?` by default). */
  toObject(options?: ToObjectOptions): Record<string, QueryValue> {
    const strip = options?.stripPrefix ?? true;
    const obj: Record<string, QueryValue> = {};
    for (let i = 0; i < this.#columns.length; i += 1) {
      obj[columnKey(this.#columns[i]!, strip)] = this.#values[i]!;
    }
    return obj;
  }

  toString(): string {
    const parts = this.#columns.map((col, i) => `${col}=${formatCell(this.#values[i]!)}`);
    return `Row(${parts.join(", ")})`;
  }

  [Symbol.iterator](): IterableIterator<QueryValue> {
    return this.#values[Symbol.iterator]();
  }
}

/** Materialized result set returned by `Database.query()`. */
export class QueryResult implements Iterable<Row> {
  readonly #columns: readonly string[];
  readonly #rows: readonly QueryValue[][];

  constructor(columns: readonly string[], rows: readonly QueryValue[][]) {
    this.#columns = columns;
    this.#rows = rows;
  }

  get columns(): string[] {
    return [...this.#columns];
  }

  get length(): number {
    return this.#rows.length;
  }

  /** Return the row at `index` (supports negative indexing). */
  at(index: number): Row {
    const resolved = index < 0 ? this.#rows.length + index : index;
    if (resolved < 0 || resolved >= this.#rows.length) {
      throw new HupaluError("ERR_HUPALUDB_PARAMETER", "QueryResult index out of range");
    }
    return new Row(this.#columns, this.#rows[resolved]!);
  }

  /** Return all rows as an array of `Row` handles. */
  rows(): Row[] {
    return this.#rows.map((vals) => new Row(this.#columns, vals));
  }

  /** Convert all rows into an array of plain JS objects. */
  toObjects(options?: ToObjectOptions): Record<string, QueryValue>[] {
    const strip = options?.stripPrefix ?? true;
    const keys = this.#columns.map((c) => columnKey(c, strip));
    return this.#rows.map((vals) => {
      const obj: Record<string, QueryValue> = {};
      for (let i = 0; i < keys.length; i += 1) {
        obj[keys[i]!] = vals[i]!;
      }
      return obj;
    });
  }

  /** Render this result set as an ASCII table. */
  toString(): string {
    return formatAsciiTable(this.#columns, this.#rows);
  }

  *[Symbol.iterator](): IterableIterator<Row> {
    for (const vals of this.#rows) {
      yield new Row(this.#columns, vals);
    }
  }
}
