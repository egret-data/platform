import { useCallback, useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import {
  dbtCompile,
  dbtPreview,
  useDbtCancelInvocation,
  useDbtGetInvocation,
  useDbtListInvocations,
  useDbtStartInvocation,
} from "@/api/generated/dbt/dbt";
import type { DbtCompileResponse, DbtInvocationDto, DbtPreviewResponse, DbtStartInvocationRequest } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "../dbtErrors";
import { formatCommand, parseCommandLine, pushHistory } from "../commandBar";
import { useStorageUser } from "./useStorageUser";
import { invalidateSession, useNotReadyRefresh } from "./session";

export const DEFAULT_LIMIT = 500;
export const MAX_LIMIT = 10000;

export type Run<T> =
  | { status: "idle" }
  | { status: "running" }
  | { status: "done"; data: T }
  | { status: "error"; message: string; kind: ReturnType<typeof dbtErrorKind> };

export const clampLimit = (n: number) => (Number.isFinite(n) ? Math.min(MAX_LIMIT, Math.max(1, Math.trunc(n))) : DEFAULT_LIMIT);

const isActive = (i: DbtInvocationDto | undefined) => i?.status === "queued" || i?.status === "running";

/** Preview, compile and dbt invocations of one session, with their results. */
export function useStudioRuns(ws: string, id: string) {
  const qc = useQueryClient();
  const user = useStorageUser();
  const notReady = useNotReadyRefresh(ws, id);
  const [preview, setPreview] = useState<Run<DbtPreviewResponse>>({ status: "idle" });
  const [compiled, setCompiled] = useState<Run<DbtCompileResponse>>({ status: "idle" });
  const [limit, setLimit] = useState(DEFAULT_LIMIT);
  const [selected, setSelected] = useState<string | null>(null);

  const list = useDbtListInvocations(ws, id, { limit: 50 }, {
    query: {
      retry: false,
      refetchInterval: (q) => {
        const env = q.state.data;
        return env?.status === 200 && env.data.some(isActive) ? 2000 : false;
      },
    },
  });
  const invocations = list.data?.status === 200 ? list.data.data : [];

  const detail = useDbtGetInvocation(ws, id, selected ?? "", {
    query: {
      enabled: selected !== null,
      retry: false,
      refetchInterval: (q) => {
        const env = q.state.data;
        return env?.status === 200 && isActive(env.data) ? 2000 : false;
      },
    },
  });
  const selectedDetail = detail.data?.status === 200 ? detail.data.data : null;
  const selectedRow = invocations.find((i) => i.id === selected) ?? selectedDetail ?? null;
  const running = isActive(selectedRow ?? undefined);
  const anyRunning = invocations.some(isActive);

  // A run that just ended changes the files (target/, seeds) and the lineage.
  const finishedKey = invocations.map((i) => `${i.id}:${i.status}`).join();
  useEffect(() => {
    void invalidateSession(qc, ws, id, "/manifest");
  }, [finishedKey, qc, ws, id]);

  const fail = useCallback(
    (e: unknown, fallback: string): Run<never> => {
      notReady(e);
      return { status: "error", message: dbtErrorMessage(e, fallback), kind: dbtErrorKind(e) };
    },
    [notReady],
  );

  /** `sql` is the editor's text, saved or not: Preview must show what is on screen. */
  const runPreview = useCallback(
    async (input: { sql: string; selection: string }) => {
      setPreview({ status: "running" });
      try {
        // Exactly one of `sql` and `path` (the server refuses both): the editor's text, never the saved file.
        const r = await dbtPreview(ws, id, {
          sql: input.sql,
          selection: input.selection || null,
          limit,
        });
        if (r.status !== 200) throw new Error("The preview failed.");
        setPreview({ status: "done", data: r.data });
        void invalidateSession(qc, ws, id, "/invocations");
      } catch (e) {
        setPreview(fail(e, "The preview failed."));
      }
    },
    [ws, id, limit, qc, fail],
  );

  const runCompile = useCallback(
    async (input: { sql: string }) => {
      setCompiled({ status: "running" });
      try {
        const r = await dbtCompile(ws, id, { sql: input.sql });
        if (r.status !== 200) throw new Error("The compile failed.");
        setCompiled({ status: "done", data: r.data });
      } catch (e) {
        setCompiled(fail(e, "The compile failed."));
      }
    },
    [ws, id, fail],
  );

  const startMutation = useDbtStartInvocation();
  const cancelMutation = useDbtCancelInvocation();

  const start = useCallback(
    async (request: DbtStartInvocationRequest): Promise<boolean> => {
      try {
        const r = await startMutation.mutateAsync({ workspace: ws, id, data: request });
        if (r.status !== 202) throw new Error("The command did not start.");
        pushHistory(user, formatCommand(request.command, request.select));
        setSelected(r.data.id);
        void invalidateSession(qc, ws, id, "/invocations");
        return true;
      } catch (e) {
        if (!notReady(e)) toast.error(dbtErrorMessage(e, "The command could not be started."));
        return false;
      }
    },
    [startMutation, ws, id, user, qc, notReady],
  );

  const cancel = useCallback(
    async (invocationId: string) => {
      try {
        await cancelMutation.mutateAsync({ workspace: ws, id, invocationId });
        void invalidateSession(qc, ws, id, "/invocations");
      } catch (e) {
        toast.error(dbtErrorMessage(e, "The command could not be cancelled."));
      }
    },
    [cancelMutation, ws, id, qc],
  );

  /** Run the same command again, from the argv the server recorded. */
  const rerun = useCallback(
    async (inv: DbtInvocationDto) => {
      const argv = inv.argv[0] === "dbt" ? inv.argv.slice(1) : inv.argv;
      const parsed = parseCommandLine(argv.join(" "));
      if (!parsed.ok) {
        toast.error(parsed.error);
        return false;
      }
      return start(parsed.request);
    },
    [start],
  );

  return {
    preview,
    compiled,
    limit,
    setLimit: (n: number) => setLimit(clampLimit(n)),
    runPreview,
    runCompile,
    invocations,
    invocationsError: list.error,
    selected,
    select: setSelected,
    selectedDetail,
    selectedRow,
    running,
    anyRunning,
    start,
    cancel,
    rerun,
    starting: startMutation.isPending,
  };
}

export type StudioRuns = ReturnType<typeof useStudioRuns>;
