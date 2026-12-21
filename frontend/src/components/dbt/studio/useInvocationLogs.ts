import { useEffect, useRef, useState } from "react";
import { apiFetch } from "@/api/client";
import { getDbtInvocationLogsUrl, getDbtRunStepLogsUrl } from "@/api/generated/dbt/dbt";
import type { DbtLogLineDto } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import { capTail, stripAnsi } from "../logText";
import { mergeLogLines, parseSseChunk } from "../sse";
import { useNotReadyRefresh } from "./session";

/**
 * Follow one invocation's log (`text/event-stream`).
 *
 * This reads the stream through `apiFetch` directly instead of the generated
 * `dbtInvocationLogs`: that one goes through the orval mutator, which buffers
 * the whole body, so a running build would show nothing until it finished.
 * `apiFetch` still owns credentials, the CSRF header and error mapping. The
 * URL builder IS the generated one, so the path cannot drift from the contract.
 *
 * When the stream closes while the invocation still runs (a proxy timeout, a
 * dropped connection), it reconnects with `?after=<last seq>`; `mergeLogLines`
 * keeps a replayed line from showing twice. Retries back off (1s, 2s, 4s … 30s)
 * and give up after `MAX_RETRIES` in a row; 403 and 404 stop at once, and a 409
 * `session_not_ready` hands over to the session refresh (the wait screen).
 * Only the newest `MAX_LOG_LINES` lines are kept, with ANSI colour codes removed.
 */
const MAX_RETRIES = 8;
export const retryDelay = (attempt: number) => Math.min(1000 * 2 ** attempt, 30_000);

export function useInvocationLogs(ws: string, projectId: string, invocationId: string | null, running: boolean) {
  const notReady = useNotReadyRefresh(ws, projectId);
  return useLogStream(
    `${ws}/${projectId}/${invocationId ?? ""}`,
    invocationId ? (after) => getDbtInvocationLogsUrl(ws, projectId, invocationId, after ? { after } : undefined) : null,
    running,
    notReady,
  );
}

/**
 * One step of a job run. A run belongs to the project, not to a Studio session, so a 409 is not
 * a "session not ready" here and there is nothing to refresh.
 */
export function useRunStepLogs(ws: string, projectId: string, runId: string, step: number | null, running: boolean) {
  return useLogStream(
    `${ws}/${projectId}/run/${runId}/${step ?? ""}`,
    step === null ? null : (after) => getDbtRunStepLogsUrl(ws, projectId, runId, step, after ? { after } : undefined),
    running,
  );
}

/** `buildUrl` is `null` until there is something to follow; `key` changes when the log is a different one. */
function useLogStream(
  logId: string,
  buildUrl: ((after: number) => string) | null,
  running: boolean,
  onNotReady?: (e: unknown) => boolean,
) {
  const [lines, setLines] = useState<DbtLogLineDto[]>([]);
  const [error, setError] = useState<string | null>(null);
  const notReadyRef = useRef(onNotReady);
  notReadyRef.current = onNotReady;
  const runningRef = useRef(running);
  runningRef.current = running;
  const buildRef = useRef(buildUrl);
  buildRef.current = buildUrl;
  const active = buildUrl !== null;

  // A different run starts from an empty log (adjusted while rendering, not in an effect).
  const [seenId, setSeenId] = useState(logId);
  if (logId !== seenId) {
    setSeenId(logId);
    setLines([]);
    setError(null);
  }

  useEffect(() => {
    if (!active) return;
    const ctl = new AbortController();
    let last = 0;
    let failures = 0;

    const pump = async () => {
      while (!ctl.signal.aborted) {
        try {
          const url = buildRef.current!(last);
          const res = await apiFetch(url.replace(/^\/api/, ""), {
            headers: { Accept: "text/event-stream" },
            signal: ctl.signal,
          });
          let buffer = "";
          const take = (chunk: string) => {
            buffer += chunk;
            const { lines: got, rest } = parseSseChunk(buffer);
            buffer = rest;
            if (got.length) {
              last = Math.max(last, ...got.map((l) => l.seq));
              setLines((have) => capTail(mergeLogLines(have, got.map((l) => ({ ...l, message: stripAnsi(l.message) })))));
            }
          };
          const reader = res.body?.getReader();
          if (reader) {
            const decoder = new TextDecoder();
            for (;;) {
              const { done, value } = await reader.read();
              if (done) break;
              take(decoder.decode(value, { stream: true }));
            }
          } else {
            take(await res.text());
          }
          take("\n\n");
          setError(null);
          failures = 0;
        } catch (e) {
          if (ctl.signal.aborted) return;
          if (notReadyRef.current?.(e)) return;
          setError(errorText(e, "The log stream was interrupted."));
          // Not allowed or gone: retrying cannot help.
          if (e instanceof ApiError && (e.status === 403 || e.status === 404)) return;
          failures += 1;
          if (failures > MAX_RETRIES) return;
        }
        // The stream ended: stop when the run is over, else resume after a pause.
        if (!runningRef.current) return;
        await new Promise((r) => setTimeout(r, retryDelay(failures)));
      }
    };
    void pump();
    return () => ctl.abort();
  }, [logId, active]);

  return { lines, error };
}
