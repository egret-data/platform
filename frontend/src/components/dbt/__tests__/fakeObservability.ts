/**
 * P4.5 routes of the in-memory dbt API: Health, Freshness. Shapes follow `openapi.json` (the 501 stubs of
 * #1082); the real server answers 501 until P4.5 PR-B and PR-C land, so this fake is the only server these
 * screens have been run against. It proves layout and flows, not the backend.
 */
import type { FakeDbtServer, Reply } from "./fakeDbtServer";
import { handleCatalog, newCatalogState, seedCatalog, type CatalogState } from "./fakeCatalog";

const err = (status: number, code: string, error: string): Reply => ({ status, body: { error, code } });
type Rec = Record<string, any>;

export const OBS_DAY = "2026-12-10";
export const OBS_NOW = "2026-12-10T08:00:00Z";
export const ENV_PROD = { id: "env-prod", name: "prod", deployment_type: "production" } as const;
export const ENV_STG = { id: "env-stg", name: "staging", deployment_type: "staging" } as const;

const RUN = (n: number) => `00000000-0000-4000-8000-0000000000${String(n).padStart(2, "0")}`;
const REL = "00000000-0000-4000-8000-0000000000a1";

export interface ObsState {
  /** Replaces the answer of the workspace summary, the project health or the failures (loading and error states). */
  summaryReply: Reply | null;
  healthReply: Reply | null;
  failuresReply: Reply | null;
  freshnessReply: Reply | null;
  /** Milliseconds a read waits before it answers (the skeleton states). */
  delayMs: number;
  noRuns: boolean;
  freshness: Rec[];
  failures: Rec[];
  checked: string[];
  /** Set to refuse the checks (permission). */
  seeded: boolean;
  catalog: CatalogState;
}

const fresh = (unique_id: string, name: string, resource_type: "source" | "model", status: string, over: Rec = {}): Rec => ({
  unique_id,
  name,
  resource_type,
  status,
  policy: { warn_after_s: 21600, error_after_s: 43200, measure: resource_type === "source" ? "loaded_at_field" : "last_success", column: resource_type === "source" ? "_loaded_at" : null, file: "models/staging/_sources.yml", line: 12 },
  last_loaded_at: "2026-12-09T18:00:00Z",
  lag_s: 50400,
  checked_at: "2026-12-10T07:55:00Z",
  check_run_id: RUN(7),
  error: null,
  ...over,
});

export function newObsState(): ObsState {
  return { summaryReply: null, healthReply: null, failuresReply: null, freshnessReply: null, delayMs: 0, noRuns: false, freshness: [], failures: [], checked: [], seeded: false, catalog: newCatalogState() };
}

export function seedObservability(s: FakeDbtServer) {
  const o = s.obs;
  o.seeded = true;
  seedCatalog(o.catalog);
  const env = (e: Rec, release: string | null) => ({ project_id: "p1", kind: "deployment", git_ref: null, target_catalog: "lake", target_schema: e.name, dbt_version: "1.9", env_vars: {}, run_as: { kind: "service" }, job_count: 1, release_id: release, promotion_policy: { mode: "manual", source_env: null, required_approvals: 0, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] }, wap: { enabled: false, adopted: false }, ...e });
  s.environments.push(env({ ...ENV_PROD }, REL), env({ ...ENV_STG }, null));
  o.freshness = [
    fresh("source.shop.raw.orders", "raw.orders", "source", "error", { lag_s: 50400 }),
    fresh("source.shop.raw.customers", "raw.customers", "source", "warn", { lag_s: 25200, last_loaded_at: "2026-12-10T01:00:00Z" }),
    fresh("model.shop.marts.revenue", "revenue", "model", "unknown", { lag_s: null, last_loaded_at: null, checked_at: null, check_run_id: null, policy: { warn_after_s: 86400, error_after_s: 172800, measure: "max_column", column: "booked_at", file: "models/marts/schema.yml", line: 30 } }),
    fresh("model.shop.marts.orders_enriched", "orders_enriched", "model", "fresh", { lag_s: 1800, last_loaded_at: "2026-12-10T07:30:00Z" }),
  ];
  o.failures = [
    { unique_id: "test.shop.unique_orders_id", name: "unique_orders_id", resource_type: "test", kind: "test_fail", attached_node: "model.shop.marts.orders_enriched", count_today: 3, last_error_short: "Got 12 results, configured to fail if != 0", last_run_id: RUN(1), failing_since: { run_id: RUN(2), at: "2026-12-09T02:03:00Z", release_id: REL }, pipeline: "daily_sales", rerun: { can: true } },
    { unique_id: "model.shop.staging.stg_payments", name: "stg_payments", resource_type: "model", kind: "build_error", attached_node: null, count_today: 1, last_error_short: "Database Error: column amount_cents does not exist", last_run_id: RUN(3), failing_since: { run_id: RUN(3), at: "2026-12-10T02:01:00Z", release_id: REL }, pipeline: "daily_sales", rerun: { can: false, reason: "running" } },
    { unique_id: "test.shop.not_null_customers_email", name: "not_null_customers_email", resource_type: "test", kind: "test_warn", attached_node: "model.shop.marts.customers", count_today: 1, last_error_short: "Got 4 results, configured to warn if != 0", last_run_id: RUN(4), failing_since: null, pipeline: null, rerun: { can: false, reason: "not_failed" } },
  ];
}

