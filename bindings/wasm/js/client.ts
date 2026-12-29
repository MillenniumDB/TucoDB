import type {
  CreateOptions,
  DatabaseStats,
  ExplainOptions,
  ExplainReport,
  GraphBundle,
  GraphFileMap,
  GraphFilesInput,
  ExportProgress,
  ImportProgress,
  ImportQmOptions,
  ImportSummary,
  MutationSummary,
  OpenFileOptions,
  OpenOptions,
  Params,
  QueryOptions,
  QueryValue,
  StatementResult,
  StorageMode,
  StreamOptions,
} from "./types.js";
import { TucoError, QueryResult, Row } from "./types.js";
import { decodeIpcStream, type ColumnarBatch, type IpcResult } from "./ipc.js";
import {
  onPortError,
  onPortMessage,
  toWire,
  type MessagePortLike,
  type WorkerRequest,
  type WorkerRequestBody,
  type WorkerResponse,
  type WorkerResponsePayload,
} from "./protocol.js";

const DEFAULT_STREAM_BATCH_SIZE = 512;
/** Rows per message when a whole result is loaded: between messages, `streamCancel` gets through. */
const COLLECT_BATCH_SIZE = 8192;

export interface ClientOptions {
  /**
   * Custom Worker or `MessagePort` already hosting `attachWorkerHost(...)`.
   * Useful for custom bundler Worker imports (e.g., Vite `new MyWorker()`) or Node tests.
   */
  worker?: MessagePortLike;
  /** Override URL of the Dedicated Worker script (default: `new URL("./worker.js", import.meta.url)`). */
  workerUrl?: string | URL;
  /** Override URL of the `.wasm` binary (default: resolved relative to `tucodb_wasm.js`). */
  wasmUrl?: string | URL;
  /** OPFS directory name for the `FileSystemSyncAccessHandle` pool (default: `"tucodb"`). */
  opfsPoolDir?: string;
  /** Initial number of pre-opened OPFS sync handles (default: `16`). */
  opfsPoolCapacity?: number;
  /** Disable `SharedArrayBuffer` mid-query cancellation flags even when `crossOriginIsolated` is true. */
  disableSharedArrayBuffer?: boolean;
}

type PendingCall = {
  resolve: (res: WorkerResponsePayload) => void;
  reject: (err: Error) => void;
  onProgress?: (progress: ImportProgress | ExportProgress) => void;
};

/** Each request only gets the progress of its own kind. */
type ProgressListener = ((progress: ImportProgress | ExportProgress) => void) | undefined;

type CleanupTarget =
  | { kind: "db"; dbId: number }
  | { kind: "stream"; streamId: number }
  | { kind: "tx"; txId: number };

interface CancelControl {
  cancelFlag?: Int32Array;
  isTimedOut: () => boolean;
  isCancelled: () => boolean;
  triggerCancel: () => void;
  cleanup: () => void;
}

function createCancelControl(
  options: QueryOptions | undefined,
  useSab: boolean,
  onCancel?: (timedOut: boolean) => void,
): CancelControl {
  let timedOut = false;
  let cancelled = false;

  const timeoutMs = options?.timeoutMs;
  if (timeoutMs !== undefined) {
    if (typeof timeoutMs !== "number" || !Number.isFinite(timeoutMs) || timeoutMs < 0) {
      throw new TucoError(
        "ERR_TUCODB_PARAMETER",
        "timeoutMs must be a finite non-negative number",
      );
    }
  }

  const cancelFlag =
    useSab && typeof SharedArrayBuffer !== "undefined" && typeof Atomics !== "undefined"
      ? new Int32Array(new SharedArrayBuffer(4))
      : undefined;

  const trigger = (isTimeout: boolean) => {
    if (isTimeout) timedOut = true;
    if (cancelled) return;
    cancelled = true;
    if (cancelFlag) {
      Atomics.store(cancelFlag, 0, 1);
    }
    onCancel?.(isTimeout);
  };

  if (timeoutMs === 0) {
    trigger(true);
    throw new TucoError("ERR_TUCODB_TIMEOUT", "Query timed out");
  }
  if (options?.signal?.aborted || options?.cancelToken?.isCancelled) {
    trigger(false);
    throw new TucoError("ERR_TUCODB_INTERRUPTED", "Query execution interrupted");
  }

  let timer: ReturnType<typeof setTimeout> | undefined;
  if (timeoutMs !== undefined) {
    timer = setTimeout(() => trigger(true), timeoutMs);
  }

  const onSignalAbort = () => trigger(false);
  if (options?.signal) {
    options.signal.addEventListener("abort", onSignalAbort, { once: true });
  }

  const unsubToken = options?.cancelToken ? options.cancelToken._subscribe(() => trigger(false)) : undefined;

  return {
    cancelFlag,
    isTimedOut: () => timedOut,
    isCancelled: () => cancelled,
    triggerCancel: () => trigger(false),
    cleanup: () => {
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
      if (options?.signal && typeof options.signal.removeEventListener === "function") {
        options.signal.removeEventListener("abort", onSignalAbort);
      }
      unsubToken?.();
    },
  };
}

