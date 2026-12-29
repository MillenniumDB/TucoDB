// The MQL editor: one CodeMirror view per query tab, so each tab keeps its own text, cursor and
// undo history. Colours come from the --syn-* tokens, so it follows light and dark by itself.

import {
  EditorState, EditorView, HighlightStyle, Prec, autocompletion, bracketMatching, closeBrackets,
  closeBracketsKeymap, completionKeymap, defaultKeymap, drawSelection, dropCursor, highlightActiveLine,
  highlightActiveLineGutter, highlightSelectionMatches, highlightSpecialChars, history, historyKeymap,
  indentOnInput, indentWithTab, keymap, lineNumbers, placeholder, rectangularSelection, searchKeymap,
  syntaxHighlighting, tags as t, toggleComment,
} from "../../vendor/codemirror/codemirror.js";
import { mql, mqlCompletions } from "./mql.js";
import { findBar } from "./search.js";

const highlight = HighlightStyle.define([
  { tag: t.keyword, color: "var(--syn-kw)", fontWeight: "600" },
  { tag: t.atom, color: "var(--syn-kw)" },
  { tag: t.variableName, color: "var(--syn-var)" },
  { tag: t.special(t.variableName), color: "var(--syn-var)", fontStyle: "italic" },
  { tag: t.function(t.variableName), color: "var(--syn-fn)" },
  { tag: t.typeName, color: "var(--syn-lab)" },
  { tag: t.propertyName, color: "var(--tx)" },
  { tag: t.number, color: "var(--syn-num)" },
  { tag: t.string, color: "var(--syn-str)" },
  { tag: t.comment, color: "var(--tx3)", fontStyle: "italic" },
  { tag: t.operator, color: "var(--tx2)" },
]);

const theme = EditorView.theme({
  "&": { height: "100%", fontSize: "var(--fs-code)", color: "var(--tx)", backgroundColor: "transparent" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "var(--font-mono)", lineHeight: "1.7" },
  ".cm-content": { padding: "10px 0", caretColor: "var(--acc)" },
  ".cm-line": { padding: "0 16px 0 8px" },
  // Solid: a long line scrolled sideways goes under the line numbers, which stay in place
  ".cm-gutters": { backgroundColor: "var(--code-bg)", color: "var(--tx3)", border: "none" },
  ".cm-lineNumbers .cm-gutterElement": { padding: "0 4px 0 14px", minWidth: "28px" },
  ".cm-activeLine": { backgroundColor: "color-mix(in oklch, var(--s2) 55%, transparent)" },
  ".cm-activeLineGutter": { backgroundColor: "transparent", color: "var(--tx2)" },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--acc)", borderLeftWidth: "2px" },
  "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, ::selection":
    { backgroundColor: "var(--acc-soft) !important" },
  ".cm-selectionMatch": { backgroundColor: "color-mix(in oklch, var(--acc) 10%, transparent)" },
  "&.cm-focused .cm-matchingBracket": { backgroundColor: "var(--acc-soft)", outline: "1px solid var(--acc-line)" },
  ".cm-placeholder": { color: "var(--tx3)" },
  ".cm-tooltip": {
    backgroundColor: "var(--s1)", color: "var(--tx)", border: "none",
    borderRadius: "var(--r2)", boxShadow: "var(--pop-shadow)", overflow: "hidden",
  },
  ".cm-tooltip.cm-tooltip-autocomplete > ul": { fontFamily: "var(--font-mono)", maxHeight: "16em", padding: "4px" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li": { padding: "3px 8px", borderRadius: "var(--r1)" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li[aria-selected]": { backgroundColor: "var(--acc-soft)", color: "var(--tx)" },
  ".cm-completionDetail": { color: "var(--tx3)", fontStyle: "normal", marginLeft: "1em", fontFamily: "var(--font-ui)", fontSize: "11px" },
  ".cm-completionMatchedText": { textDecoration: "none", color: "var(--acc)", fontWeight: "600" },
  // The find widget (search.js) is CodeMirror's top panel, lifted out of the flow to float at the
  // top right over the text; it styles itself with our classes.
  ".cm-panels": { backgroundColor: "transparent", color: "var(--tx)" },
  ".cm-panels.cm-panels-top": {
    position: "absolute", top: "8px", right: "14px", left: "auto", zIndex: "20", border: "none",
  },
  ".cm-searchMatch": { backgroundColor: "color-mix(in oklch, var(--warn) 28%, transparent)", borderRadius: "2px" },
  ".cm-searchMatch.cm-searchMatch-selected": { backgroundColor: "color-mix(in oklch, var(--acc) 38%, transparent)" },
});

/**
 * Create an editor in `parent`.
 *   onRun(mode)   called by Ctrl+Enter ("run") and Ctrl+Shift+Enter ("analyze")
 *   selectAll     start with the whole doc selected
 *   schema()      promise of the target database's labels and keys, or null (for completions)
 * Returns { view, text(), selection(), focus(), destroy() }.
 */
export function createEditor(parent, { doc = "", selectAll = false, placeholder: hint, onRun, onChange, schema }) {
  const runKeys = Prec.highest(keymap.of([
    { key: "Mod-Enter", run: () => { onRun("run"); return true; } },
    { key: "Shift-Mod-Enter", run: () => { onRun("analyze"); return true; } },
  ]));

  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc,
      // All selected: typing replaces it, Ctrl+Enter runs it.
      selection: selectAll ? { anchor: 0, head: doc.length } : undefined,
      extensions: [
        runKeys,
        lineNumbers(), highlightActiveLineGutter(), highlightActiveLine(), highlightSpecialChars(),
        history(), drawSelection(), dropCursor(), rectangularSelection(), EditorState.allowMultipleSelections.of(true),
        indentOnInput(), bracketMatching(), closeBrackets(), highlightSelectionMatches(),
        autocompletion({ override: [mqlCompletions(schema)], icons: false }),
        // Completion keys first, so Enter and Tab accept a suggestion before inserting a newline or indent.
        keymap.of([
          ...completionKeymap, ...closeBracketsKeymap,
          { key: "Mod-/", run: toggleComment },
          ...defaultKeymap, ...searchKeymap, ...historyKeymap,
          indentWithTab,
        ]),
        findBar, mql, syntaxHighlighting(highlight), theme,
        hint ? placeholder(hint) : [],
        onChange ? EditorView.updateListener.of((u) => { if (u.docChanged) onChange(); }) : [],
        EditorView.contentAttributes.of({ "aria-label": "MQL editor", spellcheck: "false" }),
      ],
    }),
  });

  return {
    view,
    text: () => view.state.doc.toString(),
    /** Replace the whole text (one undo step). */
    setText: (text) => view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } }),
    /** The selected text, joined if there are several ranges; "" when nothing is selected. */
    selection: () => view.state.selection.ranges.filter((r) => !r.empty).map((r) => view.state.sliceDoc(r.from, r.to)).join("\n"),
    focus: () => view.focus(),
    destroy: () => view.destroy(),
  };
}

/** A read-only, highlighted view of a query (the snippet preview): the editor's colors, no gutter. */
export function createPreview(parent, text) {
  return new EditorView({
    parent,
    state: EditorState.create({
      doc: text,
      extensions: [
        mql, syntaxHighlighting(highlight), theme, EditorView.lineWrapping,
        EditorView.editable.of(false), EditorState.readOnly.of(true),
        EditorView.theme({ ".cm-content": { padding: "0" }, ".cm-line": { padding: "0" } }),
      ],
    }),
  });
}
