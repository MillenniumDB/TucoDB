import { Tensor } from "./tensor.js";
import type { QueryValue } from "./types.js";

function formatCell(value: QueryValue): string {
  if (value === null) return "NULL";
  if (typeof value === "boolean") return value ? "true" : "false";
  if (typeof value === "number" || typeof value === "bigint") return String(value);
  if (typeof value === "string") return value;
  if (value instanceof Date) return value.toISOString();
  if (value instanceof Uint8Array) {
    return "0x" + Array.from(value, (b) => b.toString(16).padStart(2, "0").toUpperCase()).join("");
  }
  if (value instanceof Tensor) return value.toString();
  if (Array.isArray(value)) return "[" + value.map(formatNested).join(", ") + "]";
  if (typeof value === "object") {
    return "{" + Object.entries(value).map(([k, v]) => `${k}: ${formatNested(v)}`).join(", ") + "}";
  }
  return String(value);
}

function formatNested(value: QueryValue): string {
  return typeof value === "string" ? `"${value}"` : formatCell(value);
}

/** Formats a result set as an ASCII table matching the `hupaludb` CLI / bindings style. */
export function formatTable(columns: string[], rows: QueryValue[][]): string {
  if (columns.length === 0) return "(Empty result set)";
  const formatted = rows.map((row) => row.map(formatCell));
  const widths = columns.map((c) => c.length);
  for (const row of formatted) {
    row.forEach((cell, i) => {
      if (i < widths.length) widths[i] = Math.max(widths[i], cell.length);
    });
  }
  const border = (fill: string) => "+" + widths.map((w) => fill.repeat(w + 2)).join("+") + "+\n";
  let out = border("-");
  out += "|" + columns.map((c, i) => ` ${c.padEnd(widths[i])} `).join("|") + "|\n";
  out += border("=");
  for (const row of formatted) {
    out += "|" + row.map((cell, i) => ` ${cell.padEnd(widths[i])} `).join("|") + "|\n";
  }
  out += border("-");
  out += `(${rows.length} row${rows.length === 1 ? "" : "s"})`;
  return out;
}