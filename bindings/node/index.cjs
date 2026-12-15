"use strict";

const path = require("node:path");
const { existsSync } = require("node:fs");

function platformTriple() {
  const { platform, arch } = process;
  if (platform === "win32" && arch === "x64") return "win32-x64-msvc";
  if (platform === "darwin" && arch === "arm64") return "darwin-arm64";
  if (platform === "darwin" && arch === "x64") return "darwin-x64";
  if (platform === "linux" && arch === "x64") return "linux-x64-gnu";
  if (platform === "linux" && arch === "arm64") return "linux-arm64-gnu";
  return `${platform}-${arch}`;
}

function loadNativeBinding() {
  const triple = platformTriple();
  const localCandidates = [
    path.join(__dirname, "hupaludb.node"),
    path.join(__dirname, `hupaludb.${triple}.node`),
    path.join(__dirname, `hupaludb.${process.platform}-${process.arch}.node`),
  ];

  for (const candidate of localCandidates) {
    if (existsSync(candidate)) {
      return require(candidate);
    }
  }

  const pkgName = `hupaludb-${triple}`;
  try {
    return require(pkgName);
  } catch (err) {
    if (err && err.code !== "MODULE_NOT_FOUND") {
      throw err;
    }
  }

  throw new Error(
    `Could not find native HupaluDB addon for ${triple} (checked local hupaludb.node and optional package "${pkgName}"). ` +
      "If building from source, run `npm run build` inside bindings/node first."
  );
}

const native = loadNativeBinding();
const {
  CancelToken,
  Database,
  QueryResult,
  Row,
  RowStream,
  Tensor,
  WriteTransaction,
  create,
  importFile,
  importFileAsync,
  importStdin,
  importStdinAsync,
  open,
  openOrCreate,
} = native;

const INSPECT = Symbol.for("nodejs.util.inspect.custom");
const SIGNAL_CLEANUP = Symbol("hupaludb.signalCleanup");

function bindQueryOptions(options) {
  if (!options) {
    return { timeoutMs: undefined, cancelToken: undefined, cleanup: null };
  }
  const timeoutMs = options.timeoutMs;
  const signal = options.signal;
  let cancelToken = options.cancelToken;
  let cleanup = null;

  if (signal) {
    if (!cancelToken) {
      cancelToken = new CancelToken();
    }
    if (signal.aborted) {
      cancelToken.cancel();
    } else if (typeof signal.addEventListener === "function") {
      const onAbort = () => cancelToken.cancel();
      signal.addEventListener("abort", onAbort, { once: true });
      cleanup = () => {
        if (typeof signal.removeEventListener === "function") {
          signal.removeEventListener("abort", onAbort);
        }
      };
    }
  }

  return { timeoutMs, cancelToken, cleanup };
}

const nativeQuery = Database.prototype.query;
Database.prototype.query = function query(mql, params, options) {
  const { timeoutMs, cancelToken, cleanup } = bindQueryOptions(options);
  try {
    return nativeQuery.call(this, mql, params, timeoutMs, cancelToken);
  } finally {
    if (cleanup) cleanup();
  }
};

const nativeQueryAsync = Database.prototype.queryAsync;
Database.prototype.queryAsync = function queryAsync(mql, params, options) {
  const { timeoutMs, cancelToken, cleanup } = bindQueryOptions(options);
  let promise;
  try {
    promise = nativeQueryAsync.call(this, mql, params, timeoutMs, cancelToken);
  } catch (err) {
    if (cleanup) cleanup();
    throw err;
  }
  if (!cleanup) return promise;
  return promise.finally(cleanup);
};

const nativeQueryStream = Database.prototype.queryStream;
Database.prototype.queryStream = function queryStream(mql, params, options) {
  const { timeoutMs, cancelToken, cleanup } = bindQueryOptions(options);
  try {
    const stream = nativeQueryStream.call(this, mql, params, timeoutMs, cancelToken);
    if (cleanup) {
      stream[SIGNAL_CLEANUP] = cleanup;
    }
    return stream;
  } catch (err) {
    if (cleanup) cleanup();
    throw err;
  }
};

const nativeExecute = Database.prototype.execute;
Database.prototype.execute = function execute(mql, params, options) {
  const { timeoutMs, cancelToken, cleanup } = bindQueryOptions(options);
  try {
    return nativeExecute.call(this, mql, params, timeoutMs, cancelToken);
  } finally {
    if (cleanup) cleanup();
  }
};

