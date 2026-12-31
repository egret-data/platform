import { FIXED_NOW } from "./fakeWorkspaceRuns";
import type { PReply } from "./fakePipelines";

/**
 * The P4.4 pipeline detail, run-now, partition and backfill routes of the in-memory mock. It checks the
 * rules the contract names (`code`s) with plain logic; the real routes are 501 stubs for now.
 * Proves the screens; proves nothing about the server. Time is `FIXED_NOW` (2026-12-10 10:00Z).
 */
const err = (status: number, code: string, error: string, extra: Record<string, unknown> = {}): PReply => ({ status, body: { error, code, ...extra } });
const day = (key: string) => Date.parse(`${key}T00:00:00Z`);
const keyOf = (ms: number) => new Date(ms).toISOString().slice(0, 10);
const DAY = 86_400_000;
export const TODAY = keyOf(FIXED_NOW + 7 * 3_600_000);
export const PIPELINE = "daily_sales";
export const START = "2025-01-01";
const MODELS = [
  { unique_id: "model.shop.stg_orders", name: "stg_orders" },
  { unique_id: "model.shop.stg_payments", name: "stg_payments" },
  { unique_id: "model.shop.fct_revenue", name: "fct_revenue" },
  { unique_id: "model.shop.mart_daily_sales", name: "mart_daily_sales" },
];
/** Environment ids are UUIDs, as on the server: the pipeline routes parse `env` as one and answer 400 `invalid env` otherwise (F-02, #1145). */
export const PROD_ENV_ID = "2b6f0c1e-7d3a-4c58-9a41-5e0d8f7a1b01";
export const STG_ENV_ID = "9c4e1a7b-3f20-4d6e-8b15-0a6c2d9e4f02";
const ENVS = {
  production: { id: PROD_ENV_ID, name: "prod", deployment_type: "production" },
  staging: { id: STG_ENV_ID, name: "stg", deployment_type: "staging" },
} as const;
export const PIPELINE_ENVS = Object.values(ENVS);
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const kindOf = (id: string | null): "production" | "staging" | null => (id === STG_ENV_ID ? "staging" : id === PROD_ENV_ID ? "production" : null);
const badEnv = (): PReply => err(400, "bad_request", "invalid env");

type PStatus = "ready" | "running" | "queued" | "failed" | "missing" | "waiting_asset";
type BStatus = "awaiting_approval" | "queued" | "running" | "paused" | "succeeded" | "partially_failed" | "failed" | "cancelled" | "rejected";
type BPart = { key: string; status: string; run_id: string | null; started_at: string | null; finished_at: string | null; duration_s: number | null; error_short: string | null };
type Backfill = Record<string, any> & { id: string; status: BStatus; partitions: BPart[] };

export class FakeBackfills {
  /** Partition states by key; a key not in the map is `ready` after `START` and before `TODAY`. */
  states = new Map<string, PStatus>();
  backfills: Backfill[] = [];
  /** The last `plan_token` handed out; a create with another one answers 422 `plan_token_invalid`. */
  token = "";
  /** Makes the next plan answer 422 `selector_invalid`, like a selector that matches nothing. */
  selectorBroken = false;
  /** Makes the next create answer 409 `plan_stale`. */
  stale = false;
  /** Makes the plan answer as if the manifest was not read: `models_count` 0, no models, no estimate. */
  noManifest = false;
  /** Makes the plan skip every partition, as a range that is all built already does (200, nothing to build). */
  allSkipped = false;
  /** Makes `run now` answer 409 `pipeline_overlap_skipped` while on. */
  overlap = false;
  /** Makes `run now` answer 409 `engine_runtime_required` (a pipeline with Workflows-only steps, the environment's switch off). */
  engineRuntimeOff = false;
  paused: Record<string, boolean> = {};
  /** The signed-in user; a backfill created by this id cannot be approved by it. Set by the server. */
  userId = "u1";
  /** Set by the server: stores a run behind `GET .../runs/{run}`. */
  addRun: (run: Record<string, unknown>) => void = () => {};
  private nextRun = 1;
  private nextBackfill = 1;

  constructor() {
    this.states.set(TODAY, "missing");
    this.states.set(keyOf(day(TODAY) - DAY), "ready");
    this.states.set(keyOf(day(TODAY) - 2 * DAY), "failed");
    this.states.set(keyOf(day(TODAY) - 4 * DAY), "missing");
    this.states.set(keyOf(day(TODAY) - 5 * DAY), "missing");
    this.states.set(keyOf(day(TODAY) - 8 * DAY), "waiting_asset");
  }

