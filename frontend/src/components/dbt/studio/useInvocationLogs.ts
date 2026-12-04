import { useEffect, useRef, useState } from "react";
import { apiFetch } from "@/api/client";
import { getDbtInvocationLogsUrl } from "@/api/generated/dbt/dbt";
import type { DbtLogLineDto } from "@/api/generated/model";
import { ApiError } from "@/api/client";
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
  const [lines, setLines] = useState<DbtLogLineDto[]>([]);
  const [error, setError] = useState<string | null>(null);
  const notReady = useNotReadyRefresh(ws, projectId);
  const notReadyRef = useRef(notReady);
  notReadyRef.current = notReady;
  const runningRef = useRef(running);
  runningRef.current = running;

  // A different run starts from an empty log (adjusted while rendering, not in an effect).
  const logId = `${ws}/${projectId}/${invocationId ?? ""}`;
  const [seenId, setSeenId] = useState(logId);
  if (logId !== seenId) {
    setSeenId(logId);
    setLines([]);
    setError(null);
  }

  useEffect(() => {
    if (!invocationId) return;
    const ctl = new AbortController();
    let last = 0;
    let failures = 0;

    const pump = async () => {
      while (!ctl.signal.aborted) {
        try {
          const url = getDbtInvocationLogsUrl(ws, projectId, invocationId, last > 0 ? { after: last } : undefined);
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
          if (notReadyRef.current(e)) return;
          setError(e instanceof Error ? e.message : "The log stream was interrupted.");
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
  }, [ws, projectId, invocationId]);

  return { lines, error };
}
