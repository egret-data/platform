import { useCallback, useRef, useState } from "react";
import { dbtFormat, dbtLint } from "@/api/generated/dbt/dbt";
import type { DbtLintDiagnosticDto } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "../dbtErrors";
import { useNotReadyRefresh } from "./session";

/** What the last Lint left for one file. `text` is the text it was computed against. */
export type LintState =
  | { status: "idle" }
  | { status: "running"; path: string }
  | { status: "done"; path: string; text: string; diagnostics: DbtLintDiagnosticDto[]; fixed: boolean }
  | { status: "error"; path: string; message: string };

export type FormatOutcome =
  | { kind: "changed"; formatted: string }
  | { kind: "unchanged" }
  | { kind: "error"; message: string };

export type FixOutcome =
  | { kind: "fixed"; fixed: string }
  | { kind: "nothing" }
  | { kind: "error"; message: string };

/** The words for an error of Lint, Format or Fix: 501 says the server cannot do it yet (FE-COPY-2). */
export function lintErrorMessage(e: unknown, what: "Lint" | "Format" | "Fix"): string {
  switch (dbtErrorKind(e)) {
    case "not_implemented":
      return `${what} is not supported on this server yet.`;
    case "dbt_not_configured":
    case "session_tls_failed":
    case "session_busy":
    case "session_not_ready":
    case "forbidden":
    case "feature_disabled":
      return dbtErrorMessage(e, `${what} failed.`);
    default:
      // 400 and the rest: the server's own sentence says what is wrong with the SQL or the path.
      return dbtErrorMessage(e, `${what} failed. Try again.`);
  }
}

/**
 * Lint, Format and Fix of the editor's (possibly unsaved) SQL. Nothing here runs on its own:
 * every call is a click or a shortcut. The result is returned to the caller, which owns the
 * editor and decides whether it still applies.
 */
export function useStudioLint(ws: string, id: string) {
  const notReady = useNotReadyRefresh(ws, id);
  const [lint, setLint] = useState<LintState>({ status: "idle" });
  const [formatting, setFormatting] = useState(false);
  // One request at a time: a second click while one is in flight does nothing.
  const busy = useRef(false);

  const runLint = useCallback(
    async (path: string, sql: string): Promise<boolean> => {
      if (busy.current) return false;
      busy.current = true;
      setLint({ status: "running", path });
      try {
        const r = await dbtLint(ws, id, { path, sql });
        if (r.status !== 200) throw new Error("Lint failed.");
        setLint({ status: "done", path, text: sql, diagnostics: r.data.diagnostics, fixed: false });
        return true;
      } catch (e) {
        notReady(e);
        setLint({ status: "error", path, message: lintErrorMessage(e, "Lint") });
        return false;
      } finally {
        busy.current = false;
      }
    },
    [ws, id, notReady],
  );

  const runFix = useCallback(
    async (path: string, sql: string): Promise<FixOutcome> => {
      if (busy.current) return { kind: "nothing" };
      busy.current = true;
      setLint({ status: "running", path });
      try {
        const r = await dbtLint(ws, id, { path, sql, fix: true });
        if (r.status !== 200) throw new Error("Fix failed.");
        const fixed = r.data.fixed_sql;
        // The diagnostics of a fixing run may describe the text before or after the fix; the
        // caller re-lints to see what is left, so none are kept.
        setLint({ status: "done", path, text: fixed ?? sql, diagnostics: [], fixed: true });
        return fixed != null && fixed !== sql ? { kind: "fixed", fixed } : { kind: "nothing" };
      } catch (e) {
        notReady(e);
        const message = lintErrorMessage(e, "Fix");
        setLint({ status: "error", path, message });
        return { kind: "error", message };
      } finally {
        busy.current = false;
      }
    },
    [ws, id, notReady],
  );

  const runFormat = useCallback(
    async (path: string, sql: string): Promise<FormatOutcome> => {
      if (busy.current) return { kind: "unchanged" };
      busy.current = true;
      setFormatting(true);
      try {
        const r = await dbtFormat(ws, id, { path, sql });
        if (r.status !== 200) throw new Error("Format failed.");
        return r.data.unchanged || r.data.formatted === sql ? { kind: "unchanged" } : { kind: "changed", formatted: r.data.formatted };
      } catch (e) {
        notReady(e);
        return { kind: "error", message: lintErrorMessage(e, "Format") };
      } finally {
        busy.current = false;
        setFormatting(false);
      }
    },
    [ws, id, notReady],
  );

  const clear = useCallback(() => setLint({ status: "idle" }), []);

  return { lint, formatting, running: lint.status === "running" || formatting, runLint, runFix, runFormat, clear };
}

export type StudioLint = ReturnType<typeof useStudioLint>;