function remapCancelError(err: unknown, ctrl: CancelControl): Error {
  if (err instanceof TucoError) {
    if (err.code === "ERR_TUCODB_INTERRUPTED" && ctrl.isTimedOut()) {
      return new TucoError("ERR_TUCODB_TIMEOUT", "Query timed out");
    }
    return err;
  }
  if (err instanceof Error) return err;
  return new TucoError("ERR_TUCODB", String(err));
}

function normalizeGraphFiles(input: GraphFilesInput): GraphFileMap {
  const isFileListOrArray =
    Array.isArray(input) ||
    (typeof input === "object" &&
      input !== null &&
      (Symbol.iterator in input || typeof (input as ArrayLike<File>).length === "number"));

  if (!isFileListOrArray) {
    const map = input as GraphFileMap;
    if (Object.keys(map).length === 0) {
      throw new TucoError("ERR_TUCODB_IO", "openFromFiles requires at least graph.db");
    }
    return map;
  }

  const files = Array.from(input as ArrayLike<File>);
  const out: GraphFileMap = {};
  let fallbackDb: File | null = null;

  for (const file of files) {
    // When coming from <input type="file" webkitdirectory>, ignore files in nested subfolders
    // (webkitRelativePath has "folder/file" for direct children, more slashes for deeper entries).
    const rel = (file as File & { webkitRelativePath?: string }).webkitRelativePath;
    if (rel && rel.split("/").length > 2) {
      continue;
    }
    const name = file.name;
    if (name === "graph.db") {
      out[name] = file;
    } else if (name.endsWith(".db") && !fallbackDb) {
      fallbackDb = file;
    }
  }

  if (!out["graph.db"] && fallbackDb) {
    out["graph.db"] = fallbackDb;
  }
  if (!out["graph.db"]) {
    throw new TucoError(
      "ERR_TUCODB_IO",
      "No graph.db file found in the selected folder/files",
    );
  }
  return out;
}

/**
 * Main-thread RPC client owning a Dedicated Web Worker running TucoDB WASM.
 *
 * All operations execute off the browser main thread so UI rendering and input remain responsive.
 */
export class TucoClient implements AsyncDisposable {
  readonly #port: MessagePortLike;
  readonly #ownsPort: boolean;
  readonly #pending = new Map<number, PendingCall>();
  readonly #detachMsg: () => void;
  readonly #detachErr: () => void;
  readonly #finalizer: FinalizationRegistry<CleanupTarget> | null;
  #nextReqId = 1;
  #closed = false;
  #sabSupported = false;
  #opfsSupported = false;

