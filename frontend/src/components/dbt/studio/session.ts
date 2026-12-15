import { useCallback, useEffect, useRef } from "react";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { ApiError } from "@/api/client";
import {
  getDbtGetSessionQueryKey,
  useDbtGetSession,
  useDbtStartSession,
  useDbtStopSession,
} from "@/api/generated/dbt/dbt";
import type { DbtSessionDto } from "@/api/generated/model";
import { dbtErrorKind } from "../dbtErrors";

/** The URL prefix every generated key of one project's session starts with. */
export const sessionPrefix = (ws: string, id: string) =>
  `/api/ws/${encodeURIComponent(ws)}/dbt/projects/${encodeURIComponent(id)}/session`;

/**
 * Invalidate the generated reads under a session whose path starts with
 * `prefix + suffix` (`""` = all of them, including the session itself).
 */
export function invalidateSession(qc: QueryClient, ws: string, id: string, suffix = "") {
  const start = sessionPrefix(ws, id) + suffix;
  const index = sessionPrefix(ws, id) + "/manifest/index";
  return qc.invalidateQueries({
    predicate: (q) => {
      const k = q.queryKey[0];
      if (typeof k !== "string" || !k.startsWith(start)) return false;
      // The manifest index is re-read when the manifest changes (an invocation ends, a .yml is
      // saved), not on every file write: a blanket `""` leaves it alone.
      return !(suffix === "" && k === index);
    },
  });
}

/**
 * Forget everything read from the old session (file tree, file contents, git status, branches,
 * invocations, manifest, index), keeping only the session itself. A stop or a start gives a new
 * working copy, maybe on another branch: what the cache holds is about the old one, and with the
 * app's `staleTime` it would be shown again when the Studio mounts after the restart.
 */
export function resetSessionData(qc: QueryClient, ws: string, id: string) {
  const prefix = sessionPrefix(ws, id);
  return qc.resetQueries({
    predicate: (q) => {
      const k = q.queryKey[0];
      return typeof k === "string" && k.startsWith(prefix + "/");
    },
  });
}

/** `starting`/`provisioning`/`stopping` are the states that move on their own: poll. */
const TRANSIENT = new Set(["starting", "provisioning", "stopping"]);

export type SessionPhase =
  | { kind: "loading" }
  /** No session yet (404): the Studio asks for one. */
  | { kind: "none" }
  | { kind: "forbidden" }
  | { kind: "unavailable"; error: unknown }
  | { kind: "session"; session: DbtSessionDto };

export function useStudioSession(ws: string, id: string, opts: { enabled?: boolean } = {}) {
  const qc = useQueryClient();
  const q = useDbtGetSession(ws, id, {
    query: {
      enabled: opts.enabled ?? true,
      retry: false,
      refetchInterval: (query) => {
        const env = query.state.data;
        const s = env?.status === 200 ? env.data.state : null;
        return s && TRANSIENT.has(s) ? 1500 : false;
      },
    },
  });
  const start = useDbtStartSession();
  const stop = useDbtStopSession();

  let phase: SessionPhase = { kind: "loading" };
  if (q.data?.status === 200) phase = { kind: "session", session: q.data.data };
  else if (q.isError) {
    const kind = dbtErrorKind(q.error);
    if (kind === "not_found") phase = { kind: "none" };
    else if (kind === "forbidden") phase = { kind: "forbidden" };
    else phase = { kind: "unavailable", error: q.error };
  }

  const refresh = useCallback(
    () => qc.invalidateQueries({ queryKey: getDbtGetSessionQueryKey(ws, id) }),
    [qc, ws, id],
  );

  const startSession = useCallback(async () => {
    try {
      await start.mutateAsync({ workspace: ws, id });
      await resetSessionData(qc, ws, id);
    } finally {
      await refresh();
    }
  }, [start, qc, ws, id, refresh]);

  const stopSession = useCallback(async () => {
    try {
      await stop.mutateAsync({ workspace: ws, id });
      await resetSessionData(qc, ws, id);
    } finally {
      await refresh();
    }
  }, [stop, qc, ws, id, refresh]);

  // A first visit has no session: ask for one once, instead of leaving the
  // developer on an empty screen. A stopped or failed one is the user's call.
  const asked = useRef(false);
  useEffect(() => {
    if (phase.kind === "none" && !asked.current) {
      asked.current = true;
      startSession().catch(() => undefined);
    }
  }, [phase.kind, startSession]);

  return {
    phase,
    startSession,
    stopSession,
    starting: start.isPending,
    startError: start.error,
    stopping: stop.isPending,
    refresh,
  };
}

/**
 * A 409 `session_not_ready` or a 422 `subdirectory_not_found` / `default_branch_not_found` from any session route means the session left
 * `ready` under us: re-read it so the gate shows the wait screen with
 * progress, instead of leaving each pane with its own red box.
 */
export function useNotReadyRefresh(ws: string, id: string) {
  const qc = useQueryClient();
  return useCallback(
    (error: unknown): boolean => {
      if (!(error instanceof ApiError)) return false;
      // The first files call after a start clones the repository: when that fails the session turns
      // `failed` with the reason, and the gate shows it once the session is read again.
      const kind = dbtErrorKind(error);
      if (kind !== "session_not_ready" && kind !== "subdirectory_not_found" && kind !== "default_branch_not_found") return false;
      void qc.invalidateQueries({ queryKey: getDbtGetSessionQueryKey(ws, id) });
      return true;
    },
    [qc, ws, id],
  );
}