  /** A backfill that already runs: 12 of 31 done, one failed, to show the live grid. */
  seedRunningBackfill() {
    const from = "2026-11-10", to = "2026-12-10";
    const keys = range(from, to);
    const parts: BPart[] = keys.map((key, i) => {
      if (i === 20) return { key, status: "skipped", run_id: null, started_at: null, finished_at: null, duration_s: null, error_short: null, reason: "already_built", blocked_by: null };
      if (i === 21) return { key, status: "blocked", run_id: null, started_at: null, finished_at: null, duration_s: null, error_short: null, reason: "asset_not_ready", blocked_by: { asset: "raw_orders", partition: key } };
      const st = i < 11 ? "success" : i === 11 ? "error" : i === 12 ? "running" : "queued";
      return { key, status: st, run_id: st === "queued" ? null : `bf-run-${i}`, started_at: st === "queued" ? null : iso(-90 + i), finished_at: st === "success" || st === "error" ? iso(-89 + i) : null, duration_s: st === "success" ? 240 + i : st === "error" ? 61 : null, error_short: st === "error" ? 'Column "currency" not found in table "stg_payments"' : null };
    });
    this.backfills.unshift(this.make({ id: "bf-1", env: "production", from, to, mode: "missing", status: "running", partitions: parts, maxParallel: 1, by: "Lan" }));
  }

  private make(o: { id: string; env: "production" | "staging"; from: string; to: string; mode: string; status: BStatus; partitions: BPart[]; maxParallel: number; by: string; select?: string | null; full?: boolean }): Backfill {
    const b: Backfill = {
      id: o.id, project_id: "p1", pipeline: PIPELINE, env: ENVS[o.env], release_id: "rel-12", status: o.status, range: { from: o.from, to: o.to }, mode: o.mode,
      select_override: o.select ?? null, full_refresh: !!o.full, max_parallel: o.maxParallel, progress: { total: 0, done: 0, failed: 0, running: 0, queued: 0, skipped: 0, blocked: 0 },
      partitions: o.partitions, approval: null, pool: { name: "lake_write", free: 0, total: 1 }, created_by: { id: "u2", display_name: o.by }, created_at: iso(-95), started_at: iso(-94), finished_at: null,
    };
    this.recount(b);
    return b;
  }

  private recount(b: Backfill) {
    const c = (s: string) => b.partitions.filter((p) => p.status === s).length;
    b.progress = { total: b.partitions.length, done: c("success"), failed: c("error"), running: c("running"), queued: c("queued"), skipped: c("skipped"), blocked: c("blocked") };
  }