  private constructor(port: MessagePortLike, ownsPort: boolean) {
    this.#port = port;
    this.#ownsPort = ownsPort;

    this.#detachMsg = onPortMessage(port, (raw) => {
      if (!raw || typeof raw !== "object" || typeof (raw as WorkerResponse).id !== "number") {
        return;
      }
      const msg = raw as WorkerResponse;
      const call = this.#pending.get(msg.id);
      if (!call) return;
      if ("progress" in msg) {
        call.onProgress?.(msg.progress);
        return;
      }
      this.#pending.delete(msg.id);
      if (msg.ok) {
        call.resolve(msg.result);
      } else {
        call.reject(new TucoError(msg.error.code, msg.error.message));
      }
    });

    this.#detachErr = onPortError(port, (ev) => {
      const msg =
        ev && typeof ev === "object" && "message" in ev && typeof ev.message === "string"
          ? ev.message
          : String(ev);
      this.#rejectAll(new TucoError("ERR_TUCODB_IO", `Worker error: ${msg}`));
    });

    this.#finalizer =
      typeof FinalizationRegistry !== "undefined"
        ? new FinalizationRegistry<CleanupTarget>((target) => {
            if (this.#closed) return;
            if (target.kind === "db") {
              this.#fireAndForget({ op: "closeDb", dbId: target.dbId });
            } else if (target.kind === "stream") {
              this.#fireAndForget({ op: "streamClose", streamId: target.streamId });
            } else if (target.kind === "tx") {
              this.#fireAndForget({ op: "txRollback", txId: target.txId });
            }
          })
        : null;
  }

  /** Spawns (or attaches to) a Dedicated Web Worker and initializes TucoDB WASM inside it. */
  static async create(options: ClientOptions = {}): Promise<TucoClient> {
    let port: MessagePortLike;
    let ownsPort = false;
    if (options.worker) {
      port = options.worker;
    } else {
      if (typeof Worker === "undefined") {
        throw new TucoError(
          "ERR_TUCODB_IO",
          "Global Web Worker API is unavailable in this runtime. Pass `options.worker` or import `@tucodb/wasm/worker` for direct synchronous usage.",
        );
      }
      // Bundlers only find the Worker file if `new URL(...)` is written inside `new Worker(...)`.
      const worker = options.workerUrl
        ? new Worker(options.workerUrl, { type: "module" })
        : new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
      port = worker as unknown as MessagePortLike;
      ownsPort = true;
    }

    const client = new TucoClient(port, ownsPort);
    try {
      const initRes = await client._call({
        op: "init",
        wasmUrl: options.wasmUrl ? String(options.wasmUrl) : undefined,
        opfsPoolDir: options.opfsPoolDir,
        opfsPoolCapacity: options.opfsPoolCapacity,
      });
      if (initRes.op === "init") {
        const localSab =
          typeof SharedArrayBuffer !== "undefined" && typeof Atomics !== "undefined";
        client.#sabSupported =
          !options.disableSharedArrayBuffer && localSab && initRes.sabSupported;
        client.#opfsSupported = initRes.opfsSupported;
      }
      return client;
    } catch (err) {
      await client.close();
      throw err;
    }
  }

  /** Whether mid-query `SharedArrayBuffer` cancellation is active for this client. */
  get sabSupported(): boolean {
    return this.#sabSupported;
  }

  /** Whether persistent OPFS `FileSystemSyncAccessHandle` storage is available in the Worker. */
  get opfsSupported(): boolean {
    return this.#opfsSupported;
  }

  get isClosed(): boolean {
    return this.#closed;
  }

  /** @internal */
  _registerCleanup(obj: object, target: CleanupTarget, token: object): void {
    this.#finalizer?.register(obj, target, token);
  }

  /** @internal */
  _unregisterCleanup(token: object): void {
    this.#finalizer?.unregister(token);
  }

  /** @internal */
  _call(
    reqWithoutId: WorkerRequestBody,
    transfer?: Transferable[],
    onProgress?: (progress: ImportProgress | ExportProgress) => void,
  ): Promise<WorkerResponsePayload> {
    if (this.#closed) {
      return Promise.reject(new TucoError("ERR_TUCODB_IO", "TucoClient is closed"));
    }
    const id = this.#nextReqId++;
    return new Promise<WorkerResponsePayload>((resolve, reject) => {
      this.#pending.set(id, {
        resolve,
        reject,
        onProgress,
      });
      try {
        const req = { ...reqWithoutId, id } as WorkerRequest;
        if ("params" in req && req.params) req.params = toWire(req.params) as Params;
        this.#port.postMessage(req, transfer);
      } catch (err) {
        this.#pending.delete(id);
        reject(
          err instanceof Error ? err : new TucoError("ERR_TUCODB_IO", String(err)),
        );
      }
    });
  }

  /** @internal */
  _terminateForTimeout(): void {
    this.#closed = true;
    this.#detachMsg();
    this.#detachErr();
    this.#rejectAll(new TucoError("ERR_TUCODB_TIMEOUT", "Query timed out (worker terminated)"));
    if (this.#ownsPort) {
      void this.#port.terminate?.();
    }
  }

  #fireAndForget(reqWithoutId: WorkerRequestBody): void {
    if (this.#closed) return;
    const id = this.#nextReqId++;
    try {
      this.#port.postMessage({ ...reqWithoutId, id });
    } catch {
      // Ignore cleanup failures after port shutdown.
    }
  }

  #rejectAll(err: Error): void {
    for (const call of this.#pending.values()) {
      call.reject(err);
    }
    this.#pending.clear();
  }

  /** Open an existing database at `path` inside the Worker's OPFS or Memory VFS. */
  async open(path: string, options?: OpenOptions): Promise<Database> {
    const res = await this._call({ op: "open", mode: "open", path, options });
    if (res.op !== "open") throw new TucoError("ERR_TUCODB_IO", "Unexpected open response");
    return new Database(this, res.dbId, res.path, res.readOnly, res.storage);
  }

  /** Create and initialize a new empty database at `path`. */
  async create(path: string, options?: CreateOptions): Promise<Database> {
    const res = await this._call({ op: "open", mode: "create", path, options });
    if (res.op !== "open") throw new TucoError("ERR_TUCODB_IO", "Unexpected create response");
    return new Database(this, res.dbId, res.path, res.readOnly, res.storage);
  }

  /** Open an existing database at `path`, or create a new empty one if missing. */
  async openOrCreate(path: string, options?: CreateOptions): Promise<Database> {
    const res = await this._call({ op: "open", mode: "openOrCreate", path, options });
    if (res.op !== "open") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected openOrCreate response");
    }
    return new Database(this, res.dbId, res.path, res.readOnly, res.storage);
  }

  /** Load a single-file `graph.db` byte buffer (e.g., from `fetch()`) and open it. */
  async openFromBytes(
    path: string,
    bytes: Uint8Array,
    options?: OpenOptions,
  ): Promise<Database> {
    const res = await this._call({ op: "openFromBytes", path, bytes, options });
    if (res.op !== "open") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected openFromBytes response");
    }
    return new Database(this, res.dbId, res.path, res.readOnly, res.storage);
  }

  /**
   * Open a browser `File` or `Blob` (including multi-gigabyte `graph.db` files).
   *
   * Defaults to `"blob"` (instant zero-copy open via `FileReaderSync` + 4 KB Copy-On-Write
   * overlay, or strict read-only with `readOnly: true`). Pass `storage: "opfs"` to copy the file
   * into persistent OPFS storage so it survives page reloads.
   */
  async openFromFile(path: string, file: Blob, options?: OpenFileOptions): Promise<Database> {
    const res = await this._call({ op: "openFromFile", path, file, options });
    if (res.op !== "open") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected openFromFile response");
    }
    return new Database(this, res.dbId, res.path, res.readOnly, res.storage);
  }

  /**
   * Open a database folder (`graph.db`, which holds every tensor too)
   * from a `{ [name]: Blob }` map, browser `FileList` (e.g. `<input webkitdirectory>`),
   * or `File[]`.
   *
   * Defaults to `"blob"` (instant zero-copy open via `FileReaderSync` + 4 KB CoW overlay, or
   * strict read-only with `readOnly: true`). Pass `{ storage: "opfs" }` to copy all files into
   * persistent OPFS storage.
   */
  async openFromFiles(
    path: string,
    files: GraphFilesInput,
    options?: OpenFileOptions,
  ): Promise<Database> {
    const fileMap = normalizeGraphFiles(files);
    const res = await this._call({ op: "openFromFiles", path, files: fileMap, options });
    if (res.op !== "open") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected openFromFiles response");
    }
    return new Database(this, res.dbId, res.path, res.readOnly, res.storage);
  }

  /** Load a database bundle (`graph.db`) and open it. */
  async openFromBundle(
    path: string,
    bundle: GraphBundle,
    options?: OpenOptions,
  ): Promise<Database> {
    const res = await this._call({ op: "openFromBundle", path, bundle, options });
    if (res.op !== "open") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected openFromBundle response");
    }
    return new Database(this, res.dbId, res.path, res.readOnly, res.storage);
  }

  /** Bulk-import Quad Model (`.qm`) data, as a string or a `File`/`Blob` (also compressed, read in pieces), directly into OPFS or Memory storage in the Worker. */
  async importQm(
    source: string | Blob,
    path: string,
    options?: ImportQmOptions,
  ): Promise<ImportSummary> {
    const { onProgress, ...rest } = options ?? {};
    const res = await this._call({ op: "importQm", source, path, options: rest }, undefined, onProgress as ProgressListener);
    if (res.op !== "importQm") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected importQm response");
    }
    return res.summary;
  }

  /** Bulk-import Quad Model (`.qm`) data, as a string or a `File`/`Blob` (also compressed, read in pieces), into `path` and immediately open the resulting database. */
  async importQmAndOpen(
    source: string | Blob,
    path: string,
    options?: ImportQmOptions,
  ): Promise<{ db: Database; summary: ImportSummary }> {
    const summary = await this.importQm(source, path, options);
    const db = await this.open(path, {
      storage: options?.storage,
      bufferPoolMb: options?.bufferPoolMb,
      lockFile: options?.lockFile,
    });
    return { db, summary };
  }

  /** Gracefully closes all databases, flushes OPFS handles, and terminates the owned Worker. */
  async close(): Promise<void> {
    if (this.#closed) return;
    try {
      await this._call({ op: "shutdown" });
    } catch {
      // Best-effort shutdown.
    } finally {
      this.#closed = true;
      this.#detachMsg();
      this.#detachErr();
      this.#rejectAll(new TucoError("ERR_TUCODB_IO", "TucoClient closed"));
      if (this.#ownsPort) {
        await this.#port.terminate?.();
      }
    }
  }

  async [Symbol.asyncDispose](): Promise<void> {
    await this.close();
  }
}

