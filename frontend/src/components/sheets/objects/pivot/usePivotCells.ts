import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApiError } from "@/api/client";
import { sheetsRunPivots } from "@/api/generated/sheets/sheets";
import type { PivotState } from "@/api/generated/model";
import type { ApplyOpsResponse } from "../../grid/sheet/types";
import { errorText } from "@/lib/errorText";
import { retryMovedOn } from "../../grid/sheet/readRetry";
import type { SheetCellSource } from "../../grid/sheet/SheetCellSource";
import { isSessionExpired } from "../../grid/sheet/sheetOpsErrors";
import type { PivotPlace } from "./pivotPlaces";

/** A calculation nobody was told to wait for is said only when it takes longer than this. */
const QUIET_MS = 500;
const FAILED_TEXT = "The pivots could not be calculated.";

/** `stopped`: the call ended and a pivot is still not calculated. `failed`: the call did not go through. */
export type PivotPhase = "idle" | "running" | "stopped" | "failed";

export interface UsePivotCellsOptions {
  ws: string;
  workbookId: string;
  tab: string;
  source: SheetCellSource;
  /** The open now on screen; a new object is a new session. */
  opened: { session: string | null; pivotsPending: boolean };
  /** A pivot is somewhere in the workbook: another editor's change may leave one without values, which `cells/read` does not say. */
  workbookPivots: boolean;
  /** The session expired: opens the sheet again. */
  reopen: () => Promise<void> | void;
  /** 403 or 404: this person may not read the sheet any more. */
  onLost: () => void;
}

export interface PivotCells {
  /** Calculates these pivots, or every one the sheet waits for; does nothing during a call. */
  run: (ids?: readonly string[]) => void;
  stateOf: (id: string) => PivotState | null;
  pivotAt: (r: number, c: number) => PivotPlace | undefined;
  phase: PivotPhase;
  /** A call is on its way this moment, also before React has drawn it: the cells of a pivot may be of before. */
  running: () => boolean;
  /** The call is long enough, or was announced by the server, for the screen to say so. */
  calculating: boolean;
  /** Why the last call did not go through. */
  problem: string | null;
  /** A reply to an edit is in the source. */
  onReply: (reply: ApplyOpsResponse) => void;
}

interface Job {
  ctl: AbortController;
  /** An edit was answered meanwhile: the answer may be of the sheet before it, so it is dropped. */
  stale: boolean;
  /** Another editor's change was heard meanwhile: the answer is shown, and asked for once more. */
  again: boolean;
}

/**
 * Calculates the pivots of one open sheet as its viewer (`POST …/pivots/run`), one call at a time. It asks when the open or a
 * reply says one is not calculated, and when another editor changed the workbook. A pivot that is still pending after a call is
 * not asked for again until the person asks or edits. Leaving the sheet or a new session cancels the call.
 */
export function usePivotCells(options: UsePivotCellsOptions): PivotCells {
  const optionsRef = useRef(options);
  useEffect(() => {
    optionsRef.current = options;
  });
  const { source, opened } = options;
  const job = useRef<Job | null>(null);
  const [state, setState] = useState<{ phase: PivotPhase; loud: boolean; problem: string | null }>({ phase: opened.pivotsPending ? "running" : "idle", loud: opened.pivotsPending, problem: null });
  const phase = useRef<PivotPhase>("idle");
  /** A session that expired was opened again and has not calculated yet: another 410 is no reason to go on. */
  const reopened = useRef(false);

  const enter = useCallback((next: PivotPhase, loud = false, problem: string | null = null) => {
    phase.current = next;
    setState({ phase: next, loud, problem });
  }, []);

  const start = useCallback(
    (ids: readonly string[], loud: boolean) => {
      const { ws, workbookId, tab, opened: now } = optionsRef.current;
      const { session } = now;
      if (session === null || job.current !== null) return;
      const mine: Job = { ctl: new AbortController(), stale: false, again: false };
      job.current = mine;
      enter("running", loud);
      const slow = loud ? undefined : setTimeout(() => job.current === mine && enter("running", true), QUIET_MS);
      const { signal } = mine.ctl;
      retryMovedOn(() => sheetsRunPivots(ws, workbookId, tab, { session, pivots: [...ids] }, { signal }), signal)
        .then(
          response => {
            if (signal.aborted) return;
            job.current = null;
            const reply = response.status === 200 ? response.data : null;
            if (reply === null) throw new Error("no reply");
            reopened.current = false;
            if (mine.stale) {
              start([], true);
              return;
            }
            source.placeRun(reply.sheet, reply.objects);
            // The answer carries the first 50,000 cells: what is on screen past them is read by its rows.
            void source.reloadVisible().catch(() => undefined);
            if (mine.again) start([], false);
            else enter(reply.pivots_pending === true ? "stopped" : "idle");
          },
        )
        .catch((error: unknown) => {
          if (signal.aborted) return;
          job.current = null;
          if (error instanceof ApiError && (error.status === 403 || error.status === 404)) {
            optionsRef.current.onLost();
            return;
          }
          source.releaseHeld();
          if (isSessionExpired(error) && !reopened.current) {
            reopened.current = true;
            void optionsRef.current.reopen();
            return;
          }
          enter("failed", false, errorText(error, FAILED_TEXT));
        })
        .finally(() => clearTimeout(slow));
    },
    [enter, source],
  );

  // Each open is a session of its own: the call of the one before is let go, and this one asks for what it says is missing.
  useEffect(() => {
    if (opened.pivotsPending) start([], true);
    else enter("idle");
    return () => {
      job.current?.ctl.abort();
      job.current = null;
    };
  }, [opened, start, enter]);

  useEffect(() => {
    source.onRefreshed = () => {
      if (!optionsRef.current.workbookPivots) return;
      if (job.current !== null) job.current.again = true;
      else start([], false);
    };
    return () => {
      source.onRefreshed = null;
    };
  }, [source, start]);

  const onReply = useCallback(
    (reply: ApplyOpsResponse) => {
      if (job.current !== null) {
        job.current.stale = true;
        return;
      }
      if (reply.pivots_pending === true) start([], true);
      // It waited for values that are there now, and the reply lists only what this edit changed: the whole sheet is asked for.
      else if ((phase.current === "stopped" || phase.current === "failed") && reply.headers !== undefined) start([], true);
      else if (phase.current !== "idle") enter("idle");
    },
    [enter, start],
  );

  const run = useCallback((ids: readonly string[] = []) => start(ids, true), [start]);
  const stateOf = useCallback((id: string) => source.pivotList().find(p => p.id === id)?.view.state ?? null, [source]);
  const pivotAt = useCallback((r: number, c: number) => source.pivotAt(r, c), [source]);
  const running = useCallback(() => job.current !== null, []);
  const { phase: shown, loud, problem } = state;
  return useMemo(() => ({ run, stateOf, pivotAt, running, phase: shown, calculating: shown === "running" && loud, problem, onReply }), [run, stateOf, pivotAt, running, shown, loud, problem, onReply]);
}
