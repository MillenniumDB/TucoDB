export type QueryValue =
  | null
  | boolean
  | number
  | bigint
  | string
  | Date
  | Uint8Array
  | Tensor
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
  | ParamValue[]
  | { [key: string]: ParamValue };

export type Params = Record<string, ParamValue>;

/** Datatype names of `Tensor`, the same as in MQL (there, and here at runtime, in any case). */
export type TensorDType = "FLOAT32" | "F32" | "FLOAT64" | "F64" | "DOUBLE";

/** A tensor: a vector of `FLOAT32` or `FLOAT64` numbers, as a parameter or in a result. */
export declare class Tensor implements Iterable<number> {
  /** Numbers, stored as `dtype` (default: `FLOAT32`). */
  constructor(values: readonly number[], dtype?: TensorDType);
  /** An array that already has a datatype, which is kept. */
  constructor(values: Float32Array | Float64Array | Tensor);
  readonly dtype: "FLOAT32" | "FLOAT64";
  /** Number of elements. */
  readonly dim: number;
  /** A copy of the elements: a `Float32Array` for `FLOAT32`, a `Float64Array` for `FLOAT64`. */
  toTypedArray(): Float32Array | Float64Array;
  /** A copy of the elements. */
  toArray(): number[];
  toJSON(): number[];
  /** The MQL literal, such as `tensor([1.0, 0.0], FLOAT32)`. */
  toString(): string;
  [Symbol.iterator](): IterableIterator<number>;
}

export interface OpenOptions {
  /** Open the database in read-only mode (acquires a shared OS lock when `lockFile` is enabled). */
  readOnly?: boolean;
  /** Size of the in-memory page buffer pool in megabytes (default: 64). */
  bufferPoolMb?: number;
  /** Acquire an OS-level file lock to prevent concurrent writers across processes (default: true). */
  lockFile?: boolean;
}

export interface CreateOptions {
  /** Size of the in-memory page buffer pool in megabytes (default: 64). */
  bufferPoolMb?: number;
  /** Acquire an OS-level file lock to prevent concurrent writers across processes (default: true). */
  lockFile?: boolean;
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
  /** Reusable cooperative `CancelToken` to cancel execution from JS or another handler. */
  cancelToken?: CancelToken;
}

export declare class CancelToken {
  constructor();
  readonly isCancelled: boolean;
  cancel(): void;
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

export interface ImportOptions {
  /** Optional directory for temporary external-sort spillover files. */
  tempDir?: string;
  /** Memory threshold in tuples before spilling to disk (default: 2_000_000). */
  memLimitTuples?: number;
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

export interface ToObjectOptions {
  /** Strip leading `?` prefixes from variable column names (default: true). */
  stripPrefix?: boolean;
}

export declare class Row implements Iterable<QueryValue> {
  readonly columns: string[];
  readonly length: number;

  /** Access a cell by 0-based (or negative) column index. */
  at(index: number): QueryValue;
  /** Access a cell by column name (with or without leading `?`). */
  get(name: string): QueryValue;
  /** Return all cell values in projection order. */
  values(): QueryValue[];
  /** Convert this row into a plain object. */
  toObject(options?: ToObjectOptions): Record<string, QueryValue>;
  toString(): string;

  [Symbol.iterator](): IterableIterator<QueryValue>;
}

export declare class QueryResult implements Iterable<Row> {
  readonly columns: string[];
  readonly length: number;

  /** Return the row at `index` (supports negative indexing). */
  at(index: number): Row;
  /** Return all rows as an array of `Row` handles. */
  rows(): Row[];
  /** Convert all rows into an array of plain objects. */
  toObjects(options?: ToObjectOptions): Record<string, QueryValue>[];
  /** Format the result set as an ASCII table. */
  toString(): string;

  [Symbol.iterator](): IterableIterator<Row>;
}

export declare class RowStream implements Iterable<Row>, AsyncIterable<Row>, Disposable {
  readonly columns: string[];
  readonly isClosed: boolean;
  readonly isCancelled: boolean;

