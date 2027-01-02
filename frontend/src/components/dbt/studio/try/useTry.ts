import { useCallback, useState } from "react";
import { useDbtDbtCreateDagCheck, useDbtDbtGetDagCheck, useDbtDbtGetTryOptions, useDbtDbtListTries } from "@/api/generated/dbt/dbt";
import type { DbtDagCheckState, DbtTryRef } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { dbtErrorMessage, isFinalReadError } from "../../dbtErrors";
import { newestTry, sentence } from "./tryTexts";

const CHECK_POLL_MS = 2_000;
const TRY_POLL_MS = 5_000;
export const isCheckOver = (state: DbtDagCheckState | undefined) => state === "passed" || state === "failed" || state === "errored";

/**
 * The name of the environment a try runs on; null while unknown. Read from `try-options`, which needs no
 * permission of its own: the list of environments needs `dbt:environment:read`.
 */
export function useTryEnvironmentName(ws: string, projectId: string, envId: string | null): string | null {
  const read = useDbtDbtGetTryOptions(ws, projectId, envId ?? "", undefined, { query: { retry: false, enabled: envId !== null, staleTime: Infinity } });
  return read.data?.status === 200 ? read.data.data.environment_name : null;
}

/** One check of a branch: asked for by `start`, then read until it is over, while the caller is mounted. */
export function useDagCheck(ws: string, projectId: string) {
  const create = useDbtDbtCreateDagCheck();
  const [checkId, setCheckId] = useState<string | null>(null);
  const [startError, setStartError] = useState<string | null>(null);
  const { mutateAsync } = create;
  const start = useCallback(
    async (branch: string) => {
      setStartError(null);
      setCheckId(null);
      try {
        const r = await mutateAsync({ workspace: ws, id: projectId, data: { branch } });
        if (r.status === 202) setCheckId(r.data.id);
      } catch (e) {
        setStartError(refusalOf(e, "The DAG files could not be checked.").message);
      }
    },
    [mutateAsync, ws, projectId],
  );
  const read = useDbtDbtGetDagCheck(ws, projectId, checkId ?? "", {
    query: { enabled: checkId !== null, retry: false, gcTime: 0, refetchInterval: (q) => (isFinalReadError(q.state.error) || (q.state.data?.status === 200 && isCheckOver(q.state.data.data.state)) ? false : CHECK_POLL_MS) },
  });
  const check = !isFinalReadError(read.error) && read.data?.status === 200 && read.data.data.id === checkId ? read.data.data : null;
  const error = startError ?? (checkId && read.error && !check ? dbtErrorMessage(read.error, "The check could not be read.") : null);
  return { start, check, error };
}

export type Refusal = { code: string; message: string; try?: DbtTryRef; deploymentId?: string };

type Details = { try?: DbtTryRef; deployment_id?: string } | null | undefined;

const asRefusal = (code: string, message: string, details: Details): Refusal => ({ code, message: sentence(message), try: details?.try, deploymentId: details?.deployment_id });

/** The contract types `details` as an open object: this is the one place that reads it. */
export const optionsRefusal = (r: { code: string; message: string; details?: unknown }): Refusal => asRefusal(r.code, r.message, r.details as Details);

export function refusalOf(error: unknown, fallback: string): Refusal {
  if (error instanceof ApiError && error.code) return asRefusal(error.code, dbtErrorMessage(error, fallback), (error.body as { details?: Details } | undefined)?.details);
  return { code: "", message: dbtErrorMessage(error, fallback) };
}

/** The newest try of the branch on the environment, read again while it runs (TanStack pauses in a hidden tab). */
export function useBranchTry(ws: string, projectId: string, envId: string, branch: string) {
  const read = useDbtDbtListTries(ws, projectId, { environment: envId }, {
    query: {
      retry: false,
      refetchInterval: (q) => {
        const failed = q.state.status === "error";
        if (failed && isFinalReadError(q.state.error)) return false;
        const t = q.state.data?.status === 200 ? newestTry(q.state.data.data.items, branch) : null;
        if (t) return t.state !== "done" ? TRY_POLL_MS : false;
        return failed ? TRY_POLL_MS : false;
      },
    },
  });
  const items = !isFinalReadError(read.error) && read.data?.status === 200 ? read.data.data.items : null;
  // A new read without data clears `error`; `errorUpdateCount` keeps the message up meanwhile.
  const failed = items === null && read.errorUpdateCount > 0;
  return { loaded: items !== null, latest: items && newestTry(items, branch), retry: () => void read.refetch(), error: failed ? dbtErrorMessage(read.error, "The tries could not be read.") : null };
}
