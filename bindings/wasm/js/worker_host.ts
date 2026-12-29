import type {
  CreateOptions,
  DatabaseStats,
  ExplainReport,
  GraphBundle,
  ImportProgress,
  ImportSummary,
  MutationSummary,
  OpenOptions,
  QueryValue,
  StatementResult,
  StorageMode,
} from "./types.js";
import { TucoError } from "./types.js";
import {
  collectTransferables,
  onPortMessage,
  serializeError,
  type MessagePortLike,
  type WorkerRequest,
  type WorkerResponse,
  type WorkerResponsePayload,
} from "./protocol.js";

/** Subset of the `wasm-bindgen`-generated module used by the Worker host. */
export interface WasmBindingsModule {
  default: (input?: unknown) => Promise<unknown>;
  WasmMemFs: {
    new (): WasmMemFsHandle;
  };
  WasmOpfsPool: {
    open(poolDir?: string, capacity?: number): Promise<WasmOpfsPoolHandle>;
  };
  WasmDatabase: {
    openMemory(path: string, memFs: WasmMemFsHandle, options?: unknown): WasmDatabaseHandle;
    createMemory(path: string, memFs: WasmMemFsHandle, options?: unknown): WasmDatabaseHandle;
    openOrCreateMemory(path: string, memFs: WasmMemFsHandle, options?: unknown): WasmDatabaseHandle;
    openOpfs(path: string, pool: WasmOpfsPoolHandle, options?: unknown): WasmDatabaseHandle;
    createOpfs(path: string, pool: WasmOpfsPoolHandle, options?: unknown): WasmDatabaseHandle;
    openOrCreateOpfs(path: string, pool: WasmOpfsPoolHandle, options?: unknown): WasmDatabaseHandle;
    openBlob(path: string, blob: Blob, options?: unknown): WasmDatabaseHandle;
    openBlobDir(dirPath: string, files: Record<string, Blob>, options?: unknown): WasmDatabaseHandle;
    importQmMemory(qmText: string, path: string, memFs: WasmMemFsHandle): ImportSummary;
    importQmOpfs(qmText: string, path: string, pool: WasmOpfsPoolHandle): ImportSummary;
    importQmBlobMemory(blob: Blob, path: string, memFs: WasmMemFsHandle, onProgress: OnProgress): ImportSummary;
    importQmBlobOpfs(blob: Blob, path: string, pool: WasmOpfsPoolHandle, onProgress: OnProgress): ImportSummary;
  };
}

type OnProgress = (phase: ImportProgress["phase"], done: number, total: number) => void;

export interface WasmMemFsHandle {
  writeFile(path: string, bytes: Uint8Array): void;
  readFile(path: string): Uint8Array;
  listFiles(): string[];
  snapshotDir(dir: string): GraphBundle;
  loadDir(dir: string, files: GraphBundle): void;
  free(): void;
}

export interface WasmOpfsPoolHandle {
  replenish(minFree?: number): Promise<number>;
  readonly capacity: number;
  readonly freeCount: number;
  listFiles(): string[];
  importFile(path: string, bytes: Uint8Array): void;
  importFileChunk(
    path: string,
    offset: number,
    chunk: Uint8Array,
    createTruncate: boolean,
  ): void;
  flushFile(path: string): void;
  removeFile(path: string): void;
  loadDir(dir: string, files: GraphBundle): void;
  exportDir(dir: string): GraphBundle;
  close(): void;
  free(): void;
}

export interface WasmQueryResultHandle {
  readonly columns: string[];
  readonly length: number;
  toRawRows(): QueryValue[][];
  free(): void;
}

export interface WasmRowStreamHandle {
  readonly columns: string[];
  readonly isClosed: boolean;
  readonly isCancelled: boolean;
  nextRawBatch(size?: number): QueryValue[][];
  nextBatchIpc(size?: number): Uint8Array | null;
  collect(): WasmQueryResultHandle;
  cancel(): void;
  close(): void;
  free(): void;
}

export interface WasmWriteTransactionHandle {
  readonly isActive: boolean;
  execute(mql: string, params?: unknown, options?: unknown): MutationSummary;
  query(mql: string, params?: unknown): WasmQueryResultHandle;
  queryIpc(mql: string, params?: unknown): Uint8Array;
  commit(): void;
  rollback(): void;
  free(): void;
}

