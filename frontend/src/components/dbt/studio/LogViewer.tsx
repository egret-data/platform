import { useEffect, useRef } from "react";
import type { DbtLogLineDto } from "@/api/generated/model";
import { useInvocationLogs } from "./useInvocationLogs";

/**
 * One invocation's log: follows the stream, keeps the tail in view while it
 * runs unless the reader scrolled up, and narrows to the lines containing
 * `filter`. It owns nothing else (no header, results or buttons), so the
 * Studio console and a job-run page can put it under their own chrome.
 */
export function LogViewer({
  ws,
  projectId,
  invocationId,
  running,
  filter = "",
}: {
  ws: string;
  projectId: string;
  invocationId: string | null;
  /** The invocation is queued or running: keep the stream open and say "Waiting". */
  running: boolean;
  filter?: string;
}) {
  const { lines, error } = useInvocationLogs(ws, projectId, invocationId, running);
  return <LogLines lines={lines} error={error} running={running} filter={filter} />;
}

/** The scrolling log box, for any source of lines (an invocation, a job-run step). */
export function LogLines({
  lines,
  error,
  running,
  filter = "",
}: {
  lines: DbtLogLineDto[];
  error: string | null;
  running: boolean;
  filter?: string;
}) {
  const q = filter.trim().toLowerCase();
  const shown = q ? lines.filter((l) => l.message.toLowerCase().includes(q)) : lines;

  // Follow the tail while a run is going, unless the reader scrolled up.
  const box = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);
  useEffect(() => {
    const el = box.current;
    if (el && pinned.current) el.scrollTop = el.scrollHeight;
  }, [shown.length]);

  return (
    <div
      ref={box}
      role="log"
      aria-label="Command log"
      onScroll={(e) => {
        const el = e.currentTarget;
        pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
      }}
      className="min-h-0 flex-1 overflow-auto bg-muted/30 p-2 font-mono text-xs"
    >
      {shown.length === 0 ? (
        <p className="text-muted-foreground">{running ? "Waiting for output…" : lines.length ? "No log line matches the filter." : "No output."}</p>
      ) : (
        shown.map((l) => (
          <div key={l.seq} className={l.level === "error" ? "text-destructive" : l.level === "warn" ? "text-highlight-foreground" : ""}>
            <span className="select-none text-muted-foreground">{l.ts.slice(11, 19)} </span>
            {l.message}
          </div>
        ))
      )}
      {error ? <p className="mt-1 text-destructive">Log stream: {error}</p> : null}
    </div>
  );
}