/**
 * Lazy, batched, cancellable async stream over MQL query results (`for await..of`).
 *
 * Pulls rows in chunks (`batchSize`, default 512) from the Worker to avoid per-row IPC overhead
 * while keeping the browser main thread completely responsive.
 */
export class AsyncRowStream implements AsyncIterable<Row>, AsyncDisposable {
  /** Tells it apart from the other results of `Database.run()`. */
  readonly kind = "rows";
  readonly #client: TucoClient;
  readonly #streamId: number;
  readonly #columns: readonly string[];
  readonly #batchSize: number;
  readonly #ctrl: CancelControl;
  readonly #cleanupToken = {};
  #buffer: QueryValue[][] = [];
  #cursor = 0;
  #done = false;
  #closed = false;

  /** @internal */
  constructor(
    client: TucoClient,
    streamId: number,
    columns: readonly string[],
    batchSize: number,
    ctrl: CancelControl,
  ) {
    this.#client = client;
    this.#streamId = streamId;
    this.#columns = columns;
    this.#batchSize = batchSize;
    this.#ctrl = ctrl;
    client._registerCleanup(this, { kind: "stream", streamId }, this.#cleanupToken);
  }

  get columns(): string[] {
    return [...this.#columns];
  }

  get isClosed(): boolean {
    return this.#closed;
  }

  get isCancelled(): boolean {
    return this.#ctrl.isCancelled();
  }

  async next(): Promise<Row | null> {
    if (this.#cursor < this.#buffer.length) {
      const vals = this.#buffer[this.#cursor++]!;
      return new Row(this.#columns, vals);
    }
    if (this.#done || this.#closed) {
      return null;
    }
    const batch = await this.nextBatch(this.#batchSize);
    if (batch.length === 0) return null;
    if (batch.length === 1) return batch[0]!;
    // Store remaining rows from this batch for subsequent `next()` calls.
    this.#buffer = batch.slice(1).map((r) => r.values());
    this.#cursor = 0;
    return batch[0]!;
  }

  async nextBatch(size: number = this.#batchSize): Promise<Row[]> {
    if (size < 1 || !Number.isInteger(size)) {
      throw new TucoError("ERR_TUCODB_PARAMETER", "Batch size must be a positive integer");
    }
    if (this.#closed) return [];
    const out: Row[] = [];
    while (this.#cursor < this.#buffer.length && out.length < size) {
      out.push(new Row(this.#columns, this.#buffer[this.#cursor++]!));
    }
    if (out.length === size || this.#done) {
      return out;
    }
    this.#buffer = [];
    this.#cursor = 0;
    try {
      const bytes = await this.nextBatchIpc(size - out.length);
      if (bytes !== null) {
        for (const vals of decodeIpcStream(bytes).toRows()) {
          out.push(new Row(this.#columns, vals));
        }
      }
      return out;
    } catch (err) {
      await this.close();
      throw err;
    }
  }

  /**
   * Pulls up to `size` rows encoded as a standalone TIPC binary buffer (`Uint8Array`),
   * transferred **zero-copy** from the Dedicated Web Worker, or `null` when exhausted.
   */
  async nextBatchIpc(size: number = this.#batchSize): Promise<Uint8Array | null> {
    if (size < 1 || !Number.isInteger(size)) {
      throw new TucoError("ERR_TUCODB_PARAMETER", "Batch size must be a positive integer");
    }
    if (this.#closed || this.#done) return null;
    try {
      const res = await this.#client._call({
        op: "streamNextBatchIpc",
        streamId: this.#streamId,
        batchSize: size,
      });
      if (res.op !== "streamNextBatchIpc") {
        throw new TucoError("ERR_TUCODB_IO", "Unexpected streamNextBatchIpc response");
      }
      if (res.done) {
        this.#markClosed();
      }
      return res.bytes;
    } catch (err) {
      this.#markClosed();
      throw remapCancelError(err, this.#ctrl);
    }
  }

  async collect(): Promise<QueryResult> {
    const rows = this.#buffer.slice(this.#cursor);
    this.#buffer = [];
    this.#cursor = 0;
    for (;;) {
      const bytes = await this.nextBatchIpc(COLLECT_BATCH_SIZE);
      if (bytes === null) break;
      for (const vals of decodeIpcStream(bytes).toRows()) rows.push(vals);
    }
    return new QueryResult(this.#columns, rows);
  }

  async cancel(): Promise<void> {
    this.#ctrl.triggerCancel();
    if (this.#closed) return;
    try {
      await this.#client._call({ op: "streamCancel", streamId: this.#streamId });
    } catch {
      // Ignore if stream already finished.
    }
  }

  async close(): Promise<void> {
    if (this.#closed) return;
    this.#ctrl.triggerCancel();
    this.#markClosed();
    try {
      await this.#client._call({ op: "streamClose", streamId: this.#streamId });
    } catch {
      // Ignore close errors after worker shutdown.
    }
  }

  #markClosed(): void {
    this.#done = true;
    this.#closed = true;
    this.#ctrl.cleanup();
    this.#client._unregisterCleanup(this.#cleanupToken);
  }

  async *[Symbol.asyncIterator](): AsyncIterableIterator<Row> {
    try {
      while (true) {
        const batch = await this.nextBatch(this.#batchSize);
        if (batch.length === 0) break;
        for (const row of batch) {
          yield row;
        }
      }
    } finally {
      await this.close();
    }
  }

  async [Symbol.asyncDispose](): Promise<void> {
    await this.close();
  }
}

/** Result of `Database.run()`: check `kind` to know what the statement was. */
export type RunResult = AsyncRowStream | StatementResult;

/**
 * Exclusive ACID write transaction held in the Dedicated Web Worker.
 * Automatically rolls back on `Symbol.asyncDispose` (or GC) if not committed.
 */
export class WriteTransaction implements AsyncDisposable {
  readonly #client: TucoClient;
  readonly #txId: number;
  readonly #cleanupToken = {};
  #active = true;

  /** @internal */
  constructor(client: TucoClient, txId: number) {
    this.#client = client;
    this.#txId = txId;
    client._registerCleanup(this, { kind: "tx", txId }, this.#cleanupToken);
  }

  get isActive(): boolean {
    return this.#active;
  }

  async execute(
    mql: string,
    params?: Params,
    options?: QueryOptions,
  ): Promise<MutationSummary> {
    if (!this.#active) {
      throw new TucoError(
        "ERR_TUCODB_QUERY",
        "Write transaction is already closed (committed or rolled back)",
      );
    }
    const ctrl = createCancelControl(options, this.#client.sabSupported);
    try {
      const res = await this.#client._call({
        op: "txExecute",
        txId: this.#txId,
        mql,
        params,
        cancelFlag: ctrl.cancelFlag,
      });
      if (res.op !== "execute") {
        throw new TucoError("ERR_TUCODB_IO", "Unexpected txExecute response");
      }
      return res.summary;
    } catch (err) {
      throw remapCancelError(err, ctrl);
    } finally {
      ctrl.cleanup();
    }
  }

  async query(mql: string, params?: Params): Promise<QueryResult> {
    if (!this.#active) {
      throw new TucoError(
        "ERR_TUCODB_QUERY",
        "Write transaction is already closed (committed or rolled back)",
      );
    }
    const res = await this.#client._call({ op: "txQuery", txId: this.#txId, mql, params });
    if (res.op !== "queryIpc") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected txQuery response");
    }
    return decodeIpcStream(res.bytes).toQueryResult();
  }

  async commit(): Promise<void> {
    if (!this.#active) {
      throw new TucoError(
        "ERR_TUCODB_QUERY",
        "Write transaction is already closed (committed or rolled back)",
      );
    }
    this.#active = false;
    this.#client._unregisterCleanup(this.#cleanupToken);
    await this.#client._call({ op: "txCommit", txId: this.#txId });
  }

  async rollback(): Promise<void> {
    if (!this.#active) return;
    this.#active = false;
    this.#client._unregisterCleanup(this.#cleanupToken);
    await this.#client._call({ op: "txRollback", txId: this.#txId });
  }

  async [Symbol.asyncDispose](): Promise<void> {
    if (this.#active) {
      await this.rollback();
    }
  }
}

/**
 * Main-thread async handle to a TucoDB database running inside a Dedicated Web Worker.
 *
 * Every method returns a `Promise` so the browser UI thread is never blocked.
 */
export class Database implements AsyncDisposable {
  readonly #client: TucoClient;
  readonly #dbId: number;
  readonly #path: string;
  readonly #readOnly: boolean;
  readonly #storage: StorageMode;
  readonly #cleanupToken = {};
  #closed = false;

  /** @internal */
  constructor(
    client: TucoClient,
    dbId: number,
    path: string,
    readOnly: boolean,
    storage: StorageMode,
  ) {
    this.#client = client;
    this.#dbId = dbId;
    this.#path = path;
    this.#readOnly = readOnly;
    this.#storage = storage;
    client._registerCleanup(this, { kind: "db", dbId }, this.#cleanupToken);
  }

  get path(): string {
    return this.#path;
  }

  get readOnly(): boolean {
    return this.#readOnly;
  }

  get storage(): StorageMode {
    return this.#storage;
  }

  get isClosed(): boolean {
    return this.#closed;
  }

  #ensureOpen(): void {
    if (this.#closed) {
      throw new TucoError("ERR_TUCODB_IO", "Database handle is closed");
    }
  }

  /** Execute an MQL read query asynchronously in the Worker. */
  async query(mql: string, params?: Params, options?: QueryOptions): Promise<QueryResult> {
    return decodeIpcStream(await this.queryIpc(mql, params, options)).toQueryResult();
  }

  /**
   * Execute an MQL read query in the Worker and return raw TIPC columnar binary bytes
   * (`Uint8Array`), transferred **zero-copy** from the Worker via `postMessage` transfer list.
   */
  async queryIpc(
    mql: string,
    params?: Params,
    options?: StreamOptions,
  ): Promise<Uint8Array> {
    this.#ensureOpen();
    const ctrl = createCancelControl(options, this.#client.sabSupported, (timedOut) => {
      if (timedOut && !this.#client.sabSupported && options?.terminateOnTimeout) {
        this.#client._terminateForTimeout();
      }
    });
    try {
      const res = await this.#client._call({
        op: "queryIpc",
        dbId: this.#dbId,
        mql,
        params,
        batchSize: options?.batchSize,
        cancelFlag: ctrl.cancelFlag,
      });
      if (res.op !== "queryIpc") {
        throw new TucoError("ERR_TUCODB_IO", "Unexpected queryIpc response");
      }
      return res.bytes;
    } catch (err) {
      throw remapCancelError(err, ctrl);
    } finally {
      ctrl.cleanup();
    }
  }

  /**
   * Execute an MQL read query via TIPC and return zero-copy columnar views (`IpcResult`).
   */
  async queryColumnar(
    mql: string,
    params?: Params,
    options?: StreamOptions,
  ): Promise<IpcResult> {
    return decodeIpcStream(await this.queryIpc(mql, params, options));
  }

  /**
   * Lazily streams columnar {@link ColumnarBatch}es from the Dedicated Web Worker using TIPC
   * with zero-copy `Transferable` transfers (`for await (const batch of db.queryIpcStream(...))`).
   */
  async *queryIpcStream(
    mql: string,
    params?: Params,
    options?: StreamOptions,
  ): AsyncGenerator<ColumnarBatch> {
    const batchSize = options?.batchSize ?? DEFAULT_STREAM_BATCH_SIZE;
    const stream = await this.queryStream(mql, params, options);
    try {
      for (;;) {
        const bytes = await stream.nextBatchIpc(batchSize);
        if (bytes === null) break;
        const decoded = decodeIpcStream(bytes);
        for (const batch of decoded.batches) {
          yield batch;
        }
      }
    } finally {
      await stream.close();
    }
  }

  /** Open a lazy, batched, cancellable `AsyncRowStream` (`for await..of`). */
  async queryStream(
    mql: string,
    params?: Params,
    options?: StreamOptions,
  ): Promise<AsyncRowStream> {
    return (await this.#start("openStream", mql, params, options)) as AsyncRowStream;
  }

  /**
   * Run any MQL statement, when you do not know what it is (for example, typed by a user).
   *
   * Rows are not loaded yet: iterate the result, or call `collect()` or `nextBatch()`. Writes fail
   * while it is open, so `close()` it if you stop before the end (`for await` does it for you).
   * Updates are committed when this resolves.
   */
  async run(mql: string, params?: Params, options?: StreamOptions): Promise<RunResult> {
    return this.#start("run", mql, params, options);
  }

  async #start(
    op: "openStream" | "run",
    mql: string,
    params?: Params,
    options?: StreamOptions,
  ): Promise<RunResult> {
    this.#ensureOpen();
    const batchSize = options?.batchSize ?? DEFAULT_STREAM_BATCH_SIZE;
    if (batchSize < 1 || !Number.isInteger(batchSize)) {
      throw new TucoError("ERR_TUCODB_PARAMETER", "batchSize must be a positive integer");
    }

    let openedStreamId: number | null = null;
    const ctrl = createCancelControl(options, this.#client.sabSupported, (timedOut) => {
      if (timedOut && !this.#client.sabSupported && options?.terminateOnTimeout) {
        this.#client._terminateForTimeout();
        return;
      }
      if (openedStreamId !== null) {
        void this.#client._call({ op: "streamCancel", streamId: openedStreamId }).catch(() => {});
      }
    });

    try {
      const res = await this.#client._call({
        op,
        dbId: this.#dbId,
        mql,
        params,
        cancelFlag: ctrl.cancelFlag,
      });
      if (res.op === "run") {
        ctrl.cleanup();
        return res.result;
      }
      if (res.op !== "openStream") {
        throw new TucoError("ERR_TUCODB_IO", `Unexpected ${op} response`);
      }
      openedStreamId = res.streamId;
      if (ctrl.isCancelled()) {
        void this.#client._call({ op: "streamCancel", streamId: res.streamId }).catch(() => {});
      }
      return new AsyncRowStream(this.#client, res.streamId, res.columns, batchSize, ctrl);
    } catch (err) {
      ctrl.cleanup();
      throw remapCancelError(err, ctrl);
    }
  }

  /** Execute an auto-committed MQL update statement (`INSERT`, `SET`, `REMOVE`, `DELETE`, DDL). */
  async execute(
    mql: string,
    params?: Params,
    options?: QueryOptions,
  ): Promise<MutationSummary> {
    this.#ensureOpen();
    const ctrl = createCancelControl(options, this.#client.sabSupported, (timedOut) => {
      if (timedOut && !this.#client.sabSupported && options?.terminateOnTimeout) {
        this.#client._terminateForTimeout();
      }
    });
    try {
      const res = await this.#client._call({
        op: "execute",
        dbId: this.#dbId,
        mql,
        params,
        cancelFlag: ctrl.cancelFlag,
      });
      if (res.op !== "execute") {
        throw new TucoError("ERR_TUCODB_IO", "Unexpected execute response");
      }
      return res.summary;
    } catch (err) {
      throw remapCancelError(err, ctrl);
    } finally {
      ctrl.cleanup();
    }
  }

  /** Begin an explicit ACID write transaction. */
  async beginWrite(): Promise<WriteTransaction> {
    this.#ensureOpen();
    const res = await this.#client._call({ op: "beginWrite", dbId: this.#dbId });
    if (res.op !== "beginWrite") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected beginWrite response");
    }
    return new WriteTransaction(this.#client, res.txId);
  }

  /**
   * Run `fn` inside an ACID write transaction that auto-commits on resolve and auto-rolls back
   * if `fn` throws or rejects.
   */
  async transaction<T>(fn: (tx: WriteTransaction) => Promise<T> | T): Promise<T> {
    const tx = await this.beginWrite();
    try {
      const value = await fn(tx);
      if (tx.isActive) {
        await tx.commit();
      }
      return value;
    } catch (err) {
      if (tx.isActive) {
        try {
          await tx.rollback();
        } catch {
          // Preserve original user error.
        }
      }
      throw err;
    }
  }

  /** Persist catalog statistics/metadata and flush all dirty buffer pages. */
  async flush(): Promise<void> {
    this.#ensureOpen();
    await this.#client._call({ op: "flush", dbId: this.#dbId });
  }

  /** Return a snapshot of catalog statistics. */
  async stats(): Promise<DatabaseStats> {
    this.#ensureOpen();
    const res = await this.#client._call({ op: "stats", dbId: this.#dbId });
    if (res.op !== "stats") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected stats response");
    }
    return res.stats;
  }

  /** Check on-disk structure integrity (returns an empty array when intact). */
  async checkIntegrity(): Promise<string[]> {
    this.#ensureOpen();
    const res = await this.#client._call({ op: "checkIntegrity", dbId: this.#dbId });
    if (res.op !== "checkIntegrity") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected checkIntegrity response");
    }
    return res.problems;
  }

  /** Generate an `EXPLAIN` or `EXPLAIN ANALYZE` report for an MQL query. */
  async explain(
    mql: string,
    params?: Params,
    options?: ExplainOptions,
  ): Promise<ExplainReport> {
    this.#ensureOpen();
    const res = await this.#client._call({
      op: "explain",
      dbId: this.#dbId,
      mql,
      params,
      analyze: options?.analyze,
    });
    if (res.op !== "explain") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected explain response");
    }
    return res.report;
  }

  /**
   * Export the complete database folder (`graph.db`, tensors included)
   * as a `{ [fileName]: Uint8Array }` bundle transferred zero-copy from the Worker.
   */
  async exportBundle(): Promise<GraphBundle> {
    this.#ensureOpen();
    const res = await this.#client._call({ op: "exportBundle", dbId: this.#dbId });
    if (res.op !== "exportBundle") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected exportBundle response");
    }
    return res.bundle;
  }

  /**
   * The whole database as a `Blob` with the contents of its `.db` file, for a download or to store it
   * elsewhere (`openFromFile`). Copied in pieces, so it also works for databases larger than memory.
   */
  async exportFile(): Promise<Blob> {
    this.#ensureOpen();
    const res = await this.#client._call({ op: "exportFile", dbId: this.#dbId });
    if (res.op !== "exportFile") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected exportFile response");
    }
    return res.file;
  }

  /**
   * The graph as `.qm` text in a `Blob`: nodes, edges and their properties, tensors included, but not
   * the secondary indexes. `onProgress` tells how much is written. To cancel it, terminate the client.
   */
  async exportQm(options?: { onProgress?: (progress: ExportProgress) => void }): Promise<Blob> {
    this.#ensureOpen();
    const res = await this.#client._call(
      { op: "exportQm", dbId: this.#dbId },
      undefined,
      options?.onProgress as ProgressListener,
    );
    if (res.op !== "exportQm") {
      throw new TucoError("ERR_TUCODB_IO", "Unexpected exportQm response");
    }
    return res.file;
  }

  /** Close this database handle immediately, releasing Worker resources and any Web Lock. */
  async close(): Promise<void> {
    if (this.#closed) return;
    this.#closed = true;
    this.#client._unregisterCleanup(this.#cleanupToken);
    await this.#client._call({ op: "closeDb", dbId: this.#dbId });
  }

  async [Symbol.asyncDispose](): Promise<void> {
    await this.close();
  }
}

