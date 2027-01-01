export type QueryValue =
  | null
  | boolean
  | number
  | bigint
  | string
  | Date
  | Uint8Array
  | Tensor
  | GraphNode
  | GraphEdge
  | GraphPath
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
  | Tensor
  | Float32Array
  | Float64Array
  | GraphNode
  | GraphEdge
  | ParamValue[]
  | { [key: string]: ParamValue };

export type Params = Record<string, ParamValue>;

/** Mapping of database folder file names (`graph.db`) to bytes. */
export type GraphBundle = Record<string, Uint8Array>;

/** Plain mapping of file names (`graph.db`) to browser `File`/`Blob` handles. */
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
  /** Called while a `File` or `Blob` is imported. To cancel an import, terminate its client. */
  onProgress?: (progress: ImportProgress) => void;
}

/** How far `exportQm()` is: `done` bytes of text written. The total is not known beforehand. */
export interface ExportProgress {
  phase: "write";
  done: number;
}

/**
 * How far an import is. `"read"`: `done` of `total` bytes of the file (as it is, compressed or not).
 * Then `"build"`: `done` of `total` parts of the database, which take different times.
 */
export interface ImportProgress {
  phase: "read" | "build";
  done: number;
  total: number;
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
   * hanging forever (the client will reject with `ERR_TUCODB_TIMEOUT`). Default: `false`.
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

/** Result of `Database.run()` for an update (already committed) or an `EXPLAIN`. */
export type StatementResult =
  | { readonly kind: "update"; readonly summary: MutationSummary }
  | { readonly kind: "explain"; readonly report: ExplainReport };

/** Error thrown by TucoDB WASM operations with a structured `code` (`ERR_TUCODB_*`). */
export class TucoError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    const formatted = message.startsWith(`[${code}]`) ? message : `[${code}] ${message}`;
    super(formatted);
    this.name = "TucoError";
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

/** Datatype names of `Tensor`, the same as in MQL (there, and here at runtime, in any case). */
export type TensorDType = "FLOAT32" | "F32" | "FLOAT64" | "F64" | "DOUBLE";

type TensorData = Float32Array | Float64Array;

const MIN_TENSOR_DIM = 2;
const MAX_TENSOR_DIM = 65_536;
/** Longer tensors are shortened in tables and `console.log`. */
const MAX_SUMMARY_ELEMS = 8;

function tensorError(message: string): TucoError {
  return new TucoError("ERR_TUCODB_PARAMETER", message);
}

function parseTensorDType(name: string): "FLOAT32" | "FLOAT64" {
  switch (String(name).toUpperCase()) {
    case "FLOAT32":
    case "F32":
      return "FLOAT32";
    case "FLOAT64":
    case "F64":
    case "DOUBLE":
      return "FLOAT64";
    default:
      throw tensorError(
        `Unknown tensor datatype '${name}' (expected one of: FLOAT32, F32, FLOAT64, F64, DOUBLE)`,
      );
  }
}

function dtypeOf(data: TensorData): "FLOAT32" | "FLOAT64" {
  return data instanceof Float32Array ? "FLOAT32" : "FLOAT64";
}

/** Checks `data` like the engine does, and replaces `-0` with `0`. */
function validateTensor(data: TensorData): void {
  if (data.length < MIN_TENSOR_DIM || data.length > MAX_TENSOR_DIM) {
    throw tensorError(
      `Tensor dimension ${data.length} is out of supported range [${MIN_TENSOR_DIM}..=${MAX_TENSOR_DIM}]`,
    );
  }
  for (let i = 0; i < data.length; i += 1) {
    const v = data[i]!;
    if (!Number.isFinite(v)) {
      throw tensorError(`Tensor element at index ${i} is not finite (${v})`);
    }
    if (v === 0) data[i] = 0;
  }
}

/** The shortest text that reads back as `v`, written like the engine does (`1.0`, `0.1`, `1e-5`). */
function formatElement(v: number, isFloat32: boolean): string {
  let short = v;
  if (isFloat32) {
    // As a double, the FLOAT32 nearest to 0.1 would print as 0.10000000149011612.
    for (let digits = 1; digits <= 9; digits += 1) {
      short = Number(v.toPrecision(digits));
      if (Math.fround(short) === v) break;
    }
  }
  const abs = Math.abs(short);
  if (abs !== 0 && (abs < 1e-4 || abs >= 1e16)) {
    return short.toExponential().replace("e+", "e");
  }
  const text = String(short);
  return text.includes(".") ? text : `${text}.0`;
}

function formatTensor(data: TensorData, shorten: boolean): string {
  const isFloat32 = data instanceof Float32Array;
  const long = shorten && data.length > MAX_SUMMARY_ELEMS;
  const shown = Array.from(long ? data.subarray(0, 3) : data, (v) => formatElement(v, isFloat32));
  if (long) shown.push("...");
  const literal = `tensor([${shown.join(", ")}], ${dtypeOf(data)})`;
  return long ? `${literal} (${data.length} values)` : literal;
}

/** A tensor: a vector of `FLOAT32` or `FLOAT64` numbers, as a parameter or in a result. */
export class Tensor implements Iterable<number> {
  readonly #data: TensorData;