const projectHealth = (s: FakeDbtServer, env: Rec): Rec => {
  const o = s.obs;
  const failures = s.obs.noRuns ? [] : o.failures;
  const cells = (statuses: string[]) => statuses.map((status, i) => ({ key: `2026-12-${String(4 + i).padStart(2, "0")}`, status }));
  return {
    env: { id: env.id, name: env.name, deployment_type: env.deployment_type },
    release_id: env.release_id ?? null,
    day: OBS_DAY,
    timezone: "Asia/Ho_Chi_Minh",
    truncated_by_retention: false,
    totals: o.noRuns ? { runs: 0, failed_runs: 0, models_built: 0, tests_passed: 0, tests_failed: 0, tests_warn: 0 } : { runs: 42, failed_runs: 2, models_built: 118, tests_passed: 318, tests_failed: 5, tests_warn: 1 },
    failures_preview: failures.slice(0, 5),
    failures_total: failures.length,
    freshness: o.freshness.slice(0, 20),
    freshness_total: o.freshness.length,
    partitions: env.release_id && !o.noRuns ? [{ pipeline: "daily_sales", cells: cells(["ready", "ready", "ready", "failed", "ready", "missing", "running"]) }, { pipeline: "hourly_events", cells: cells(["ready", "ready", "ready", "ready", "ready", "ready", "queued"]) }, { pipeline: "nightly_load", cells: [], last_run_failed: { run_id: "run-nl-1", status: "error", finished_at: "2026-12-10T07:00:00Z", error_short: "Connection refused by warehouse" } }] : [],
    slowest: o.noRuns
      ? []
      : [
          { unique_id: "model.shop.marts.orders_enriched", name: "orders_enriched", duration_s: 412, median_14d_s: 187, change_pct: 120, trend: [180, 190, 175, 200, 188, 192, 185, 190, 186, 183, 195, 188, 300, 412] },
          { unique_id: "model.shop.staging.stg_events", name: "stg_events", duration_s: 233, median_14d_s: 230, change_pct: 1, trend: [230, 228, 231, 235, 229, 232, 230, null, 231, 233, 230, 229, 232, 233] },
          { unique_id: "model.shop.marts.revenue", name: "revenue", duration_s: 96, median_14d_s: 120, change_pct: -20, trend: [120, 118, 122, 119, 121, 120, 117, 121, 120, 119, 118, 100, 98, 96] },
        ],
  };
};

