import { RUNS_NOW } from "./fakeWorkspaceRuns";

const ago = (min: number) => new Date(RUNS_NOW - min * 60_000).toISOString();
const ENV = { id: "env-prod", name: "prod", deployment_type: "production" };

function base(id: string, status: string, over: Record<string, unknown> = {}) {
  return {
    id, job_id: null, kind: "pipeline", pipeline: "marts_hourly", partition: "2026-12-09", environment_id: ENV.id, env: ENV,
    status, git_sha: "9f3c2a1d0e", release_id: "rel-12", triggered_by: { kind: "schedule" }, trigger: { kind: "schedule" },
    queued_at: ago(250), started_at: ago(249), finished_at: null, error: null, overlap_skipped: false, steps: [], artifacts: [],
    waiting: null, inputs: { vars: {}, full_refresh: false, partition: "2026-12-09" }, models: null, run_as: "svc_dbt_shop", failed: null,
    failing_since: null, rerun: null, retry_of: null, backfill_id: null, ...over,
  };
}

const steps = (statuses: string[]) => [
  { index: 0, command: "build --select tag:staging", status: statuses[0], step_id: "stage", step_type: "dbt.build", label: "Build staging" },
  { index: 1, command: "build --select tag:marts", status: statuses[1], step_id: "marts", step_type: "dbt.build", label: "Build marts" },
  { index: 2, command: "notify", status: statuses[2], step_id: "tell", step_type: "notify", label: "Tell the team" },
];

/** Pipeline runs with the ids of `FakeWorkspaceRuns.seed()`, as `GET .../runs/{run}` returns them. */
export function pipelineRunDtos(): Record<string, unknown>[] {
  return [
    base("r-failed", "error", {
      finished_at: ago(248), steps: steps(["success", "error", "queued"]),
      error: "Column currency not found",
      failed: { kind: "model", step_type: "dbt.build", step_id: "marts", step_label: "Build marts", model: "fct_revenue", message: 'Column "currency" not found in table "stg_payments"', file: "models/marts/fct_revenue.sql", line: 14, at: ago(248) },
      failing_since: { release_number: 12, since: ago(2880) },
      rerun: { can: true, reason: null },
      artifacts: [{ name: "run_results.json", size: 20480 }],
      models: [
        { unique_id: "model.shop.stg_orders", name: "stg_orders", resource_type: "model", status: "success", duration_s: 4.2, rows: 120450 },
        { unique_id: "model.shop.fct_revenue", name: "fct_revenue", resource_type: "model", status: "error", duration_s: 1.1, rows: null, error_short: 'Column "currency" not found' },
        { unique_id: "test.shop.not_null_orders", name: "not_null_orders_id", resource_type: "test", status: "pass", duration_s: 0.8, rows: null },
      ],
    }),
    base("r-waiting", "waiting", {
      env: { id: "env-stg", name: "stg", deployment_type: "staging" }, started_at: null, queued_at: ago(12), pipeline: "daily_sales",
      trigger: { kind: "user", user: { id: "u2", display_name: "Lan" } }, steps: steps(["queued", "queued", "queued"]),
      waiting: { kind: "pool", name: "lake_write", position: 2, since: ago(12) },
    }),
    base("r-running", "running", {
      pipeline: "daily_sales", queued_at: ago(4), started_at: ago(3), trigger: { kind: "asset", asset: "raw_orders" },
      steps: steps(["success", "running", "queued"]),
      models: [{ unique_id: "model.shop.stg_orders", name: "stg_orders", resource_type: "model", status: "success", duration_s: 3.9, rows: 120450 }],
    }),
  ];
}

/** A successful run whose first step was skipped (soft_fail) and whose dependent step was skipped too. */
export function skippedRunDto(): Record<string, unknown> {
  return base("r-skipped", "success", {
    pipeline: "daily_sales", finished_at: ago(20), trigger: { kind: "schedule" },
    steps: [
      { index: 0, command: "wait.object", status: "skipped", step_id: "landing_ready", step_type: "wait.object", label: "Wait for landing_ready", kind: "wait", attempts: 1 },
      { index: 1, command: "build --select tag:staging", status: "skipped", step_id: "stage", step_type: "dbt.build", label: "Build staging", kind: "dbt", attempts: 0 },
    ],
  });
}

/** A cancelled pipeline run that ended with an error reason. */
export function cancelledRunDto(): Record<string, unknown> {
  return base("r-cancelled", "cancelled", {
    pipeline: "daily_sales", finished_at: ago(22), error: "The run was cancelled while Build marts was running.",
    steps: steps(["success", "cancelled", "queued"]),
  });
}

/** A job run (not a pipeline run) that ended with an error. */
export function jobErrorRunDto(): Record<string, unknown> {
  return base("r-job-error", "error", {
    kind: "job", job_id: "j1", pipeline: null, partition: null, trigger: null,
    triggered_by: { kind: "user", user: "u1" }, finished_at: ago(18),
    error: "The job pod failed to start",
    steps: [
      { index: 0, command: "build --select tag:daily", status: "error", step_id: "stage", step_type: "dbt.build", label: "Build staging", kind: "dbt", attempts: 1 },
    ],
  });
}

/** A failed run whose wait.object step ended with a raw error code, as the engine reports it. */
export function waitObjectErrorRunDto(code: string | null): Record<string, unknown> {
  return base("r-wait-error", "error", {
    pipeline: "daily_sales", finished_at: ago(25), error: code, failed: null, rerun: null,
    steps: [
      { index: 0, command: "wait.object", status: "error", step_id: "landing_ready", step_type: "wait.object", label: "Wait for landing_ready", kind: "wait", attempts: 4 },
    ],
  });
}

/** A failed run with steps of the R1.5 kinds: the second step needed three attempts. */
export function engineRunDto(): Record<string, unknown> {
  return base("r-engine", "error", {
    pipeline: "daily_sales", finished_at: ago(30), rerun: { can: true, reason: null }, error: "http.request: 503",
    steps: [
      { index: 0, command: "sql.query", status: "success", step_id: "count_rows", step_type: "sql.query", label: "Count rows", kind: "sql", attempts: 1 },
      { index: 1, command: "http.request", status: "error", step_id: "ping_api", step_type: "http.request", label: "Ping the API", kind: "http", attempts: 3 },
      { index: 2, command: "wait.time", status: "queued", step_id: "pause", step_type: "wait.time", label: "Pause", kind: "wait", attempts: 0 },
    ],
  });
}