  /** Numbers, stored as `dtype` (default: `FLOAT32`). */
  constructor(values: readonly number[], dtype?: TensorDType);
  /** An array that already has a datatype, which is kept. */
  constructor(values: Float32Array | Float64Array | Tensor);
  constructor(values: readonly number[] | TensorData | Tensor, dtype?: TensorDType) {
    const wanted = dtype === undefined || dtype === null ? undefined : parseTensorDType(dtype);
    const source = values instanceof Tensor ? values.#data : values;

    if (source instanceof Float32Array || source instanceof Float64Array) {
      const own = dtypeOf(source);
      if (wanted && wanted !== own) {
        throw tensorError(
          `The array is already ${own}: convert it before instead of passing ${wanted}`,
        );
      }
      this.#data = source.slice();
    } else if (ArrayBuffer.isView(source)) {
      throw tensorError("Unsupported TypedArray: use Float32Array or Float64Array for tensors");
    } else if (Array.isArray(source)) {
      for (let i = 0; i < source.length; i += 1) {
        if (typeof source[i] !== "number") {
          throw tensorError(`Tensor element at index ${i} is not a number`);
        }
      }
      this.#data = wanted === "FLOAT64" ? Float64Array.from(source) : Float32Array.from(source);
    } else {
      throw tensorError("A tensor needs an array of numbers, a Float32Array or a Float64Array");
    }
    validateTensor(this.#data);
  }

  /** @internal The elements themselves, not a copy. */
  get _data(): TensorData {
    return this.#data;
  }

  get dtype(): "FLOAT32" | "FLOAT64" {
    return dtypeOf(this.#data);
  }

  /** Number of elements. */
  get dim(): number {
    return this.#data.length;
  }

  /** A copy of the elements: a `Float32Array` for `FLOAT32`, a `Float64Array` for `FLOAT64`. */
  toTypedArray(): Float32Array | Float64Array {
    return this.#data.slice();
  }

  /** A copy of the elements. */
  toArray(): number[] {
    return Array.from(this.#data);
  }

  toJSON(): number[] {
    return this.toArray();
  }

  /** The MQL literal, such as `tensor([1.0, 0.0], FLOAT32)`. */
  toString(): string {
    return formatTensor(this.#data, false);
  }

  /** @internal The literal, shortened for long tensors. */
  _summary(): string {
    return formatTensor(this.#data, true);
  }

  [Symbol.iterator](): IterableIterator<number> {
    return this.toTypedArray().values();
  }

  /** Text for `console.log` in Node.js. */
  [Symbol.for("nodejs.util.inspect.custom")](): string {
    return this._summary().replace("tensor", "Tensor");
  }
}

/** A node in a result. Can be passed back as a parameter, as in `RETURN PROPERTIES($node)`. */
export class GraphNode {
  // Only for the compiler: without it, a node would also be accepted as an edge.
  declare private readonly _kind: "node";
  /** Identifies the node inside its database. */
  readonly id: number;
  /** Name of the node in MQL: bytes for a hex name, text otherwise (`_n5` if it is anonymous). */
  readonly name: string | Uint8Array;

  constructor(id: number, name: string | Uint8Array) {
    this.id = id;
    this.name = name;
  }

  /** The name as text. */
  toString(): string {
    return typeof this.name === "string" ? this.name : formatHexBytes(this.name);
  }
}

/** An edge in a result. Can be passed back as a parameter, as in `RETURN LABELS($edge)`. */
export class GraphEdge {
  declare private readonly _kind: "edge";
  /** Identifies the edge inside its database. */
  readonly id: number;
  /** Canonical graph name when served from a named graph or workspace (`undefined` for anonymous local DBs). */
  readonly graph?: string;
  private readonly _qualifyDisplay: boolean;

  constructor(id: number, graph?: string, qualifyDisplay?: boolean) {
    this.id = id;
    if (graph !== undefined) {
      this.graph = graph;
    }
    this._qualifyDisplay = qualifyDisplay ?? graph !== undefined;
  }

  /** The identifier of the edge in MQL: `_e12` in single-graph queries, `_e12@finance` in multi-graph queries. */
  toString(): string {
    if (!this._qualifyDisplay || this.graph === undefined) return `_e${this.id}`;
    if (/^[A-Za-z_][A-Za-z0-9_-]*$/.test(this.graph)) {
      return `_e${this.id}@${this.graph}`;
    }
    const escaped = this.graph.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
    return `_e${this.id}@"${escaped}"`;
  }
}

/** One step of a path. `from` and `to` follow the edge, even if the path goes through it backwards. */
export interface GraphPathStep {
  readonly edge: GraphEdge;
  readonly label: string;
  readonly from: GraphNode;
  readonly to: GraphNode;
}

/** A path in a result: `steps[i]` joins `nodes[i]` and `nodes[i + 1]`. */
export class GraphPath {
  readonly nodes: readonly GraphNode[];
  readonly steps: readonly GraphPathStep[];
  /** Canonical graph name in multi-graph queries (`undefined` for single-graph queries). */
  readonly graph?: string;

  constructor(nodes: readonly GraphNode[], steps: readonly GraphPathStep[], graph?: string) {
    this.nodes = nodes;
    this.steps = steps;
    if (graph !== undefined) {
      this.graph = graph;
    }
  }

  get start(): GraphNode {
    return this.nodes[0]!;
  }

  get end(): GraphNode {
    return this.nodes[this.nodes.length - 1]!;
  }

  /** Number of edges. */
  get length(): number {
    return this.steps.length;
  }

  /** Text such as `(a)-[:KNOWS]->(b)<-[:LIKES]-(c)`. */
  toString(): string {
    let out = `(${this.start})`;
    this.steps.forEach(({ label, from }, i) => {
      const next = this.nodes[i + 1]!;
      out += from.id === this.nodes[i]!.id ? `-[:${label}]->(${next})` : `<-[:${label}]-(${next})`;
    });
    return out;
  }
}

function columnKey(col: string, stripPrefix: boolean): string {
  return stripPrefix && col.startsWith("?") ? col.slice(1) : col;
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
  if (val instanceof Tensor) return val._summary();
  if (val instanceof GraphNode || val instanceof GraphEdge || val instanceof GraphPath) {
    return val.toString();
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
      throw new TucoError("ERR_TUCODB_PARAMETER", "Row index out of range");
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
      throw new TucoError("ERR_TUCODB_PARAMETER", `Unknown column '${name}'`);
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
      throw new TucoError("ERR_TUCODB_PARAMETER", "QueryResult index out of range");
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