/** `/api/ws/{ws}/dbt/health/summary`. Null when the path is not one of this file's. */
export function handleObsWorkspace(s: FakeDbtServer, method: string, path: string, query: URLSearchParams): Reply | null {
  if (method !== "GET" || !path.endsWith("/dbt/health/summary")) return null;
  if (!s.permissions.includes("dbt:read") || !s.permissions.includes("dbt:run:read")) return err(403, "forbidden", "You need the dbt:run:read permission to see health.");
  if (s.obs.summaryReply) return s.obs.summaryReply;
  const day = query.get("day") ?? OBS_DAY;
  if (day > OBS_DAY) return err(422, "day_invalid", "day is in the future.");
  const none = s.obs.noRuns || s.environments.length === 0;
  const lateErr = s.obs.freshness.filter((f) => f.status === "error").length;
  const lateWarn = s.obs.freshness.filter((f) => f.status === "warn").length;
  return {
    status: 200,
    body: {
      env_kind: query.get("env_kind") ?? "production",
      day,
      timezone: "Asia/Ho_Chi_Minh",
      pipelines: none ? { failing: 0, total: 0 } : { failing: 2, total: 6 },
      tests: none ? { failing: 0, warn: 0, total: 0 } : { failing: 5, warn: 1, total: 324 },
      freshness: { error: lateErr, warn: lateWarn, configured: s.obs.freshness.length },
      build_time: none ? { today_s: 0, median_14d_s: null, change_pct: null } : { today_s: 2310, median_14d_s: 1958, change_pct: 18 },
      projects: s.environments.length === 0 ? [] : [{ project_id: "p1", name: "shop", env: { ...ENV_PROD }, health: s.obs.noRuns ? "ok" : "failing" }],
    },
  };
}

/** Project routes: `rel` is the path under `/dbt/projects/p1`. */
export function handleObservability(s: FakeDbtServer, method: string, rel: string, query: URLSearchParams, body: Rec): Reply | null {
  const o = s.obs;
  const read = s.permissions.includes("dbt:read");
  const runRead = read && s.permissions.includes("dbt:run:read");
  const envOf = () => s.environments.find((e) => e.id === query.get("env")) ?? s.environments.find((e) => e.deployment_type === "production");
  if (method === "GET" && rel === "/health") {
    if (!runRead) return err(403, "forbidden", "You need the dbt:run:read permission to see health.");
    if (o.healthReply) return o.healthReply;
    const day = query.get("day") ?? OBS_DAY;
    if (day > OBS_DAY) return err(422, "day_invalid", "day is in the future.");
    const env = envOf();
    if (!env) return err(404, "not_found", "No such environment.");
    return { status: 200, body: { ...projectHealth(s, env), day } };
  }
  if (method === "GET" && rel === "/health/failures") {
    if (!runRead) return err(403, "forbidden", "You need the dbt:run:read permission to see failures.");
    if (o.failuresReply) return o.failuresReply;
    return { status: 200, body: { items: o.noRuns ? [] : o.failures, next_cursor: null, truncated_by_retention: false } };
  }
  if (method === "GET" && rel === "/freshness") {
    if (!read) return err(403, "forbidden", "You need the dbt:read permission to see freshness.");
    if (o.freshnessReply) return o.freshnessReply;
    const want = query.getAll("status");
    return { status: 200, body: { items: o.freshness.filter((f) => want.length === 0 || want.includes(f.status)), next_cursor: null } };
  }
  const chk = /^\/environments\/([^/]+)\/freshness\/check$/.exec(rel);
  if (method === "POST" && chk) {
    if (!s.permissions.includes("dbt:job:run")) return err(403, "forbidden", "You need the dbt:job:run permission to check freshness.");
    if (o.checked.includes("__running")) return err(409, "freshness_check_running", "A freshness check is already running here.");
    const select: string[] | null = body.select ?? null;
    const targets = o.freshness.filter((f) => f.resource_type === "source" && f.policy && (select === null || select.includes(f.unique_id)));
    if (targets.length === 0) return err(409, "freshness_not_configured", "None of these nodes has a freshness policy.");
    for (const f of targets) Object.assign(f, { status: "fresh", lag_s: 300, last_loaded_at: "2026-12-10T07:55:00Z", checked_at: OBS_NOW });
    o.checked.push(...targets.map((f) => f.unique_id));
    return { status: 202, body: { run_id: RUN(9) } };
  }
  return handleCatalog(o.catalog, s.permissions, method, rel, query, body);
}