/** Create a dedicated `TucoClient` backed by its own Web Worker. */
export async function createClient(options?: ClientOptions): Promise<TucoClient> {
  return TucoClient.create(options);
}

// Default lazily-initialized shared browser Worker client for top-level `open`/`create` helpers.
let defaultClientPromise: Promise<TucoClient> | null = null;

async function getDefaultClient(): Promise<TucoClient> {
  if (!defaultClientPromise) {
    defaultClientPromise = TucoClient.create().catch((err) => {
      defaultClientPromise = null;
      throw err;
    });
  }
  const client = await defaultClientPromise;
  if (client.isClosed) {
    defaultClientPromise = TucoClient.create();
    return defaultClientPromise;
  }
  return client;
}

/** Open an existing database using the default shared Dedicated Web Worker. */
export async function open(path: string, options?: OpenOptions): Promise<Database> {
  return (await getDefaultClient()).open(path, options);
}

/** Create a new empty database using the default shared Dedicated Web Worker. */
export async function create(path: string, options?: CreateOptions): Promise<Database> {
  return (await getDefaultClient()).create(path, options);
}

/** Open an existing database or create a new empty one using the default Dedicated Web Worker. */
export async function openOrCreate(path: string, options?: CreateOptions): Promise<Database> {
  return (await getDefaultClient()).openOrCreate(path, options);
}