  /** Synchronously pull the next row, or `null` when exhausted. */
  next(): Row | null;
  /** Synchronously pull up to `size` rows (default: 1024). */
  nextBatch(size?: number): Row[];
  /** Synchronously pull up to `size` rows encoded as a TIPC binary buffer, or `null` when exhausted. */
  nextBatchIpc(size?: number): Uint8Array | null;
  /** Asynchronously pull the next row on libuv's worker pool, or `null` when exhausted. */
  nextAsync(): Promise<Row | null>;
  /** Asynchronously pull up to `size` rows (default: 1024) on libuv's worker pool. */
  nextBatchAsync(size?: number): Promise<Row[]>;
  /** Asynchronously pull up to `size` rows as a TIPC binary buffer on libuv's worker pool, or `null` when exhausted. */
  nextBatchIpcAsync(size?: number): Promise<Uint8Array | null>;
  /** Synchronously collect all remaining rows into a materialized `QueryResult`. */
  collect(): QueryResult;
  /** Asynchronously collect all remaining rows into a materialized `QueryResult`. */
  collectAsync(): Promise<QueryResult>;
  /** Signal cooperative cancellation (safe even while an async pull is in flight). */
  cancel(): void;
  /** Close the stream and immediately release underlying resources and any AbortSignal listener. */
  close(): void;

  [Symbol.iterator](): IterableIterator<Row>;
  [Symbol.asyncIterator](): AsyncIterableIterator<Row>;
  [Symbol.dispose](): void;
}

export declare class WriteTransaction implements Disposable {
  readonly isActive: boolean;

  /** Execute an MQL update statement inside this transaction without committing yet. */
  execute(mql: string, params?: Params): MutationSummary;
  /** Execute an MQL read query inside this open transaction (supports read-your-own-writes). */
  query(mql: string, params?: Params): QueryResult;
  /** Atomically commit all mutations performed in this transaction to disk. */
  commit(): void;
  /** Explicitly roll back all mutations performed in this transaction. */
  rollback(): void;

  [Symbol.dispose](): void;
}

export declare class Database implements Disposable {
  static open(path: string, options?: OpenOptions): Database;
  static create(path: string, options?: CreateOptions): Database;
  static openOrCreate(path: string, options?: CreateOptions): Database;

  readonly path: string;
  readonly readOnly: boolean;
  readonly isClosed: boolean;

  /** Synchronously execute an MQL read query with optional `$param` bindings and timeout/cancellation. */
  query(mql: string, params?: Params, options?: QueryOptions): QueryResult;
  /** Asynchronously execute an MQL read query on libuv's worker thread pool. */
  queryAsync(mql: string, params?: Params, options?: QueryOptions): Promise<QueryResult>;
  /** Synchronously execute a read query and return raw TIPC columnar binary bytes (`Uint8Array` / `Buffer`). */
  queryIpc(mql: string, params?: Params, options?: IpcQueryOptions): Uint8Array;
  /** Asynchronously execute a read query on libuv's worker pool and return raw TIPC bytes (`Uint8Array` / `Buffer`). */
  queryIpcAsync(mql: string, params?: Params, options?: IpcQueryOptions): Promise<Uint8Array>;
  /** Synchronously execute a read query via TIPC and return zero-copy columnar views (`IpcResult`). */
  queryColumnar(mql: string, params?: Params, options?: IpcQueryOptions): IpcResult;
  /** Asynchronously execute a read query via TIPC and return zero-copy columnar views (`IpcResult`). */
  queryColumnarAsync(mql: string, params?: Params, options?: IpcQueryOptions): Promise<IpcResult>;
  /** Lazily stream columnar `ColumnarBatch`es via TIPC on libuv's worker pool (`for await..of`). */
  queryIpcStream(mql: string, params?: Params, options?: IpcQueryOptions): AsyncGenerator<ColumnarBatch>;
  /** Open a lazy, cancellable `RowStream` iterator (supports `for..of` and `for await..of`). */
  queryStream(mql: string, params?: Params, options?: QueryOptions): RowStream;
  /** Synchronously execute an MQL update statement inside an auto-committed write transaction. */
  execute(mql: string, params?: Params, options?: QueryOptions): MutationSummary;
  /** Asynchronously execute an MQL update statement on libuv's worker thread pool. */
  executeAsync(mql: string, params?: Params, options?: QueryOptions): Promise<MutationSummary>;
  /** Begin an explicit ACID write transaction. */
  beginWrite(): WriteTransaction;
  /**
   * Run `fn` inside an ACID write transaction that auto-commits on return/resolve and
   * auto-rolls back if `fn` throws or rejects.
   */
  transaction<T>(fn: (tx: WriteTransaction) => T): T;
  /** Persist catalog statistics/metadata and flush all dirty buffer pages to disk. */
  flush(): void;
  /** Return a snapshot of catalog statistics (node/edge/property/index/page counts). */
  stats(): DatabaseStats;
  /**
   * Check the on-disk structure of the database (B+Trees, paired trees, stats, page ownership,
   * free list, search indexes, and tensor extents). Returns an array of problems (empty when intact).
   */
  checkIntegrity(): string[];
  /** Generate an `EXPLAIN` or `EXPLAIN ANALYZE` report for an MQL query. */
  explain(mql: string, params?: Params, options?: ExplainOptions): ExplainReport;
  /** Asynchronously generate an `EXPLAIN` or `EXPLAIN ANALYZE` report on libuv's worker pool. */
  explainAsync(mql: string, params?: Params, options?: ExplainOptions): Promise<ExplainReport>;
  /** Close the database handle and immediately release its OS file lock. */
  close(): void;

