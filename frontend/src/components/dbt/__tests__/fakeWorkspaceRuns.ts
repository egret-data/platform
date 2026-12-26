import type { DbtRunRowDto } from "@/api/generated/model";

type Reply = { status: number; body?: unknown };
type Source = { source: "pipeline" | "job" | "backfill" | "ci"; status: "ok" | "error" | "forbidden" };

/** Now of the fixtures, fixed so a snapshot of the page does not move. */
// Relative to the real clock: the page asks for `since = now - window`, so a fixed date would fall out of the window as days pass.
export const RUNS_NOW = Date.now();
const ago = (min: number) => new Date(RUNS_NOW - min * 60_000).toISOString();
/** A fixed clock for screens whose fixtures name calendar days (the partition grid), so they do not move as days pass. */
export const FIXED_NOW = Date.parse("2026-12-10T10:00:00Z");

const USER = (id: string, display_name: string) => ({ kind: "user" as const, user: { id, display_name } });
const PROD = { id: "env-prod", name: "prod", deployment_type: "production" as const };
const STG = { id: "env-stg", name: "stg", deployment_type: "staging" as const };

function row(over: Partial<DbtRunRowDto> & Pick<DbtRunRowDto, "id" | "name" | "status">): DbtRunRowDto {
  return {
    kind: "pipeline", project_id: "p1", project_name: "shop_analytics", env: PROD, release_number: 12,
    triggered_by: { kind: "schedule" }, queued_at: ago(10), ...over,
  };
}

/** The `GET /dbt/runs` of the P4.4 contract, over a fixed set of rows. Mirrors what the filters promise, not the SQL. */
export class FakeWorkspaceRuns {
  rows: DbtRunRowDto[] = [];
  children = new Map<string, DbtRunRowDto[]>();
  sources: Source[] = [{ source: "pipeline", status: "ok" }, { source: "job", status: "ok" }, { source: "backfill", status: "ok" }, { source: "ci", status: "ok" }];
  /** Models each run built, for the `model=` filter (the server reads dbt.run_models). */
  built = new Map<string, string[]>();
  hiddenCi: number | null = 0;
  pageSize = 25;

  seed() {
    this.rows = [
      row({ id: "r-running", name: "daily_sales", status: "running", partition: "2026-12-09", triggered_by: { kind: "asset", asset: "raw_orders" }, queued_at: ago(4), started_at: ago(3), progress: { step_label: "build_marts", models_done: 4, models_total: 14 } }),
      row({ id: "r-waiting", name: "daily_sales", status: "waiting", env: STG, partition: "2026-12-09", triggered_by: USER("u2", "Lan"), queued_at: ago(12), waiting: { kind: "pool", name: "lake_write", position: 2, since: new Date(RUNS_NOW - 12 * 60_000).toISOString() } }),
      row({ id: "r-asset", name: "marts_hourly", status: "waiting", partition: "2026-12-09", queued_at: ago(8), triggered_by: { kind: "asset", asset: "raw_sales" }, waiting: { kind: "asset", name: "raw_sales", position: null, partition: "2026-12-09", since: new Date(RUNS_NOW - 8 * 60_000).toISOString() } }),
      row({ id: "r-failed", name: "marts_hourly", status: "error", partition: "2026-12-09", queued_at: ago(250), started_at: ago(249), duration_s: 108, failed_model: "fct_revenue", error_short: 'Column "currency" not found' }),
      row({ id: "b1", kind: "backfill", name: "daily_sales", status: "running", range: { from: "2026-12-03", to: "2026-12-09" }, triggered_by: USER("u1", "Alice"), queued_at: ago(41), started_at: ago(41), children: { done: 4, total: 7, failed: 1, running: 1 } }),
      row({ id: "r-ok", name: "daily_sales", status: "success", partition: "2026-12-08", queued_at: ago(700), started_at: ago(699), duration_s: 401 }),
      row({ id: "r-cancel", name: "weekly_cohorts", status: "cancelled", env: STG, release_number: 11, partition: "2026-12-07", triggered_by: USER("u3", "Minh"), queued_at: ago(1500) }),
      row({ id: "r-job", kind: "job", name: "nightly_build", status: "success", partition: null, release_number: null, queued_at: ago(900), started_at: ago(899), duration_s: 125 }),
      row({ id: "ci1", kind: "ci", name: "CR #31", status: "error", raw_status: "failed", env: null, schema: "ci_pr31", release_number: null, triggered_by: USER("u2", "Lan"), queued_at: ago(60), started_at: ago(59), duration_s: 188, error_short: "parse failed" }),
    ];
    this.rows.push(row({ id: "b-rej", kind: "backfill", name: "marts_hourly", status: "error", raw_status: "rejected", range: { from: "2026-11-01", to: "2026-11-07" }, triggered_by: USER("u1", "Alice"), queued_at: ago(500), error_short: "Range too wide", children: { done: 0, total: 7, failed: 0, running: 0 } }));
    this.rows.splice(1, 0, row({ id: "r-nototal", name: "hourly_events", status: "running", partition: "2026-12-09", queued_at: ago(2), started_at: ago(1), progress: { step_label: "dbt run", models_done: 3, models_total: null } }));
    this.built.set("r-running", ["stg_orders", "fct_revenue"]);
    this.built.set("r-failed", ["stg_orders", "fct_revenue"]);
    this.built.set("r-ok", ["stg_orders", "dim_customers"]);
    this.children.set("b1", [
      row({ id: "c1", name: "daily_sales", status: "success", partition: "2026-12-08", triggered_by: { kind: "backfill" }, parent_id: "b1", queued_at: ago(31), duration_s: 401 }),
      row({ id: "c2", name: "daily_sales", status: "error", partition: "2026-12-04", triggered_by: { kind: "backfill" }, parent_id: "b1", queued_at: ago(60), duration_s: 1802, failed_model: "stg_payments", error_short: "Timeout after 30 min" }),
      row({ id: "c3", name: "daily_sales", status: "running", partition: "2026-12-05", triggered_by: { kind: "backfill" }, parent_id: "b1", queued_at: ago(6), started_at: ago(5) }),
    ]);
    this.hiddenCi = 1;
    return this;
  }