  handle(method: string, rel: string, query: URLSearchParams, b: Record<string, any>, perms: string[]): PReply | null {
    const need = (p: string): PReply | null => (perms.includes(p) ? null : err(403, "forbidden", `You need the ${p} permission.`));
    if (rel === "/pipelines" && method === "GET") {
      const d = need("dbt:read");
      if (d) return d;
      const e = query.get("env");
      if (e !== null && !UUID.test(e)) return badEnv();
      return { status: 200, body: this.list(kindOf(e) ?? "production") };
    }
    const part = /^\/pipelines\/([^/]+)\/partitions$/.exec(rel);
    if (part && method === "GET") {
      const d = need("dbt:run:read");
      if (d) return d;
      const pe = query.get("env");
      if (pe === null) return err(400, "bad_request", "env is required");
      if (!UUID.test(pe)) return badEnv();
      if (part[1] !== PIPELINE) return err(404, "pipeline_not_found", "No such pipeline.");
      const to = query.get("to") ?? TODAY;
      const from = query.get("from") ?? keyOf(day(to) - 13 * DAY);
      if ((day(to) - day(from)) / DAY >= 400) return err(422, "range_too_large", "Ask for at most 400 days at once.");
      return { status: 200, body: { items: range(from, to).map((k) => this.cell(k)), range: { from, to }, pipeline: { name: PIPELINE, partition: { kind: "daily", timezone: "Asia/Ho_Chi_Minh", start: START } } } };
    }
    const run = /^\/environments\/([^/]+)\/pipelines\/([^/]+)\/runs$/.exec(rel);
    if (run && method === "POST") return !UUID.test(run[1]) ? badEnv() : this.runNow(run[1], run[2], b, perms);
    const pf = /^\/environments\/([^/]+)\/pipelines\/([^/]+)\/(pause|resume)$/.exec(rel);
    if (pf && method === "POST") {
      if (!UUID.test(pf[1])) return badEnv();
      const d = need("pipeline:manage");
      if (d) return d;
      this.paused[kindOf(pf[1]) ?? "production"] = pf[3] === "pause";
      return { status: 200, body: { paused: pf[3] === "pause", paused_by: { id: "u1", display_name: "You" }, paused_at: iso(0) } };
    }
    const plan = /^\/pipelines\/([^/]+)\/backfills\/plan$/.exec(rel);
    if (plan && method === "POST") return this.plan(plan[1], b, perms);
    const create = /^\/pipelines\/([^/]+)\/backfills$/.exec(rel);
    if (create && method === "POST") return this.create(create[1], b, perms);
    if (rel === "/backfills" && method === "GET") {
      const d = need("dbt:run:read");
      if (d) return d;
      const pl = query.get("pipeline"), st = query.getAll("status"), env = query.get("env");
      const items = this.backfills.filter((x) => (!pl || x.pipeline === pl) && (!st.length || st.includes(x.status)) && (!env || x.env.deployment_type === env || x.env.name === env));
      return { status: 200, body: { items: items.map((x) => (query.get("include") === "partitions" ? x : { ...x, partitions: null })), next_cursor: null } };
    }
    const one = /^\/backfills\/([^/]+)$/.exec(rel);
    if (one && method === "GET") {
      const d = need("dbt:run:read");
      if (d) return d;
      const x = this.backfills.find((y) => y.id === one[1]);
      return x ? { status: 200, body: x } : err(404, "backfill_not_found", "No such backfill.");
    }
    const dec = /^\/backfills\/([^/]+)\/(approve|reject)$/.exec(rel);
    if (dec && method === "POST") return this.decide(dec[1], dec[2], b, perms);
    const ctl = /^\/backfills\/([^/]+)\/(pause|resume|cancel|rerun-failed)$/.exec(rel);
    if (ctl && method === "POST") return this.control(ctl[1], ctl[2], b, perms);
    const rp = /^\/backfills\/([^/]+)\/partitions\/([^/]+)\/rerun$/.exec(rel);
    if (rp && method === "POST") {
      const d = need("pipeline:backfill");
      if (d) return d;
      const x = this.backfills.find((y) => y.id === rp[1]);
      const p = x?.partitions.find((q) => q.key === rp[2]);
      if (!x || !p) return err(404, "backfill_not_found", "No such backfill or partition.");
      if (p.status === "running") return err(409, "partition_running", "That partition is running.");
      p.status = "queued"; p.run_id = null; p.error_short = null; p.finished_at = null;
      if (x.status !== "paused") x.status = "running";
      this.recount(x);
      return { status: 200, body: x };
    }
    return null;
  }

  private cell(key: string) {
    const st: PStatus = this.states.get(key) ?? (key < START || key > TODAY ? "missing" : "ready");
    const done = st === "ready" || st === "failed";
    return { key, status: st, run_id: st === "missing" || st === "waiting_asset" ? null : `pr-${key}`, release_id: done ? "rel-12" : null, finished_at: done ? `${key}T20:05:00Z` : null, duration_s: done ? 312 : null, error_short: st === "failed" ? 'Column "currency" not found in table "stg_payments"' : null, backfill_id: null };
  }

