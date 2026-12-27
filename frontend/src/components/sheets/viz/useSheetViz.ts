import { useCallback, useEffect, useRef } from "react";
import { useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useParams } from "react-router-dom";

import { ApiError } from "@/api/client";
import { sheetsRunViz } from "@/api/generated/sheets/sheets";
import type { SheetViz, VizRunResponse } from "@/api/generated/model";
import { errorText } from "@/lib/errorText";
import { BUSY_TEXT, RunQueueBusyError, type RunPriority, type RunQueue } from "./runQueue";

/** A failed viz run, in the words the user reads (spec §6.3). */
export interface SheetsProblem {
  /** HTTP status; 0 when the request never reached the server. */
  status: number;
  /** The server's machine code (`viz_field_missing`, `too_many_runs`, …), when it sent one. */
  code: string | null;
  message: string;
  /** Source fields the server names (`viz_field_missing`), by column id. */
  fields: string[];
}

/** Said for codes whose sentence has no variable part and no tab noun: the same words whatever the engine said (spec §6.3). */
const FIXED: Record<string, string> = {
  unsupported_engine: "Pivots and charts need a Trino connection.",
  viz_source_missing: "The data tab this chart uses was deleted.",
};
/** What a viz tab is called in the sentences that name it. */
export type VizNoun = "pivot" | "chart";
/** Fixed sentences that name the tab: a chart tab says "chart", as the server does for it (`viz/port.rs`). */
const FIXED_BY_NOUN: Record<VizNoun, Record<string, string>> = {
  pivot: {
    too_many_runs: "Too many pivots are calculating at once. Try again in a moment.",
    viz_timeout: "This pivot took more than 60 seconds. Add a filter or remove a field.",
    viz_too_heavy: "This pivot needs more memory than the engine allows. Remove a count distinct or add a filter.",
  },
  chart: {
    too_many_runs: "Too many charts are calculating at once. Try again in a moment.",
    viz_timeout: "This chart took more than 60 seconds. Add a filter or remove a field.",
    viz_too_heavy: "This chart needs more memory than the engine allows. Remove a count distinct or add a filter.",
  },
};
/** Said where the result would be while the run waits for the workbook to save (QA S4: an autosave that failed). */
export const WAITING_FOR_SAVE_TEXT = "Waiting for the workbook to save…";
/** Said when the error has no readable sentence of its own; the chart one is the server's (`viz/port.rs`). */
const FALLBACK: Record<VizNoun, string> = {
  pivot: "The pivot could not be calculated. Try again; if it keeps failing, contact your admin.",
  chart: "This chart could not be calculated. Try again in a moment.",
};

function namedFields(body: unknown): string[] {
  const root = body as { fields?: unknown; details?: { fields?: unknown } | null } | null | undefined;
  const raw = root?.details?.fields ?? root?.fields;
  return Array.isArray(raw) ? raw.filter((f): f is string => typeof f === "string") : [];
}

/**
 * The problem a failed run shows, for a tab called `noun` (default pivot). Codes with a fixed sentence say it; `viz_field_missing`,
 * `viz_aggregate_not_allowed` and `source_forbidden` carry names the server filled in, so its sentence is kept;
 * anything else goes through `errorText`, which never lets SQL, a path or a stack trace reach the screen.
 */
export function sheetsProblem(error: unknown, noun: VizNoun = "pivot"): SheetsProblem {
  if (error instanceof RunQueueBusyError) return { status: error.status, code: error.code, message: BUSY_TEXT, fields: [] };
  if (!(error instanceof ApiError)) return { status: 0, code: null, message: errorText(error, FALLBACK[noun]), fields: [] };
  const code = error.code ?? null;
  const fixed = code ? (FIXED_BY_NOUN[noun][code] ?? FIXED[code]) : undefined;
  return {
    status: error.status,
    code,
    message: fixed ?? errorText(error, FALLBACK[noun]),
    fields: namedFields(error.body),
  };
}

/** Takes the results of one pivot or chart out of the browser: its answers under every session and draft. */
export function forgetRows(client: QueryClient, ws: string, workbookId: string, tabKey: string): void {
  for (const query of client.getQueryCache().findAll({ queryKey: ["sheetsRunViz", ws, workbookId, tabKey] })) {
    if (query.getObserversCount() === 0) client.getQueryCache().remove(query);
    // The one on screen keeps its error: taken away it would be asked for again at once.
    else if (query.state.data !== undefined) query.setState({ ...query.state, data: undefined });
  }
}

