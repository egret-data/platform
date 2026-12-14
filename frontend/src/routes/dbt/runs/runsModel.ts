import type { DbtListWorkspaceRunsParams, DbtRunRowDto, DbtRunStatus, DbtRunRowTrigger } from "@/api/generated/model";
import type { StatusTone } from "@/components/ui/status-badge";

/** The time windows of the Runs list. `all` sends no `since`. */
export const SINCE_OPTIONS = [
  { value: "24h", label: "Last 24 hours", ms: 24 * 3600_000 },
  { value: "7d", label: "Last 7 days", ms: 7 * 24 * 3600_000 },
  { value: "30d", label: "Last 30 days", ms: 30 * 24 * 3600_000 },
  { value: "all", label: "All time", ms: 0 },
] as const;
export type Since = (typeof SINCE_OPTIONS)[number]["value"];
export const DEFAULT_SINCE: Since = "24h";

/** The status filter. `waiting` is a run held back by a pool or an asset; `queued` is one the runner has not picked up yet. */
export const STATUS_FILTERS: { value: DbtRunStatus; label: string }[] = [
  { value: "running", label: "Running" },
  { value: "queued", label: "Queued" },
  { value: "waiting", label: "Waiting" },
  { value: "error", label: "Failed" },
  { value: "success", label: "Succeeded" },
  { value: "cancelled", label: "Cancelled" },
  { value: "timed_out", label: "Timed out" },
];

export const TRIGGER_FILTERS: { value: DbtRunRowTrigger; label: string }[] = [
  { value: "user", label: "Manual" },
  { value: "schedule", label: "Schedule" },
  { value: "asset", label: "Asset" },
  { value: "backfill", label: "Backfill" },
  { value: "api", label: "API" },
  { value: "webhook", label: "Webhook" },
];

/** What the filters in the URL ask for. */
export type RunFilters = {
  project: string;
  env: string;
  pipeline: string;
  model: string;
  status: DbtRunStatus | "";
  by: DbtRunRowTrigger | "";
  since: Since;
  ci: boolean;
};

const oneOf = <T extends string>(list: readonly { value: T }[], v: string | null): T | "" => list.find((o) => o.value === v)?.value ?? "";

export function filtersFromParams(p: URLSearchParams): RunFilters {
  return {
    project: p.get("project") ?? "",
    env: p.get("env") ?? "",
    pipeline: p.get("pipeline") ?? "",
    model: p.get("model") ?? "",
    status: oneOf(STATUS_FILTERS, p.get("status")),
    by: oneOf(TRIGGER_FILTERS, p.get("by")),
    since: SINCE_OPTIONS.find((o) => o.value === p.get("since"))?.value ?? DEFAULT_SINCE,
    ci: p.get("ci") === "1",
  };
}

/** Anything but the default view counts as filtered. */
export const isFiltered = (f: RunFilters) => f.project !== "" || f.env !== "" || f.pipeline !== "" || f.model !== "" || f.status !== "" || f.by !== "" || f.ci;

/** The request for these filters. `now` is a parameter so a test can pin the window. */
export function toParams(f: RunFilters, now: number, limit: number): DbtListWorkspaceRunsParams {
  const window = SINCE_OPTIONS.find((o) => o.value === f.since)?.ms ?? 0;
  return {
    limit,
    ...(f.project ? { project: [f.project] } : {}),
    ...(f.ci ? { kind: ["pipeline", "job", "backfill", "ci"] as DbtListWorkspaceRunsParams["kind"] } : {}),
    ...(f.env ? { env: [f.env] } : {}),
    ...(f.pipeline ? { pipeline: f.pipeline } : {}),
    ...(f.model ? { model: f.model } : {}),
    ...(f.status ? { status: [f.status] } : {}),
    ...(f.by ? { triggered_by: f.by } : {}),
    ...(window > 0 ? { since: new Date(now - window).toISOString() } : {}),
  };
}

/** The word and tone of a row's badge. */
export function rowStatus(r: DbtRunRowDto): { label: string; tone: StatusTone } {
  // A refused backfill never ran: the server files it under `error`, the person rejected it.
  if (r.kind === "backfill" && r.raw_status === "rejected") return { label: "Rejected", tone: "inactive" };
  switch (r.status) {
    case "queued": return { label: "Queued", tone: "neutral" };
    case "waiting": return { label: "Waiting", tone: "highlight" };
    case "running": return { label: "Running", tone: "primary" };
    case "success": return { label: "Succeeded", tone: "success" };
    case "error": return { label: "Failed", tone: "destructive" };
    case "cancelled": return { label: "Cancelled", tone: "inactive" };
    case "timed_out": return { label: "Timed out", tone: "destructive" };
  }
}