/** Load a `graph.db` byte buffer into the default Dedicated Web Worker and open it. */
export async function openFromBytes(
  path: string,
  bytes: Uint8Array,
  options?: OpenOptions,
): Promise<Database> {
  return (await getDefaultClient()).openFromBytes(path, bytes, options);
}

/**
 * Open a browser `File` or `Blob` (including multi-GB `graph.db` files).
 * Defaults to instant zero-copy `"blob"` mode (with CoW writes unless `readOnly: true`);
 * pass `{ storage: "opfs" }` to copy into persistent OPFS storage.
 */
export async function openFromFile(
  path: string,
  file: Blob,
  options?: OpenFileOptions,
): Promise<Database> {
  return (await getDefaultClient()).openFromFile(path, file, options);
}

/**
 * Open a graph directory (`graph.db`) from a `FileList`,
 * `File[]`, or `{ [name]: Blob }` map. Defaults to instant zero-copy `"blob"` mode.
 */
export async function openFromFiles(
  path: string,
  files: GraphFilesInput,
  options?: OpenFileOptions,
): Promise<Database> {
  return (await getDefaultClient()).openFromFiles(path, files, options);
}

/** Load a multi-file database bundle into the default Dedicated Web Worker and open it. */
export async function openFromBundle(
  path: string,
  bundle: GraphBundle,
  options?: OpenOptions,
): Promise<Database> {
  return (await getDefaultClient()).openFromBundle(path, bundle, options);
}

/** Bulk-import Quad Model (`.qm`) data, as a string or a `File`/`Blob` (also compressed, read in pieces), into the default Dedicated Web Worker. */
export async function importQm(
  source: string | Blob,
  path: string,
  options?: ImportQmOptions,
): Promise<ImportSummary> {
  return (await getDefaultClient()).importQm(source, path, options);
}

/** Bulk-import Quad Model (`.qm`) data, as a string or a `File`/`Blob` (also compressed, read in pieces), into the default Dedicated Web Worker and open it. */
export async function importQmAndOpen(
  source: string | Blob,
  path: string,
  options?: ImportQmOptions,
): Promise<{ db: Database; summary: ImportSummary }> {
  return (await getDefaultClient()).importQmAndOpen(source, path, options);
}
