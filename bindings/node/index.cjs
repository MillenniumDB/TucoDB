"use strict";

const path = require("node:path");
const { existsSync } = require("node:fs");

function loadNativeBinding() {
  const candidates = [
    path.join(__dirname, "rust_db.node"),
    path.join(__dirname, `rust_db.${process.platform}-${process.arch}.node`),
  ];

  for (const candidate of candidates) {
    if (existsSync(candidate)) {
      return require(candidate);
    }
  }

  throw new Error(
    "Could not find native rust-db addon (rust_db.node). Run `npm run build` inside bindings/node first."
  );
}

const native = loadNativeBinding();
const {
  Database,
  QueryResult,
  Row,
  importFile,
  importFileAsync,
  importStdin,
  importStdinAsync,
  open,
  tensorF32,
  tensorF64,
} = native;

const INSPECT = Symbol.for("nodejs.util.inspect.custom");

if (typeof Symbol.dispose === "symbol" && !Database.prototype[Symbol.dispose]) {
  Database.prototype[Symbol.dispose] = function dispose() {
    this.close();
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

module.exports = {
  Database,
  QueryResult,
  Row,
  importFile,
  importFileAsync,
  importStdin,
  importStdinAsync,
  open,
  tensorF32,
  tensorF64,
};
