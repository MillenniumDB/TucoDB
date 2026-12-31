import { Tensor } from "./tensor.js";
import type { ParamValue, Params, QueryValue } from "./types.js";

const MAX_SAFE = 9007199254740991;
const MIN_SAFE = -9007199254740991;

// Envelope tags recognized when decoding server output (`label`/`key`/`path` are output-only).
const ENVELOPE_TAGS = new Set([
  "i64",
  "f64",
  "dec",
  "dt",
  "dict",
  "node",
  "edge",
  "label",
  "key",
  "tensor",
  "path",
]);

// --- base64 (atob/btoa exist in Node >= 16 and browsers; zero dependencies) ---

function bytesToBase64(bytes: Uint8Array): string {
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

function base64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function hexToBytes(hex: string): Uint8Array {
  const s = hex.startsWith("0x") ? hex.slice(2) : hex;
  const out = new Uint8Array(s.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(s.substr(i * 2, 2), 16);
  return out;
}

// --- decoding (wire -> JS), matching bindings/node/src/values.rs ---

function decodeDateTime(kind: string, iso: string): Date | string {
  if (kind !== "datetime") return iso;
  const hasTz = /Z$|[+-]\d{2}:\d{2}$/.test(iso);
  const d = new Date(hasTz ? iso : `${iso}Z`);
  const ms = d.getTime();
  if (Number.isNaN(ms) || ms < -8_640_000_000_000_000 || ms > 8_640_000_000_000_000) {
    return iso;
  }
  return d;
}

function decodeNode(env: Record<string, unknown>): string | Uint8Array {
  const kind = env.kind as string;
  const v = env.v as string;
  if (kind === "uint64") return `_n${v}`;
  if (kind === "hex") return hexToBytes(v);
  return v; // string name or canonical uuid
}

function decodeTensor(env: Record<string, unknown>): Tensor {
  const dtype = (env.dtype as string) === "FLOAT64" ? "FLOAT64" : "FLOAT32";
  const bytes = base64ToBytes(env.b64 as string);
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (dtype === "FLOAT32") {
    const arr = new Float32Array(bytes.byteLength / 4);
    for (let i = 0; i < arr.length; i++) arr[i] = view.getFloat32(i * 4, true);
    return new Tensor(arr);
  }
  const arr = new Float64Array(bytes.byteLength / 8);
  for (let i = 0; i < arr.length; i++) arr[i] = view.getFloat64(i * 8, true);
  return new Tensor(arr);
}

function nodeDisplayName(env: Record<string, unknown>): string {
  return env.kind === "uint64" ? `_n${env.v}` : (env.v as string);
}

function decodePath(env: Record<string, unknown>): string {
  const nodes = (env.nodes as Record<string, unknown>[]).map(nodeDisplayName);
  const steps = env.steps as { label: string; inverse: boolean }[];
  let out = `(${nodes[0] ?? ""})`;
  steps.forEach((step, i) => {
    const arrow = step.inverse ? "<-[" : "-[";
    const tail = step.inverse ? "]-" : "]->";
    out += `${arrow}:${step.label}${tail}(${nodes[i + 1] ?? "?"})`;
  });
  return out;
}

/** Decodes a typed wire value into the JS representation used by the official clients. */
export function decodeValue(v: unknown): QueryValue {
  if (v === null || typeof v !== "object") return v as QueryValue;
  if (Array.isArray(v)) return v.map(decodeValue);
  const obj = v as Record<string, unknown>;
  const tag = obj["$t"];
  if (typeof tag === "string" && ENVELOPE_TAGS.has(tag)) {
    switch (tag) {
      case "i64":
        return BigInt(obj.v as string);
      case "f64":
        return Number(obj.v as string);
      case "dec":
        return obj.v as string;
      case "dt":
        return decodeDateTime(obj.kind as string, obj.v as string);
      case "node":
        return decodeNode(obj);
      case "edge": {
        const g = obj.graph;
        if (typeof g === "string") {
          if (/^[A-Za-z_][A-Za-z0-9_-]*$/.test(g)) return `_e${obj.id}@${g}`;
          const escaped = g.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
          return `_e${obj.id}@"${escaped}"`;
        }
        return `_e${obj.id}`;
      }
      case "label":
      case "key":
        return obj.v as string;
      case "dict": {
        const inner = obj.v as Record<string, unknown>;
        const out: Record<string, QueryValue> = {};
        for (const k of Object.keys(inner)) out[k] = decodeValue(inner[k]);
        return out;
      }
      case "tensor":
        return decodeTensor(obj);
      case "path":
        return decodePath(obj);
    }
  }
  const out: Record<string, QueryValue> = {};
  for (const k of Object.keys(obj)) out[k] = decodeValue(obj[k]);
  return out;
}

// --- encoding (JS -> wire params), matching bindings/node/src/values.rs ---

function encodeTensor(t: Tensor): Record<string, unknown> {
  const arr = t.toTypedArray();
  const bytes = new Uint8Array(arr.length * (t.dtype === "FLOAT32" ? 4 : 8));
  const view = new DataView(bytes.buffer);
  for (let i = 0; i < arr.length; i++) {
    if (t.dtype === "FLOAT32") view.setFloat32(i * 4, arr[i], true);
    else view.setFloat64(i * 8, arr[i], true);
  }
  return { $t: "tensor", dtype: t.dtype, dim: t.dim, b64: bytesToBase64(bytes) };
}

/** Encodes a JS parameter value into its typed wire representation. */
export function encodeParam(value: ParamValue): unknown {
  if (value === null || value === undefined) return null;
  if (typeof value === "boolean") return value;
  if (typeof value === "number") {
    if (Number.isFinite(value)) {
      if (Number.isInteger(value) && !Number.isSafeInteger(value)) {
        return { $t: "i64", v: String(value) };
      }
      return value;
    }
    if (Number.isNaN(value)) return { $t: "f64", v: "NaN" };
    return { $t: "f64", v: value > 0 ? "Infinity" : "-Infinity" };
  }
  if (typeof value === "bigint") {
    if (value >= BigInt(MIN_SAFE) && value <= BigInt(MAX_SAFE)) return Number(value);
    return { $t: "i64", v: value.toString() };
  }
  if (typeof value === "string") return value;
  if (value instanceof Tensor) return encodeTensor(value);
  if (value instanceof Float32Array || value instanceof Float64Array) {
    return encodeTensor(new Tensor(value));
  }
  if (value instanceof Date) {
    if (Number.isNaN(value.getTime())) throw new TypeError("Invalid Date parameter (NaN)");
    return { $t: "dt", kind: "datetime", v: value.toISOString() };
  }
  if (Array.isArray(value)) return value.map(encodeParam);
  if (value instanceof Uint8Array) {
    throw new TypeError("Uint8Array is not a supported parameter type");
  }
  if (typeof value === "object") {
    const inner: Record<string, unknown> = {};
    for (const k of Object.keys(value)) inner[k] = encodeParam(value[k]);
    return { $t: "dict", v: inner };
  }
  throw new TypeError(`Unsupported parameter type '${typeof value}'`);
}

export function encodeParams(params?: Params): Record<string, unknown> | undefined {
  if (params === undefined || params === null) return undefined;
  const out: Record<string, unknown> = {};
  for (const k of Object.keys(params)) out[k] = encodeParam(params[k]);
  return out;
}