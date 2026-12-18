import type { TensorDType } from "./types.js";

function normalizeDType(name: string): "FLOAT32" | "FLOAT64" {
  switch (name.toUpperCase()) {
    case "FLOAT32":
    case "F32":
      return "FLOAT32";
    case "FLOAT64":
    case "F64":
    case "DOUBLE":
      return "FLOAT64";
    default:
      throw new TypeError(`Unknown tensor dtype '${name}'`);
  }
}

/** A 1D floating-point tensor (`FLOAT32` or `FLOAT64`), as a parameter or in a result. */
export class Tensor implements Iterable<number> {
  private readonly _data: Float32Array | Float64Array;
  private readonly _dtype: "FLOAT32" | "FLOAT64";

  constructor(values: readonly number[], dtype?: TensorDType);
  constructor(values: Float32Array | Float64Array | Tensor);
  constructor(values: readonly number[] | Float32Array | Float64Array | Tensor, dtype?: TensorDType) {
    if (values instanceof Tensor) {
      this._data = values._data.slice();
      this._dtype = values._dtype;
      return;
    }
    if (values instanceof Float32Array) {
      this._data = values.slice();
      this._dtype = "FLOAT32";
      return;
    }
    if (values instanceof Float64Array) {
      this._data = values.slice();
      this._dtype = "FLOAT64";
      return;
    }
    this._dtype = normalizeDType(dtype ?? "FLOAT32");
    this._data =
      this._dtype === "FLOAT32" ? Float32Array.from(values) : Float64Array.from(values);
  }

  get dtype(): "FLOAT32" | "FLOAT64" {
    return this._dtype;
  }

  get dim(): number {
    return this._data.length;
  }

  /** A copy of the elements as a `Float32Array` or `Float64Array`. */
  toTypedArray(): Float32Array | Float64Array {
    return this._data.slice();
  }

  /** A copy of the elements as a plain number array. */
  toArray(): number[] {
    return Array.from(this._data);
  }

  toJSON(): number[] {
    return this.toArray();
  }

  /** The MQL literal, such as `tensor([1.0, 0.0], FLOAT32)`. */
  toString(): string {
    const cells = Array.from(this._data, (x) => (Number.isInteger(x) ? x.toFixed(1) : String(x)));
    return `tensor([${cells.join(", ")}], ${this._dtype})`;
  }

  [Symbol.iterator](): IterableIterator<number> {
    return this._data[Symbol.iterator]();
  }
}