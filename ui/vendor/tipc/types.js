// Generated from bindings/wasm/js by ui/scripts/vendor-wasm.mjs. Do not edit.
/** Error thrown by TucoDB WASM operations with a structured `code` (`ERR_TUCODB_*`). */
export class TucoError extends Error {
    code;
    constructor(code, message) {
        const formatted = message.startsWith(`[${code}]`) ? message : `[${code}] ${message}`;
        super(formatted);
        this.name = "TucoError";
        this.code = code;
    }
}
/** Reusable cooperative cancellation handle for queries, streams, and updates. */
export class CancelToken {
    #cancelled = false;
    #listeners = new Set();
    get isCancelled() {
        return this.#cancelled;
    }
    cancel() {
        if (this.#cancelled)
            return;
        this.#cancelled = true;
        for (const listener of this.#listeners) {
            try {
                listener();
            }
            catch {
                // Ignore listener errors during cancellation fan-out.
            }
        }
        this.#listeners.clear();
    }
    /** @internal Registers a one-shot callback invoked if/when `cancel()` is called. */
    _subscribe(listener) {
        if (this.#cancelled) {
            listener();
            return () => { };
        }
        this.#listeners.add(listener);
        return () => {
            this.#listeners.delete(listener);
        };
    }
}
const MIN_TENSOR_DIM = 2;
const MAX_TENSOR_DIM = 65_536;
/** Longer tensors are shortened in tables and `console.log`. */
const MAX_SUMMARY_ELEMS = 8;
function tensorError(message) {
    return new TucoError("ERR_TUCODB_PARAMETER", message);
}
function parseTensorDType(name) {
    switch (String(name).toUpperCase()) {
        case "FLOAT32":
        case "F32":
            return "FLOAT32";
        case "FLOAT64":
        case "F64":
        case "DOUBLE":
            return "FLOAT64";
        default:
            throw tensorError(`Unknown tensor datatype '${name}' (expected one of: FLOAT32, F32, FLOAT64, F64, DOUBLE)`);
    }
}
function dtypeOf(data) {
    return data instanceof Float32Array ? "FLOAT32" : "FLOAT64";
}
/** Checks `data` like the engine does, and replaces `-0` with `0`. */
function validateTensor(data) {
    if (data.length < MIN_TENSOR_DIM || data.length > MAX_TENSOR_DIM) {
        throw tensorError(`Tensor dimension ${data.length} is out of supported range [${MIN_TENSOR_DIM}..=${MAX_TENSOR_DIM}]`);
    }
    for (let i = 0; i < data.length; i += 1) {
        const v = data[i];
        if (!Number.isFinite(v)) {
            throw tensorError(`Tensor element at index ${i} is not finite (${v})`);
        }
        if (v === 0)
            data[i] = 0;
    }
}
/** The shortest text that reads back as `v`, written like the engine does (`1.0`, `0.1`, `1e-5`). */
function formatElement(v, isFloat32) {
    let short = v;
    if (isFloat32) {
        // As a double, the FLOAT32 nearest to 0.1 would print as 0.10000000149011612.
        for (let digits = 1; digits <= 9; digits += 1) {
            short = Number(v.toPrecision(digits));
            if (Math.fround(short) === v)
                break;
        }
    }
    const abs = Math.abs(short);
    if (abs !== 0 && (abs < 1e-4 || abs >= 1e16)) {
        return short.toExponential().replace("e+", "e");
    }
    const text = String(short);
    return text.includes(".") ? text : `${text}.0`;
}
function formatTensor(data, shorten) {
    const isFloat32 = data instanceof Float32Array;
    const long = shorten && data.length > MAX_SUMMARY_ELEMS;
    const shown = Array.from(long ? data.subarray(0, 3) : data, (v) => formatElement(v, isFloat32));
    if (long)
        shown.push("...");
    const literal = `tensor([${shown.join(", ")}], ${dtypeOf(data)})`;
    return long ? `${literal} (${data.length} values)` : literal;
}
/** A tensor: a vector of `FLOAT32` or `FLOAT64` numbers, as a parameter or in a result. */
export class Tensor {
    #data;
    constructor(values, dtype) {
        const wanted = dtype === undefined || dtype === null ? undefined : parseTensorDType(dtype);
        const source = values instanceof Tensor ? values.#data : values;
        if (source instanceof Float32Array || source instanceof Float64Array) {
            const own = dtypeOf(source);
            if (wanted && wanted !== own) {
                throw tensorError(`The array is already ${own}: convert it before instead of passing ${wanted}`);
            }
            this.#data = source.slice();
        }
        else if (ArrayBuffer.isView(source)) {
            throw tensorError("Unsupported TypedArray: use Float32Array or Float64Array for tensors");
        }
        else if (Array.isArray(source)) {
            for (let i = 0; i < source.length; i += 1) {
                if (typeof source[i] !== "number") {
                    throw tensorError(`Tensor element at index ${i} is not a number`);
                }
            }
            this.#data = wanted === "FLOAT64" ? Float64Array.from(source) : Float32Array.from(source);
        }
        else {
            throw tensorError("A tensor needs an array of numbers, a Float32Array or a Float64Array");
        }
        validateTensor(this.#data);
    }
    /** @internal The elements themselves, not a copy. */
    get _data() {
        return this.#data;
    }
    get dtype() {
        return dtypeOf(this.#data);
    }
    /** Number of elements. */
    get dim() {
        return this.#data.length;
    }
    /** A copy of the elements: a `Float32Array` for `FLOAT32`, a `Float64Array` for `FLOAT64`. */
    toTypedArray() {
        return this.#data.slice();
    }
    /** A copy of the elements. */
    toArray() {
        return Array.from(this.#data);
    }
    toJSON() {
        return this.toArray();
    }
    /** The MQL literal, such as `tensor([1.0, 0.0], FLOAT32)`. */
    toString() {
        return formatTensor(this.#data, false);
    }
    /** @internal The literal, shortened for long tensors. */
    _summary() {
        return formatTensor(this.#data, true);
    }
    [Symbol.iterator]() {
        return this.toTypedArray().values();
    }
    /** Text for `console.log` in Node.js. */
    [Symbol.for("nodejs.util.inspect.custom")]() {
        return this._summary().replace("tensor", "Tensor");
    }
}
/** A node in a result. Can be passed back as a parameter, as in `RETURN PROPERTIES($node)`. */
export class GraphNode {
    /** Identifies the node inside its database. */
    id;
    /** Name of the node in MQL: bytes for a hex name, text otherwise (`_n5` if it is anonymous). */
    name;
    constructor(id, name) {
        this.id = id;
        this.name = name;
    }
    /** The name as text. */
    toString() {
        return typeof this.name === "string" ? this.name : formatHexBytes(this.name);
    }
}
/** An edge in a result. Can be passed back as a parameter, as in `RETURN LABELS($edge)`. */
export class GraphEdge {
    /** Identifies the edge inside its database. */
    id;
    /** Canonical graph name when served from a named graph or workspace. */
    graph;
    _qualifyDisplay;
    constructor(id, graph, qualifyDisplay) {
        this.id = id;
        if (graph !== undefined) {
            this.graph = graph;
        }
        this._qualifyDisplay = qualifyDisplay ?? graph !== undefined;
    }
    /** The identifier of the edge in MQL: `_e12` in single-graph queries, `_e12@finance` in multi-graph queries. */
    toString() {
        if (!this._qualifyDisplay || this.graph === undefined)
            return `_e${this.id}`;
        if (/^[A-Za-z_][A-Za-z0-9_-]*$/.test(this.graph)) {
            return `_e${this.id}@${this.graph}`;
        }
        const escaped = this.graph.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
        return `_e${this.id}@"${escaped}"`;
    }
}
/** A path in a result: `steps[i]` joins `nodes[i]` and `nodes[i + 1]`. */
export class GraphPath {
    nodes;
    steps;
    graph;
    constructor(nodes, steps, graph) {
        this.nodes = nodes;
        this.steps = steps;
        if (graph !== undefined) {
            this.graph = graph;
        }
    }
    get start() {
        return this.nodes[0];
    }
    get end() {
        return this.nodes[this.nodes.length - 1];
    }
    /** Number of edges. */
    get length() {
        return this.steps.length;
    }
    /** Text such as `(a)-[:KNOWS]->(b)<-[:LIKES]-(c)`. */
    toString() {
        let out = `(${this.start})`;
        this.steps.forEach(({ label, from }, i) => {
            const next = this.nodes[i + 1];
            out += from.id === this.nodes[i].id ? `-[:${label}]->(${next})` : `<-[:${label}]-(${next})`;
        });
        return out;
    }
}
function columnKey(col, stripPrefix) {
    return stripPrefix && col.startsWith("?") ? col.slice(1) : col;
}
function formatHexBytes(bytes) {
    let out = "0x";
    for (let i = 0; i < bytes.length; i += 1) {
        out += bytes[i].toString(16).padStart(2, "0");
    }
    return out;
}
function formatCell(val) {
    if (val === null || val === undefined)
        return "NULL";
    if (typeof val === "string")
        return val;
    if (typeof val === "number" || typeof val === "bigint" || typeof val === "boolean") {
        return String(val);
    }
    if (val instanceof Date)
        return val.toISOString();
    if (val instanceof Uint8Array)
        return formatHexBytes(val);
    if (val instanceof Tensor)
        return val._summary();
    if (val instanceof GraphNode || val instanceof GraphEdge || val instanceof GraphPath) {
        return val.toString();
    }
    if (Array.isArray(val)) {
        return `[${val.map(formatNested).join(", ")}]`;
    }
    const entries = Object.entries(val).map(([k, v]) => `${k}: ${formatNested(v)}`);
    return `{${entries.join(", ")}}`;
}
function formatNested(val) {
    return typeof val === "string" ? `"${val}"` : formatCell(val);
}
/** Formats materialized rows into an ASCII table matching the CLI, Python, and Node bindings. */
export function formatAsciiTable(columns, rows) {
    if (columns.length === 0)
        return "(Empty result set)";
    const formattedRows = rows.map((row) => row.map(formatCell));
    const widths = columns.map((h) => [...h].length);
    for (const row of formattedRows) {
        for (let i = 0; i < row.length; i += 1) {
            const len = [...row[i]].length;
            if (len > widths[i])
                widths[i] = len;
        }
    }
    const border = (fill) => `+${widths.map((w) => fill.repeat(w + 2)).join("+")}+\n`;
    let out = border("-");
    out += `|${columns.map((h, i) => ` ${h.padEnd(widths[i])} `).join("|")}|\n`;
    out += border("=");
    for (const row of formattedRows) {
        out += `|${row.map((cell, i) => ` ${cell.padEnd(widths[i])} `).join("|")}|\n`;
    }
    out += border("-");
    out += `(${rows.length} row${rows.length === 1 ? "" : "s"})`;
    return out;
}
/** A single materialized result row from an MQL query. */
export class Row {
    #columns;
    #values;
    constructor(columns, values) {
        this.#columns = columns;
        this.#values = values;
    }
    get columns() {
        return [...this.#columns];
    }
    get length() {
        return this.#values.length;
    }
    /** Access a cell by 0-based (or negative) column index. */
    at(index) {
        const resolved = index < 0 ? this.#values.length + index : index;
        if (resolved < 0 || resolved >= this.#values.length) {
            throw new TucoError("ERR_TUCODB_PARAMETER", "Row index out of range");
        }
        return this.#values[resolved];
    }
    /** Access a cell by column name (with or without leading `?`). */
    get(name) {
        const stripped = name.startsWith("?") ? name.slice(1) : name;
        const idx = this.#columns.findIndex((col) => col === name || (col.startsWith("?") ? col.slice(1) : col) === stripped);
        if (idx === -1) {
            throw new TucoError("ERR_TUCODB_PARAMETER", `Unknown column '${name}'`);
        }
        return this.#values[idx];
    }
    /** Return all cell values in projection order. */
    values() {
        return [...this.#values];
    }
    /** Convert this row into a plain JS object (strips leading `?` by default). */
    toObject(options) {
        const strip = options?.stripPrefix ?? true;
        const obj = {};
        for (let i = 0; i < this.#columns.length; i += 1) {
            obj[columnKey(this.#columns[i], strip)] = this.#values[i];
        }
        return obj;
    }
    toString() {
        const parts = this.#columns.map((col, i) => `${col}=${formatCell(this.#values[i])}`);
        return `Row(${parts.join(", ")})`;
    }
    [Symbol.iterator]() {
        return this.#values[Symbol.iterator]();
    }
}
/** Materialized result set returned by `Database.query()`. */
export class QueryResult {
    #columns;
    #rows;
    constructor(columns, rows) {
        this.#columns = columns;
        this.#rows = rows;
    }
    get columns() {
        return [...this.#columns];
    }
    get length() {
        return this.#rows.length;
    }
    /** Return the row at `index` (supports negative indexing). */
    at(index) {
        const resolved = index < 0 ? this.#rows.length + index : index;
        if (resolved < 0 || resolved >= this.#rows.length) {
            throw new TucoError("ERR_TUCODB_PARAMETER", "QueryResult index out of range");
        }
        return new Row(this.#columns, this.#rows[resolved]);
    }
    /** Return all rows as an array of `Row` handles. */
    rows() {
        return this.#rows.map((vals) => new Row(this.#columns, vals));
    }
    /** Convert all rows into an array of plain JS objects. */
    toObjects(options) {
        const strip = options?.stripPrefix ?? true;
        const keys = this.#columns.map((c) => columnKey(c, strip));
        return this.#rows.map((vals) => {
            const obj = {};
            for (let i = 0; i < keys.length; i += 1) {
                obj[keys[i]] = vals[i];
            }
            return obj;
        });
    }
    /** Render this result set as an ASCII table. */
    toString() {
        return formatAsciiTable(this.#columns, this.#rows);
    }
    *[Symbol.iterator]() {
        for (const vals of this.#rows) {
            yield new Row(this.#columns, vals);
        }
    }
}
