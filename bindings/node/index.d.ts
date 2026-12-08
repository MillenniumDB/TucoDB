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

export interface OpenOptions {
  /** Open the database in read-only mode (acquires a shared OS lock when `lockFile` is enabled). */
  readOnly?: boolean;
  /** Size of the in-memory page buffer pool in megabytes (default: 64). */
  bufferPoolMb?: number;
  /** Acquire an OS-level file lock to prevent concurrent writers across processes (default: true). */
  lockFile?: boolean;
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

export declare class Database implements Disposable {
  static open(path: string, options?: OpenOptions): Database;

  readonly path: string;
  readonly readOnly: boolean;
  readonly isClosed: boolean;

  /** Synchronously execute an MQL read query with optional `$param` bindings. */
  query(mql: string, params?: Params): QueryResult;
  /** Asynchronously execute an MQL read query on libuv's worker thread pool. */
  queryAsync(mql: string, params?: Params): Promise<QueryResult>;
  /** Close the database handle and immediately release its OS file lock. */
  close(): void;

  [Symbol.dispose](): void;
}

/** Open an existing graph database folder (containing `graph.db`) or `.db` file. */
export declare function open(path: string, options?: OpenOptions): Database;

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

/** Asynchronously stream a Quad Model (`.qm`) graph from `stdin` into `outputPath` on libuv's worker pool. */
export declare function importStdinAsync(
  outputPath: string,
  options?: ImportOptions
): Promise<ImportSummary>;

/** Validate and create a 32-bit float tensor (`Float32Array`) for `$param` bindings. */
export declare function tensorF32(values: number[]): Float32Array;

/** Validate and create a 64-bit float tensor (`Float64Array`) for `$param` bindings. */
export declare function tensorF64(values: number[]): Float64Array;
