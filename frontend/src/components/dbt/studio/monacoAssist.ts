import type { Monaco } from "@monaco-editor/react";
import type { editor, IDisposable, languages, Position } from "monaco-editor";
import { completionContextAt, referencedNodes } from "../jinjaContext";
import {
  findRef, findSource, sourceNameList, tablesOfSource, type IndexView, type RefEntry, type SourceEntry,
} from "../manifestIndex";

/**
 * The manifest index as the language providers see it. Monaco's providers are global and
 * registered once per page load; the Studio on screen is the only one, so a module-level slot
 * (set by `useManifestIndex`) is the whole contract. `null` = no suggestions.
 */
let view: IndexView | null = null;
export function setAssistView(v: IndexView | null): void {
  view = v;
}
export function getAssistView(): IndexView | null {
  return view;
}

const esc = (s: string) => s.replace(/[\\$}]/g, "\\$&");

type Item = languages.CompletionItem;

function colItems(m: Monaco, range: languages.CompletionItem["range"], from: string, cols: RefEntry["columns"] | SourceEntry["columns"]): Item[] {
  return cols.map((c) => ({
    label: c.name,
    kind: m.languages.CompletionItemKind.Field,
    insertText: c.name,
    detail: `${c.data_type ?? "column"} · ${from}`,
    documentation: c.description ?? undefined,
    sortText: `1_${c.name}`,
    range,
  }));
}

/** Completion for `ref('…')`, `source('…','…')`, macros, and the columns of the nodes a file uses. */
export function registerDbtAssist(monaco: Monaco): IDisposable {
  return monaco.languages.registerCompletionItemProvider("dbt-sql", {
    triggerCharacters: ["'", '"', ",", ".", "("],
    provideCompletionItems(model: editor.ITextModel, position: Position) {
      const v = view;
      if (!v) return { suggestions: [] };
      const text = model.getValue();
      const ctx = completionContextAt(text, model.getOffsetAt(position));
      if (!ctx) return { suggestions: [] };
      const K = monaco.languages.CompletionItemKind;
      const rangeOf = (start: number, end: number) => {
        const s = model.getPositionAt(start);
        const e = model.getPositionAt(end);
        return { startLineNumber: s.lineNumber, startColumn: s.column, endLineNumber: e.lineNumber, endColumn: e.column };
      };

      if (ctx.kind === "ref") {
        const range = rangeOf(ctx.start, ctx.end);
        return {
          suggestions: v.refs.map((r) => ({
            label: r.name,
            kind: r.resourceType === "model" ? K.Class : r.resourceType === "seed" ? K.File : K.Struct,
            insertText: r.name,
            detail: r.resourceType + (r.schema ? ` · ${r.schema}` : ""),
            documentation: r.path ?? undefined,
            range,
          })),
        };
      }
      if (ctx.kind === "source") {
        const range = rangeOf(ctx.start, ctx.end);
        if (ctx.level === 0) {
          return { suggestions: sourceNameList(v).map((s) => ({ label: s, kind: K.Module, insertText: s, detail: "source", range })) };
        }
        return {
          suggestions: tablesOfSource(v, ctx.source ?? "").map((t) => ({
            label: t.table,
            kind: K.Struct,
            insertText: t.table,
            detail: `source ${t.source}` + (t.schema ? ` · ${t.schema}` : ""),
            range,
          })),
        };
      }
      if (ctx.kind === "macro") {
        const range = rangeOf(ctx.start, ctx.end);
        return {
          suggestions: v.macros.map((mc) => ({
            label: { label: mc.name, description: mc.package },
            kind: K.Function,
            // A snippet with one tab stop per argument; `$`, `}` and `\` in a name are escaped.
            insertText: `${mc.name}(${mc.arguments.map((a, i) => `\${${i + 1}:${esc(a)}}`).join(", ")})`,
            insertTextRules: monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet,
            detail: `${mc.package}.${mc.name}(${mc.arguments.join(", ")})`,
            documentation: mc.path ?? undefined,
            // The project's own macros sort first.
            sortText: `${mc.rank}_${mc.name}`,
            filterText: mc.name,
            range,
          })),
        };
      }
      // Plain SQL: the columns of every node this file refs or selects from a source.
      const word = model.getWordUntilPosition(position);
      const range = { startLineNumber: position.lineNumber, startColumn: word.startColumn, endLineNumber: position.lineNumber, endColumn: word.endColumn };
      const used = referencedNodes(text);
      const out: Item[] = [];
      for (const name of used.refs) {
        const r = findRef(v, name, null);
        if (r) out.push(...colItems(monaco, range, name, r.columns));
      }
      for (const s of used.sources) {
        const e = findSource(v, s.source, s.table);
        if (e) out.push(...colItems(monaco, range, `${s.source}.${s.table}`, e.columns));
      }
      return { suggestions: out };
    },
  });
}
