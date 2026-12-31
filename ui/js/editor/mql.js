// MQL for CodeMirror: a tokenizer for highlighting, and completions for keywords, functions,
// variables in the query, and the labels and property keys of the target database.
// Word lists follow src/query/parser/lexer.rs and docs/reference/mql.md.

import { StreamLanguage } from "../../vendor/codemirror/codemirror.js";

export const KEYWORDS = [
  "MATCH", "OPTIONAL", "WHERE", "RETURN", "DISTINCT", "ORDER", "BY", "ASC", "DESC", "LIMIT", "OFFSET", "SKIP",
  "GROUP", "HAVING", "UNION", "ALL", "AS", "LET", "WITH", "YIELD", "CALL",
  "INSERT", "SET", "REMOVE", "DELETE", "DETACH", "CREATE", "DROP", "SHOW", "DESCRIBE", "INDEX", "INDEXES", "TEXT", "BM25",
  "AND", "OR", "NOT", "IS", "EXISTS", "EXPLAIN", "ANALYZE",
  "ANY", "SHORTEST", "ALL", "WALK", "WALKS", "TRAIL", "TRAILS", "SIMPLE", "ACYCLIC", "GROUPS", "INCOMING", "OUTGOING",
];
const ATOMS = ["TRUE", "FALSE", "NULL"];
export const FUNCTIONS = [
  "COUNT", "SUM", "AVG", "MIN", "MAX", "COLLECT",
  "LABELS", "PROPERTIES", "LEN", "STR", "NORMALIZE", "REGEX", "EDIT_DISTANCE", "LCS", "COALESCE",
  "DATE", "TIME", "DATETIME", "DECIMAL", "TENSOR",
  "COSINE_SIMILARITY", "COSINE_DISTANCE", "DOT_PRODUCT", "EUCLIDEAN_DISTANCE", "MANHATTAN_DISTANCE",
  "NODE_LABELS", "EDGE_LABELS", "PROPERTY_KEYS", "TEXT_SEARCH", "BM25_SEARCH", "HYBRID_SEARCH",
];
const KW = new Set(KEYWORDS);
const AT = new Set(ATOMS);
const FN = new Set(FUNCTIONS);

/** Read a quoted string to its closing quote (or the line end). */
function quoted(stream, quote) {
  let escaped = false;
  while (!stream.eol()) {
    const c = stream.next();
    if (c === quote && !escaped) return;
    escaped = !escaped && c === "\\";
  }
}

export const mql = StreamLanguage.define({
  name: "mql",
  token(stream) {
    if (stream.eatSpace()) return null;
    if (stream.match("//")) {
      stream.skipToEnd();
      return "comment";
    }
    // Raw strings: r"..." r'...' r#"..."# (no escapes).
    const raw = stream.match(/^[rR](#?)(["'])/);
    if (raw) {
      const end = raw[2] + raw[1];
      while (!stream.eol() && !stream.match(end)) stream.next();
      return "string";
    }
    const ch = stream.peek();
    if (ch === '"' || ch === "'") {
      stream.next();
      quoted(stream, ch);
      return "string";
    }
    if (stream.match(/^\?[A-Za-z_]\w*/)) return "variableName";
    if (stream.match(/^\$[A-Za-z_]\w*/)) return "variableName.special";
    if (stream.match(/^:[A-Za-z_]\w*/)) return "typeName";
    if (stream.match(/^0[xX][0-9a-fA-F]+/) || stream.match(/^\d+(\.\d+)?([eE][+-]?\d+)?/)) return "number";
    const word = stream.match(/^[A-Za-z_]\w*/);
    if (word) {
      if (stream.string[stream.start - 1] === ".") return "propertyName";
      const upper = word[0].toUpperCase();
      if (AT.has(upper)) return "atom";
      if (FN.has(upper) && /^\s*\(/.test(stream.string.slice(stream.pos))) return "variableName.function";
      if (KW.has(upper)) return "keyword";
      return "name";
    }
    if (stream.match(/^(->|<-|<>|!=|==|<=|>=|[-+*/%=<>!|])/)) return "operator";
    stream.next();
    return null;
  },
  languageData: {
    commentTokens: { line: "//" },
    closeBrackets: { brackets: ["(", "[", "{", '"', "'"] },
  },
});

/**
 * Completion source. schema() returns a promise of { nodeLabels, edgeLabels, keys } (each a list of
 * { name, count }) for the target database, or null when there is none.
 */
export function mqlCompletions(schema) {
  return async (ctx) => {
    const before = ctx.state.sliceDoc(0, ctx.pos);

    // ?var.prop -> property keys
    const prop = ctx.matchBefore(/\?\w+\.\w*/);
    if (prop) {
      const s = await safe(schema);
      if (!s) return null;
      return { from: prop.from + prop.text.indexOf(".") + 1, options: s.keys.map((k) => named(k, "property", "property")), validFor: /^\w*$/ };
    }

    // :Label -> node labels inside ( ), edge labels inside [ ]
    // A label follows "(", "[", a space, a ?var or another label; never a map key ({name: ...}).
    const label = ctx.matchBefore(/:\w*/);
    if (label && /(^|[\s([]|\?\w+|:\w+)$/.test(before.slice(0, label.from))) {
      const s = await safe(schema);
      if (!s) return null;
      const inEdge = before.lastIndexOf("[") > before.lastIndexOf("(");
      const list = inEdge ? s.edgeLabels : s.nodeLabels;
      return { from: label.from + 1, options: list.map((l) => named(l, inEdge ? "edge label" : "node label", "type")), validFor: /^\w*$/ };
    }

    // ?var -> the variables already used in the query
    const variable = ctx.matchBefore(/\?\w*/);
    if (variable) {
      const seen = new Set(ctx.state.doc.toString().match(/\?[A-Za-z_]\w*/g) ?? []);
      seen.delete(variable.text);
      return { from: variable.from, options: [...seen].map((v) => ({ label: v, type: "variable" })), validFor: /^\?\w*$/ };
    }

    // words -> keywords and functions
    const word = ctx.matchBefore(/\w+/);
    if (!word && !ctx.explicit) return null;
    return {
      from: word ? word.from : ctx.pos,
      options: [
        ...KEYWORDS.map((k) => ({ label: k, type: "keyword" })),
        ...ATOMS.map((k) => ({ label: k, type: "constant" })),
        ...FUNCTIONS.map((f) => ({ label: f, type: "function", apply: `${f}(`, detail: "()" })),
      ],
      validFor: /^\w*$/,
    };
  };
}

function named({ name, count }, detail, type) {
  return { label: name, type, detail: `${detail} · ${count.toLocaleString("en-US")}`, boost: Math.min(count, 1e9) / 1e9 };
}

async function safe(schema) {
  try {
    return await schema();
  } catch {
    return null;
  }
}