  private list(env: string) {
    const cells = range(keyOf(day(TODAY) - 13 * DAY), TODAY).map((k) => ({ key: k, status: this.cell(k).status }));
    return { items: [{
      name: PIPELINE, path: "pipelines/daily_sales.yml", description: "Daily sales marts", source: { ref: "release:12", sha: "9f3c2a1d0e" },
      triggers: [{ kind: "schedule", cron: "0 2 * * *", timezone: "Asia/Ho_Chi_Minh", next_run_at: "2026-12-10T19:00:00Z" }, { kind: "asset", asset: "raw_orders" }],
      partition: { kind: "daily", timezone: "Asia/Ho_Chi_Minh", start: START }, pool: "lake_write",
      status: this.paused[env] ? "paused" : "failing", release_id: "rel-12", last_run: { id: "r-failed", status: "error", finished_at: "2026-12-10T08:00:00Z", partition: keyOf(day(TODAY) - 2 * DAY) },
      partition_summary: cells, error: null, design: null, stage: "failing",
    }, {
      name: "events_hourly", path: "pipelines/events_hourly.yml", description: null, source: { ref: "release:12", sha: "9f3c2a1d0e" },
      triggers: [{ kind: "manual" }], partition: null, pool: null, status: "ok", release_id: "rel-12", last_run: { id: "r-ok", status: "success", finished_at: "2026-12-10T09:00:00Z", partition: null }, partition_summary: [], error: null,
      design: { name: "events", title: "Hourly events", state: "approved", project_id: "p1", approved_revision: 2, approved_by: { id: "u2", display_name: "Bo" }, approved_at: "2026-12-09T10:00:00Z" }, stage: "deployed",
    }], next_cursor: null, summary: { failing: this.paused[env] ? 0 : 1, running: 0, paused: this.paused[env] ? 1 : 0, missing_partitions_7d: range(keyOf(day(TODAY) - 6 * DAY), TODAY).filter((k) => this.cell(k).status === "missing").length, backfills_running: this.backfills.filter((x) => x.status === "running").length } };
  }

  private runNow(envId: string, name: string, b: Record<string, any>, perms: string[]): PReply {
    const env = kindOf(envId) ?? "production";
    if (!perms.includes("pipeline:manage")) return err(403, "forbidden", "You need the pipeline:manage permission.");
    if (name !== PIPELINE && name !== "events_hourly") return err(404, "pipeline_not_found", "No such pipeline.");
    const partitioned = name === PIPELINE;
    if (partitioned && !b.partition) return err(422, "partition_required", "This pipeline is partitioned: choose a day.");
    if (!partitioned && b.partition) return err(422, "partition_not_supported", "This pipeline has no partitions.");
    if (partitioned && (b.partition < START || b.partition > TODAY)) return err(422, "partition_invalid", `Choose a day from ${START} to ${TODAY}.`);
    if (b.full_refresh && env === "production" && b.confirm !== name) return err(422, "confirmation_required", "Type the pipeline name to confirm a full refresh in production.");
    if (this.engineRuntimeOff) return err(409, "engine_runtime_required", "this pipeline has steps that only Egret's pipeline engine runs, which is off for this environment");
    if (this.overlap) return err(409, "pipeline_overlap_skipped", "A run is already in progress.", { run_id: "r-running" });
    if (partitioned && this.states.get(b.partition) === "running") return err(409, "partition_running", "That partition is already running.", { run_id: "r-running" });
    const id = `run-now-${this.nextRun++}`;
    const dto = {
      id, job_id: null, kind: "pipeline", pipeline: name, partition: b.partition ?? null, environment_id: ENVS[env].id, env: ENVS[env],
      status: "queued", git_sha: "9f3c2a1d0e", release_id: "rel-12", triggered_by: { kind: "user" }, trigger: { kind: "user", user: { id: "u1", display_name: "You" } },
      queued_at: new Date(FIXED_NOW).toISOString(), started_at: null, finished_at: null, error: null, overlap_skipped: false, steps: [], artifacts: [], waiting: null,
      inputs: { vars: b.vars ?? {}, full_refresh: !!b.full_refresh, partition: b.partition ?? null }, models: null, run_as: "svc_dbt_shop", failed: null, failing_since: null, rerun: null, retry_of: null, backfill_id: null,
    };
    this.addRun(dto);
    if (b.partition) this.states.set(b.partition, "queued");
    return { status: 202, body: dto };
  }

