/**
 * The pipeline API of the wave 1 plan, in memory, for vitest and the Playwright mock spec. It knows only types:
 * no test library, so both can load it. `db` is what a test changes; `calls` is what was asked.
 */
import type {
  AirflowAction, AirflowFailure, AirflowGrid, AirflowGridTask, AirflowMayAct, AirflowPipeline, AirflowPipelineDetail,
  AirflowRecentRun, AirflowRunState, AirflowRunSummary, AirflowSourceState, AirflowSwitchState,
} from "../airflowRunTypes";

const MAY: AirflowMayAct = { allowed: true, refusal: null };
const RELEASE = { id: "rel-8", label: "r8" };

export type FakeCall = { method: string; path: string; query: URLSearchParams; body: Record<string, unknown> | null };
export type FakeReply = { status: number; body: unknown };
export type FakeRefusal = { status: number; code: string; error: string; details?: unknown };

export function fakeAirflow(now: Date = new Date()) {
  /** 06:00 in the reader's zone, `days` before today. */
  const morning = (days: number, minutes = 0) => {
    const d = new Date(now);
    d.setDate(d.getDate() - days);
    d.setHours(6, minutes, 0, 0);
    return d.toISOString();
  };

  const summary = (dag: string, id: string, state: AirflowRunState, days: number, duration: number | null,
    extra: Partial<AirflowRunSummary> = {}): AirflowRunSummary => ({
    id, dag_id: dag, kind: "scheduled", state, interrupted: false, stopping: false, is_try: false,
    run_after: morning(days), started_at: morning(days), ended_at: duration === null ? null : morning(days, Math.round(duration / 60)),
    duration_s: duration, release: RELEASE, deleted_in_airflow: false, ...extra,
  });

  const recent = (dag: string, failedAt: number[], base: number): AirflowRecentRun[] =>
    Array.from({ length: 14 }, (_, i) => {
      const days = 13 - i;
      return {
        id: `${dag}-${days}`, state: failedAt.includes(days) ? "failed" as const : "success" as const,
        interrupted: false, duration_s: days === 0 ? 1344 : base + ((i * 7) % 5) * 60, run_after: morning(days),
      };
    });

  const pipeline = (dag: string, over: Partial<AirflowPipeline> = {}, failedAt: number[] = [], base = 900): AirflowPipeline => {
    const bars = recent(dag, failedAt, base);
    const last = bars[bars.length - 1];
    return {
      dag_id: dag, project: { id: "proj-sales", name: "sales" }, environment: { id: "env-prod", name: "Production" },
      release: RELEASE, switch: "on", in_release: true, broken: false, schedule: "Every day at 06:00",
      owner: "Linh Tran", next_run_at: morning(-1), overdue_since: null,
      last_run: summary(dag, last.id, last.state, 0, last.duration_s), recent: bars,
      actions: { run: MAY, switch: MAY }, ...over,
    };
  };

  const tasks: AirflowGridTask[] = [
    ["wait_for_orders", "sensor", "SqlSensor", []], ["stg_orders.run", "dbt_model", null, ["stg_orders"]],
    ["stg_orders.test", "dbt_test", null, ["stg_orders"]], ["fct_sales.run", "dbt_model", null, ["fct_sales"]],
    ["fct_sales.test", "dbt_test", null, ["fct_sales"]], ["send_report", "mail", "EmailOperator", []],
  ].map(([id, kind, operator, groups]) => ({
    task_id: id as string, display_name: id as string, kind: kind as AirflowGridTask["kind"],
    operator: operator as string | null, groups: groups as string[], in_graph: true, has_copies: false,
  }));

  const failure: AirflowFailure = {
    task: { task_id: "fct_sales.run", map_index: -1 }, display_name: "fct_sales.run", tries: 2,
    reason: "query_time_limit", message: null, stopped_by: null,
    did_not_run: { count: 2, names: ["fct_sales.test", "send_report"] },
    last_built: { unique_id: "model.sales.fct_sales", name: "fct_sales", at: morning(1, 3) },
  };

  const grid = (dag: string): AirflowGrid => ({
    as_of: now.toISOString(), source_state: "current", tasks,
    runs: Array.from({ length: 14 }, (_, i) => {
      const days = 13 - i;
      const failed = days === 0 || days === 6;
      return {
        run: summary(dag, `${dag}-${days}`, failed ? "failed" : "success", days, days === 0 ? 1344 : 900 + ((i * 7) % 5) * 60),
        failure: failed ? failure : null, states: failed ? "sssfuu" : "ssssss", copies: {}, may_stop: { allowed: false, refusal: null },
      };
    }),
    before: "older-1", truncated: false,
  });

  const db = {
    enabled: true,
    sourceState: "current" as AirflowSourceState,
    asOf: now.toISOString() as string | null,
    environments: [
      { environment_id: "env-prod", environment_name: "Production", deployment_type: "production", project_id: "proj-sales", project_name: "sales", instance_id: "inst-1" as string | null },
      { environment_id: "env-stg", environment_name: "Staging", deployment_type: "staging", project_id: "proj-sales", project_name: "sales", instance_id: "inst-2" as string | null },
    ],
    pipelines: [
      pipeline("daily_sales", {}, [0, 6]),
      pipeline("finance_close", { switch: "off" as AirflowSwitchState, schedule: "Monthly, on day 1 at 08:00", owner: "Mai Pham", next_run_at: null }, [], 700),
      pipeline("hourly_ingest", { schedule: "Every hour", owner: "Khoa Le" }, [], 200),
      pipeline("marketing_sync", { schedule: "Every day at 07:00", owner: "An Vo" }, [], 400),
    ] as AirflowPipeline[],
    grids: {} as Record<string, AirflowGrid>,
    detail: {} as Partial<AirflowPipelineDetail>,
    code: { release: RELEASE, path: "dags/daily_sales.py", text: "from airflow.sdk import DAG\n", truncated: false } as Record<string, unknown>,
    copies: {} as Record<string, { map_index: number; state: string }[]>,
    /** What the next writes answer, in order; a write with none left is accepted. */
    refusals: [] as FakeRefusal[],
    /** The state each read of an action gives; the last one stays. */
    actionStates: ["done"] as AirflowAction["state"][],
    actionRun: "run-new" as string | null,
    actionMessage: null as string | null,
    /** Every read answers this, for rights taken away or a server that is gone. */
    failReads: null as FakeRefusal | null,
    standingRuns: 0,
  };

  const calls: FakeCall[] = [];
  const actions = new Map<string, { action: AirflowAction; apply: () => void; reads: number }>();
  const ok = (body: unknown, status = 200): FakeReply => ({ status, body });
  const no = (r: FakeRefusal): FakeReply => ({ status: r.status, body: { error: r.error, code: r.code, details: r.details ?? null } });
  const head = () => ({ as_of: db.asOf, source_state: db.sourceState });
  /** Why nothing runs, when nothing does: then no action is taken, on a page or by a write. */
  const why = () =>
    ({ stopped: "stopped", blocked: "blocked", deleted: "disabled", unmapped: "not_mapped" } as Record<string, string>)[db.sourceState];
  const notReady = (reason: string): FakeRefusal => ({
    status: 422, code: "airflow_not_ready", error: "This environment has no running Airflow instance.", details: { why: reason },
  });
  /** A pipeline as a page shows it now. */
  const seen = (p: AirflowPipeline): AirflowPipeline => {
    const reason = why();
    if (!reason) return p;
    const { code, error: message, details } = notReady(reason);
    const refused: AirflowMayAct = { allowed: false, refusal: { code, message, details } };
    return { ...p, actions: { run: refused, switch: refused } };
  };
  const notFound: FakeRefusal = { status: 404, code: "not_found", error: "Not found." };

  function write(body: Record<string, unknown>, kind: AirflowAction["kind"], apply: () => void): FakeReply {
    const id = String(body.action_id);
    const known = actions.get(id);
    if (known) return ok(known.action, 202);
    const reason = why();
    const refusal = db.refusals.shift() ?? (reason ? notReady(reason) : undefined);
    if (refusal) return no(refusal);
    const action: AirflowAction = {
      id, kind, state: "sending", code: null, message: null, run: null,
      requested_by: { id: "p-1", display_name: "Linh Tran" }, created_at: now.toISOString(), finished_at: null,
    };
    actions.set(id, { action, apply, reads: 0 });
    return ok(action, 202);
  }

  function handle(method: string, address: string, raw?: string | null): FakeReply {
    const url = new URL(address.replace(/^\/api(?=\/)/, ""), "http://fake");
    const body = raw ? (JSON.parse(raw) as Record<string, unknown>) : null;
    calls.push({ method, path: url.pathname, query: url.searchParams, body });
    const match = /^\/ws\/[^/]+\/airflow(\/.*)?$/.exec(url.pathname);
    if (!match) return no(notFound);
    const path = match[1] ?? "";
    const q = url.searchParams;
    if (method === "GET" && db.failReads) return no(db.failReads);
    if (path === "") return ok({ enabled: db.enabled, instances: [], environments: db.environments });
    if (!db.enabled) {
      if (method !== "GET") return no({ status: 422, code: "airflow_not_ready", error: "This environment has no running Airflow instance.", details: { why: "disabled" } });
      if (path !== "/pipelines") return no(notFound);
      return ok({ as_of: null, source_state: "none", counts: { all: 0, failed: 0, paused: 0 }, items: [], next_cursor: null });
    }

    if (path === "/pipelines") {
      const envType = q.get("env_type") ?? "production";
      const envs = db.environments.filter((e) => e.deployment_type === envType).map((e) => e.environment_id);
      const all = db.pipelines.filter((p) => envs.includes(p.environment.id) && (!q.get("project") || p.project.id === q.get("project")));
      const failed = all.filter((p) => p.last_run?.state === "failed");
      const paused = all.filter((p) => p.switch !== "on");
      const state = q.get("state") ?? "all";
      return ok({ ...head(), counts: { all: all.length, failed: failed.length, paused: paused.length }, items: (state === "failed" ? failed : state === "paused" ? paused : all).map(seen), next_cursor: null });
    }

    const action = /^\/actions\/(.+)$/.exec(path);
    if (action) {
      const entry = actions.get(decodeURIComponent(action[1]));
      if (!entry) return no(notFound);
      const state = db.actionStates[Math.min(entry.reads, db.actionStates.length - 1)];
      entry.reads += 1;
      if (state === "done" && entry.action.state !== "done") entry.apply();
      entry.action = { ...entry.action, state, run: state === "done" && entry.action.kind === "run" ? db.actionRun : null, message: db.actionMessage };
      return ok(entry.action);
    }

    const env = /^\/environments\/([^/]+)\/pipeline(\/[a-z]+)?$/.exec(path);
    if (env) {
      const dag = String(method === "GET" ? q.get("dag_id") : body?.dag_id);
      const found = db.pipelines.find((p) => p.dag_id === dag && p.environment.id === decodeURIComponent(env[1]));
      if (!found) return no(notFound);
      const sub = env[2] ?? "";
      if (method === "PATCH") {
        return write(body!, body!.on ? "switch_on" : "switch_off", () => { found.switch = body!.on ? "on" : "off"; });
      }
      if (method === "POST") return write(body!, "run", () => {});
      if (sub === "") {
        return ok({
          ...head(), pipeline: seen(found), description: null, task_count: tasks.length, standing_runs: db.standingRuns,
          last_failure: found.last_run?.state === "failed" ? { run: found.last_run, failure } : null,
          failing_tests: null, alerts: null, issue: null, ...db.detail,
        });
      }
      if (sub === "/grid") return ok({ ...(db.grids[dag] ?? grid(dag)), ...head() });
      if (sub === "/tasks") {
        return ok({
          ...head(),
          items: tasks.map(({ in_graph: _, ...t }) => ({ ...t, last: { run: `${dag}-0`, state: "success", ended_at: morning(0, 5) }, median_duration_s: 190.2 })),
        });
      }
      if (sub === "/code") return ok(db.code);
    }

    const run = /^\/runs\/([^/]+)$/.exec(path);
    if (run) {
      const task = q.get("task_id") ?? "";
      const copies = db.copies[task] ?? [];
      return ok({
        ...head(), run: summary("daily_sales", decodeURIComponent(run[1]), "success", 0, 60),
        project: { id: "proj-sales", name: "sales" }, environment: { id: "env-prod", name: "Production" }, failure: null,
        tasks: copies.map((c) => ({ task_id: task, map_index: c.map_index, display_name: task, state: c.state, try_number: 1, duration_s: 12 })),
        task_total: copies.length, next_cursor: null,
      });
    }
    return no(notFound);
  }

  return { db, calls, handle, pipeline, summary, grid, morning, failure, tasks };
}

export type FakeAirflow = ReturnType<typeof fakeAirflow>;