export interface WasmDatabaseHandle {
  readonly path: string;
  readonly readOnly: boolean;
  readonly isClosed: boolean;
  query(mql: string, params?: unknown, options?: unknown): WasmQueryResultHandle;
  queryIpc(mql: string, params?: unknown, options?: unknown): Uint8Array;
  queryStream(mql: string, params?: unknown, options?: unknown): WasmRowStreamHandle;
  execute(mql: string, params?: unknown, options?: unknown): MutationSummary;
  run(
    mql: string,
    params?: unknown,
    options?: unknown,
  ): { kind: "rows"; stream: WasmRowStreamHandle } | StatementResult;
  beginWrite(): WasmWriteTransactionHandle;
  flush(): void;
  stats(): DatabaseStats;
  checkIntegrity(): string[];
  explain(mql: string, params?: unknown, analyze?: boolean): ExplainReport;
  readonly dirtyPageCount: number;
  exportOverlayDir(dir: string): GraphBundle;
  fileSize(file: string): number;
  readFileChunk(file: string, offset: number, length: number): Uint8Array;
  exportQm(onChunk: (bytes: Uint8Array) => void): void;
  close(): void;
  free(): void;
}

export interface WorkerHostOptions {
  /** Custom loader returning the initialized `wasm-bindgen` module (defaults to dynamic import of `../pkg/tucodb_wasm.js`). */
  loadWasm?: (wasmUrl?: string) => Promise<WasmBindingsModule>;
  /** Optional Web Locks adapter override (defaults to `globalThis.navigator?.locks`). */
  locks?: WebLockManagerLike | null;
}

export interface WebLockManagerLike {
  request<T>(
    name: string,
    options: { mode: "shared" | "exclusive"; ifAvailable: true },
    callback: (lock: unknown | null) => Promise<T> | T,
  ): Promise<T>;
}

interface DbEntry {
  db: WasmDatabaseHandle;
  path: string;
  graphDir: string;
  storage: StorageMode;
  readOnly: boolean;
  releaseLock?: () => void;
}

interface StreamEntry {
  stream: WasmRowStreamHandle;
  dbId: number;
}

interface TxEntry {
  tx: WasmWriteTransactionHandle;
  dbId: number;
}

function resolveGraphDir(rawPath: string): { graphDir: string; dbFile: string } {
  const cleaned = rawPath.replace(/\/+$/, "") || "/db";
  const slash = cleaned.lastIndexOf("/");
  const dir = slash <= 0 ? (cleaned.startsWith("/") ? "/" : ".") : cleaned.slice(0, slash);
  return { graphDir: dir, dbFile: cleaned };
}

function hasOpfsSupport(): boolean {
  const nav = (globalThis as { navigator?: { storage?: { getDirectory?: unknown } } }).navigator;
  return (
    typeof nav?.storage?.getDirectory === "function" &&
    typeof (globalThis as { FileSystemSyncAccessHandle?: unknown }).FileSystemSyncAccessHandle !==
      "undefined"
  );
}

function hasFileReaderSync(): boolean {
  return typeof (globalThis as { FileReaderSync?: unknown }).FileReaderSync === "function";
}

async function acquireWebLock(
  locks: WebLockManagerLike | null | undefined,
  lockName: string,
  readOnly: boolean,
): Promise<(() => void) | undefined> {
  if (!locks || typeof locks.request !== "function") {
    return undefined;
  }
  return new Promise<() => void>((resolveAcquire, rejectAcquire) => {
    void locks
      .request(
        lockName,
        { mode: readOnly ? "shared" : "exclusive", ifAvailable: true },
        (lock) => {
          if (lock === null) {
            rejectAcquire(
              new TucoError(
                "ERR_TUCODB_LOCKED",
                `Database '${lockName}' is locked by another tab or worker`,
              ),
            );
            return;
          }
          return new Promise<void>((release) => {
            resolveAcquire(release);
          });
        },
      )
      .catch(rejectAcquire);
  });
}

