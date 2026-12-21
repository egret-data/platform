import type { StatusTone } from "@/components/ui/status-badge";
import type { DbtBackfillDto, DbtBackfillPartitionStatus, DbtBackfillStatus, DbtPartitionStatus } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import { DBT_NOT_CONFIGURED_MESSAGE, ENGINE_RUNTIME_REQUIRED_TEXT, KIND_NOT_SUPPORTED_TEXT } from "@/components/dbt/dbtErrors";

/** The words and tones of the partition grid; the word always comes with the colour (FE-A11Y-4). */
export const PARTITION_LABEL: Record<DbtPartitionStatus, string> = {
  ready: "Ready", running: "Running", queued: "Queued", failed: "Failed", missing: "Missing", waiting_asset: "Waiting for data",
};
export const PARTITION_MARK: Record<DbtPartitionStatus, string> = { ready: "✓", running: "…", queued: "·", failed: "✕", missing: "–", waiting_asset: "?" };
export const PARTITION_CLASS: Record<DbtPartitionStatus, string> = {
  ready: "bg-success/20 border-success/40",
  running: "bg-primary/20 border-primary/40",
  queued: "bg-muted border-border",
  failed: "bg-destructive/20 border-destructive/50",
  missing: "bg-background border-dashed border-muted-foreground/50",
  waiting_asset: "bg-highlight/20 border-highlight/50",
};

export const BACKFILL_LABEL: Record<DbtBackfillStatus, string> = {
  awaiting_approval: "Awaiting approval", queued: "Queued", running: "Running", paused: "Paused", succeeded: "Succeeded",
  partially_failed: "Partly failed", failed: "Failed", cancelled: "Cancelled", rejected: "Rejected",
};
export const BACKFILL_TONE: Record<DbtBackfillStatus, StatusTone> = {
  awaiting_approval: "highlight", queued: "neutral", running: "primary", paused: "inactive", succeeded: "success",
  partially_failed: "highlight", failed: "destructive", cancelled: "inactive", rejected: "destructive",
};
export const BACKFILL_PART_LABEL: Record<DbtBackfillPartitionStatus, string> = {
  queued: "Queued", running: "Running", success: "Done", error: "Failed", cancelled: "Cancelled", skipped: "Skipped", blocked: "Blocked",
};
export const BACKFILL_PART_MARK: Record<DbtBackfillPartitionStatus, string> = { queued: "·", running: "…", success: "✓", error: "✕", cancelled: "–", skipped: "=", blocked: "?" };
export const BACKFILL_PART_CLASS: Record<DbtBackfillPartitionStatus, string> = {
  queued: "bg-muted border-border", running: "bg-primary/20 border-primary/40", success: "bg-success/20 border-success/40", error: "bg-destructive/20 border-destructive/50",
  cancelled: "bg-muted-foreground/15 border-border", skipped: "bg-background border-border", blocked: "bg-highlight/20 border-highlight/50",
};

/** Still moving: the page polls every 3 s while this holds (contract §6.4: no stream in the MVP). */
export const isLiveBackfill = (s: DbtBackfillStatus) => s === "queued" || s === "running" || s === "paused" || s === "awaiting_approval";
export const canPause = (s: DbtBackfillStatus) => s === "queued" || s === "running";
export const canCancel = (s: DbtBackfillStatus) => isLiveBackfill(s);

export const prodEnv = (deploymentType: string | undefined) => deploymentType === "production";
/** The id the pipeline API takes as `env` (a UUID, never the name). */
export const envKey = (e: { id: string }) => e.id;
/** The environment of a project that a Production / Staging toggle means; undefined when the reader cannot list environments. */
export const envOfKind = <T extends { deployment_type: string }>(envs: readonly T[], kind: "production" | "staging"): T | undefined =>
  envs.find((e) => e.deployment_type === kind);

export const MAX_RANGE_DAYS = 366;
export const DAY_MS = 86_400_000;
export const addDays = (key: string, n: number): string => new Date(Date.parse(`${key}T00:00:00Z`) + n * DAY_MS).toISOString().slice(0, 10);
export const daysBetween = (from: string, to: string): number => Math.round((Date.parse(`${to}T00:00:00Z`) - Date.parse(`${from}T00:00:00Z`)) / DAY_MS) + 1;
const DATE = /^\d{4}-\d{2}-\d{2}$/;
export const isDay = (v: string) => DATE.test(v) && !Number.isNaN(Date.parse(`${v}T00:00:00Z`));

/** The sentence for a range typed in step 1, or null when it can be previewed. */
export function rangeProblem(from: string, to: string, start: string | undefined, today: string | undefined): string | null {
  if (!isDay(from) || !isDay(to)) return "Choose both days.";
  if (to < from) return "The end day is before the start day.";
  if (start && from < start) return `This pipeline starts on ${start}.`;
  if (daysBetween(from, to) > MAX_RANGE_DAYS) return `A backfill covers at most ${MAX_RANGE_DAYS} days.`;
  if (today && to > today) return `The last day can be ${today} at most.`;
  return null;
}

