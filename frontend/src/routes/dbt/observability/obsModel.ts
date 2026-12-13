import type { StatusTone } from "@/components/ui/status-badge";
import type {
  DbtFreshnessDto,
  DbtFreshnessPolicy,
  DbtFreshnessStatus,
  DbtHealthFailureKind,
  DbtHealthState,
  DbtNodeHealth,
} from "@/api/generated/model";

/** `90` → `1m 30s`, `7260` → `2h 1m`; a duration the server did not measure is a dash. */
export function secondsText(s: number | null | undefined): string {
  if (s === null || s === undefined || !Number.isFinite(s)) return "—";
  const n = Math.max(0, Math.round(s));
  if (n < 60) return `${n}s`;
  if (n < 3600) return `${Math.floor(n / 60)}m${n % 60 ? ` ${n % 60}s` : ""}`;
  if (n < 86400) return `${Math.floor(n / 3600)}h${Math.floor((n % 3600) / 60) ? ` ${Math.floor((n % 3600) / 60)}m` : ""}`;
  return `${Math.floor(n / 86400)}d${Math.floor((n % 86400) / 3600) ? ` ${Math.floor((n % 86400) / 3600)}h` : ""}`;
}

/** A policy limit in the biggest whole unit: `21600` → `6h`, `1800` → `30m`. */
export function limitText(s: number | null | undefined): string | null {
  if (s === null || s === undefined) return null;
  if (s % 86400 === 0 && s >= 86400) return `${s / 86400}d`;
  if (s % 3600 === 0 && s >= 3600) return `${s / 3600}h`;
  if (s % 60 === 0 && s >= 60) return `${s / 60}m`;
  return `${s}s`;
}

/** `warn 6h · error 12h`; a policy with neither limit says so. */
export function policyText(p: DbtFreshnessPolicy | null | undefined): string {
  if (!p) return "No policy";
  const parts = [limitText(p.warn_after_s) && `warn ${limitText(p.warn_after_s)}`, limitText(p.error_after_s) && `error ${limitText(p.error_after_s)}`].filter(Boolean);
  return parts.length ? parts.join(" · ") : "No limits set";
}

/** `+18%`, `-4%`, `0%`; nothing to compare with is a dash. */
export function changeText(pct: number | null | undefined): string {
  if (pct === null || pct === undefined || !Number.isFinite(pct)) return "—";
  const r = Math.round(pct);
  return r > 0 ? `+${r}%` : `${r}%`;
}

export function countText(n: number | null | undefined): string {
  return n === null || n === undefined ? "—" : n.toLocaleString("en-US");
}

export const FRESHNESS_VIEW: Record<DbtFreshnessStatus, { label: string; tone: StatusTone; rank: number }> = {
  error: { label: "Late (error)", tone: "destructive", rank: 0 },
  warn: { label: "Late (warn)", tone: "highlight", rank: 1 },
  unknown: { label: "Unknown", tone: "neutral", rank: 2 },
  fresh: { label: "Fresh", tone: "success", rank: 3 },
  not_configured: { label: "No policy", tone: "inactive", rank: 4 },
};

/** Late first, then unknown, then fresh; the server already sends it so, this keeps a re-sorted copy honest. */
export function sortFreshness(items: readonly DbtFreshnessDto[]): DbtFreshnessDto[] {
  return [...items].sort((a, b) => FRESHNESS_VIEW[a.status].rank - FRESHNESS_VIEW[b.status].rank || a.name.localeCompare(b.name));
}

export const FAILURE_VIEW: Record<DbtHealthFailureKind, { label: string; tone: StatusTone }> = {
  build_error: { label: "Build error", tone: "destructive" },
  test_fail: { label: "Test failed", tone: "destructive" },
  test_warn: { label: "Test warning", tone: "highlight" },
};

export const PROJECT_HEALTH_VIEW: Record<DbtHealthState, { label: string; tone: StatusTone }> = {
  ok: { label: "Healthy", tone: "success" },
  degraded: { label: "Degraded", tone: "highlight" },
  failing: { label: "Failing", tone: "destructive" },
};

export const NODE_HEALTH_VIEW: Record<DbtNodeHealth, { label: string; tone: StatusTone }> = {
  ok: { label: "OK", tone: "success" },
  failing: { label: "Failing", tone: "destructive" },
  tests_failing: { label: "Tests failing", tone: "destructive" },
  tests_warn: { label: "Tests warn", tone: "highlight" },
  late: { label: "Late", tone: "highlight" },
  unknown: { label: "Unknown", tone: "neutral" },
  not_run: { label: "Not run", tone: "inactive" },
};

/** `2026-12-10` for a date in the workspace time zone, shifted by `by` days. Pure calendar arithmetic, no clock. */
export function shiftDay(day: string, by: number): string {
  const [y, m, d] = day.split("-").map(Number);
  const t = new Date(Date.UTC(y!, m! - 1, d! + by));
  return t.toISOString().slice(0, 10);
}

export const isDay = (s: string | null | undefined): s is string => !!s && /^\d{4}-\d{2}-\d{2}$/.test(s);

/** The run link of a project: the job-run page that exists today. */
export const runPath = (ws: string, projectId: string, runId: string) => `/pipelines/${ws}/runs/${projectId}/${encodeURIComponent(runId)}`;

/** The catalog page of a node; `unique_id` holds dots and may hold slashes, so it is encoded. */
export function catalogPath(ws: string, projectId: string, node: string, opts: { env?: string; tab?: string } = {}): string {
  const q = new URLSearchParams();
  if (opts.env) q.set("env", opts.env);
  if (opts.tab) q.set("tab", opts.tab);
  const qs = q.toString();
  return `/pipelines/${ws}/catalog/${projectId}/${encodeURIComponent(node)}${qs ? `?${qs}` : ""}`;
}

/** Nodes the catalog has a page for; a test is shown inside the model it guards. */
export const hasCatalogPage = (uniqueId: string) => /^(model|seed|snapshot|source)\./.test(uniqueId);
