// Names in MQL. A label or property is written as it is (:Person, ?n.age) only if it is a plain word: MQL
// has no quotes for the others, which a .qm file may have ("edge with spaces"). Those are looked for in
// the text of LABELS() and PROPERTIES() instead, which is slower.

const IDENT = /^[A-Za-z_]\w*$/;
export const isPlain = (name) => IDENT.test(name);

/** name in quotes, as a pattern inside an MQL string. */
const inText = (name, after = "") => JSON.stringify(JSON.stringify(name).replace(/[\\^$.*+?()[\]{}|]/g, "\\$&") + after);

/** The start of a query on nodes (kind "node") or edges with a label: MATCH, and WHERE if it needs one. */
export function matchLabel(kind, label, v, { from = "", to = "" } = {}, key = null) {
  const own = isPlain(label) ? ` :${label}` : "";
  const where = [
    own ? null : `REGEX(STR(LABELS(${v})), ${inText(label)})`,
    key == null ? null : isPlain(key) ? `${v}.${key} IS NOT NULL` : `REGEX(STR(PROPERTIES(${v})), ${inText(key, ":")})`,
  ].filter(Boolean);
  const pattern = kind === "node" ? `(${v}${own})` : `(${from})-[${v}${own}]->(${to})`;
  return `MATCH ${pattern}${where.length ? `\nWHERE ${where.join(" AND ")}` : ""}`;
}

/** What gives a property of v; all of them if its name can't be written. */
export const property = (v, key) => (isPlain(key) ? `${v}.${key}` : `PROPERTIES(${v})`);