const nativeExecuteAsync = Database.prototype.executeAsync;
Database.prototype.executeAsync = function executeAsync(mql, params, options) {
  const { timeoutMs, cancelToken, cleanup } = bindQueryOptions(options);
  let promise;
  try {
    promise = nativeExecuteAsync.call(this, mql, params, timeoutMs, cancelToken);
  } catch (err) {
    if (cleanup) cleanup();
    throw err;
  }
  if (!cleanup) return promise;
  return promise.finally(cleanup);
};

const nativeStreamClose = RowStream.prototype.close;
RowStream.prototype.close = function close() {
  const cleanup = this[SIGNAL_CLEANUP];
  if (cleanup) {
    this[SIGNAL_CLEANUP] = null;
    cleanup();
  }
  return nativeStreamClose.call(this);
};

if (typeof Symbol.dispose === "symbol" && !RowStream.prototype[Symbol.dispose]) {
  RowStream.prototype[Symbol.dispose] = function dispose() {
    this.close();
  };
}

if (!RowStream.prototype[Symbol.iterator]) {
  RowStream.prototype[Symbol.iterator] = function* iterateStream() {
    try {
      while (true) {
        const batch = this.nextBatch(256);
        if (batch.length === 0) break;
        for (const row of batch) {
          if (this.isCancelled) {
            throw new Error("[ERR_HUPALUDB_INTERRUPTED] Query execution interrupted");
          }
          yield row;
        }
      }
    } finally {
      this.close();
    }
  };
}

if (!RowStream.prototype[Symbol.asyncIterator]) {
  RowStream.prototype[Symbol.asyncIterator] = async function* iterateStreamAsync() {
    try {
      while (true) {
        const batch = await this.nextBatchAsync(256);
        if (batch.length === 0) break;
        for (const row of batch) {
          if (this.isCancelled) {
            throw new Error("[ERR_HUPALUDB_INTERRUPTED] Query execution interrupted");
          }
          yield row;
        }
      }
    } finally {
      this.close();
    }
  };
}

if (typeof Symbol.dispose === "symbol" && !Database.prototype[Symbol.dispose]) {
  Database.prototype[Symbol.dispose] = function dispose() {
    this.close();
  };
}

if (typeof Symbol.dispose === "symbol" && !WriteTransaction.prototype[Symbol.dispose]) {
  WriteTransaction.prototype[Symbol.dispose] = function dispose() {
    if (this.isActive) {
      this.rollback();
    }
  };
}

if (!Database.prototype.transaction) {
  Database.prototype.transaction = function transaction(fn) {
    const tx = this.beginWrite();
    let result;
    try {
      result = fn(tx);
    } catch (err) {
      if (tx.isActive) {
        try {
          tx.rollback();
        } catch (_) {
          // Preserve original error
        }
      }
      throw err;
    }

    if (result && typeof result.then === "function") {
      return result.then(
        (val) => {
          if (tx.isActive) {
            tx.commit();
          }
          return val;
        },
        (err) => {
          if (tx.isActive) {
            try {
              tx.rollback();
            } catch (_) {
              // Preserve original rejection
            }
          }
          throw err;
        }
      );
    }

    if (tx.isActive) {
      tx.commit();
    }
    return result;
  };
}

if (!QueryResult.prototype[Symbol.iterator]) {
  QueryResult.prototype[Symbol.iterator] = function* iterateRows() {
    const len = this.length;
    for (let i = 0; i < len; i += 1) {
      yield this.at(i);
    }
  };
}

QueryResult.prototype[INSPECT] = function inspectQueryResult() {
  return this.toString();
};

if (!Row.prototype[Symbol.iterator]) {
  Row.prototype[Symbol.iterator] = function* iterateValues() {
    yield* this.values();
  };
}

Row.prototype[INSPECT] = function inspectRow() {
  return this.toString();
};

Tensor.prototype.toArray = function toArray() {
  return Array.from(this.toTypedArray());
};

// Without it, `JSON.stringify` would write `{}`.
Tensor.prototype.toJSON = Tensor.prototype.toArray;

Tensor.prototype[Symbol.iterator] = function iterateElements() {
  return this.toTypedArray().values();
};

Tensor.prototype[INSPECT] = function inspectTensor() {
  return this._summary();
};

module.exports = {
  CancelToken,
  Database,
  QueryResult,
  Row,
  RowStream,
  Tensor,
  WriteTransaction,
  create,
  importFile,
  importFileAsync,
  importStdin,
  importStdinAsync,
  open,
  openOrCreate,
};