/** "2 h 10 min", "45 min", "3 min"; null when the server has no basis. */
export function estimateText(seconds: number | null | undefined): string | null {
  if (seconds == null) return null;
  const m = Math.max(1, Math.round(seconds / 60));
  const h = Math.floor(m / 60);
  return h > 0 ? `${h} h${m % 60 ? ` ${m % 60} min` : ""}` : `${m} min`;
}

/** The latest day that is not done: where Run now starts (contract §4.1: the server never guesses). */
export function defaultPartition(cells: { key: string; status: DbtPartitionStatus }[]): string | null {
  const open = [...cells].reverse().find((c) => c.status === "missing" || c.status === "failed");
  return open?.key ?? cells[cells.length - 1]?.key ?? null;
}

const CODE_TEXT: Record<string, string> = {
  partition_required: "Choose the day to run.",
  partition_not_supported: "This pipeline has no partitions.",
  partition_invalid: "That day is outside the range this pipeline can run.",
  partition_running: "That day is already running.",
  confirmation_required: "Type the pipeline name to confirm.",
  pipeline_invalid: "This pipeline has problems in its file. Fix them in the editor first.",
  pipeline_not_deployed: "This environment has no release with this pipeline yet.",
  pipeline_overlap_skipped: "A run is already in progress.",
  invalid_vars: "One of the values is not an input of this pipeline.",
  selector_invalid: "That selector matches no models.",
  range_too_large: "That range is too large.",
  plan_token_invalid: "The preview is no longer valid. Preview again.",
  plan_expired: "The preview expired. Preview again.",
  plan_mismatch: "The settings changed after the preview. Preview again.",
  plan_stale: "Partitions changed since the preview. Preview again.",
  plan_token_used: "This preview already started a backfill. Preview again to start another.",
  backfill_overlap: "Another backfill of this pipeline already covers part of that range.",
  max_parallel_exceeds_pool: "Max parallel is higher than the pool allows.",
  backfill_not_active: "This backfill has finished.",
  backfill_awaiting_approval: "This backfill is waiting for an approval; only Cancel is possible.",
  backfill_not_awaiting_approval: "This backfill is not waiting for an approval any more.",
  nothing_to_build: "Every day in this range is already built or blocked, so no backfill was made.",
  kind_not_supported: KIND_NOT_SUPPORTED_TEXT,
  engine_runtime_required: ENGINE_RUNTIME_REQUIRED_TEXT,
  dbt_not_configured: DBT_NOT_CONFIGURED_MESSAGE,
  self_approval: "You cannot approve a backfill you requested, or one with a commit of yours in its release.",
};

/** A server message that is a bare code (`partition_invalid`, `error`) or empty is not for people. */
const isPlain = (m: string | undefined): m is string => !!m && !/^[a-z][a-z0-9_]*$/.test(m);

/**
 * What went wrong, in words. A known code gets its sentence (a route may pass its own for a code that
 * means something else there); 403 names the permission the server named; a code the UI does not know,
 * or a message that is a raw code, falls back to `fallback`, never to the raw text.
 */
export function pipelineErrorText(e: unknown, fallback: string, own: Record<string, string> = {}): string {
  if (!(e instanceof ApiError)) return fallback;
  if (e.code === "self_approval") return CODE_TEXT.self_approval;
  if (e.code && (own[e.code] ?? CODE_TEXT[e.code])) return own[e.code] ?? CODE_TEXT[e.code];
  if (e.status === 403) return isPlain(e.message) ? e.message : "You do not have permission for this.";
  if (e.status === 501) return "This is not available on the server yet.";
  if (e.status >= 500) return errorText(e, fallback);
  if (e.code) return fallback;
  return isPlain(e.message) ? e.message : fallback;
}
export const errCode = (e: unknown): string | undefined => (e instanceof ApiError ? e.code : undefined);
export const errBody = (e: unknown): Record<string, unknown> => (e instanceof ApiError && e.body && typeof e.body === "object" ? (e.body as Record<string, unknown>) : {});

export function progressText(b: Pick<DbtBackfillDto, "progress">): string {
  const p = b.progress;
  const finished = p.done + p.failed + p.skipped + p.blocked;
  return `${finished}/${p.total} partitions`;
}
export function progressPercent(b: Pick<DbtBackfillDto, "progress">): number {
  const p = b.progress;
  return p.total ? Math.round(((p.done + p.failed + p.skipped + p.blocked) / p.total) * 100) : 0;
}

/** Why a partition got no run, in plain words; null when it did (or the server gave no reason). */
export function partitionReasonText(p: { reason?: string | null; blocked_by?: { asset: string; partition: string } | null }): string | null {
  if (p.reason === "already_built") return "Already built, so no run was made.";
  if (p.reason === "asset_not_ready") return p.blocked_by ? `No run: ${p.blocked_by.asset} for ${p.blocked_by.partition} was not ready.` : "No run: an input was not ready.";
  return null;
}