/**
 * Runs a pivot or chart tab (`POST …/viz/run`) as the viewer: the saved viz, or `draft` (an unsaved edit). The key
 * holds the session and the draft's JSON, so a refreshed source tab (new session) or an edit re-runs and the answer
 * of an older key is dropped; the request is aborted when its key goes away or on `cancel()`. The previous result
 * stays in `data` while a new run is in flight, so the pane can dim it instead of blanking; after `source_forbidden`
 * there is no previous result.
 */
export function useSheetViz(args: {
  workbookId: string;
  tabKey: string;
  session: string | null;
  draft: SheetViz | null;
  enabled: boolean;
  /**
   * The server runs a viz tab from the saved document (`viz/run` looks the tab up there), so a tab added a moment ago
   * has to be saved first; `false` holds the run. Default true.
   */
  persisted?: boolean;
  /** Changes whenever a save lands: a 404 that came before it is run again once. */
  savedRev?: number | null;
  /** The source could not be opened for want of access: as if the run itself had been refused. */
  refused?: boolean;
  /** What the tab is called in the error sentences that name it (`too_many_runs`, `viz_timeout`, `viz_too_heavy`, the fallback). Default pivot. */
  noun?: VizNoun;
  /** The workbook's run queue (G5 T5): the run waits there for one of its places. Omitted: it runs at once. */
  queue?: RunQueue;
  /** What the run is called in the queue, for one that is not the tab's drawing. Default the tab's key. */
  queueKey?: string;
  /** Its place in the queue. Default visible. */
  priority?: RunPriority;
}): {
  data?: VizRunResponse;
  error?: SheetsProblem;
  running: boolean;
  /** The run is held until the workbook saves (the tab is not in the saved document yet, or its autosave failed). */
  waiting: boolean;
  cancel(): void;
} {
  const { workbookId, tabKey, session, draft, enabled, persisted = true, savedRev = null, refused = false, noun = "pivot", queue, queueKey = args.tabKey, priority = "visible" } = args;
  const ws = useParams().workspace ?? "";
  const queryClient = useQueryClient();
  // The saved revision the latest run was made under: a 404 from it is run again only under a newer one.
  const ranAt = useRef<number | null>(savedRev);
  const queryKey = ["sheetsRunViz", ws, workbookId, tabKey, session, draft ? JSON.stringify(draft) : null] as const;

  const query = useQuery<VizRunResponse>({
    queryKey,
    enabled: enabled && persisted && session !== null && ws !== "",
    retry: false,
    // A viz answer is a snapshot of the session; re-reading it on focus would spend one of the viewer's four runs.
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
    staleTime: Infinity,
    // Draft-keyed entries hold up to 10,000 rows each and every edit makes a new key; unread ones go after a minute.
    gcTime: 60_000,
    // The previous result, unless it was taken out of the browser meanwhile (`forgetRows`): the observer remembers it all the same.
    placeholderData: (before, from) => (from !== undefined && (queryClient.getQueryCache().get(from.queryHash) as unknown) !== from ? undefined : before),
    queryFn: async ({ signal }) => {
      ranAt.current = savedRev;
      const call = (s: AbortSignal) => sheetsRunViz(ws, workbookId, tabKey, { session: session!, draft }, { signal: s });
      const response = queue ? await queue.enqueue(queueKey, priority, call, signal) : await call(signal);
      return response.data as VizRunResponse;
    },
  });

  const noAccess = refused || (query.error instanceof ApiError && query.error.code === "source_forbidden");
  useEffect(() => {
    if (noAccess) forgetRows(queryClient, ws, workbookId, tabKey);
  }, [noAccess, queryClient, ws, workbookId, tabKey]);

  // A 404 means the server did not have the tab yet (the save was still on its way). The error would stay forever
  // (`staleTime: Infinity`, no retry), so a save that lands after the failed run started runs it again: once per saved
  // revision, keyed on the revision the run was made under, so a 404 that persists re-runs on every save, not every
  // second one (QA S3).
  const notFound = query.error instanceof ApiError && query.error.status === 404;
  const { refetch } = query;
  useEffect(() => {
    if (notFound && persisted && ranAt.current !== savedRev) void refetch();
  }, [notFound, persisted, savedRev, refetch]);

  useEffect(() => {
    queue?.setPriority(queueKey, priority);
  }, [queue, queueKey, priority]);

  const cancel = useCallback(() => {
    queue?.cancel(queueKey);
    void queryClient.cancelQueries({ queryKey });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [queryClient, queue, queueKey, ws, workbookId, tabKey, session, draft]);

  return {
    data: noAccess ? undefined : query.data,
    error: query.error ? sheetsProblem(query.error, noun) : undefined,
    running: query.isFetching,
    waiting: enabled && !persisted && query.data === undefined,
    cancel,
  };
}