  [Symbol.dispose](): void;
}

/** Open an existing single-file database (any filename; magic number verified). */
export declare function open(path: string, options?: OpenOptions): Database;

/** Create and initialize a brand-new empty graph database folder or `.db` file. */
export declare function create(path: string, options?: CreateOptions): Database;

/** Open an existing graph database at `path`, or create a new empty one if it does not exist. */
export declare function openOrCreate(path: string, options?: CreateOptions): Database;

/** Synchronously bulk-import a Quad Model (`.qm`) file into `outputPath` (pass `"-"` to read from `stdin`). */
export declare function importFile(
  inputPath: string,
  outputPath: string,
  options?: ImportOptions
): ImportSummary;

/** Asynchronously bulk-import a Quad Model (`.qm`) file into `outputPath` on libuv's worker pool. */
export declare function importFileAsync(
  inputPath: string,
  outputPath: string,
  options?: ImportOptions
): Promise<ImportSummary>;

/** Synchronously stream a Quad Model (`.qm`) graph from `stdin` into `outputPath` in 4 MB chunks. */
export declare function importStdin(
  outputPath: string,
  options?: ImportOptions
): ImportSummary;

/** Asynchronously stream a Quad Model (`.qm`, `.qm.bz2`, or `.qm.gz`) graph from `stdin` into `outputPath` on libuv's worker pool. */
export declare function importStdinAsync(
  outputPath: string,
  options?: ImportOptions
): Promise<ImportSummary>;

export interface ServerOptions {
  /** Bind address (default: `"127.0.0.1"`). */
  host?: string;
  /** Bind port (default: `7687`, `0` = ephemeral). */
  port?: number;
  /** Open database(s) in read-only mode. */
  readOnly?: boolean;
  /** Create the database file if missing (single-graph path mode). */
  createIfMissing?: boolean;
  /** Page buffer pool size per database in MB (default: `64`). */
  bufferPoolMb?: number;
  /** Bootstrap admin bearer token. */
  adminToken?: string;
  /** Allow binding to a non-loopback address without auth enabled. */
  allowUnauthenticated?: boolean;
  /** Default per-request query timeout in ms. */
  timeoutMs?: number;
  /** Maximum per-request query timeout in ms. */
  maxTimeoutMs?: number;
  /** Maximum concurrent query/mutation workers. */
  maxConcurrent?: number;
  /** Maximum upload size in MB for `.qm`/snapshot imports (default: 1024; `0` = unlimited). */
  maxUploadMb?: number;
  /** Allowed CORS origins (use `["*"]` for any origin). */
  corsOrigins?: string[];
  /** Run in multi-graph + namespace mode backed by this directory. */
  dataDir?: string;
  /** Serve the embedded Admin UI at `/ui/`. */
  ui?: boolean;
}

export interface UiOptions extends ServerOptions {
  /** Automatically open the Admin UI URL in the default browser (default: `true`). */
  openBrowser?: boolean;
}

/** A running embedded TucoDB HTTP server (optionally serving the Admin UI at `/ui/`). */
export declare class Server implements Disposable {
  constructor(pathOrDb?: string | Database | null, options?: ServerOptions);

  readonly url: string;
  readonly uiUrl: string | null;
  readonly uiEnabled: boolean;
  readonly host: string;
  readonly port: number;
  readonly readOnly: boolean;
  readonly isRunning: boolean;