  private plan(name: string, b: Record<string, any>, perms: string[]): PReply {
    if (!UUID.test(String(b.env ?? ""))) return badEnv();
    const kind = kindOf(b.env);
    if (!perms.includes("pipeline:backfill")) return err(403, "forbidden", "You need the pipeline:backfill permission.");
    if (name !== PIPELINE) return err(422, "partition_not_supported", "This pipeline has no partitions.");
    if (day(b.to) < day(b.from)) return err(400, "validation", "The end day is before the start day.");
    if ((day(b.to) - day(b.from)) / DAY >= 366) return err(422, "range_too_large", "A backfill covers at most 366 days.");
    if (b.from < START) return err(422, "partition_invalid", `The pipeline starts on ${START}.`);
    if (this.selectorBroken || b.select_override === "tag:nothing") return err(422, "selector_invalid", "That selector matches no models in release #12.");
    const prod = kind === "production";
    const keys = range(b.from, b.to);
    const parts = keys.map((key) => {
      const st = this.cell(key).status;
      if (this.allSkipped) return { key, action: "skip", reason: "already_built", blocked_by: null, skip_models: MODELS.map((_, i) => i) };
      if (st === "waiting_asset") return { key, action: "blocked", reason: "asset_not_ready", blocked_by: { asset: "raw_orders", partition: key }, skip_models: [] };
      if (b.mode === "missing" && st === "ready") return { key, action: "skip", reason: "already_built", blocked_by: null, skip_models: MODELS.map((_, i) => i) };
      return { key, action: "build", reason: null, blocked_by: null, skip_models: [] };
    });
    const build = parts.filter((p) => p.action === "build").length, skip = parts.filter((p) => p.action === "skip").length, blocked = parts.filter((p) => p.action === "blocked").length;
    const mp = Math.max(1, b.max_parallel ?? 1);
    const nMod = this.noManifest ? 0 : MODELS.length;
    this.token = `plan-${keys.length}-${b.from}-${b.to}-${b.mode}-${Date.now()}`;
    const warnings = [
      ...(prod ? [{ code: "prod_write", message: "This writes to production." }] : []),
      ...(b.full_refresh ? [{ code: "full_refresh", message: "Full refresh rebuilds every table from scratch." }] : []),
      ...(build > 0 ? [{ code: "pool_contended", message: "Pool lake_write has 0 of 1 free slots; other runs will queue for about 2 h." }] : []),
    ];
    return { status: 200, body: {
      plan_token: this.token, expires_at: new Date(FIXED_NOW + 15 * 60_000).toISOString(), release_id: "rel-12",
      summary: { partitions_total: keys.length, partitions_build: build, partitions_skip: skip, partitions_blocked: blocked, models_count: nMod, model_runs_total: keys.length * nMod, model_runs_build: build * nMod, model_runs_skipped: skip * nMod, model_runs_blocked: blocked * nMod, estimate_s: build && !this.noManifest ? 312 * Math.ceil(build / mp) : null, estimate_runs: build && !this.noManifest ? 5 : 0, max_parallel: mp, estimate_basis: build && !this.noManifest ? "last_runs" : "none" },
      models: this.noManifest ? [] : MODELS, partitions: parts, pool: { name: "lake_write", free: 0, total: 1, waiting: 1 }, needs_approval: prod && build > 1, confirm_required: prod, warnings,
    } };
  }

  private create(name: string, b: Record<string, any>, perms: string[]): PReply {
    if (!UUID.test(String(b.env ?? ""))) return badEnv();
    const kind = kindOf(b.env);
    if (!perms.includes("pipeline:backfill")) return err(403, "forbidden", "You need the pipeline:backfill permission.");
    if (b.plan_token !== this.token) return err(422, "plan_token_invalid", "This preview is not valid. Preview again.");
    if (this.stale) return err(409, "plan_stale", "The partitions changed since the preview. Preview again.");
    if (kind === "production" && b.confirm !== name) return err(422, "confirmation_required", "Type the pipeline name to confirm.");
    if (this.backfills.some((x) => ["queued", "running", "paused", "awaiting_approval"].includes(x.status) && x.env.deployment_type === kind && !(b.to < x.range.from || b.from > x.range.to))) return err(409, "backfill_overlap", "A backfill of this pipeline already covers part of that range.");
    const p = this.plan(name, { ...b, max_parallel: b.max_parallel }, perms);
    const todo = (p.body as any).partitions as { key: string; action: string }[];
    if (!todo.some((t) => t.action === "build")) return err(422, "nothing_to_build", "Every partition of the range is skipped or blocked.");
    const prod = kind === "production";
    const parts: BPart[] = todo.map((t) => ({ key: t.key, status: t.action === "build" ? "queued" : t.action === "skip" ? "skipped" : "blocked", run_id: null, started_at: null, finished_at: null, duration_s: null, error_short: null }));
    const needs = (p.body as any).needs_approval;
    const x = this.make({ id: `bf-${100 + this.nextBackfill++}`, env: prod ? "production" : "staging", from: b.from, to: b.to, mode: b.mode, status: needs ? "awaiting_approval" : "queued", partitions: parts, maxParallel: b.max_parallel ?? 1, by: "You", select: b.select_override, full: b.full_refresh });
    x.started_at = null;
    x.created_by = { id: this.userId, display_name: "You" };
    if (needs) x.approval = { required: true, needed: 1, approved: 0, rejected_by: null };
    this.backfills.unshift(x);
    return { status: 202, body: x };
  }