export const isActiveRow = (r: DbtRunRowDto) => r.status === "queued" || r.status === "waiting" || r.status === "running";

/** `2026-12-09` as `Dec 9`, with no time zone shift (a partition is a calendar day). */
export function dayLabel(day: string | null | undefined): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day ?? "");
  if (!m) return day ?? "";
  return new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric", timeZone: "UTC" }).format(Date.UTC(+m[1], +m[2] - 1, +m[3]));
}

/** The Partition column: the day, or `Dec 3 to Dec 9` for a backfill. */
export function partitionText(r: DbtRunRowDto): string {
  if (r.range) return `${dayLabel(r.range.from)} to ${dayLabel(r.range.to)}`;
  return r.partition ? dayLabel(r.partition) : "";
}

/** Who or what started the run. A user's name comes from the server; there is no id fallback to show. */
export function triggeredByText(t: DbtRunRowDto["triggered_by"]): string {
  switch (t.kind) {
    case "user": return t.user?.display_name ? `Manual · ${t.user.display_name}` : "Manual";
    case "schedule": return "Schedule";
    case "asset": return t.asset ? `Asset ${t.asset}` : "Asset";
    case "backfill": return "Backfill";
    case "api": return "API";
    case "webhook": return "Webhook";
  }
}

/** The second line under the run name: where it is, or why it failed. */
export function detailText(r: DbtRunRowDto, now?: number): { text: string; tone: "muted" | "error" } | null {
  if (r.kind === "backfill" && r.raw_status === "rejected") {
    return { text: r.error_short ? `Rejected: ${r.error_short}` : "Rejected before any day ran", tone: "muted" };
  }
  if (r.kind === "backfill" && r.children) {
    const c = r.children;
    return { text: `${c.done} of ${c.total} partitions${c.failed > 0 ? ` · ${c.failed} failed` : ""}`, tone: "muted" };
  }
  if (r.status === "waiting" && r.waiting) {
    const since = now !== undefined ? waitedText(r.waiting.since, now) : "";
    return { text: `${waitingText(r.waiting)}${since ? ` · ${since}` : ""}`, tone: "muted" };
  }
  if (r.status === "running" && r.progress) {
    const p = r.progress;
    const of = p.models_total ? ` of ${p.models_total}` : "";
    return { text: `${p.step_label ? `${p.step_label}, ` : ""}${p.models_done}${of} models`, tone: "muted" };
  }
  if ((r.status === "error" || r.status === "timed_out") && (r.error_short || r.failed_model)) {
    return { text: r.failed_model && r.error_short ? `${r.failed_model}: ${r.error_short}` : (r.error_short ?? r.failed_model ?? ""), tone: "error" };
  }
  return null;
}

/** `CR #31` of a CI row, for the link to its change request. */
export const crNumber = (r: DbtRunRowDto): number | null => {
  const m = /^CR #(\d+)$/.exec(r.name);
  return m ? Number(m[1]) : null;
};

/** `3m 12s`, or `41m`: the row shows the two biggest units. Empty until the run starts. */
export function durationText(r: DbtRunRowDto, now: number): string {
  let s = r.duration_s ?? null;
  if (s === null && r.started_at && r.status === "running") s = Math.max(0, Math.round((now - Date.parse(r.started_at)) / 1000));
  if (s === null || !Number.isFinite(s)) return "";
  s = Math.round(s); // the API sends fractional seconds (`26m 6.489000000000033s`)
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(m / 60)}h ${String(m % 60).padStart(2, "0")}m`;
}

/** `waiting 12m`: how long a run has been held back. Empty for a time in the future or one that does not parse. */
export function waitedText(since: string, now: number): string {
  const t = Date.parse(since);
  if (!Number.isFinite(t) || t > now) return "";
  const s = Math.round((now - t) / 1000);
  if (s < 60) return `waiting ${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `waiting ${m}m`;
  return `waiting ${Math.floor(m / 60)}h ${String(m % 60).padStart(2, "0")}m`;
}

/** Why a waiting run has not started: `Waiting for pool lake_write, position 2`. */
export function waitingText(w: { kind: "pool" | "asset"; name: string; position?: number | null; partition?: string | null }): string {
  return w.kind === "pool"
    ? `Waiting for pool ${w.name}${w.position ? `, position ${w.position}` : ""}`
    : `Waiting for asset ${w.name}${w.partition ? ` (${dayLabel(w.partition)})` : ""}`;
}

/** The URL after you pick a project: an environment belongs to one project, so it is dropped. */
export function withProject(prev: URLSearchParams, project: string): URLSearchParams {
  const n = new URLSearchParams(prev);
  if (project) n.set("project", project);
  else n.delete("project");
  n.delete("env");
  return n;
}
