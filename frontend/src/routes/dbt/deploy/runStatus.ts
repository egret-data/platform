import type { DbtRunStatus } from "@/api/generated/model";
import type { StatusTone } from "@/components/ui/status-badge";

export const RUN_STATUSES: DbtRunStatus[] = ["queued", "running", "success", "error", "cancelled", "timed_out"];

export const RUN_STATUS_LABEL: Record<DbtRunStatus, string> = {
  queued: "Queued",
  running: "Running",
  success: "Success",
  error: "Error",
  cancelled: "Cancelled",
  timed_out: "Timed out",
};

export const RUN_STATUS_TONE: Record<DbtRunStatus, StatusTone> = {
  queued: "neutral",
  running: "primary",
  success: "success",
  error: "destructive",
  cancelled: "inactive",
  timed_out: "destructive",
};

/** A run that has not finished: the page keeps polling and the log stream stays open. */
export const isActiveRun = (status: DbtRunStatus) => status === "queued" || status === "running";

/** How long the run took, or has been going: `45s`, `3m 5s`. Empty until it starts. */
export function runDuration(startedAt: string | null | undefined, finishedAt: string | null | undefined, now = Date.now()): string {
  if (!startedAt) return "";
  const start = Date.parse(startedAt);
  const end = finishedAt ? Date.parse(finishedAt) : now;
  if (!Number.isFinite(start) || !Number.isFinite(end)) return "";
  const s = Math.max(0, Math.round((end - start) / 1000));
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${s % 60}s`;
}

export const shortSha = (sha: string | null | undefined) => (sha ? sha.slice(0, 7) : "");

export const TRIGGER_LABEL = { user: "Manual", schedule: "Schedule", api: "API" } as const;