  /** Gracefully shut down the server and release database handles / OS file locks. Idempotent. */
  stop(): void;
  /** Alias for `stop()`. */
  close(): void;

  [Symbol.dispose](): void;
}

/** Start an embedded TucoDB HTTP server and return its `Server` handle. */
export declare function serve(
  pathOrDb?: string | Database | null,
  options?: ServerOptions
): Server;

/** Start an embedded TucoDB server with Admin UI enabled at `/ui/` (optionally opening the browser). */
export declare function ui(options: UiOptions): Server;
export declare function ui(pathOrDb?: string | Database | null, options?: UiOptions): Server;

// --- Columnar IPC (TIPC) protocol ---

export interface IpcQueryOptions extends QueryOptions {
  /** Maximum rows per `RecordBatch` frame (default: `4096`). */
  batchSize?: number;
}

export declare const IPC_MIME_TYPE: "application/vnd.tucodb.ipc";
export declare const IPC_VERSION: 1;

export declare const ColumnEncoding: {
  readonly Null: 0;
  readonly Bool: 1;
  readonly Int64: 2;
  readonly Float64: 3;
  readonly Decimal: 4;
  readonly DateTime: 5;
  readonly Utf8: 6;
  readonly Label: 7;
  readonly Key: 8;
  readonly Edge: 9;
  readonly Node: 10;
  readonly FixedTensorF32: 11;
  readonly FixedTensorF64: 12;
  readonly Mixed: 13;
};

export type ColumnEncoding = (typeof ColumnEncoding)[keyof typeof ColumnEncoding];

export declare class ColumnView implements Iterable<QueryValue> {
  readonly name: string;
  readonly encoding: ColumnEncoding;
  readonly length: number;
  readonly nullCount: number;
  readonly dim: number | null;
  readonly validity: Uint8Array | null;

  isValid(index: number): boolean;
  isNull(index: number): boolean;
  asInt64(): BigInt64Array | null;
  asFloat64(): Float64Array | null;
  asFloat32(): Float32Array | null;
  asUint64(): BigUint64Array | null;
  asBoolBitmap(): Uint8Array | null;
  graphAt(index: number): string | null;
  get(index: number): QueryValue;
  toArray(): QueryValue[];
  [Symbol.iterator](): IterableIterator<QueryValue>;
}

export declare class ColumnarBatch {
  readonly columns: readonly string[];
  readonly numRows: number;
  readonly numCols: number;
  readonly columnViews: readonly ColumnView[];

  column(nameOrIndex: string | number): ColumnView;
  toRows(): QueryValue[][];
  toObjects(options?: ToObjectOptions): Record<string, QueryValue>[];
  toColumns(options?: ToObjectOptions): Record<string, QueryValue[]>;
}

export declare class IpcResult implements Iterable<ColumnarBatch> {
  readonly columns: readonly string[];
  readonly batches: readonly ColumnarBatch[];
  readonly totalRows: number;
  readonly elapsedMs: number;
  readonly length: number;

  toRows(): QueryValue[][];
  toObjects(options?: ToObjectOptions): Record<string, QueryValue>[];
  toColumns(options?: ToObjectOptions): Record<string, QueryValue[]>;
  [Symbol.iterator](): IterableIterator<ColumnarBatch>;
}

export type IpcFrame =
  | { type: "schema"; columns: string[] }
  | { type: "batch"; batch: ColumnarBatch }
  | { type: "eos"; totalRows: number; elapsedMs: number }
  | { type: "error"; code: string; message: string };

export declare class IpcStreamDecoder {
  readonly columns: readonly string[];
  readonly isMultiGraph: boolean;
  push(chunk: Uint8Array): IpcFrame[];
  finish(): void;
}

export declare function decodeIpcStream(bytes: Uint8Array): IpcResult;

export declare class Workspace {
  constructor();
  attach(name: string, db: Database): void;
  detach(name: string): boolean;
  setDefault(name: string): void;
  graphNames(): string[];
  query(mql: string, params?: Params, cancelToken?: CancelToken): QueryResult;
  queryIpc(mql: string, params?: Params, batchSize?: number, cancelToken?: CancelToken): Buffer;
  execute(mql: string, params?: Params, cancelToken?: CancelToken): MutationSummary;
  explain(
    mql: string,
    params?: Params,
    options?: ExplainOptions,
    cancelToken?: CancelToken,
  ): ExplainReport;
}
