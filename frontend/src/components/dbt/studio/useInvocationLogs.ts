import { useEffect, useRef, useState } from "react";
import { apiFetch } from "@/api/client";
import { getDbtInvocationLogsUrl } from "@/api/generated/dbt/dbt";
import type { DbtLogLineDto } from "@/api/generated/model";
import { mergeLogLines, parseSseChunk } from "../sse";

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
 * keeps a replayed line from showing twice.
 */
export function useInvocationLogs(ws: string, projectId: string, invocationId: string | null, running: boolean) {
  const [lines, setLines] = useState<DbtLogLineDto[]>([]);
  const [error, setError] = useState<string | null>(null);
  const runningRef = useRef(running);
  runningRef.current = running;

  useEffect(() => {
    setLines([]);
    setError(null);
    if (!invocationId) return;
    const ctl = new AbortController();
    let last = 0;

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
              setLines((have) => mergeLogLines(have, got));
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
        } catch (e) {
          if (ctl.signal.aborted) return;
          setError(e instanceof Error ? e.message : "The log stream was interrupted.");
        }
        // The stream ended: stop when the run is over, else resume after a pause.
        if (!runningRef.current) return;
        await new Promise((r) => setTimeout(r, 1000));
      }
    };
    void pump();
    return () => ctl.abort();
  }, [ws, projectId, invocationId]);

  return { lines, error };
}