  list(query: URLSearchParams, perms: string[]): Reply {
    if (!perms.includes("dbt:run:read")) return { status: 403, body: { error: "forbidden", message: "You need the dbt:run:read permission." } };
    const parent = query.get("parent_id");
    if (parent) return { status: 200, body: { items: this.children.get(parent) ?? [], next_cursor: null, sources: this.sources, hidden: null } };
    const kinds = query.getAll("kind");
    const wantKinds = kinds.length ? kinds : ["pipeline", "job", "backfill"];
    const statuses = query.getAll("status");
    const projects = query.getAll("project");
    const since = query.get("since");
    const mayCi = perms.includes("dbt:cr:read");
    const firstPage = !query.get("cursor");
    // Like ws_runs.rs: `sources` names CI only when CI rows were asked for, left out for lack of dbt:cr:read, or counted as `hidden` (first page, no kind=ci).
    const hasHidden = firstPage && !wantKinds.includes("ci");
    const ciListed = kinds.includes("ci") || hasHidden;
    const sources = this.sources.filter((x) => x.source !== "ci" || ciListed).map((x) => (x.source === "ci" && !mayCi ? { ...x, status: "forbidden" as const } : x));
    let items = this.rows.filter((r) => wantKinds.includes(r.kind) && (r.kind !== "ci" || perms.includes("dbt:cr:read")));
    const envs = query.getAll("env");
    if (envs.length) items = items.filter((r) => !!r.env && envs.includes(r.env.name));
    if (projects.length) items = items.filter((r) => projects.includes(r.project_id));
    if (statuses.length) items = items.filter((r) => statuses.includes(r.status));
    const pipeline = query.get("pipeline");
    if (pipeline) items = items.filter((r) => r.name === pipeline);
    const by = query.get("triggered_by");
    if (by) items = items.filter((r) => r.triggered_by.kind === by);
    if (since) items = items.filter((r) => Date.parse(r.queued_at) >= Date.parse(since));
    const model = query.get("model");
    if (model) items = items.filter((r) => r.failed_model === model || (this.built.get(r.id) ?? []).includes(model));
    const limit = Number(query.get("limit") ?? 25);
    const start = Number(query.get("cursor") ?? 0);
    const page = items.slice(start, start + limit);
    const next = start + limit < items.length ? String(start + limit) : null;
    return { status: 200, body: { items: page, next_cursor: next, sources, hidden: hasHidden ? { ci: mayCi ? this.hiddenCi : null } : null } };
  }
}
