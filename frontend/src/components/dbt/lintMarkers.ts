import type { DbtLintDiagnosticDto } from "@/api/generated/model";

/** The shape of a Monaco `IMarkerData`, kept free of the `monaco-editor` import so it stays out of the entry chunk. */
export interface LintMarker {
  severity: number;
  message: string;
  source: string;
  code: string;
  startLineNumber: number;
  startColumn: number;
  endLineNumber: number;
  endColumn: number;
}

/** `monaco.MarkerSeverity.Warning`: sqlfluff reports style and correctness hints, not parse failures. */
export const MARKER_WARNING = 4;

/** What the Problems list shows: the diagnostic with its position clamped into the text. */
export interface Problem {
  rule: string;
  message: string;
  line: number;
  column: number;
}

const clampInt = (n: number | null | undefined, min: number, max: number, fallback: number) =>
  typeof n === "number" && Number.isFinite(n) ? Math.min(max, Math.max(min, Math.trunc(n))) : fallback;

/**
 * Positions are 1-based (the contract) and clamped into `text`: a stale or off-by-one server
 * answer must not put a marker outside the model, where Monaco would throw or hide it.
 * Without an end, the marker covers the rest of the word at the start (at least one character).
 */
export function diagnosticsToMarkers(
  diagnostics: readonly DbtLintDiagnosticDto[],
  text: string,
  severity = MARKER_WARNING,
): LintMarker[] {
  const lines = text.split("\n").map((l) => l.replace(/\r$/, ""));
  const lastLine = Math.max(1, lines.length);
  const lenOf = (line: number) => (lines[line - 1] ?? "").length;
  return diagnostics.map((d) => {
    const startLineNumber = clampInt(d.line, 1, lastLine, 1);
    const startColumn = clampInt(d.column, 1, lenOf(startLineNumber) + 1, 1);
    let endLineNumber = startLineNumber;
    let endColumn: number;
    if (d.end_line != null && d.end_column != null) {
      endLineNumber = clampInt(d.end_line, startLineNumber, lastLine, startLineNumber);
      endColumn = clampInt(d.end_column, 1, lenOf(endLineNumber) + 1, startColumn + 1);
    } else {
      const rest = (lines[startLineNumber - 1] ?? "").slice(startColumn - 1);
      const word = /^\w+/.exec(rest)?.[0].length ?? 1;
      endColumn = startColumn + Math.max(1, word);
    }
    if (endLineNumber === startLineNumber && endColumn <= startColumn) endColumn = startColumn + 1;
    return { severity, message: d.message, source: "sqlfluff", code: d.rule, startLineNumber, startColumn, endLineNumber, endColumn };
  });
}

/** Problems sorted by position, so the list reads top to bottom like the file. */
export function toProblems(diagnostics: readonly DbtLintDiagnosticDto[], text: string): Problem[] {
  return diagnosticsToMarkers(diagnostics, text)
    .map((m, i) => ({ rule: m.code, message: m.message, line: m.startLineNumber, column: m.startColumn, i }))
    .sort((a, b) => a.line - b.line || a.column - b.column || a.i - b.i)
    .map(({ rule, message, line, column }) => ({ rule, message, line, column }));
}

const KEY_PREFIX = "egret:dbt:lint-on-save:";

/** "Lint on save" is a per-viewer preference (FE-DATA-3), default off; every access wrapped. */
export function loadLintOnSave(user: string): boolean {
  try {
    return localStorage.getItem(KEY_PREFIX + user) === "1";
  } catch {
    return false;
  }
}

export function saveLintOnSave(user: string, on: boolean): void {
  try {
    if (on) localStorage.setItem(KEY_PREFIX + user, "1");
    else localStorage.removeItem(KEY_PREFIX + user);
  } catch {
    /* blocked storage: the option just does not persist */
  }
}
