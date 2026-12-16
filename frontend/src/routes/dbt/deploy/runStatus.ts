import type { DbtRunStatus, DbtRunStepStatus } from "@/api/generated/model";
import type { StatusTone } from "@/components/ui/status-badge";

export const RUN_STATUSES: DbtRunStatus[] = ["queued", "waiting", "running", "success", "error", "cancelled", "timed_out"];

export const RUN_STATUS_LABEL: Record<DbtRunStatus, string> = {
  queued: "Queued",
  waiting: "Waiting",
  running: "Running",
  success: "Success",
  error: "Error",
  cancelled: "Cancelled",
  timed_out: "Timed out",
};

export const RUN_STATUS_TONE: Record<DbtRunStatus, StatusTone> = {
  queued: "neutral",
  waiting: "highlight",
  running: "primary",
  success: "success",
  error: "destructive",
  cancelled: "inactive",
  timed_out: "destructive",
};

/** A run that has not finished: the page keeps polling and the log stream stays open. */
export const isActiveRun = (status: DbtRunStatus) => status === "queued" || status === "waiting" || status === "running";

export const STEP_STATUS_LABEL: Record<DbtRunStepStatus, string> = {
  queued: "Queued",
  running: "Running",
  success: "Success",
  error: "Error",
  cancelled: "Cancelled",
  timed_out: "Timed out",
  skipped: "Skipped",
};

export const STEP_STATUS_TONE: Record<DbtRunStepStatus, StatusTone> = {
  queued: "neutral",
  running: "primary",
  success: "success",
  error: "destructive",
  cancelled: "inactive",
  timed_out: "destructive",
  skipped: "neutral",
};

export const stepStatusLabel = (status: DbtRunStepStatus | string): string =>
  Object.hasOwn(STEP_STATUS_LABEL, status) ? STEP_STATUS_LABEL[status as DbtRunStepStatus] : "Unknown";

export const stepStatusTone = (status: DbtRunStepStatus | string): StatusTone =>
  Object.hasOwn(STEP_STATUS_TONE, status) ? STEP_STATUS_TONE[status as DbtRunStepStatus] : "neutral";

export const isActiveStep = (status: DbtRunStepStatus | string): boolean => status === "queued" || status === "running";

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

export const TRIGGER_LABEL = { user: "Manual", schedule: "Schedule", api: "API", asset: "Asset", backfill: "Backfill", webhook: "Webhook" } as const;

/** Who or what started a run: `Manual · you`, `Manual · 1a2b3c4d` (another user's id, no name is served), `Schedule`, `API`. */
export function triggerText(t: { kind: keyof typeof TRIGGER_LABEL; user?: string | null }, me: string | undefined): string {
  const base = TRIGGER_LABEL[t.kind];
  if (t.kind !== "user" || !t.user) return base;
  return `${base} · ${t.user === me ? "you" : t.user.slice(0, 8)}`;
}