async function defaultLoadWasm(wasmUrl?: string): Promise<WasmBindingsModule> {
  // Dynamic import keeps the host independent of bundler asset transforms until runtime.
  const mod = (await import("../pkg/tucodb_wasm.js")) as unknown as WasmBindingsModule;
  await mod.default(wasmUrl ? { module_or_path: wasmUrl } : undefined);
  return mod;
}

/**
 * Attaches the TucoDB Worker RPC host to any `MessagePortLike` (a Browser Dedicated Worker
 * global scope, a `MessagePort`, or a Node.js `worker_threads` port).
 *
 * Returns a cleanup function that detaches listeners and closes all handles.
 */
export function attachWorkerHost(
  port: MessagePortLike,
  hostOptions: WorkerHostOptions = {},
): () => void {
  const loadWasm = hostOptions.loadWasm ?? defaultLoadWasm;
  const locks: WebLockManagerLike | null =
    hostOptions.locks !== undefined
      ? hostOptions.locks
      : ((globalThis as { navigator?: { locks?: WebLockManagerLike } }).navigator?.locks ?? null);

  let wasm: WasmBindingsModule | null = null;
  let memFs: WasmMemFsHandle | null = null;
  let opfsPool: WasmOpfsPoolHandle | null = null;
  let opfsPoolDir = "tucodb";
  let opfsPoolCapacity = 16;

  let nextHandleId = 1;
  const databases = new Map<number, DbEntry>();
  const streams = new Map<number, StreamEntry>();
  const transactions = new Map<number, TxEntry>();

  function requireWasm(): WasmBindingsModule {
    if (!wasm) {
      throw new TucoError("ERR_TUCODB_IO", "Worker WASM module has not been initialized");
    }
    return wasm;
  }

  function ensureMemFs(): WasmMemFsHandle {
    const mod = requireWasm();
    if (!memFs) {
      memFs = new mod.WasmMemFs();
    }
    return memFs;
  }

  async function ensureOpfsPool(): Promise<WasmOpfsPoolHandle> {
    const mod = requireWasm();
    if (!opfsPool) {
      try {
        opfsPool = await mod.WasmOpfsPool.open(opfsPoolDir, opfsPoolCapacity);
      } catch (err) {
        const name =
          err && typeof err === "object" && "name" in err ? String((err as { name: unknown }).name) : "";
        const msg =
          err && typeof err === "object" && "message" in err
            ? String((err as { message: unknown }).message)
            : String(err);
        if (name === "NoModificationAllowedError" || msg.includes("NoModificationAllowedError")) {
          throw new TucoError(
            "ERR_TUCODB_LOCKED",
            `OPFS storage pool '${opfsPoolDir}' is currently locked by another open tab or worker`,
          );
        }
        throw err;
      }
    }
    if (opfsPool.freeCount < 4) {
      await opfsPool.replenish(8);
    }
    return opfsPool;
  }

  function releaseIdleOpfsPool(): void {
    if (!opfsPool) return;
    for (const entry of databases.values()) {
      if (entry.storage === "opfs") return;
    }
    try {
      opfsPool.close();
      opfsPool.free();
    } catch {
      // Ignore teardown errors.
    }
    opfsPool = null;
  }

  function requireDb(dbId: number): DbEntry {
    const entry = databases.get(dbId);
    if (!entry) {
      throw new TucoError("ERR_TUCODB_IO", `Database handle ${dbId} is closed or invalid`);
    }
    return entry;
  }

  function closeDbEntry(dbId: number): void {
    // Cascade-close dependent streams and rollback active transactions first so RwGate permits release.
    for (const [streamId, s] of streams) {
      if (s.dbId === dbId) {
        try {
          s.stream.close();
          s.stream.free();
        } catch {
          // Best-effort cleanup.
        }
        streams.delete(streamId);
      }
    }
    for (const [txId, t] of transactions) {
      if (t.dbId === dbId) {
        try {
          if (t.tx.isActive) t.tx.rollback();
          t.tx.free();
        } catch {
          // Best-effort cleanup.
        }
        transactions.delete(txId);
      }
    }
    const entry = databases.get(dbId);
    if (!entry) return;
    databases.delete(dbId);
    try {
      entry.db.close();
      entry.db.free();
    } finally {
      if (entry.storage === "opfs") {
        releaseIdleOpfsPool();
      }
      entry.releaseLock?.();
    }
  }

  function shutdownAll(): void {
    for (const dbId of [...databases.keys()]) {
      closeDbEntry(dbId);
    }
    if (opfsPool) {
      try {
        opfsPool.close();
        opfsPool.free();
      } catch {
        // Ignore teardown errors.
      }
      opfsPool = null;
    }
    if (memFs) {
      try {
        memFs.free();
      } catch {
        // Ignore teardown errors.
      }
      memFs = null;
    }
  }

  async function openDbCommon(
    mode: "open" | "create" | "openOrCreate",
    path: string,
    options?: OpenOptions | CreateOptions,
  ): Promise<WorkerResponsePayload> {
    const mod = requireWasm();
    const storage: StorageMode = options?.storage ?? (hasOpfsSupport() ? "opfs" : "memory");
    const readOnly = mode === "open" ? Boolean((options as OpenOptions | undefined)?.readOnly) : false;
    const lockFile = options?.lockFile ?? true;
    const { graphDir } = resolveGraphDir(path);

    const rustOpts = {
      readOnly,
      bufferPoolMb: options?.bufferPoolMb,
      lockFile,
    };

    let releaseLock: (() => void) | undefined;
    try {
      let db: WasmDatabaseHandle;
      if (storage === "opfs") {
        if (lockFile) {
          releaseLock = await acquireWebLock(
            locks,
            `tucodb:${opfsPoolDir}:${graphDir}`,
            readOnly,
          );
        }
        const pool = await ensureOpfsPool();
        if (mode === "open") {
          db = mod.WasmDatabase.openOpfs(path, pool, rustOpts);
        } else if (mode === "create") {
          db = mod.WasmDatabase.createOpfs(path, pool, rustOpts);
        } else {
          db = mod.WasmDatabase.openOrCreateOpfs(path, pool, rustOpts);
        }
      } else {
        const mem = ensureMemFs();
        if (mode === "open") {
          db = mod.WasmDatabase.openMemory(path, mem, rustOpts);
        } else if (mode === "create") {
          db = mod.WasmDatabase.createMemory(path, mem, rustOpts);
        } else {
          db = mod.WasmDatabase.openOrCreateMemory(path, mem, rustOpts);
        }
      }

      const dbId = nextHandleId++;
      databases.set(dbId, {
        db,
        path: db.path,
        graphDir,
        storage,
        readOnly: db.readOnly,
        releaseLock,
      });
      return {
        op: "open",
        dbId,
        path: db.path,
        readOnly: db.readOnly,
        storage,
      };
    } catch (err) {
      if (storage === "opfs") {
        releaseIdleOpfsPool();
      }
      releaseLock?.();
      throw err;
    }
  }

  async function handleRequest(req: WorkerRequest): Promise<WorkerResponsePayload> {
    switch (req.op) {
      case "init": {
        if (req.opfsPoolDir) opfsPoolDir = req.opfsPoolDir;
        if (req.opfsPoolCapacity) opfsPoolCapacity = req.opfsPoolCapacity;
        if (!wasm) {
          wasm = await loadWasm(req.wasmUrl);
        }
        const sabSupported = typeof SharedArrayBuffer !== "undefined" && typeof Atomics !== "undefined";
        return { op: "init", sabSupported, opfsSupported: hasOpfsSupport() };
      }

      case "open": {
        return openDbCommon(req.mode, req.path, req.options);
      }

      case "openFromBytes": {
        const storage: StorageMode = req.options?.storage ?? "memory";
        const { dbFile } = resolveGraphDir(req.path);
        if (storage === "opfs") {
          try {
            const pool = await ensureOpfsPool();
            pool.importFile(dbFile, req.bytes);
          } catch (err) {
            releaseIdleOpfsPool();
            throw err;
          }
        } else {
          ensureMemFs().writeFile(dbFile, req.bytes);
        }
        return openDbCommon("open", req.path, { ...req.options, storage });
      }

      case "openFromFile": {
        const storage: StorageMode =
          req.options?.storage ??
          (hasFileReaderSync() ? "blob" : hasOpfsSupport() ? "opfs" : "memory");
        const { graphDir, dbFile } = resolveGraphDir(req.path);
        if (storage === "blob") {
          const mod = requireWasm();
          const readOnly = req.options?.readOnly ?? false;
          const rustOpts: Record<string, unknown> = {
            readOnly,
            lockFile: req.options?.lockFile ?? false,
          };
          if (req.options?.bufferPoolMb !== undefined) {
            rustOpts.bufferPoolMb = req.options.bufferPoolMb;
          }
          const db = mod.WasmDatabase.openBlob(req.path, req.file, rustOpts);
          const dbId = nextHandleId++;
          databases.set(dbId, { db, path: req.path, graphDir, storage: "blob", readOnly });
          return { op: "open", dbId, path: req.path, readOnly, storage: "blob" };
        }
        if (storage === "opfs") {
          let pool: WasmOpfsPoolHandle | null = null;
          try {
            pool = await ensureOpfsPool();
            const chunkBytes = 8 * 1024 * 1024;
            if (req.file.size === 0) {
              pool.importFileChunk(dbFile, 0, new Uint8Array(0), true);
            } else {
              for (let offset = 0; offset < req.file.size; offset += chunkBytes) {
                const end = Math.min(offset + chunkBytes, req.file.size);
                const buf = await req.file.slice(offset, end).arrayBuffer();
                pool.importFileChunk(dbFile, offset, new Uint8Array(buf), offset === 0);
              }
            }
            pool.flushFile(dbFile);
          } catch (err) {
            if (pool) {
              try {
                pool.removeFile(dbFile);
              } catch {
                // Best-effort cleanup of partially written slot file.
              }
            }
            releaseIdleOpfsPool();
            throw err;
          }
        } else {
          if (req.file.size > 512 * 1024 * 1024) {
            throw new TucoError(
              "ERR_TUCODB_IO",
              `Database file (${(req.file.size / (1024 * 1024)).toFixed(1)} MB) is too large for in-memory storage; use storage: "blob" or "opfs"`,
            );
          }
          const bytes = new Uint8Array(await req.file.arrayBuffer());
          ensureMemFs().writeFile(dbFile, bytes);
        }
        return openDbCommon("open", req.path, { ...req.options, storage });
      }

      case "openFromFiles": {
        const storage: StorageMode =
          req.options?.storage ??
          (hasFileReaderSync() ? "blob" : hasOpfsSupport() ? "opfs" : "memory");
        const { graphDir } = resolveGraphDir(req.path);
        const entries = Object.entries(req.files);
        if (entries.length === 0) {
          throw new TucoError("ERR_TUCODB_IO", "openFromFiles requires at least graph.db");
        }
        if (storage === "blob") {
          const mod = requireWasm();
          const readOnly = req.options?.readOnly ?? false;
          const rustOpts: Record<string, unknown> = {
            readOnly,
            lockFile: req.options?.lockFile ?? false,
          };
          if (req.options?.bufferPoolMb !== undefined) {
            rustOpts.bufferPoolMb = req.options.bufferPoolMb;
          }
          const db = mod.WasmDatabase.openBlobDir(graphDir, req.files, rustOpts);
          const dbId = nextHandleId++;
          databases.set(dbId, { db, path: graphDir, graphDir, storage: "blob", readOnly });
          return { op: "open", dbId, path: graphDir, readOnly, storage: "blob" };
        }
        if (storage === "opfs") {
          let pool: WasmOpfsPoolHandle | null = null;
          const writtenPaths: string[] = [];
          try {
            pool = await ensureOpfsPool();
            const needed = entries.length + 4;
            if (pool.freeCount < needed) {
              await pool.replenish(needed);
            }
            const chunkBytes = 8 * 1024 * 1024;
            const prefix = graphDir === "/" ? "" : graphDir;
            for (const [name, blob] of entries) {
              const target = `${prefix}/${name}`;
              writtenPaths.push(target);
              if (blob.size === 0) {
                pool.importFileChunk(target, 0, new Uint8Array(0), true);
              } else {
                for (let offset = 0; offset < blob.size; offset += chunkBytes) {
                  const end = Math.min(offset + chunkBytes, blob.size);
                  const buf = await blob.slice(offset, end).arrayBuffer();
                  pool.importFileChunk(target, offset, new Uint8Array(buf), offset === 0);
                }
              }
              pool.flushFile(target);
            }
          } catch (err) {
            if (pool) {
              for (const p of writtenPaths) {
                try {
                  pool.removeFile(p);
                } catch {
                  // Best-effort cleanup of partially written files.
                }
              }
            }
            releaseIdleOpfsPool();
            throw err;
          }
        } else {
          const totalBytes = entries.reduce((sum, [, blob]) => sum + blob.size, 0);
          if (totalBytes > 512 * 1024 * 1024) {
            throw new TucoError(
              "ERR_TUCODB_IO",
              `Database folder (${(totalBytes / (1024 * 1024)).toFixed(1)} MB) is too large for in-memory storage; use storage: "blob" or "opfs"`,
            );
          }
          const prefix = graphDir === "/" ? "" : graphDir;
          const mem = ensureMemFs();
          for (const [name, blob] of entries) {
            mem.writeFile(`${prefix}/${name}`, new Uint8Array(await blob.arrayBuffer()));
          }
        }
        const firstName = entries[0]![0];
        const openPath = graphDir === "/" ? `/${firstName}` : `${graphDir}/${firstName}`;
        return openDbCommon("open", openPath, { ...req.options, storage });
      }

      case "openFromBundle": {
        const storage: StorageMode = req.options?.storage ?? "memory";
        const { graphDir } = resolveGraphDir(req.path);
        const bundleKeys = Object.keys(req.bundle);
        if (storage === "opfs") {
          try {
            const pool = await ensureOpfsPool();
            const needed = bundleKeys.length + 4;
            if (pool.freeCount < needed) {
              await pool.replenish(needed);
            }
            pool.loadDir(graphDir, req.bundle);
          } catch (err) {
            releaseIdleOpfsPool();
            throw err;
          }
        } else {
          ensureMemFs().loadDir(graphDir, req.bundle);
        }
        const openPath =
          bundleKeys.length > 0
            ? graphDir === "/"
              ? `/${bundleKeys[0]}`
              : `${graphDir}/${bundleKeys[0]}`
            : req.path;
        return openDbCommon("open", openPath, { ...req.options, storage });
      }

      case "importQm": {
        const mod = requireWasm();
        const storage: StorageMode =
          req.options?.storage ?? (hasOpfsSupport() ? "opfs" : "memory");
        const lockFile = req.options?.lockFile ?? true;
        const { graphDir } = resolveGraphDir(req.path);
        const { source } = req;
        const onProgress: OnProgress = (phase, done, total) => {
          const msg: WorkerResponse = { id: req.id, progress: { phase, done, total } };
          port.postMessage(msg);
        };

        if (storage === "opfs") {
          let releaseLock: (() => void) | undefined;
          if (lockFile) {
            releaseLock = await acquireWebLock(
              locks,
              `tucodb:${opfsPoolDir}:${graphDir}`,
              false,
            );
          }
          try {
            const pool = await ensureOpfsPool();
            // Room for graph.db, its journal, the tensor spill files of the import and, for a Blob,
            // the files it sorts in: at most 8 at once.
            const slots = typeof source === "string" ? 8 : 16;
            if (pool.freeCount < slots) {
              await pool.replenish(slots + 4);
            }
            const summary =
              typeof source === "string"
                ? mod.WasmDatabase.importQmOpfs(source, req.path, pool)
                : mod.WasmDatabase.importQmBlobOpfs(source, req.path, pool, onProgress);
            return { op: "importQm", summary };
          } finally {
            releaseIdleOpfsPool();
            releaseLock?.();
          }
        } else {
          const summary =
            typeof source === "string"
              ? mod.WasmDatabase.importQmMemory(source, req.path, ensureMemFs())
              : mod.WasmDatabase.importQmBlobMemory(source, req.path, ensureMemFs(), onProgress);
          return { op: "importQm", summary };
        }
      }

      case "closeDb": {
        closeDbEntry(req.dbId);
        return { op: "void" };
      }

      case "queryIpc": {
        const entry = requireDb(req.dbId);
        const rustOpts: Record<string, unknown> = {};
        if (req.cancelFlag) rustOpts.cancelFlag = req.cancelFlag;
        if (req.batchSize !== undefined) rustOpts.batchSize = req.batchSize;
        const bytes = entry.db.queryIpc(
          req.mql,
          req.params,
          Object.keys(rustOpts).length > 0 ? rustOpts : undefined,
        );
        return { op: "queryIpc", bytes };
      }

      case "openStream": {
        const entry = requireDb(req.dbId);
        const rustOpts = req.cancelFlag ? { cancelFlag: req.cancelFlag } : undefined;
        const stream = entry.db.queryStream(req.mql, req.params, rustOpts);
        const streamId = nextHandleId++;
        const columns = stream.columns;
        streams.set(streamId, { stream, dbId: req.dbId });
        return { op: "openStream", streamId, columns };
      }

      case "run": {
        const entry = requireDb(req.dbId);
        // It may be an update: see "execute".
        if (entry.storage === "opfs" && opfsPool && opfsPool.freeCount < 4) {
          await opfsPool.replenish(8);
        }
        const rustOpts = req.cancelFlag ? { cancelFlag: req.cancelFlag } : undefined;
        const result = entry.db.run(req.mql, req.params, rustOpts);
        if (result.kind !== "rows") return { op: "run", result };
        const { stream } = result;
        const streamId = nextHandleId++;
        streams.set(streamId, { stream, dbId: req.dbId });
        return { op: "openStream", streamId, columns: stream.columns };
      }

      case "streamNextBatchIpc": {
        const s = streams.get(req.streamId);
        if (!s) {
          return { op: "streamNextBatchIpc", bytes: null, done: true };
        }
        try {
          const bytes = s.stream.nextBatchIpc(req.batchSize);
          const done = s.stream.isClosed || bytes === null;
          if (done) {
            s.stream.close();
            s.stream.free();
            streams.delete(req.streamId);
          }
          return { op: "streamNextBatchIpc", bytes, done };
        } catch (err) {
          try {
            s.stream.close();
            s.stream.free();
          } finally {
            streams.delete(req.streamId);
          }
          throw err;
        }
      }

      case "streamCancel": {
        const s = streams.get(req.streamId);
        if (s) {
          s.stream.cancel();
        }
        return { op: "void" };
      }

      case "streamClose": {
        const s = streams.get(req.streamId);
        if (s) {
          streams.delete(req.streamId);
          s.stream.close();
          s.stream.free();
        }
        return { op: "void" };
      }

      case "execute": {
        const entry = requireDb(req.dbId);
        if (entry.storage === "opfs" && opfsPool && opfsPool.freeCount < 4) {
          await opfsPool.replenish(8);
        }
        const rustOpts = req.cancelFlag ? { cancelFlag: req.cancelFlag } : undefined;
        const summary = entry.db.execute(req.mql, req.params, rustOpts);
        return { op: "execute", summary };
      }

      case "beginWrite": {
        const entry = requireDb(req.dbId);
        if (entry.storage === "opfs" && opfsPool && opfsPool.freeCount < 4) {
          await opfsPool.replenish(8);
        }
        const tx = entry.db.beginWrite();
        const txId = nextHandleId++;
        transactions.set(txId, { tx, dbId: req.dbId });
        return { op: "beginWrite", txId };
      }

      case "txExecute": {
        const t = transactions.get(req.txId);
        if (!t) {
          throw new TucoError(
            "ERR_TUCODB_QUERY",
            "Write transaction is already closed (committed or rolled back)",
          );
        }
        const rustOpts = req.cancelFlag ? { cancelFlag: req.cancelFlag } : undefined;
        const summary = t.tx.execute(req.mql, req.params, rustOpts);
        return { op: "execute", summary };
      }

      case "txQuery": {
        const t = transactions.get(req.txId);
        if (!t) {
          throw new TucoError(
            "ERR_TUCODB_QUERY",
            "Write transaction is already closed (committed or rolled back)",
          );
        }
        return { op: "queryIpc", bytes: t.tx.queryIpc(req.mql, req.params) };
      }

      case "txCommit": {
        const t = transactions.get(req.txId);
        if (!t) {
          throw new TucoError(
            "ERR_TUCODB_QUERY",
            "Write transaction is already closed (committed or rolled back)",
          );
        }
        transactions.delete(req.txId);
        try {
          t.tx.commit();
        } finally {
          t.tx.free();
        }
        return { op: "void" };
      }

      case "txRollback": {
        const t = transactions.get(req.txId);
        if (!t) {
          return { op: "void" };
        }
        transactions.delete(req.txId);
        try {
          if (t.tx.isActive) t.tx.rollback();
        } finally {
          t.tx.free();
        }
        return { op: "void" };
      }

      case "flush": {
        requireDb(req.dbId).db.flush();
        return { op: "void" };
      }

      case "stats": {
        const stats = requireDb(req.dbId).db.stats();
        return { op: "stats", stats };
      }

      case "checkIntegrity": {
        const problems = requireDb(req.dbId).db.checkIntegrity();
        return { op: "checkIntegrity", problems };
      }

      case "explain": {
        const report = requireDb(req.dbId).db.explain(req.mql, req.params, req.analyze);
        return { op: "explain", report };
      }

      case "exportBundle": {
        const entry = requireDb(req.dbId);
        if (!entry.readOnly) {
          entry.db.flush();
        }
        const bundle =
          entry.storage === "opfs"
            ? (await ensureOpfsPool()).exportDir(entry.graphDir)
            : entry.storage === "blob"
              ? entry.db.exportOverlayDir(entry.graphDir)
              : ensureMemFs().snapshotDir(entry.graphDir);
        // The folder may hold other databases. A bundle is this one, under its own name
        // (graph.db if its path has no extension, which is how folders used to be named).
        const file = resolveGraphDir(entry.path).dbFile.split("/").pop()!;
        const bytes = bundle[file];
        if (!bytes) throw new TucoError("ERR_TUCODB_IO", `Database file '${file}' was not found`);
        return { op: "exportBundle", bundle: { [file.endsWith(".db") ? file : "graph.db"]: bytes } };
      }

      case "exportFile": {
        const entry = requireDb(req.dbId);
        if (!entry.readOnly) {
          entry.db.flush();
        }
        // In one request, so no write gets in between. The browser keeps the pieces out of WASM memory.
        const { dbFile } = resolveGraphDir(entry.path);
        const size = entry.db.fileSize(dbFile);
        const chunkBytes = 8 * 1024 * 1024;
        const parts: Blob[] = [];
        for (let offset = 0; offset < size; offset += chunkBytes) {
          const bytes = entry.db.readFileChunk(dbFile, offset, Math.min(chunkBytes, size - offset));
          parts.push(new Blob([bytes as Uint8Array<ArrayBuffer>]));
        }
        return { op: "exportFile", file: new Blob(parts, { type: "application/octet-stream" }) };
      }

      case "exportQm": {
        const { db } = requireDb(req.dbId);
        const parts: Blob[] = [];
        let done = 0;
        db.exportQm((bytes) => {
          parts.push(new Blob([bytes as Uint8Array<ArrayBuffer>]));
          done += bytes.length;
          const msg: WorkerResponse = { id: req.id, progress: { phase: "write", done } };
          port.postMessage(msg);
        });
        return { op: "exportQm", file: new Blob(parts, { type: "text/plain" }) };
      }

      case "shutdown": {
        shutdownAll();
        return { op: "void" };
      }
    }
  }

  // Queue stateful RPCs in arrival order while allowing `streamCancel` to execute immediately.
  let queue: Promise<void> = Promise.resolve();

  const dispatch = (raw: unknown): void => {
    if (!raw || typeof raw !== "object" || typeof (raw as WorkerRequest).id !== "number") {
      return;
    }
    const req = raw as WorkerRequest;

    const run = async () => {
      try {
        const result = await handleRequest(req);
        const msg: WorkerResponse = { id: req.id, ok: true, result };
        const transfer = collectTransferables(result);
        port.postMessage(msg, transfer);
      } catch (err) {
        const msg: WorkerResponse = { id: req.id, ok: false, error: serializeError(err) };
        port.postMessage(msg);
      }
    };

    if (req.op === "streamCancel") {
      void run();
    } else {
      queue = queue.then(run, run);
    }
  };

  const detach = onPortMessage(port, dispatch);
  return () => {
    detach();
    shutdownAll();
  };
}