  private decide(id: string, action: string, b: Record<string, any>, perms: string[]): PReply {
    if (!perms.includes("dbt:deploy")) return err(403, "forbidden", "You need the dbt:deploy permission.");
    const x = this.backfills.find((y) => y.id === id);
    if (!x) return err(404, "backfill_not_found", "No such backfill.");
    if (x.status !== "awaiting_approval") return err(409, "backfill_not_awaiting_approval", "This backfill is not waiting for an approval.");
    if (action === "reject") {
      const reason = typeof b.reason === "string" ? b.reason.trim() : "";
      if (!reason) return err(400, "validation", "A reason is required to reject");
      if (x.created_by.id === this.userId) return err(403, "self_approval", "You requested this backfill, so you cannot reject it.");
      x.status = "rejected";
      x.approval = { ...x.approval, rejected_by: { id: this.userId, display_name: "You" }, reject_reason: reason, rejected_at: new Date().toISOString() };
      x.partitions.forEach((p) => { if (p.status === "queued") p.status = "cancelled"; });
      this.recount(x);
      return { status: 200, body: x };
    }
    if (x.created_by.id === this.userId) return err(403, "self_approval", "You requested this backfill, so you cannot approve it.");
    x.approval = { ...x.approval, approved: (x.approval?.approved ?? 0) + 1 };
    if (x.approval.approved >= x.approval.needed) { x.status = "queued"; x.started_at = iso(0); }
    return { status: 200, body: x };
  }

  /** A backfill that waits for an approval, requested by `by` (user id `u2` unless it is the signed-in one). */
  seedAwaitingApproval(byOwn = false) {
    const keys = range("2026-12-01", "2026-12-10");
    const parts: BPart[] = keys.map((key) => ({ key, status: "queued", run_id: null, started_at: null, finished_at: null, duration_s: null, error_short: null }));
    const x = this.make({ id: "bf-wait", env: "production", from: "2026-12-01", to: "2026-12-10", mode: "all", status: "awaiting_approval", partitions: parts, maxParallel: 2, by: byOwn ? "You" : "Lan" });
    x.created_by.id = byOwn ? this.userId : "u2";
    x.started_at = null;
    x.approval = { required: true, needed: 1, approved: 0, rejected_by: null };
    this.backfills.unshift(x);
  }

  private control(id: string, action: string, b: Record<string, any>, perms: string[]): PReply {
    if (!perms.includes("pipeline:backfill")) return err(403, "forbidden", "You need the pipeline:backfill permission.");
    const x = this.backfills.find((y) => y.id === id);
    if (!x) return err(404, "backfill_not_found", "No such backfill.");
    const active = ["queued", "running", "paused"].includes(x.status);
    if (x.status === "awaiting_approval" && action !== "cancel") return err(409, "backfill_awaiting_approval", "Waiting for an approval; only cancel is possible.");
    if (action === "rerun-failed") {
      const failed = x.partitions.filter((p) => p.status === "error");
      failed.forEach((p) => { p.status = "queued"; p.error_short = null; p.run_id = null; });
      if (failed.length && x.status !== "paused") x.status = "running";
      this.recount(x);
      return { status: 200, body: { queued: failed.length } };
    }
    if (!active && x.status !== "awaiting_approval") return err(409, "backfill_not_active", "This backfill has finished.");
    if (action === "pause") x.status = "paused";
    if (action === "resume") x.status = "running";
    if (action === "cancel") {
      x.partitions.forEach((p) => { if (p.status === "queued" || (b.include_running && p.status === "running")) p.status = "cancelled"; });
      x.status = "cancelled";
    }
    this.recount(x);
    return { status: 200, body: x };
  }
}

function iso(minFromNow: number) { return new Date(FIXED_NOW + minFromNow * 60_000).toISOString(); }
export function range(from: string, to: string): string[] {
  const out: string[] = [];
  for (let t = day(from); t <= day(to); t += DAY) out.push(keyOf(t));
  return out;
}
