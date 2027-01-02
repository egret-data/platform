/**
 * The try and DAG check routes, in front of the Studio's fake: most of them are still stubs on the server.
 * Pure, so vitest (through `fetch`) and Playwright (through routing) answer the same.
 */
import type { DbtDagCheck, DbtTry, DbtTryOptions, DbtTryTask } from "@/api/generated/model";
import { FakeDbtServer, PROJECT, type Reply } from "../../../__tests__/fakeDbtServer";

export const DAG_FILE = "dags/daily_sales.py";
export const COMMIT = "a41c9e2".padEnd(40, "0");
export const ENV = "env-staging";
export const DAG_SOURCE = 'with DAG(dag_id="daily_sales"):\n    pass\n';

export const passedCheck = (over: Partial<DbtDagCheck> = {}): DbtDagCheck => ({
  id: "chk-1",
  commit: COMMIT,
  state: "passed",
  created_at: "2027-01-02T03:00:00Z",
  seconds: 11,
  errors: [],
  warnings: [],
  truncated: false,
  dags: [
    {
      dag_id: "daily_sales",
      file: DAG_FILE,
      digest: "d".repeat(64),
      schedule: "Every day at 06:00",
      owner: "Linh Tran",
      tasks: [
        { task_id: "wait_for_orders", operator: "SqlSensor", kind: "sensor" },
        { task_id: "fct_sales.run", operator: "DbtRunLocalOperator", group: "dbt", kind: "dbt" },
        { task_id: "send_report", operator: "EmailOperator", kind: "mail" },
      ],
    },
  ],
  ...over,
});

export const options = (over: Partial<DbtTryOptions> = {}): DbtTryOptions => ({
  allowed: true,
  environment_name: "staging",
  release_now: { id: "rel-7", label: "r7" },
  scheduled_jobs: 0,
  active_runs: [],
  ...over,
});

const task = (task_id: string, state: DbtTryTask["state"], seconds?: number): DbtTryTask => ({
  task_id,
  state,
  started_at: seconds === undefined ? null : "2027-01-02T03:00:00Z",
  finished_at: seconds === undefined ? null : new Date(Date.parse("2027-01-02T03:00:00Z") + seconds * 1000).toISOString(),
});

/** A try of the branch in the middle of its run. */
export const aTry = (over: Partial<DbtTry> = {}): DbtTry => ({
  id: "try-1",
  environment_id: ENV,
  environment_name: "staging",
  branch: "feat/daily-sales",
  commit: COMMIT,
  dag_id: "daily_sales",
  state: "running",
  started_by: { id: "u2", display_name: "Linh Tran" },
  created_at: "2027-01-02T03:00:00Z",
  release_before: { id: "rel-7", label: "r7" },
  waiting_for_instance: false,
  lines: [
    { line: "checking", state: "done", started_at: "2027-01-02T03:00:00Z", finished_at: "2027-01-02T03:00:11Z", done: 0, total: 0 },
    { line: "loading", state: "done", started_at: "2027-01-02T03:00:11Z", finished_at: "2027-01-02T03:00:50Z", done: 0, total: 0 },
    { line: "running", state: "running", started_at: "2027-01-02T03:00:50Z", done: 3, total: 6 },
    { line: "returning", state: "pending", done: 0, total: 0 },
  ],
  tasks: [task("wait_for_orders", "success", 6), task("fct_sales.run", "running"), task("send_report", "not_started")],
  restored: [],
  viewer_can: { stop: true },
  ...over,
});

export class FakeTry {
  tryEnvironment: string | null = ENV;
  dagsFolder = "dags";
  /** Successive reads of the check; the last one stays. */
  checks: DbtDagCheck[] = [passedCheck()];
  checkReads = 0;
  options: DbtTryOptions = options();
  optionReads: (string | null)[] = [];
  tries: DbtTry[] = [];
  /** Reads of the list of tries, by environment. */
  tryReads: (string | null)[] = [];
  /** When set, `POST …/tries` answers this. */
  refuse: Reply | null = null;
  posts: { path: string; body: unknown }[] = [];
  /** Commits the remote has and the session does not. */
  behind = 0;

  constructor(readonly inner: FakeDbtServer) {
    inner.environments.push({ id: ENV, project_id: PROJECT, name: "staging", kind: "deployment", deployment_type: "staging", git_ref: null, target_catalog: "a", target_schema: "s", dbt_version: "1.9.4", env_vars: {}, run_as: null, job_count: 0, state: null, created_by: "u1", created_at: "2027-01-01T00:00:00Z", updated_at: "2027-01-01T00:00:00Z" });
  }

  handle(method: string, url: string, body?: unknown): Reply {
    const { pathname, searchParams } = new URL(url, "http://fake");
    const rel = pathname.split(`/dbt/projects/${PROJECT}`)[1];
    const post = () => this.posts.push({ path: rel!, body });
    if (rel === "" && method === "GET") {
      const r = this.inner.handle(method, url, body);
      return { ...r, body: { ...(r.body as object), try_environment_id: this.tryEnvironment, dags_folder: this.dagsFolder } };
    }
    if (rel === "/session/git/status") {
      const r = this.inner.handle(method, url, body);
      return { ...r, body: { ...(r.body as object), behind: this.behind } };
    }
    if (rel === "/dag-checks" && method === "POST") {
      post();
      return { status: 202, body: { ...this.checks[0], state: this.checks.length > 1 ? this.checks[0].state : "queued", dags: [], errors: [], warnings: [] } };
    }
    if (rel?.startsWith("/dag-checks/")) {
      const check = this.checks[Math.min(this.checkReads, this.checks.length - 1)];
      this.checkReads += 1;
      return { status: 200, body: check };
    }
    if (rel === `/environments/${ENV}/try-options`) {
      this.optionReads.push(searchParams.get("dag_id"));
      return { status: 200, body: this.options };
    }
    if (rel === "/tries" && method === "GET") {
      this.tryReads.push(searchParams.get("environment"));
      return { status: 200, body: { items: this.tries } };
    }
    if (rel?.startsWith("/tries/") && rel.endsWith("/stop")) {
      post();
      if (this.refuse) return this.refuse;
      return { status: 202, body: this.tries[0] };
    }
    if (rel === `/environments/${ENV}/tries` && method === "POST") {
      post();
      if (this.refuse) return this.refuse;
      return { status: 202, body: this.tries[0] ?? { id: "try-1" } };
    }
    return this.inner.handle(method, url, body);
  }

  installFetch(stub: (name: "fetch", value: unknown) => void): void {
    stub("fetch", async (input: string, init?: RequestInit) => {
      const body = typeof init?.body === "string" ? JSON.parse(init.body) : undefined;
      const r = this.handle((init?.method ?? "GET").toUpperCase(), String(input), body);
      if (r.text !== undefined) return new Response(r.text, { status: r.status, headers: { "content-type": "text/event-stream" } });
      return new Response(r.body === undefined ? null : JSON.stringify(r.body), { status: r.status, headers: { "content-type": "application/json" } });
    });
  }
}
