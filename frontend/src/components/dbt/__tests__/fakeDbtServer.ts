/**
 * A stateful in-memory stand-in for the dbt Studio API (spec §6.1), for the
 * Studio's tests and for the live check while the backend does not exist yet.
 * It speaks the contract's shapes and error codes; it does not run dbt:
 * Preview returns canned rows and a command "runs" for a few polls.
 *
 * Pure: `handle(method, url, body)` returns a reply. `installFetch` wires it
 * into `fetch` (vitest); the Playwright spec routes requests into it.
 */
import { handleReviewGate, newReviewGateState, seedReviewGate } from "./fakeReviewGate";
import { FakeWorkspaceRuns } from "./fakeWorkspaceRuns";
import { pipelineRunDtos } from "./fakePipelineRuns";
import { FakePipelines } from "./fakePipelines";
import { FakePools } from "./fakePools";
import { FakeBackfills, PIPELINE_ENVS } from "./fakeBackfills";
import { handleObsWorkspace, handleObservability, newObsState, seedObservability } from "./fakeObservability";

export interface Reply {
  status: number;
  body?: unknown;
  /** Raw text body (the SSE log stream), instead of JSON. */
  text?: string;
}

export interface FakeOptions {
  /** Session states handed out by successive GETs of the session, then `ready`. */
  sessionStates?: string[];
  defaultBranch?: string;
  /** The branch the session starts on (default: the default branch). */
  branch?: string;
  /** The `error` a `failed` session reports (default: a clone failure). */
  sessionError?: string;
  /** Extra files in the working tree and in the last commit, on top of the shop project. */
  extraFiles?: Record<string, string>;
  /** Raw git stderr the push fails with until a test clears `server.pushError`. */
  pushError?: string;
  /** Workspace permissions of the signed-in user (default: all three dbt ones). */
  permissions?: string[];
  /** Session Preview answers `409 upstream_not_built` for these models until a build-upstream succeeds. */
  upstreamMissing?: string[];
  /** The build-upstream invocation ends in `error`. */
  upstreamBuildFails?: boolean;
  /** Platform roles and platform permissions of the signed-in user (default: none), as `/api/auth/me` returns them. */
  platformRoles?: string[];
  platformPermissions?: string[];
  /** Workspace features that are switched on (default: `["sql_lab", "dbt"]`). */
  features?: string[];
  userId?: string;
  /** Holds a bind right (`secret:use` here or the Platform `secret:read`); when false a save that attaches a secret, or moves a credentialed repository to another host, answers 403. Default true. */
  bindRight?: boolean;
  /** Send `code` on the bind-right 403 (default); false imitates a refusal that carries none. */
  bindCode?: boolean;
  /** The git secret already attached to the project (default none). */
  attachedSecret?: string | null;
  /** What the session server reports as its dbt-core version once ready (default `1.9.4`; `null` = not reported). */
  runtimeDbtVersion?: string | null;
  /** The git status claims the branch is not protected, while a commit on it still gets 422. */
  statusHidesProtection?: boolean;
  /** What Lint, Format and Fix answer: `ok`, or one refusal (`501`, `409` session_busy, `400` with the server's sentence). */
  lintMode?: "ok" | "501" | "409" | "400";
  /** Lineage nodes carry `original_file_path` (the server fills it from P1a-4 on). */
  lineagePaths?: boolean;
  warning?: string | null;
  /** Engine family the project runs on (`trino` or `starrocks`); `null` omits `engine_kind` and `capabilities`, like an old server. */
  engineKind?: string | null;
  /** Capabilities the project DTO carries. Omitted: the fixture of `engineKind`; `null`: none (an old server). */
  projectCapabilities?: FakeCapabilities | null;
  /** Connections `GET /ws/{ws}/databases` returns. */
  connections?: { id: string; name: string; engine: string; delegated?: boolean }[];
  /** Omit `capabilities` from the test-connection response, like an old server. */
  omitTestCapabilities?: boolean;
}

const err = (status: number, code: string, error: string): Reply => ({ status, body: { error, code } });

/** What the adapter can do on each engine family, as the server derives it for the project DTO. */
export interface FakeCapabilities {
  personal_schema: boolean;
  write_audit_publish: boolean;
  data_diff: boolean;
  preview: boolean;
}

export const ENGINE_CAPABILITIES: Record<string, FakeCapabilities> = {
  trino: { personal_schema: true, write_audit_publish: true, data_diff: true, preview: true },
  starrocks: { personal_schema: false, write_audit_publish: false, data_diff: true, preview: true },
};

/** The flags of an engine fixture; an engine without one can do none of it, and no engine carries none. */
export function capabilitiesFor(engine: string | null): FakeCapabilities | null {
  if (engine === null) return null;
  return ENGINE_CAPABILITIES[engine] ?? { personal_schema: false, write_audit_publish: false, data_diff: false, preview: false };
}

/** What the server sends for an environment that never had a policy set. */
const DEFAULT_POLICY = { mode: "manual", source_env: null, required_approvals: 0, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] };

const sha = (s: string) => {
  let h = 5381;
  for (let i = 0; i < s.length; i++) h = ((h << 5) + h + s.charCodeAt(i)) | 0;
  return `sha${(h >>> 0).toString(16)}`;
};

export const WS = "acme";
export const PROJECT = "p1";
const BASE = `/api/ws/${WS}/dbt/projects/${PROJECT}`;

const SEED: Record<string, string> = {
  "dbt_project.yml": "name: shop\nversion: '1.0.0'\nprofile: shop\nmodel-paths: ['models']\n",
  "models/staging/stg_orders.sql": "select\n  id,\n  customer_id,\n  amount\nfrom {{ source('raw', 'orders') }}\n",
  "models/staging/stg_customers.sql": "select id, name from {{ source('raw', 'customers') }}\n",
  "models/marts/orders.sql":
    "{{ config(materialized='table') }}\n\nselect o.id, c.name, o.amount\nfrom {{ ref('stg_orders') }} o\njoin {{ ref('stg_customers') }} c on c.id = o.customer_id\n",
  "models/schema.yml": "version: 2\nmodels:\n  - name: orders\n    description: One row per order\n",
  "seeds/countries.csv": "code,name\nVN,Vietnam\nSG,Singapore\n",
  "README.md": "# Shop\n\nA sample dbt project.\n",
};

const col = (name: string, data_type: string) => ({ name, data_type, description: null });
/** What `GET /session/manifest/index` returns by default: the shop project's models, seeds, sources and macros. */
export const MANIFEST_INDEX = {
  nodes: [
    { unique_id: "model.shop.orders", name: "orders", resource_type: "model", path: "marts/orders.sql", schema: "dbt_alice", columns: [col("id", "bigint"), col("order_total", "double")] },
    { unique_id: "model.shop.stg_orders", name: "stg_orders", resource_type: "model", path: "staging/stg_orders.sql", schema: "dbt_alice", columns: [col("id", "bigint"), col("customer_id", "bigint")] },
    { unique_id: "model.shop.stg_customers", name: "stg_customers", resource_type: "model", path: "models/staging/stg_customers.sql", schema: "dbt_alice", columns: [] },
    { unique_id: "seed.shop.countries", name: "countries", resource_type: "seed", path: "seeds/countries.csv", schema: "dbt_alice", columns: [] },
    { unique_id: "snapshot.shop.orders_snap", name: "orders_snap", resource_type: "snapshot", path: null, schema: "dbt_alice", columns: [] },
    { unique_id: "source.shop.raw.orders", name: "orders", resource_type: "source", path: "models/schema.yml", schema: "raw", columns: [col("order_id", "bigint")] },
    { unique_id: "source.shop.raw.customers", name: "customers", resource_type: "source", path: null, schema: "raw", columns: [] },
  ],
  macros: [
    { name: "cents_to_dollars", package: "shop", path: "macros/money.sql", arguments: ["column_name", "scale"] },
    { name: "star", package: "dbt_utils", path: null, arguments: ["from", "except"] },
    { name: "cents_builtin", package: "dbt", path: null, arguments: [] },
  ],
};

interface Inv {
  id: string;
  argv: string[];
  kind: string;
  status: string;
  started_at: string;
  finished_at: string | null;
  polls: number;
  deferred_to?: string | null;
}

export class FakeDbtServer {
  /** P4.4: `GET /dbt/runs`, the runs of every project. */
  wsRuns = new FakeWorkspaceRuns();
  /** P4.4: the pipeline-as-code routes (`get`, `validate`, `convert`, `step-types`, `selector-preview`). */
  pipelines = new FakePipelines();
  /** P4.4: pipelines list, partitions, run now and backfills. */
  backfills = new FakeBackfills();
  pools = new FakePools();
  /** Makes `rerun from failed` answer 409 `retry_unavailable`. */
  retryUnavailable = false;
  /** Makes a rerun answer 409 `engine_runtime_required`. */
  engineRuntimeOff = false;
  /** P4.4: puts pipeline runs (ids of `wsRuns.seed()`) behind `GET .../runs/{run}`. */
  seedPipelineRuns() {
    this.runs.unshift(...pipelineRunDtos());
    // The environments the pipeline screens resolve their `env` id from (a UUID, as on the server).
    for (const e of PIPELINE_ENVS) {
      this.environments.push({ id: e.id, project_id: PROJECT, name: e.name, kind: "deployment", deployment_type: e.deployment_type, git_ref: null, target_catalog: "a", target_schema: "m", dbt_version: "1.9.4", env_vars: {}, run_as: null, job_count: 0, state: null, created_by: "u1", created_at: "2026-12-01T00:00:00Z", updated_at: "2026-12-01T00:00:00Z" });
    }
    // The logs say what the banner says: the first step passed, the second broke on fct_revenue.
    this.runLogs.set("r-failed/0", ["Running with dbt=1.9", "Found 6 models", "1 of 6 OK created view model stg_orders", "6 of 6 OK created view model stg_customers", "Done. PASS=6 WARN=0 ERROR=0 SKIP=0"]);
    this.runLogs.set("r-failed/1", [
      "Running with dbt=1.9", "Found 14 models", "1 of 3 OK created table model marts.dim_customers",
      "2 of 3 ERROR creating table model marts.fct_revenue [ERROR in 1.1s]",
      'Database Error in model fct_revenue (models/marts/fct_revenue.sql)', '  Column "currency" not found in table "stg_payments"',
      "3 of 3 SKIP relation marts.mart_daily_sales", "Done. PASS=1 WARN=0 ERROR=1 SKIP=1",
    ]);
  }
  files = new Map<string, string>(Object.entries(SEED));
  /** What the working tree held at the last commit: the base of the change list. */
  committed = new Map<string, string>(Object.entries(SEED));
  branch: string;
  branches = new Set<string>();
  /** Applied when the next `POST /session` starts: the new session's branch and extra files. */
  afterRestart: { branch: string; files?: Record<string, string> } | null = null;
  defaultBranch: string;
  ahead = 0;
  /** When set, `POST /session/git/push` fails with this raw git stderr (no error code). */
  pushError: string | null = null;
  sessionStates: string[];
  sessionError: string | null = null;
  /**
   * The first `GET /session/files` after a start clones the repository: when it cannot open the
   * working copy it answers with this refusal and the session turns `failed` with `error` starting
   * with the code (`subdirectory_not_found` or `default_branch_not_found`, both 422).
   */
  openFailure: { status: number; code: string; message: string } | null = null;
  private openFailed: string | null = null;
  /** Make every read of the session answer `failed` with this `error` (code first, `session_tls_failed: ...`), until called with `null`. */
  setSessionFailed(error: string | null) {
    this.openFailed = error;
  }
  /** `warning` of a ready session, code first (`default_branch_pending: ...`). */
  warning: string | null = null;
  invocations: Inv[] = [];
  /** Rules that make a route fail once, for the error-path tests: `"PUT /session/file"` → reply. */
  failNext = new Map<string, Reply>();
  /** People for `GET /perm/people`; `null` leaves the route unimplemented (501). */
  people: { kind: string; key: string; label: string; detail: string | null }[] | null = null;
  /** `enabled` of `GET /airflow`. */
  airflowEnabled = false;
  /** Set once `DELETE /projects/{id}` was accepted. */
  projectDeleted = false;
  /** P3 deployment environments and jobs (the fake keeps them; seed them in a test through these). */
  environments: Record<string, any>[] = [];
  /** Workspace members, as `GET /members` returns them (the publisher name lookup reads them). */
  members: Record<string, any>[] = [];
  /** G2 external assets declared in the project, as `GET .../external-assets` returns them. */
  externalAssets: { name: string; description: string; created_at: string; last_published_at?: string | null }[] = [];
  /** G2 publish history by `"<environment-id>/<asset-name>"`; a missing key answers `[]`. */
  externalAssetHistory = new Map<string, { partition_key: string; published_at: string; published_by?: string | null; run_id?: string | null }[]>();
  setExternalAssetHistory(env: string, name: string, items: { partition_key: string; published_at: string; published_by?: string | null; run_id?: string | null }[]) {
    this.externalAssetHistory.set(`${env}/${name}`, items);
  }
  /** The project's CI settings. `environment_id: null` is a new project: CI runs are refused with 409 `ci_not_configured`. */
  ciSettings: Record<string, any> = { environment_id: "env-ci", defer_environment_id: null, no_baseline: "skip", vars: {}, max_concurrent: 2, stale_days: 14 };
  /** P4.3-C: the deploy gate answer (`deployGate` overrides the all-met default). Access lists live in `rg.access`. */
  deployGate: Record<string, any> | null = null;
  /** What the session defers to (`environment`, `state_run_id`, `state_at`), or null. `POST /session/defer` sets it. */
  deferred: { environment: string; state_run_id: string; state_at: string } | null = null;
  jobs: Record<string, any>[] = [];
  /** P3 job runs, newest first. A test seeds them, or "Run now" adds one (`queued`). */
  runs: Record<string, any>[] = [];
  /** Body of each run artifact by name; the default is a stub. */
  artifactBodies: Record<string, unknown> = {};
  /** Log lines of a run step, by `"<run>/<step>"`; a step with none answers with a short default log. */
  runLogs = new Map<string, string[]>();
  /** P4.1 releases (newest first), deployments (newest first) and the dbt inbox; a test seeds them. */
  releases: Record<string, any>[] = [];
  deployments: Record<string, any>[] = [];
  /** A10: the answer of `/deployments/{dep}/issues`, by deployment; none is a 404. */
  deploymentIssues: Record<string, Reply> = {};
  /** The scheduled rerun of each environment (keyed by environment id). */
  redeploySchedules: Record<string, any> = {};
  /** How long the last build took, for the cost sentence. */
  redeployLastBuildSeconds: number | null = null;
  inbox: Record<string, any>[] = [];
  /** P4.2: change requests (newest first), their CI runs, plans and the Git host connection; `seedChangeRequests()` fills them. */
  changeRequests: Record<string, any>[] = [];
  ciRuns: Record<string, any>[] = [];
  /** Plan of a change request by number; one without answers 409 plan_not_ready. */
  plans = new Map<number, Record<string, any>>();
  /** Alerts & Reports rows the fake keeps (the dbt screens create `dbt_alert`s here); `alertCreateError` makes the next create fail. */
  schedules: Record<string, any>[] = [];
  alertCreateError: string | null = null;
  /** `true`: creating an alert answers 501, as a server without `dbt_alert` does. */
  alertCreateNotImplemented = false;
  /** Make the next create fail with the real server's coded refusal (`dbt_condition_invalid` 422, `project_not_found` 404, 403). */
  alertCreateCoded: { status: number; code: string; message: string } | null = null;
  /** Soft findings the real server returns beside a saved alert. */
  alertCreateWarnings: string[] = [];
  /** P4.5 data diff of CR 12; `null` while it is off (the default). `seedDataDiff()` turns it on. */
  /** P4.3 review and merge gate state; `seedReviewGate()` fills it (see `fakeReviewGate.ts`). */
  rg = newReviewGateState();
  seedReviewGate() {
    seedReviewGate(this);
  }
  /** P4.5 Health, Catalog, Freshness and data diff state; `seedObservability()` fills it (see `fakeObservability.ts`). */
  obs = newObsState();
  seedObservability() {
    seedObservability(this);
  }
  /** Timeline events of a change request by number. */
  crEvents = new Map<number, Record<string, any>[]>();
  /** Set to make `PATCH` of a change request answer with this reply (the host refuses). */
  crEditReply: Reply | null = null;
  /** Commits of each pull request, oldest first, and whether the host cut the list. */
  crCommits = new Map<number, Record<string, any>[]>();
  crCommitsTruncated = false;
  crCommitsReply: Reply | null = null;
  /** Entries in one page of a pull request's timeline. */
  crPageSize = 20;
  private nextCrComment = 1;
  /** Planning issues served by `GET .../dbt/plan/issues` for the link-to-issue menu. */
  planIssues: Record<string, any>[] = [];
  /** Issue links of each change request number: `{ issue: IssueRef, from_description }`. */
  planLinks = new Map<number, Record<string, any>[]>();
  /** `false` = no dbt project has a Git host: the issue's Development menu offers no link. */
  planCanLink = true;

  /** Server rule: issue_linked and issue_unlinked are only sent to readers with dbt:plan:read. */
  private crTimeline(n: number) {
    const items = this.crEvents.get(n) ?? [];
    return this.permissions.includes("dbt:plan:read")
      ? items
      : items.filter((e) => e.kind !== "issue_linked" && e.kind !== "issue_unlinked");
  }

  /** One page of the timeline, newest first; comments say what this viewer may do with them. */
  private crPage(n: number, cursor: string | null) {
    const all = this.crTimeline(n).map((e) =>
      e.comment && !e.comment.deleted
        ? { ...e, comment: { ...e.comment, can_edit: e.actor?.id === this.userId, can_delete: e.actor?.id === this.userId || this.permissions.includes("dbt:manage") } }
        : e,
    );
    const from = cursor ? all.findIndex((e) => e.id === cursor) + 1 : 0;
    const items = all.slice(from, from + this.crPageSize);
    return { items, next_cursor: from + this.crPageSize < all.length ? items[items.length - 1].id : null };
  }

  /** Puts one entry at the top of a pull request's timeline. */
  addCrEvent(n: number, e: Record<string, any>) {
    this.crEvents.set(n, [{ data: {}, actor: null, at: "2026-12-09T08:05:00Z", ...e }, ...(this.crEvents.get(n) ?? [])]);
  }

  /** `commits` and `comments` of one pull request; `null` for any other sub-route. */
  private crConversation(method: string, n: number, sub: string, b: Record<string, any>): Reply | null {
    if (sub === "commits" && method === "GET") {
      if (!this.permissions.includes("dbt:cr:read")) return err(403, "forbidden", "You need the dbt:cr:read permission.");
      return this.crCommitsReply ?? { status: 200, body: { items: this.crCommits.get(n) ?? [], truncated: this.crCommitsTruncated } };
    }
    // Opening the page marks its mentions and requests as read.
    if (sub === "read" && method === "POST") return { status: 204, body: undefined };
    const m = /^comments(?:\/([^/]+))?$/.exec(sub);
    if (!m) return null;
    for (const perm of ["dbt:cr:read", "dbt:cr:create"]) if (!this.permissions.includes(perm)) return err(403, "forbidden", `You need the ${perm} permission.`);
    if (method === "POST" && !m[1]) {
      if (String(b.body_md ?? "").length > 10000) return err(422, "plan_text_too_long", "The text is too long.");
      const id = `cm${this.nextCrComment++}`;
      this.addCrEvent(n, { id, kind: "comment", actor: { id: this.userId, display_name: "Linh Tran" }, comment: { body_md: b.body_md, edited_at: null, deleted: false, can_edit: true, can_delete: true } });
      return { status: 201, body: this.crPage(n, null).items[0] };
    }
    const events = this.crEvents.get(n) ?? [];
    const e = events.find((x) => x.id === m[1] && x.comment && !x.comment.deleted);
    if (!e) return err(404, "not_found", "comment not found");
    const mine = e.actor?.id === this.userId;
    if (method === "PATCH") {
      if (!mine) return err(403, "plan_not_author", "Only the author can do this.");
      e.comment = { ...e.comment, body_md: b.body_md, edited_at: "2026-12-09T08:06:00Z" };
      return { status: 200, body: e };
    }
    if (method === "DELETE") {
      if (!mine && !this.permissions.includes("dbt:manage")) return err(403, "plan_not_author", "Only the author can do this.");
      e.comment = { body_md: null, edited_at: null, deleted: true, can_edit: false, can_delete: false };
      return { status: 204 };
    }
    return null;
  }

  /** Adds one planning issue for the link menu and returns it. */
  addPlanIssue(n: number, title: string, over: Record<string, any> = {}) {
    const issue = {
      number: n,
      key: `EG-${n}`,
      title,
      state: "open",
      close_reason: null,
      status: "todo",
      type: null,
      sub_issues: { total: 0, closed: 0 },
      assignees: [],
      labels: [],
      milestone: null,
      parent: null,
      author: { id: this.userId, display_name: "You", hint: null },
      closed_by: null,
      closed_at: null,
      pull_requests: [],
      pull_requests_count: 0,
      comments_count: 0,
      created_at: "2026-12-08T08:00:00Z",
      updated_at: "2026-12-08T08:00:00Z",
      ...over,
    };
    this.planIssues.push(issue);
    return issue;
  }

  /** Seed issue links of a pull request: each `{ issue, from_description? }`. */
  seedPlanLinks(cr: number, links: Record<string, any>[]) {
    this.planLinks.set(
      cr,
      links.map((link) => {
        const issue = link.issue as Record<string, any>;
        const base = this.planIssues.find((i) => i.number === issue.number) ?? this.addPlanIssue(issue.number, String(issue.title));
        return {
          issue: {
            number: base.number,
            key: base.key,
            title: issue.title ?? base.title,
            state: issue.state ?? base.state,
            close_reason: issue.close_reason ?? base.close_reason,
          },
          from_description: !!link.from_description,
        };
      }),
    );
  }
  /** `null` = the project has no Git host (409 git_host_not_connected on every CR route). */
  gitHost: Record<string, any> | null = null;
  /** Branches the Git host knows: creating a change request from any other answers 422 branch_not_on_remote. */
  remoteBranches = new Set<string>(["main"]);
  /** `dbt.preview_enabled`: off, the preview route answers a plain 404 (no code), like the real server. */
  previewEnabled = true;
  /** A WAP error the next `PUT /wap` or deployment answers with (422 wap_macro_conflict, 422 wap_catalog_mismatch, 409 release_data_gone). */
  wapFailure: { status: number; code: string; message: string } | null = null;
  /** The preview answers with this status and code (504 preview_timeout, 409 preview_failed), like the real server. */
  previewFailure: { status: number; code: string; message: string } | null = null;
  /** Columns a mask applies to for the caller: flagged `masked`, every cell null (as the real endpoint does). */
  previewMasked: string[] = [];
  /** The session Preview answers `409 upstream_not_built` naming these models, until a build-upstream succeeds. */
  upstreamMissing: string[] | null = null;
  /** The next build-upstream invocation ends in `error`. */
  upstreamBuildFails = false;
  /** The webhook secret the last `POST /git-host/webhook-secret` handed out (shown once). */
  lastWebhookSecret: string | null = null;
  /** Log text of a check by `"<run>/<check>"`. */
  checkLogs = new Map<string, string>();
  /** Like `failNext`, but the route keeps failing. */
  failAlways = new Map<string, Reply>();
  calls: { method: string; path: string; body: unknown; query: URLSearchParams }[] = [];
  permissions: string[];
  platformRoles: string[];
  platformPermissions: string[];
  features: string[];
  userId: string;
  bindRight: boolean;
  bindCode: boolean;
  attachedSecret: string | null;
  repoUrl = "https://git.example.com/acme/shop.git";
  statusHidesProtection: boolean;
  lineagePaths: boolean;
  lintMode: "ok" | "501" | "409" | "400";
  engineKind: string | null;
  projectCapabilities: FakeCapabilities | null | undefined;
  connections: { id: string; name: string; engine: string; delegated?: boolean }[];
  omitTestCapabilities: boolean;
  gitSecrets = [
    { id: "sec1", name: "github-pat", kind: "token" },
    { id: "sec2", name: "deploy-key", kind: "deploy_key" },
  ];
  /** Git secrets a project still uses: deleting one answers 409 secret_in_use. */
  inUseSecrets = new Set<string>();
  /** The caller has dbt:manage but not the bind right: create and delete answer 403 git_secret_bind_forbidden. */
  bindForbidden = false;
  /** Names of the workspace secrets the environment form can pick (`GET /api/control-plane/secrets`). */
  workspaceSecrets: string[] = [];
  /** Storage connections the platform list answers with; `null` answers 403, like a caller without `storage:read`. */
  storageConnections: string[] | null = null;
  manifestIndex: typeof MANIFEST_INDEX = MANIFEST_INDEX;
  private nextId = 1;
  runtimeDbtVersion: string | null;

  constructor(opts: FakeOptions = {}) {
    this.defaultBranch = opts.defaultBranch ?? "main";
    this.branch = opts.branch ?? this.defaultBranch;
    this.branches.add(this.defaultBranch);
    this.branches.add(this.branch);
    this.pushError = opts.pushError ?? null;
    this.sessionError = opts.sessionError ?? null;
    for (const [k, v] of Object.entries(opts.extraFiles ?? {})) {
      this.files.set(k, v);
      this.committed.set(k, v);
    }
    this.sessionStates = opts.sessionStates ?? [];
    this.permissions = opts.permissions ?? ["dbt:read", "dbt:manage", "dbt:develop"];
    this.upstreamMissing = opts.upstreamMissing ?? null;
    this.upstreamBuildFails = opts.upstreamBuildFails ?? false;
    this.platformRoles = opts.platformRoles ?? [];
    this.platformPermissions = opts.platformPermissions ?? [];
    this.features = opts.features ?? ["sql_lab", "dbt"];
    this.userId = opts.userId ?? "u1";
    this.bindRight = opts.bindRight ?? true;
    this.bindCode = opts.bindCode ?? true;
    this.attachedSecret = opts.attachedSecret ?? null;
    this.runtimeDbtVersion = opts.runtimeDbtVersion === undefined ? "1.9.4" : opts.runtimeDbtVersion;
    this.statusHidesProtection = opts.statusHidesProtection ?? false;
    this.lineagePaths = opts.lineagePaths ?? false;
    this.lintMode = opts.lintMode ?? "ok";
    this.warning = opts.warning ?? null;
    this.engineKind = opts.engineKind === undefined ? "trino" : opts.engineKind;
    this.projectCapabilities = opts.projectCapabilities;
    this.connections = opts.connections ?? [{ id: "db1", name: "Trino dev", engine: "trino", delegated: true }];
    this.omitTestCapabilities = opts.omitTestCapabilities ?? false;
  }

  /** An outside edit of a file (someone else pushed): makes the next save a 409. */
  editBehind(path: string, content: string) {
    this.files.set(path, content);
    this.committed.set(path, content);
  }

  private changes() {
    const out: { path: string; status: string; staged: boolean }[] = [];
    for (const [p, c] of this.files) {
      if (!this.committed.has(p)) out.push({ path: p, status: "A", staged: false });
      else if (this.committed.get(p) !== c) out.push({ path: p, status: "M", staged: false });
    }
    for (const p of this.committed.keys()) if (!this.files.has(p)) out.push({ path: p, status: "D", staged: false });
    return out.sort((a, b) => a.path.localeCompare(b.path));
  }

  private statusDto() {
    return {
      branch: this.branch,
      upstream: `origin/${this.branch}`,
      protected_branch: !this.statusHidesProtection && this.branch === this.defaultBranch,
      ahead: this.ahead,
      behind: 0,
      changes: this.changes(),
    };
  }

  private sessionDto(requested: string) {
    const state = this.openFailed ? "failed" : requested;
    const ch = this.changes().length;
    return {
      id: "s1",
      project_id: PROJECT,
      state,
      branch: state === "ready" ? this.branch : null,
      personal_schema: state === "ready" ? "dbt_alice" : null,
      dbt_version: state === "ready" ? this.runtimeDbtVersion : null,
      warning: state === "ready" ? this.warning : null,
      error: state === "failed" ? (this.openFailed ?? this.sessionError ?? "Could not clone the repository.") : null,
      started_at: "2026-12-04T08:00:00Z",
      last_activity_at: "2026-12-04T08:05:00Z",
      defer: state === "ready" ? this.deferred : null,
      git:
        state === "ready"
          ? { branch: this.branch, protected_branch: !this.statusHidesProtection && this.branch === this.defaultBranch, ahead: this.ahead, behind: 0, changed: ch }
          : null,
    };
  }

  /** The capability flags the DTO carries, derived the way the server does for the project's engine. */
  private caps(): FakeCapabilities | null {
    return this.projectCapabilities === undefined ? capabilitiesFor(this.engineKind) : this.projectCapabilities;
  }

  private project() {
    const caps = this.caps();
    return {
      id: PROJECT,
      name: "shop",
      repo_url: this.repoUrl,
      default_branch: this.defaultBranch,
      subdirectory: "",
      git_secret_id: this.attachedSecret,
      engine_database_id: "db1",
      ...(this.engineKind ? { engine_kind: this.engineKind } : {}),
      ...(caps ? { capabilities: caps } : {}),
      dev_catalog: "dev",
      dbt_version: "1.9",
      created_by: "alice",
      created_at: "2026-12-01T00:00:00Z",
      updated_at: "2026-12-01T00:00:00Z",
    };
  }

  private models() {
    return [...this.files.keys()].filter((p) => p.startsWith("models/") && p.endsWith(".sql"));
  }

  private lineage() {
    const node = (p: string) => {
      const name = p.replace(/^.*\//, "").replace(/\.sql$/, "");
      return { unique_id: `model.shop.${name}`, name, resource_type: "model", path: p, original_file_path: this.lineagePaths ? p : null, materialized: p.includes("marts") ? "table" : "view" };
    };
    const nodes = this.models().map(node);
    const raw = (n: string) => ({ unique_id: `source.shop.raw.${n}`, name: `raw.${n}`, resource_type: "source", path: null, materialized: null });
    return {
      nodes: [...nodes, raw("orders"), raw("customers")],
      edges: [
        { from: "source.shop.raw.orders", to: "model.shop.stg_orders" },
        { from: "source.shop.raw.customers", to: "model.shop.stg_customers" },
        { from: "model.shop.stg_orders", to: "model.shop.orders" },
        { from: "model.shop.stg_customers", to: "model.shop.orders" },
      ],
      stale: false,
    };
  }

  private invDto(i: Inv) {
    const active = i.polls < 2;
    i.status = active ? "running" : i.argv.includes("fail") ? "error" : "success";
    i.finished_at = active ? null : "2026-12-04T08:06:10Z";
    return {
      id: i.id,
      kind: i.kind,
      argv: i.argv,
      git_sha: "abc1234",
      status: i.status,
      started_at: i.started_at,
      finished_at: i.finished_at,
      error: !active && i.status === "error" ? "stopped: the engine token expired" : null,
      deferred_to: i.deferred_to ?? null,
      summary: active ? null : { success: 3, error: 0, skipped: 0, warn: 0, pass: 0, fail: 0 },
    };
  }

  /** What the real server adds to a deployment: `viewer_can` follows the permission and the state unless a test pins it. */
  private asSeen(d: Record<string, any>): Record<string, any> {
    const deployer = this.permissions.includes("dbt:deploy");
    const waiting = d.status === "pending_approval";
    return {
      requested_by: null,
      activates_at: null,
      ...d,
      viewer_can: d.viewer_can ?? { approve: deployer && waiting, reject: deployer && waiting, cancel: deployer && (waiting || d.status === "approved") },
    };
  }

  /** The P4.1 routes: releases, deployments, promotion policy. `null` when `rel` is none of them. */
  private release(method: string, rel: string, query: URLSearchParams, b: Record<string, any>): Reply | null {
    const need = (perm: string): Reply | null =>
      this.permissions.includes(perm) ? null : err(403, "forbidden", `You need the ${perm} permission.`);
    if (rel === "/releases" && method === "GET") {
      return need("dbt:release:read") ?? { status: 200, body: { items: this.releases, next_cursor: null } };
    }
    if (rel === "/releases" && method === "POST") {
      const denied = need("dbt:release:create");
      if (denied) return denied;
      const sha = String(b.sha ?? "");
      if (!/^[0-9a-f]{40}$/.test(sha)) return err(400, "invalid_request", "sha must be a full 40-character commit id");
      if (this.releases.some((r) => r.sha === sha)) return err(409, "release_exists", "a release already exists for this commit");
      const number = Math.max(0, ...this.releases.map((r) => r.number)) + 1;
      const created = { id: `rel${number}`, number, label: `r${number}`, sha, created_at: "2026-12-08T08:00:00Z", created_by: null, dbt_version: "1.9.4", change_requests: [], running_in: [], source: "manual" };
      this.releases.unshift(created);
      return { status: 201, body: { ...created, changelog: [] } };
    }
    if (rel === "/deployments" && method === "GET") {
      const denied = need("dbt:release:read");
      if (denied) return denied;
      const envFilter = query.get("environment");
      const statuses = query.getAll("status");
      const items = this.deployments.filter((d) => (!envFilter || d.environment_id === envFilter) && (statuses.length === 0 || statuses.includes(d.status)));
      return { status: 200, body: { items: items.map((d) => this.asSeen(d)), next_cursor: null } };
    }
    const im = /^\/deployments\/([^/]+)\/issues$/.exec(rel);
    if (im && method === "GET") {
      return need("dbt:plan:read") ?? need("dbt:release:read") ?? this.deploymentIssues[im[1]] ?? err(404, "not_found", "dbt deployment not found");
    }
    const dm = /^\/deployments\/([^/]+)(?:\/(approve|reject|cancel))?$/.exec(rel);
    if (dm) {
      const dep = this.deployments.find((d) => d.id === dm[1]);
      if (method === "GET") {
        const denied = need("dbt:release:read");
        if (denied) return denied;
        return dep ? { status: 200, body: { timeline: { requested_at: "2026-12-06T08:00:00Z", approvals: [], ...(dep.timeline ?? {}) }, ...this.asSeen(dep) } } : err(404, "not_found", "deployment not found");
      }
      const denied = need("dbt:deploy");
      if (denied) return denied;
      if (!dep) return err(404, "not_found", "deployment not found");
      if (dm[2] === "approve") dep.status = "approved";
      if (dm[2] === "reject") dep.status = "rejected";
      if (dm[2] === "cancel") dep.status = "cancelled";
      return { status: 200, body: { timeline: { requested_at: "2026-12-06T08:00:00Z", approvals: [] }, ...this.asSeen(dep) } };
    }
    const cm = /^\/environments\/([^/]+)\/deployments$/.exec(rel);
    if (cm && method === "POST") {
      const denied = need("dbt:deploy");
      if (denied) return denied;
      const target = this.environments.find((e) => e.id === cm[1]);
      if (this.wapFailure) return err(this.wapFailure.status, this.wapFailure.code, this.wapFailure.message);
      if (target?.wap?.enabled && !target.wap.adopted && b.kind === "promote") {
        if (b.confirm_adopt !== true) return err(409, "wap_adoption_required", "The first deployment of this environment must be confirmed to adopt its tables.");
        target.wap = { enabled: true, adopted: true };
      }
      const dep = { id: `dep${this.deployments.length + 1}`, environment_id: cm[1], release_id: b.release_id, from_release_id: null, kind: b.kind, status: "pending_approval", note: b.note ?? null, required_approvals: 1, updated_at: "2026-12-06T09:00:00Z" };
      this.deployments.unshift(dep);
      return { status: 201, body: { ...this.asSeen(dep), timeline: { requested_at: dep.updated_at, approvals: [] } } };
    }
    const rsm = /^\/environments\/([^/]+)\/redeploy-schedule(?:\/(approve|take-over))?$/.exec(rel);
    if (rsm) {
      const envId = rsm[1];
      const action = rsm[2];
      const target = this.environments.find((e) => e.id === envId);
      if (!target) return err(404, "not_found", "environment not found");
      const view = () => {
        const s = this.redeploySchedules[envId];
        return {
          schedule: s ? { ...s, release_id: target.release_id, take_over_open: s.paused_reason !== null || !!s.take_over_open } : null,
          last_build_seconds: this.redeployLastBuildSeconds,
        };
      };
      if (method === "GET" && !action) {
        const denied = need("dbt:release:read");
        if (denied) return denied;
        return { status: 200, body: view() };
      }
      const denied = need("dbt:deploy");
      if (denied) return denied;
      const now = "2026-12-30T01:00:00Z";
      if (method === "PUT" && !action) {
        const prev = this.redeploySchedules[envId];
        const owner = this.userId ?? "u1";
        const off = !!prev && !b.enabled;
        if (!off && !target.wap?.enabled) return err(409, "wap_not_enabled", "this environment does not use write-audit-publish");
        if (!off && !target.release_id) return err(409, "wap_no_current_release", "the environment has no current release");
        if (prev?.owner && prev.owner !== owner) return err(403, "schedule_not_owner", "Only the person who set this schedule can change it; take it over first.");
        if (b.cadence === "weekly" && (b.hour === null || b.weekday === null)) return err(400, "validation", "a weekly schedule needs a weekday and an hour");
        if (b.cadence !== "hourly" && b.hour === null) return err(400, "validation", "a daily or weekly schedule needs an hour");
        const required = target.promotion_policy?.required_approvals ?? DEFAULT_POLICY.required_approvals;
        const formChanged = !!prev && (prev.cadence !== b.cadence || prev.hour !== b.hour || prev.minute !== b.minute || prev.weekday !== b.weekday || prev.timezone !== b.timezone);
        const hadApproval = !!prev && (prev.approved_release_id || (prev.approvals ?? 0) > 0);
        const s: any = {
          environment_id: envId,
          enabled: !!b.enabled,
          cadence: b.cadence,
          hour: b.hour ?? null,
          minute: b.minute,
          weekday: b.weekday ?? null,
          timezone: b.timezone,
          owner: prev?.owner ?? owner,
          owner_name: prev?.owner_name ?? "You",
          paused_reason: prev?.paused_reason ?? null,
          needs_approval: required > 0,
          required_approvals: required,
          approvals: formChanged ? 0 : prev?.approvals ?? 0,
          approved_release_id: formChanged ? null : prev?.approved_release_id ?? null,
          approval_lapsed: (prev?.approval_lapsed ?? false) || (formChanged && hadApproval),
          last_status: prev?.last_status ?? null,
          last_message: prev?.last_message ?? null,
          last_run_at: prev?.last_run_at ?? null,
          last_deployment_id: prev?.last_deployment_id ?? null,
          consecutive_failures: prev?.consecutive_failures ?? 0,
        };
        const approved = !s.needs_approval || !!s.approved_release_id;
        s.state = !s.enabled ? "off" : s.needs_approval && !approved ? "waiting_approval" : "scheduled";
        this.redeploySchedules[envId] = { ...s, next_run_at: s.enabled && approved ? now : null };
        return { status: 200, body: view() };
      }
      const s = this.redeploySchedules[envId];
      if (!s) return err(404, "not_found", "dbt redeploy schedule");
      if (action === "approve" && method === "POST") {
        if (!s.needs_approval || s.approved_release_id) return err(409, "schedule_not_waiting_approval", "The schedule is not waiting for approval.");
        const form = ["cadence", "hour", "minute", "weekday", "timezone"] as const;
        if (b.release_id !== target.release_id || form.some((k) => b[k] !== s[k])) {
          return err(409, "schedule_changed", "The release or the timing changed since you opened this; check them and approve again.");
        }
        s.approvals = (s.approvals ?? 0) + 1;
        if (s.approvals >= s.required_approvals) {
          s.approved_release_id = target.release_id;
          s.approval_lapsed = false;
          s.state = "scheduled";
          s.next_run_at = now;
        }
        return { status: 200, body: view() };
      }
      if (action === "take-over" && method === "POST") {
        s.take_over_open = false;
        s.owner = this.userId ?? "u1";
        s.owner_name = "You";
        s.paused_reason = null;
        s.state = s.enabled ? (s.needs_approval && !s.approved_release_id ? "waiting_approval" : "scheduled") : "off";
        s.next_run_at = s.state === "scheduled" ? now : null;
        return { status: 200, body: view() };
      }
      return err(404, "not_found", "not found");
    }
    const rm = /^\/environments\/([^/]+)\/redeploy$/.exec(rel);
    if (rm && method === "POST") {
      const denied = need("dbt:deploy");
      if (denied) return denied;
      const target = this.environments.find((e) => e.id === rm[1]);
      if (!target) return err(404, "not_found", "environment not found");
      if (!target.wap?.enabled) return err(409, "wap_not_enabled", "this environment does not use write-audit-publish");
      if (!target.release_id) return err(409, "wap_no_current_release", "the environment has no current release to run again");
      if (!target.wap.adopted && b.confirm_adopt !== true) return err(409, "wap_adoption_required", "The first deployment of this environment must be confirmed to adopt its tables.");
      if (!target.wap.adopted && b.confirm_adopt === true) target.wap = { enabled: true, adopted: true };
      const open = this.deployments.some((d) => d.environment_id === rm[1] && ["pending_approval", "approved", "deploying"].includes(d.status));
      if (open) return err(409, "deploy_in_progress", "Another deployment is running in this environment.");
      const dep = { id: `dep${this.deployments.length + 1}`, environment_id: rm[1], release_id: target.release_id, from_release_id: target.release_id, kind: "redeploy", status: "pending_approval", note: b.note ?? null, required_approvals: 1, updated_at: "2026-12-06T09:00:00Z", wap: { schema_suffix: "__r1_2", schemas: ["marts__r1_2"], models_rebuilt: 0, models_reused: 0 } };
      this.deployments.unshift(dep);
      return { status: 201, body: { ...this.asSeen(dep), timeline: { requested_at: dep.updated_at, approvals: [] } } };
    }
    const gm = /^\/releases\/([^/]+)\/deploy-gate$/.exec(rel);
    if (gm && method === "GET") {
      const denied = need("dbt:release:read");
      if (denied) return denied;
      const ok = { release_id: gm[1], environment_id: "env1", kind: "promote", evaluated_at: "2026-12-06T09:00:00Z", can_deploy: true, next_step: null, requirements: [{ id: "freeze_window", title: "Freeze window", status: "met", summary: "Not in a freeze window.", waiting_on: [], evidence: {} }], viewer: { can_request: true, why_not: null } };
      if (!this.deployGate && query.get("backfill_from") && query.get("backfill_to")) {
        // The server counts the days and says whether the backfill needs an approval.
        ok.requirements.push({ id: "backfill_approval", title: "Backfill approval", status: "met", summary: "A backfill over 12 partitions in production needs an approval; the deployment will wait for one.", waiting_on: [], evidence: {} });
      }
      return { status: 200, body: this.deployGate ?? ok };
    }
    const wm = /^\/environments\/([^/]+)\/wap$/.exec(rel);
    if (wm && method === "PUT") {
      const denied = need("dbt:policy:manage");
      if (!denied && this.wapFailure) return err(this.wapFailure.status, this.wapFailure.code, this.wapFailure.message);
      if (denied) return denied;
      const i = this.environments.findIndex((e) => e.id === wm[1]);
      if (i < 0) return err(404, "not_found", "environment not found");
      const prev = this.environments[i].wap ?? { enabled: false, adopted: false };
      this.environments[i] = { ...this.environments[i], wap: { enabled: !!b.enabled, adopted: prev.adopted } };
      return { status: 200, body: { release_id: null, promotion_policy: DEFAULT_POLICY, ...this.environments[i] } };
    }
    const pm = /^\/environments\/([^/]+)\/promotion-policy$/.exec(rel);
    if (pm && method === "PATCH") {
      const denied = need("dbt:policy:manage");
      if (denied) return denied;
      const i = this.environments.findIndex((e) => e.id === pm[1]);
      if (i < 0) return err(404, "not_found", "environment not found");
      this.environments[i] = { ...this.environments[i], promotion_policy: b };
      return { status: 200, body: { release_id: null, ...this.environments[i] } };
    }
    return null;
  }

  /** The permissions → buttons rule of a change request, as the server sends it. */
  private crViewerCan() {
    const create = this.permissions.includes("dbt:cr:create");
    return {
      edit: create,
      close: create,
      reopen: create,
      rerun_ci: this.permissions.includes("dbt:ci:run"),
      preview: this.permissions.includes("dbt:ci:preview"),
    };
  }

  private crDto(c: Record<string, any>) {
    return { description: null, draft: false, base_sha: null, merged_at: null, merged_sha: null, closed_at: null, closed_by: null, release_ids: [], ...c, viewer_can: this.crViewerCan() };
  }

  /** Projects beside the first one, so the list shows the project name on each row. */
  moreProjects: Record<string, any>[] = [];

  /** Route 26: the pull requests of the workspace, with the search terms the screen writes. */
  private pullRequests(query: URLSearchParams): Reply {
    if (!this.permissions.includes("dbt:cr:read")) return err(403, "forbidden", "You need the dbt:cr:read permission.");
    const terms = (query.get("q") ?? "").match(/(?:[^\s"]|"[^"]*")+/g) ?? [];
    let state: string | null = null;
    const tests: ((c: Record<string, any>) => boolean)[] = [];
    for (const term of terms) {
      const [key, ...rest] = term.split(":");
      const value = rest.join(":").replace(/"/g, "");
      if (key === "is") state = value;
      else if (key === "author") tests.push((c) => c.author.user?.id === this.userId);
      else if (key === "head") tests.push((c) => c.head_branch === value);
      else if (key === "review") {
        if (!["required", "approved", "changes-requested"].includes(value)) return { status: 400, body: { error: "bad search", code: "plan_search_invalid", details: { term } } };
        tests.push((c) => c.review === value.replace("-", "_"));
      } else if (key === "project") tests.push(() => value === this.project().name);
      else tests.push((c) => String(c.title).toLowerCase().includes(term.toLowerCase()));
    }
    const all = this.changeRequests.filter((c) => tests.every((t) => t(c)));
    const open = all.filter((c) => c.status === "open");
    const items = all
      .filter((c) => (state === "open" ? c.status === "open" : state === "closed" ? c.status !== "open" : state === "merged" ? c.status === "merged" : true))
      .map((c) => ({
        project: { id: PROJECT, name: this.project().name },
        number: c.number,
        title: c.title,
        state: c.status === "open" && c.draft ? "draft" : c.status,
        author: c.author,
        created_at: c.created_at,
        merged_at: c.merged_at ?? null,
        closed_at: c.closed_at ?? null,
        review: c.review ?? null,
        issues: this.permissions.includes("dbt:plan:read") ? (c.issues ?? []) : null,
        ci: c.ci.state,
      }));
    return { status: 200, body: { items, next_cursor: null, open: open.length, closed: all.length - open.length } };
  }

  /** Route 31: the branches on the Git host, the default one first. */
  private branchList(query: URLSearchParams): Reply {
    if (!this.permissions.includes("dbt:cr:create")) return err(403, "forbidden", "You need the dbt:cr:create permission.");
    if (!this.gitHost) return err(409, "git_host_not_connected", "This project has no Git host connected.");
    const prefix = query.get("q") ?? "";
    const rest = [...this.remoteBranches].filter((b) => b !== this.defaultBranch);
    return { status: 200, body: { items: [this.defaultBranch, ...rest].filter((b) => b.startsWith(prefix)), truncated: false } };
  }

  /** A change request with CI runs, a plan and a timeline, so a screen has something to show. */
  seedChangeRequests() {
    this.gitHost = {
      kind: "github",
      api_base_url: null,
      repo: "acme/shop",
      token_secret_id: "sec1",
      webhook: { configured: true, url: `https://egret.example.com/api/ws/${WS}/dbt/projects/${PROJECT}/git-host/webhook`, last_delivery_at: "2026-12-08T07:41:00Z", last_delivery_status: "200 pull_request.synchronize" },
      status_publish: "ok",
      token_check: { ok: true, scopes: ["repo:status", "pull_requests:write"], checked_at: "2026-12-08T07:00:00Z" },
    };
    const base = { delivery: null, reverted_by: null, host: { kind: "github", url: "https://github.com/acme/shop/pull/", mergeable: true }, base_branch: "main", created_at: "2026-12-07T09:00:00Z", updated_at: "2026-12-08T07:40:00Z", sync: { state: "ok", last_synced_at: "2026-12-08T07:40:00Z" } };
    const mk = (n: number, o: Record<string, any>) => ({ id: `cr${n}`, number: n, ...base, host: { ...base.host, url: `${base.host.url}${n}` }, ...o });
    this.changeRequests = [
      mk(12, { title: "Add orders_daily model", status: "open", head_branch: "feature/orders-daily", head_sha: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678", author: { user: { id: this.userId, display_name: "Linh Tran" }, host_login: "linhtran" }, ci: { state: "passed", run_id: "run12b", head_sha: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678", finished_at: "2026-12-08T07:40:00Z" }, schema: { name: "ci_cr12", state: "active" }, description: "Daily rollup of orders for finance." }),
      mk(11, { title: "Rename customer_id to account_id", status: "open", head_branch: "fix/account-id", head_sha: "0f1e2d3c4b5a69788796a5b4c3d2e1f001122334", author: { user: { id: "u2", display_name: "Minh Pham" }, host_login: "minhpham" }, ci: { state: "failed", run_id: "run11a", head_sha: "0f1e2d3c4b5a69788796a5b4c3d2e1f001122334", finished_at: "2026-12-08T06:10:00Z" }, schema: { name: "ci_cr11", state: "active" } }),
      mk(10, { title: "Drop unused staging models", status: "merged", head_branch: "chore/cleanup", head_sha: "9a8b7c6d5e4f30211203f4e5d6c7b8a990817263", author: { user: { id: this.userId, display_name: "Linh Tran" }, host_login: "linhtran" }, ci: { state: "passed", run_id: null, head_sha: null, finished_at: null }, schema: { name: "ci_cr10", state: "dropped" }, merged_at: "2026-12-06T10:00:00Z", merged_sha: "9a8b7c6d5e4f30211203f4e5d6c7b8a990817263" }),
      mk(9, { title: "Try incremental orders", status: "closed", head_branch: "exp/incremental", head_sha: "1122334455667788990011223344556677889900", author: { user: { id: "u2", display_name: "Minh Pham" }, host_login: "minhpham" }, ci: { state: "none", run_id: null, head_sha: null, finished_at: null }, schema: { name: null, state: "none" }, closed_at: "2026-12-05T10:00:00Z" }),
    ];
    const chk = (name: string, status: string, summary: string, counts: Record<string, any> | null = null) => ({ name, status, started_at: "2026-12-08T07:35:00Z", finished_at: status === "queued" || status === "running" ? null : "2026-12-08T07:38:00Z", summary, log_url: null, counts });
    this.ciRuns = [
      { id: "run12b", change_request: 12, head_sha: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678", base_sha: "ffee0011", trigger: "webhook", status: "passed", queued_at: "2026-12-08T07:34:00Z", started_at: "2026-12-08T07:35:00Z", finished_at: "2026-12-08T07:40:00Z", schema: "ci_cr12", baseline: { release_id: "rel1", release_label: "r1" }, status_publish: "ok", error: null, checks: [chk("parse", "passed", "42 nodes parsed"), chk("lint", "passed", "No issues"), chk("impact", "passed", "1 added, 2 modified"), chk("slim-build", "passed", "3 models built, 5 deferred"), chk("tests", "passed", "18 tests passed", { models: 3, tests: 18, pass: 18, fail: 0, warn: 0, skipped: 0 })] },
      { id: "run11a", change_request: 11, head_sha: "0f1e2d3c4b5a69788796a5b4c3d2e1f001122334", base_sha: "ffee0011", trigger: "webhook", status: "failed", queued_at: "2026-12-08T06:00:00Z", started_at: "2026-12-08T06:01:00Z", finished_at: "2026-12-08T06:10:00Z", schema: "ci_cr11", baseline: { release_id: "rel1", release_label: "r1" }, status_publish: "ok", error: null, checks: [chk("parse", "passed", "42 nodes parsed"), chk("lint", "passed", "No issues"), chk("impact", "passed", "0 added, 4 modified"), chk("slim-build", "failed", "stg_orders failed to build"), chk("tests", "skipped", "Skipped: the build failed")] },
    ];
    this.checkLogs.set("run11a/slim-build", "12:03:01  Running with dbt=1.9.4\n12:03:04  1 of 3 START sql view model ci_cr11.stg_orders\n12:03:05  1 of 3 ERROR creating sql view model ci_cr11.stg_orders\n12:03:05  Database Error: column \"customer_id\" does not exist\n");
    this.checkLogs.set("run12b/slim-build", "12:03:01  Running with dbt=1.9.4\n12:03:04  1 of 3 OK created sql table model ci_cr12.orders_daily\n12:03:09  Finished running 3 models in 5.2s.\n");
    const model = (name: string, change: string, breaking: string, reasons: string[], down: number) => ({ unique_id: `model.shop.${name}`, name, resource_type: "model", change, materialization: "table", breaking, reasons, rebuild: change !== "removed", downstream_count: down, prod_last_duration_s: null });
    const plan = (summary: Record<string, number>, models: Record<string, any>[]) => ({
      head_sha: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678", baseline: { release_id: "rel1", release_label: "r1" }, summary, models,
      downstream: [{ unique_id: "model.shop.orders_weekly", name: "orders_weekly", via: "orders_daily" }, { unique_id: "model.shop.revenue", name: "revenue", via: "orders_daily" }],
      exposures: [{ name: "finance_dashboard", type: "dashboard", owner: "finance@example.com", via: "revenue" }], sources_changed: [], cost_estimate: null,
    });
    this.plans.set(12, plan({ added: 1, modified: 2, removed: 0, rebuild_total: 3, downstream_total: 2, breaking: 1, unknown_breaking: 1, exposures_affected: 1 }, [model("orders_daily", "added", "no", [], 2), model("stg_orders", "modified", "yes", ["Column customer_id removed"], 4), model("revenue", "modified", "unknown", ["The model uses a macro that changed"], 1)]));
    this.plans.set(11, plan({ added: 0, modified: 4, removed: 0, rebuild_total: 4, downstream_total: 0, breaking: 0, unknown_breaking: 0, exposures_affected: 0 }, [model("stg_orders", "modified", "no", [], 0)]));
    const ev = (id: string, kind: string, at: string, data: unknown = {}, actor: Record<string, any> | null = null) => ({ id, kind, at, data, actor });
    this.crEvents.set(12, [ev("e5", "ci_passed", "2026-12-08T07:40:00Z"), ev("e4", "ci_started", "2026-12-08T07:35:00Z"), ev("e3", "head_updated", "2026-12-08T07:34:00Z", { sha: "a1b2c3d4e5f6" }), ev("e2", "ci_failed", "2026-12-07T10:00:00Z"), ev("e1", "opened", "2026-12-07T09:00:00Z", {}, { id: this.userId, display_name: "Linh Tran" })]);
    this.crEvents.set(11, [ev("f2", "ci_failed", "2026-12-08T06:10:00Z"), ev("f1", "opened", "2026-12-07T12:00:00Z", {}, { id: "u2", display_name: "Minh Pham" })]);
    this.inbox = [
      ...this.inbox,
      { kind: "change_request", title: "#11 Rename customer_id to account_id", status: "ci_failed", waiting_on: null, updated_at: "2026-12-08T06:10:00Z", href: `/explore/${WS}/dbt/changes/${PROJECT}/11` },
      { kind: "change_request", title: "#10 Drop unused staging models", status: "merged", waiting_on: null, updated_at: "2026-12-06T10:00:00Z", href: `/explore/${WS}/dbt/changes/${PROJECT}/10` },
    ];
  }

  /** One late source in the inbox (P4.5). Opt-in so tests that count inbox rows stay as they are. */
  seedFreshnessLate() {
    this.inbox = [...this.inbox, { kind: "freshness_late", title: "raw.shop.orders is 7 h late", status: "error", waiting_on: null, updated_at: "2026-12-08T07:50:00Z", href: `/explore/${WS}/dbt/catalog/${PROJECT}/${encodeURIComponent("source.shop.raw.orders")}?tab=freshness` }];
  }

  private planPullRefs(issueNumber: number) {
    const refs: Record<string, any>[] = [];
    for (const [cr, links] of this.planLinks) {
      if (!links.some((link) => link.issue?.number === issueNumber)) continue;
      const c = this.changeRequests.find((x) => x.number === cr);
      if (!c) continue;
      const state = c.status === "merged" ? "merged" : c.status === "closed" ? "closed" : c.draft ? "draft" : "open";
      refs.push({
        project: { id: PROJECT, name: this.project().name },
        number: c.number,
        title: c.title,
        state,
        delivery: null,
        reverted_by: null,
        from_description: !!links.find((link) => link.issue?.number === issueNumber)?.from_description,
        href: `/pipelines/${WS}/changes/${PROJECT}/${c.number}`,
      });
    }
    return refs;
  }

  private planIssueDetail(n: number) {
    const base = this.planIssues.find((i) => i.number === n);
    if (!base) return null;
    const pull_requests = this.planPullRefs(n);
    return {
      description: "",
      text_version: 1,
      parent: null,
      children: [],
      branches: [],
      mentions: [],
      viewer: { can_edit: true, can_delete: true, can_link: this.planCanLink, can_create_branch: false, branch_projects: null, branch_name: null },
      ...base,
      pull_requests,
      pull_requests_count: pull_requests.length,
    };
  }

  /** `/api/ws/{ws}/dbt/plan/...` routes the planning screens read; `null` for anything else. */
  private plan(method: string, path: string, query: URLSearchParams, b: Record<string, any>): Reply | null {
    const base = `/api/ws/${WS}/dbt/plan`;
    if (!path.startsWith(base)) return null;
    const rel = path.slice(base.length);
    const need = (perm: string): Reply | null =>
      this.permissions.includes(perm) ? null : err(403, "forbidden", `You need the ${perm} permission.`);
    if (rel === "/issues" && method === "GET") {
      const denied = need("dbt:plan:read");
      if (denied) return denied;
      const q = (query.get("q") ?? "").toLowerCase().trim();
      const words = q.split(/\s+/).filter((w) => w && !w.includes(":"));
      const items = this.planIssues
        .filter((i) => words.every((w) => `${i.key} ${i.title}`.toLowerCase().includes(w)))
        .map((i) => ({ ...i, pull_requests: this.planPullRefs(i.number), pull_requests_count: this.planPullRefs(i.number).length }));
      return { status: 200, body: { items, next_cursor: null, open: items.length, closed: 0 } };
    }
    const one = /^\/issues\/(\d+)$/.exec(rel);
    if (one && method === "GET") {
      const denied = need("dbt:plan:read");
      if (denied) return denied;
      const detail = this.planIssueDetail(Number(one[1]));
      return detail ? { status: 200, body: detail } : err(404, "not_found", "issue not found");
    }
    const link = /^\/issues\/(\d+)\/pull-requests\/([^/]+)\/(\d+)$/.exec(rel);
    if (link) {
      const denied = need("dbt:plan:read") ?? need("dbt:plan:write") ?? need("dbt:cr:read");
      if (denied) return denied;
      const n = Number(link[1]);
      const cr = Number(link[3]);
      const issue = this.planIssues.find((i) => i.number === n);
      const c = this.changeRequests.find((x) => x.number === cr);
      if (!issue || !c) return err(404, "not_found", "not found");
      if (method === "PUT") {
        const links = this.planLinks.get(cr) ?? [];
        if (!links.some((item) => item.issue?.number === n)) {
          links.push({
            issue: { number: issue.number, key: issue.key, title: issue.title, state: issue.state, close_reason: issue.close_reason },
            from_description: false,
          });
          this.planLinks.set(cr, links);
        }
        return { status: 200, body: this.planIssueDetail(n) };
      }
      if (method === "DELETE") {
        const links = this.planLinks.get(cr) ?? [];
        const existing = links.find((item) => item.issue?.number === n);
        if (existing?.from_description) {
          return err(409, "plan_link_from_description", "This link comes from the description. Edit it to remove the link.");
        }
        const rest = links.filter((item) => item.issue?.number !== n);
        if (rest.length === 0) this.planLinks.delete(cr);
        else this.planLinks.set(cr, rest);
        return { status: 204 };
      }
    }
    void b;
    return null;
  }

  /** The P4.2 routes: Git host, change requests, ci runs, plan and preview. `null` when `rel` is none of them. */
  private cr(method: string, rel: string, query: URLSearchParams, b: Record<string, any>): Reply | null {
    const need = (perm: string): Reply | null =>
      this.permissions.includes(perm) ? null : err(403, "forbidden", `You need the ${perm} permission.`);
    const notConnected = () => err(409, "git_host_not_connected", "This project has no Git host connected.");

    if (rel === "/git-host" || rel === "/git-host/webhook-secret") {
      if (method === "GET" && rel === "/git-host") return need("dbt:manage") ?? (this.gitHost ? { status: 200, body: this.gitHost } : notConnected());
      const denied = need("dbt:manage");
      if (denied) return denied;
      if (rel === "/git-host" && method === "PUT") {
        if (!this.gitSecrets.some((x) => x.id === b.token_secret_id)) return err(404, "not_found", "No such secret.");
        this.gitHost = { kind: "github", api_base_url: b.api_base_url ?? null, repo: "acme/shop", status_publish: "unknown", token_check: { ok: true, scopes: ["repo:status"], checked_at: "2026-12-08T08:00:00Z" }, webhook: { configured: false, url: `https://egret.example.com/api/ws/${WS}/dbt/projects/${PROJECT}/git-host/webhook`, last_delivery_at: null, last_delivery_status: null }, ...(this.gitHost ?? {}), token_secret_id: b.token_secret_id };
        return { status: 200, body: this.gitHost };
      }
      if (rel === "/git-host" && method === "DELETE") {
        this.gitHost = null;
        return { status: 204 };
      }
      if (rel === "/git-host/webhook-secret" && method === "POST") {
        if (!this.gitHost) return notConnected();
        this.lastWebhookSecret = `whsec_${(this.nextId++).toString(16).padStart(8, "0")}c0ffee5eed`;
        this.gitHost = { ...this.gitHost, webhook: { ...this.gitHost.webhook, configured: true } };
        return { status: 200, body: { webhook_url: this.gitHost.webhook.url, secret: this.lastWebhookSecret } };
      }
      return null;
    }
    if (!rel.startsWith("/change-requests")) return null;
    const denied = need("dbt:cr:read");
    if (denied) return denied;
    if (!this.gitHost) return notConnected();
    const crPerm = (): Reply | null => need("dbt:cr:create");

    if (rel === "/change-requests" && method === "GET") {
      const status = query.get("status");
      const branch = query.get("branch");
      const mine = query.get("mine") === "true";
      const items = this.changeRequests
        .filter((c) => (!status || c.status === status) && (!branch || c.head_branch === branch) && (!mine || c.author.user?.id === this.userId))
        .map((c) => this.crDto(c));
      return { status: 200, body: { items, next_cursor: null } };
    }
    if (rel === "/change-requests" && method === "POST") {
      const d = crPerm();
      if (d) return d;
      if (!String(b.title ?? "").trim()) return err(400, "invalid_request", "title is required");
      const base = String(b.base ?? this.defaultBranch);
      if (b.branch === base) return err(422, "base_equals_head", "The branch is the base branch.");
      if (!this.remoteBranches.has(String(b.branch))) return err(422, "branch_not_on_remote", "The branch is not on the Git host. Push it first.");
      if (this.changeRequests.some((c) => c.head_branch === b.branch && c.status === "open")) return err(409, "change_request_exists", "This branch already has an open pull request.");
      const n = Math.max(0, ...this.changeRequests.map((c) => c.number)) + 1;
      const created = { id: `cr${n}`, number: n, title: b.title, description: b.description ?? null, status: "open", draft: !!b.draft, head_branch: b.branch, base_branch: base, head_sha: "c0ffee0123456789abcdef0123456789abcdef01", host: { kind: "github", url: `https://github.com/acme/shop/pull/${n}`, mergeable: true }, author: { user: { id: this.userId, display_name: "You" }, host_login: "you" }, created_at: "2026-12-08T08:00:00Z", updated_at: "2026-12-08T08:00:00Z", ci: { state: "queued", run_id: `run${n}a`, head_sha: null, finished_at: null }, schema: { name: null, state: "none" }, sync: { state: "ok", last_synced_at: "2026-12-08T08:00:00Z" } };
      this.changeRequests.unshift(created);
      this.crEvents.set(n, [{ id: `n${n}`, kind: "opened", at: created.created_at, data: {}, actor: created.author.user }]);
      this.ciRuns.unshift({ id: `run${n}a`, change_request: n, head_sha: created.head_sha, base_sha: null, trigger: "manual", status: "queued", queued_at: created.created_at, started_at: null, finished_at: null, schema: `ci_cr${n}`, baseline: null, status_publish: "unknown", error: null, checks: [] });
      return { status: 201, body: this.crDto(created) };
    }
    const m = /^\/change-requests\/(\d+)(?:\/(.+))?$/.exec(rel);
    if (!m) return null;
    const n = Number(m[1]);
    const c = this.changeRequests.find((x) => x.number === n);
    if (!c) return err(404, "change_request_not_found", "pull request not found");
    const sub = m[2] ?? "";
    if (sub === "issues" && method === "GET") {
      const d = need("dbt:plan:read");
      if (d) return d;
      return { status: 200, body: { items: this.planLinks.get(n) ?? [], can_edit: this.permissions.includes("dbt:plan:write") } };
    }
    if (sub === "" && method === "GET") return { status: 200, body: { ...this.crDto(c), timeline: this.crPage(n, null) } };
    if (sub === "" && method === "PATCH") {
      const d = crPerm();
      if (d) return d;
      if (this.crEditReply) return this.crEditReply;
      const { expected_title, expected_description, ...change } = b as Record<string, any>;
      if ((expected_title != null && expected_title !== c.title) || (expected_description != null && expected_description !== (c.description ?? "")))
        return { status: 409, body: { error: "the pull request title or description changed since you opened it", code: "change_request_text_stale", details: { title: c.title, description: c.description ?? "" } } };
      Object.assign(c, Object.fromEntries(Object.entries(change).filter(([, v]) => v !== undefined && v !== null)));
      return { status: 200, body: this.crDto(c) };
    }
    if (sub === "timeline" && method === "GET") return { status: 200, body: this.crPage(n, query.get("cursor")) };
    const conversation = this.crConversation(method, n, sub, b as Record<string, any>);
    if (conversation) return conversation;
    if (sub === "close" || sub === "reopen" || sub === "sync") {
      const d = crPerm();
      if (d) return d;
      if (c.status === "merged") return err(409, "change_request_merged", "The pull request is merged.");
      if (sub === "close") Object.assign(c, { status: "closed", closed_at: "2026-12-08T08:05:00Z" });
      if (sub === "reopen") Object.assign(c, { status: "open", closed_at: null });
      return { status: 200, body: this.crDto(c) };
    }
    if (sub === "plan" && method === "GET") {
      const plan = this.plans.get(n);
      return plan ? { status: 200, body: plan } : err(404, "plan_not_ready", "The plan is not ready: CI has not parsed this commit yet.");
    }
    if (sub === "preview" && method === "POST") {
      if (!this.previewEnabled) return { status: 404, body: { error: "preview not found" } };
      const d = need("dbt:ci:preview");
      if (d) return d;
      const pb = b as Record<string, any>;
      if (pb.limit != null && !(Number.isInteger(pb.limit) && pb.limit >= 1 && pb.limit <= 100)) return { status: 400, body: { error: "invalid input: limit must be between 1 and 100" } };
      if (this.previewFailure) return err(this.previewFailure.status, this.previewFailure.code, this.previewFailure.message);
      if (!this.ciRuns.some((r) => r.change_request === n && r.status === "passed")) return err(409, "ci_not_ready", "CI has not passed yet.");
      if (!(this.plans.get(n)?.models ?? []).some((m: any) => m.name === pb.model && m.rebuild)) return err(404, "model_not_built", "The model was not built by this CI run.");
      const cols: { name: string; type: string; masked?: boolean }[] = [{ name: "order_day", type: "date" }, { name: "orders", type: "bigint" }, { name: "revenue", type: "decimal" }].map((col) => (this.previewMasked.includes(col.name) ? { ...col, masked: true } : col));
      const rows = [["2026-12-06", 118, "10432.50"], ["2026-12-07", 131, "11980.00"], ["2026-12-08", 64, "5120.75"]].map((r) => r.map((v, i) => (cols[i].masked ? null : v)));
      return { status: 200, body: { columns: cols, rows, truncated: false, schema: c.schema?.name ?? `ci_cr${n}`, ci_run_id: c.ci.run_id } };
    }
    if (sub === "data-diff" && method === "GET") {
      const d = need("dbt:cr:read");
      if (d) return d;
      const run = this.ciRuns.find((r) => r.change_request === n && r.checks.some((k: any) => k.name === "data-diff"));
      if (!run) return err(404, "data_diff_not_found", "This CI run has no data diff.");
      return { status: 200, body: this.dataDiffBody(run) };
    }
    if (sub === "ci-runs" && method === "GET") return { status: 200, body: { items: this.ciRuns.filter((r) => r.change_request === n), next_cursor: null } };
    if (sub === "ci-runs" && method === "POST") {
      const d = need("dbt:ci:run");
      if (d) return d;
      if (!this.ciSettings.environment_id) return err(409, "ci_not_configured", "CI has no environment to run in.");
      if (c.status !== "open") return err(409, "change_request_merged", "Only an open pull request can run CI.");
      if (this.ciRuns.some((r) => r.change_request === n && (r.status === "queued" || r.status === "running"))) return err(409, "ci_in_progress", "A CI run is already in progress.");
      const run = { id: `run${n}${this.nextId++}`, change_request: n, head_sha: c.head_sha, base_sha: null, trigger: "manual", status: "queued", queued_at: "2026-12-08T08:10:00Z", started_at: null, finished_at: null, schema: `ci_cr${n}`, baseline: null, status_publish: "unknown", error: null, checks: [] };
      this.ciRuns.unshift(run);
      c.ci = { state: "queued", run_id: run.id, head_sha: c.head_sha, finished_at: null };
      return { status: 202, body: run };
    }
    const rm = /^ci-runs\/([^/]+)(?:\/(cancel)|\/checks\/([^/]+)\/log)?$/.exec(sub);
    if (rm) {
      const run = this.ciRuns.find((r) => r.id === rm[1] && r.change_request === n);
      if (!run) return err(404, "not_found", "CI run not found");
      if (rm[2]) {
        const d = need("dbt:ci:run");
        if (d) return d;
        run.status = "cancelled";
        c.ci = { ...c.ci, state: "cancelled" };
        return { status: 200, body: run };
      }
      if (rm[3]) {
        const text = this.checkLogs.get(`${run.id}/${rm[3]}`);
        return text === undefined ? err(404, "not_found", "no log for this check") : { status: 200, body: text, text };
      }
      return { status: 200, body: run };
    }
    return null;
  }

  /**
   * Adds a `data-diff` check to the latest CI run of CR 12: `off`, `ok` (three models: keys, masked column, row filter),
   * `errored`, or `rich` (six models with removed rows, a dropped column and a type change; also puts a summary on the plan).
   */
  seedDataDiff(mode: "off" | "ok" | "errored" | "rich" | "masked" = "ok") {
    const run = this.ciRuns.find((r) => r.change_request === 12)!;
    const summary = { off: "data diff is off (checks.data_diff.enabled)", ok: "3 compared, 2 changed, 1 skipped", rich: "6 models compared, 2 changed, 1 skipped", errored: "the engine cannot be read from CI", masked: "0 compared, 0 changed, 1 skipped" }[mode];
    const status = mode === "off" ? "skipped" : mode === "errored" ? "errored" : "passed";
    run.checks.push({ name: "data-diff", status, started_at: "2026-12-08T07:38:00Z", finished_at: "2026-12-08T07:39:00Z", summary, log_url: null, counts: null });
    this.dataDiffMode = mode;
    const plan = this.plans.get(12);
    if (mode === "rich" && plan) plan.data_diff_summary = { ci_run_id: run.id, status: "passed", compared: 6, changed: 2, skipped: 1 };
  }

  dataDiffMode: "off" | "ok" | "errored" | "rich" | "masked" = "off";

  /** The big data diff of CR 12: six models of every kind, with removed rows, a dropped column and a type change. */
  private richDataDiff(run: any) {
    const rows = (before: number | null, after: number | null) => ({ before, after });
    const m = (o: Record<string, any>) => ({ skip_reason: null, primary_key: ["order_id"], keys: null, columns_added: [], columns_removed: [], type_changes: [], columns: [], warnings: [], filter: null, elapsed_ms: 900, ...o });
    return {
      ci_run_id: run.id, head_sha: run.head_sha, status: "passed", baseline: { release_id: "rel1", release_label: "r1" }, compared: 6, changed: 2, skipped: 1,
      models: [
        m({ unique_id: "model.shop.stg_orders", name: "stg_orders", result: "changed", rows: rows(1204331, 1204390), keys: { added: 61, removed: 2, changed: 340, unchanged: 1203928, duplicate_after: 0 }, columns_removed: ["customer_id"], type_changes: [{ column: "amount", before: "INT", after: "DECIMAL(18,2)" }], columns: [{ name: "status", changed_rows: 340, changed_pct: 0.03, masked: false }, { name: "event_bitmap", changed_rows: null, changed_pct: null, masked: false }, { name: "email", changed_rows: null, changed_pct: null, masked: true }], warnings: ["rows_removed", "column_removed", "type_changed"] }),
        m({ unique_id: "model.shop.revenue", name: "revenue", result: "changed", rows: rows(900, 900), keys: { added: 0, removed: 0, changed: 12, unchanged: 888, duplicate_after: 3 }, columns: [{ name: "total", changed_rows: 12, changed_pct: 1.33, masked: false }], warnings: ["duplicate_keys"] }),
        m({ unique_id: "model.shop.orders_weekly", name: "orders_weekly", result: "unchanged", rows: rows(52, 52), keys: { added: 0, removed: 0, changed: 0, unchanged: 52, duplicate_after: 0 } }),
        m({ unique_id: "model.shop.orders_daily", name: "orders_daily", result: "skipped", skip_reason: "new_model", rows: rows(null, 410), primary_key: null }),
      ],
    };
  }

  private dataDiffBody(run: any) {
    const base = { ci_run_id: run.id, head_sha: run.head_sha, baseline: { release_id: "rel1", release_label: "r1" } };
    if (this.dataDiffMode === "rich") return this.richDataDiff(run);
    if (this.dataDiffMode === "masked") {
      const masked = { unique_id: "model.shop.customers_pii", name: "customers_pii", result: "skipped", skip_reason: "masked", primary_key: null, keys: null, columns_added: [], columns_removed: [], type_changes: [], columns: [], warnings: [], filter: null, elapsed_ms: 80, rows: { before: null, after: null } };
      return { ...base, status: "passed", compared: 0, changed: 0, skipped: 1, models: [masked] };
    }
    if (this.dataDiffMode !== "ok") return { ...base, status: this.dataDiffMode === "off" ? "skipped" : "errored", baseline: null, compared: 0, changed: 0, skipped: 0, models: [] };
    const model = (o: Record<string, any>) => ({ skip_reason: null, primary_key: null, keys: null, columns_added: [], columns_removed: [], type_changes: [], columns: [], warnings: [], filter: null, elapsed_ms: 120, ...o });
    return {
      ...base,
      status: "passed",
      compared: 3,
      changed: 2,
      skipped: 1,
      models: [
        model({
          unique_id: "model.shop.orders_daily",
          name: "orders_daily",
          result: "changed",
          rows: { before: 1000, after: 1042 },
          primary_key: ["order_day"],
          keys: { added: 45, removed: 3, changed: 12, unchanged: 940, duplicate_after: 0 },
          columns: [
            { name: "revenue", changed_rows: 12, changed_pct: 1.2, masked: false },
            { name: "email", changed_rows: null, changed_pct: null, masked: true },
          ],
        }),
        model({
          unique_id: "model.shop.customers",
          name: "customers",
          result: "changed",
          rows: { before: 500, after: 520 },
          filter: "region = 'EU'",
          columns: [{ name: "email", changed_rows: null, changed_pct: null, masked: true }],
          warnings: ["filtered"],
        }),
        model({ unique_id: "model.shop.stg_orders", name: "stg_orders", result: "skipped", skip_reason: "view", rows: { before: null, after: null } }),
      ],
    };
  }

  /** The P3 routes: environments, jobs, validate-schedule. `null` when `rel` is none of them. */
  private deploy(method: string, rel: string, query: URLSearchParams, b: Record<string, any>): Reply | null {
    const need = (perm: string): Reply | null =>
      this.permissions.includes(perm) ? null : err(403, "forbidden", `You need the ${perm} permission.`);
    const now = "2026-12-06T08:00:00Z";
    if (rel === "/ci-settings") {
      if (method === "GET") {
        const d = need("dbt:cr:read");
        if (d) return d;
        return { status: 200, body: this.ciSettings };
      }
      const d = need("dbt:policy:manage");
      if (d) return d;
      const owned = (id: unknown) => id == null || this.environments.some((e) => e.id === id);
      if (!owned(b.environment_id) || !owned(b.defer_environment_id)) return err(400, "validation", "the environment does not belong to this project");
      if (!Number.isInteger(b.max_concurrent) || b.max_concurrent < 1 || b.max_concurrent > 10) return err(400, "validation", "max_concurrent must be between 1 and 10");
      if (!Number.isInteger(b.stale_days) || b.stale_days < 1 || b.stale_days > 365) return err(400, "validation", "stale_days must be between 1 and 365");
      this.ciSettings = { ...b };
      return { status: 200, body: this.ciSettings };
    }
    const em = /^\/environments(?:\/([^/]+))?$/.exec(rel);
    if (em) {
      const id = em[1];
      if (method === "GET") {
        const d = need("dbt:environment:read");
        if (d) return d;
        const withP4 = (e: Record<string, any>) => ({ release_id: null, promotion_policy: DEFAULT_POLICY, wap: { enabled: false, adopted: false }, ...e });
        if (!id) return { status: 200, body: this.environments.map((e) => withP4({ ...e, job_count: this.jobs.filter((j) => j.environment_id === e.id).length })) };
        const e = this.environments.find((x) => x.id === id);
        return e ? { status: 200, body: withP4(e) } : err(404, "not_found", "environment not found");
      }
      const d = need("dbt:environment:manage");
      if (d) return d;
      if (b.run_as !== undefined && b.run_as !== null) {
        const r = need("dbt:environment:set_run_as");
        if (r) return r;
      }
      const bound = Object.entries((b.secret_env ?? {}) as Record<string, string>);
      if (bound.length) {
        if (this.bindForbidden) return err(403, "secret_bind_forbidden", "forbidden");
        const missing = bound.filter(([, n]) => !this.workspaceSecrets.includes(n)).map(([k]) => k);
        if (missing.length) return { status: 422, body: { error: "a workspace secret named in secret_env does not exist", code: "secret_not_found", details: { variables: missing } } };
      }
      for (const k of Object.keys(b.env_vars ?? {})) {
        if (/_(TOKEN|SECRET|PASSWORD)$/i.test(k) || /^EGRET_/i.test(k)) return err(400, "invalid_input", `environment variable ${k} looks like a secret`);
      }
      if (method === "POST" && !id) {
        if (b.deployment_type === "production" && this.environments.some((e) => e.deployment_type === "production")) {
          return err(409, "production_environment_exists", "the project already has a production environment");
        }
        const env = {
          id: `env${this.nextId++}`,
          project_id: PROJECT,
          name: b.name,
          kind: "deployment",
          deployment_type: b.deployment_type,
          git_ref: b.git_ref ?? null,
          target_catalog: b.target_catalog,
          target_schema: b.target_schema,
          dbt_version: b.dbt_version ?? "1.9.4",
          env_vars: b.env_vars ?? {},
          secret_env: b.secret_env ?? {},
          run_as: b.run_as ?? { principal: `svc_dbt_acme_${b.name}` },
          job_count: 0,
          state: null,
          created_by: this.userId,
          created_at: now,
          updated_at: now,
        };
        this.environments.push(env);
        return { status: 201, body: env };
      }
      const i = this.environments.findIndex((x) => x.id === id);
      if (i < 0) return err(404, "not_found", "environment not found");
      if (method === "PATCH") {
        const cur = this.environments[i];
        const next: Record<string, any> = { ...cur };
        for (const k of ["name", "deployment_type", "target_catalog", "target_schema", "dbt_version", "env_vars", "secret_env", "run_as", "git_ref"]) {
          if (b[k] !== undefined && b[k] !== null) next[k] = b[k];
        }
        if (typeof b.engine_runtime === "boolean") next.engine_runtime = b.engine_runtime;
        if (b.clear_git_ref) next.git_ref = null;
        if (next.deployment_type === "production" && this.environments.some((e, j) => j !== i && e.deployment_type === "production")) {
          return err(409, "production_environment_exists", "the project already has a production environment");
        }
        this.environments[i] = next;
        return { status: 200, body: next };
      }
      if (method === "DELETE") {
        if (this.jobs.some((j) => j.environment_id === id || (j.defer_to?.kind === "environment" && j.defer_to.id === id))) {
          return err(409, "environment_has_jobs", "jobs still run in or defer to the environment");
        }
        this.environments.splice(i, 1);
        return { status: 204 };
      }
    }
    if (rel === "/jobs/validate-schedule" && method === "POST") {
      const d = need("dbt:job:read");
      if (d) return d;
      const every5 = /^\*\/([1-4]) |^\* /.test(String(b.cron));
      if (every5) {
        return { status: 200, body: { valid: false, error: "A schedule that starts a job more often than every 5 minutes is not valid.", next_fire_times: [] } };
      }
      return {
        status: 200,
        body: { valid: true, error: null, next_fire_times: [1, 2, 3, 4, 5].map((n) => `2026-12-${String(6 + n).padStart(2, "0")}T06:00:00Z`) },
      };
    }
    const jm = /^\/jobs(?:\/([^/]+))?$/.exec(rel);
    if (jm) {
      const id = jm[1];
      if (method === "GET") {
        const d = need("dbt:job:read");
        if (d) return d;
        if (!id) {
          const only = query.get("environment");
          return { status: 200, body: this.jobs.filter((j) => !only || j.environment_id === only) };
        }
        const j = this.jobs.find((x) => x.id === id);
        return j ? { status: 200, body: j } : err(404, "not_found", "job not found");
      }
      const d = need("dbt:job:manage");
      if (d) return d;
      const buildsModels = (steps: unknown) =>
        Array.isArray(steps) && steps.some((s) => /^(build|run|seed|snapshot)(\s|$)/.test(String(s).trim()));
      const wapStopsJob = (envId: string, enabled: boolean, steps: unknown) =>
        enabled && buildsModels(steps) && !!this.environments.find((e) => e.id === envId)?.wap?.enabled;
      const WAP_SENTENCE =
        "This environment audits dbt data before publishing it, so a run that builds models is stopped here; use Run the current release again or its schedule to refresh its data.";
      if (method === "POST" && !id) {
        if (!this.environments.some((e) => e.id === b.environment_id)) return err(404, "not_found", "environment not found");
        if (wapStopsJob(b.environment_id, b.enabled ?? true, b.steps)) return err(409, "wap_build_refused", WAP_SENTENCE);
        const job = {
          id: `job${this.nextId++}`,
          project_id: PROJECT,
          environment_id: b.environment_id,
          name: b.name,
          enabled: b.enabled ?? true,
          steps: b.steps,
          generate_docs: b.generate_docs ?? false,
          defer_to: b.defer_to ?? null,
          timeout_s: b.timeout_s ?? 3600,
          schedule: b.schedule ?? null,
          api_trigger: b.api_trigger ?? false,
          on_overlap: b.on_overlap ?? "skip",
          notifications: b.notifications ?? {},
          last_run: null,
          next_run_at: null,
          created_by: this.userId,
          created_at: now,
          updated_at: now,
        };
        this.jobs.push(job);
        return { status: 201, body: job };
      }
      const i = this.jobs.findIndex((x) => x.id === id);
      if (i < 0) return err(404, "not_found", "job not found");
      if (method === "PATCH") {
        const next: Record<string, any> = { ...this.jobs[i] };
        for (const k of ["name", "environment_id", "enabled", "steps", "generate_docs", "defer_to", "timeout_s", "schedule", "api_trigger", "on_overlap", "notifications"]) {
          if (b[k] !== undefined && b[k] !== null) next[k] = b[k];
        }
        if (b.clear_defer_to) next.defer_to = null;
        if (b.clear_schedule) next.schedule = null;
        const prev = this.jobs[i];
        if (
          wapStopsJob(next.environment_id, next.enabled, next.steps) &&
          (!prev.enabled || prev.environment_id !== next.environment_id || !buildsModels(prev.steps))
        ) {
          return err(409, "wap_build_refused", WAP_SENTENCE);
        }
        this.jobs[i] = next;
        return { status: 200, body: next };
      }
      if (method === "DELETE") {
        if (this.jobs.some((j) => j.defer_to?.kind === "job" && j.defer_to.id === id)) {
          return err(409, "job_is_deferred_to", "another job defers to this job");
        }
        this.jobs.splice(i, 1);
        return { status: 204 };
      }
    }
    if (/^\/jobs\/[^/]+\/runs$/.test(rel) && method === "GET") return { status: 200, body: { items: [], next_cursor: null } };

    const run = /^\/jobs\/([^/]+)\/run$/.exec(rel);
    if (run && method === "POST") {
      const d = need("dbt:job:run");
      if (d) return d;
      const job = this.jobs.find((x) => x.id === run[1]);
      if (!job) return err(404, "not_found", "job not found");
      if (job.on_overlap === "skip" && this.runs.some((r) => r.job_id === job.id && (r.status === "queued" || r.status === "running"))) {
        return err(409, "job_overlap_skipped", "the job already has an active run");
      }
      const created = {
        id: `run${this.nextId++}`,
        job_id: job.id,
        environment_id: job.environment_id,
        status: "queued",
        git_sha: null,
        triggered_by: { kind: "user", user: this.userId },
        queued_at: now,
        started_at: null,
        finished_at: null,
        error: null,
        overlap_skipped: false,
        steps: (job.steps as string[]).map((command, index) => ({ index, command, status: "queued", invocation_id: null })),
        artifacts: [],
      };
      this.runs.unshift(created);
      return { status: 202, body: created };
    }
    if (rel === "/runs" && method === "GET") {
      const d = need("dbt:run:read");
      if (d) return d;
      const statuses = query.getAll("status");
      const rows = this.runs.filter(
        (r) =>
          (!query.get("job") || r.job_id === query.get("job")) &&
          (!query.get("environment") || r.environment_id === query.get("environment")) &&
          (!statuses.length || statuses.includes(r.status)),
      );
      const limit = Number(query.get("limit") ?? 25);
      const from = Number(query.get("cursor") ?? 0);
      const items = rows.slice(from, from + limit);
      return { status: 200, body: { items, next_cursor: from + limit < rows.length ? String(from + limit) : null } };
    }
    const rr = /^\/runs\/([^/]+)\/rerun$/.exec(rel);
    if (rr && method === "POST") {
      const d = need("pipeline:manage");
      if (d) return d;
      const r = this.runs.find((x) => x.id === rr[1]);
      if (!r) return err(404, "not_found", "run not found");
      const from = b?.from;
      if (this.engineRuntimeOff) return err(409, "engine_runtime_required", "Egret's pipeline engine is off for this environment");
      if (from === "failed" && this.retryUnavailable) return err(409, "retry_unavailable", "The run cannot continue from the failed model.");
      const created = { ...r, id: `${r.id}-again`, status: "queued", started_at: null, finished_at: null, failed: null, error: null, rerun: null, failing_since: null, models: null, retry_of: r.id, queued_at: now, steps: r.steps.map((st: Record<string, unknown>) => ({ ...st, status: "queued" })) };
      this.runs.unshift(created);
      return { status: 202, body: created };
    }
    const rm = /^\/runs\/([^/]+)(?:\/(cancel)|\/steps\/(\d+)\/logs|\/artifacts\/([^/]+))?$/.exec(rel);
    if (rm) {
      const d = need(rm[2] ? "dbt:job:run" : "dbt:run:read");
      if (d) return d;
      const r = this.runs.find((x) => x.id === rm[1]);
      if (!r) return err(404, "not_found", "run not found");
      if (rm[2]) {
        if (method !== "POST") return null;
        if (!["queued", "running"].includes(r.status)) return err(409, "conflict", "the run has already finished");
        r.status = "cancelled";
        r.finished_at = now;
        for (const st of r.steps) if (st.status === "queued" || st.status === "running") st.status = "cancelled";
        return { status: 200, body: r };
      }
      if (rm[3] !== undefined) {
        const key = `${r.id}/${rm[3]}`;
        const lines = this.runLogs.get(key) ?? ["Running with dbt=1.9", "Found 3 models", "Done. PASS=3 WARN=0 ERROR=0"];
        const after = Number(query.get("after") ?? 0);
        return {
          status: 200,
          text: lines
            .map((message, i) => ({ seq: i + 1, ts: "2026-12-06T08:00:0" + i + "Z", level: "info", message }))
            .filter((l) => l.seq > after)
            .map((l) => `data: ${JSON.stringify(l)}\n\n`)
            .join(""),
        };
      }
      if (rm[4] !== undefined) {
        return r.artifacts.some((a: { name: string }) => a.name === rm[4])
          ? { status: 200, text: JSON.stringify(this.artifactBodies[rm[4]!] ?? { artifact: rm[4] }) }
          : err(404, "not_found", "artifact not found");
      }
      return { status: 200, body: r };
    }
    return null;
  }

  handle(method: string, url: string, body?: unknown): Reply {
    const [path, qs] = url.split("?");
    const query = new URLSearchParams(qs ?? "");
    this.calls.push({ method, path, body, query });
    const key = `${method} ${path.replace(BASE, "")}`;
    const always = this.failAlways.get(key);
    if (always) return always;
    const forced = this.failNext.get(key);
    if (forced) {
      this.failNext.delete(key);
      return forced;
    }
    const b = (body ?? {}) as Record<string, any>;
    if (path === "/api/me/workspaces") {
      return { status: 200, body: [{ id: "w1", slug: WS, name: "Acme", features: this.features, permissions: this.permissions }] };
    }
    if (path === "/api/auth/me") {
      return { status: 200, body: { user_id: this.userId, email: `${this.userId}@example.com`, platform_roles: this.platformRoles, permissions: this.platformPermissions } };
    }
    if (path.endsWith("/perm/people") && method === "GET" && this.people) {
      const q = (query.get("q") ?? "").toLowerCase();
      const items = this.people.filter((p) => p.kind === query.get("kind") && `${p.label} ${p.detail ?? ""}`.toLowerCase().includes(q));
      return { status: 200, body: { items: items.slice(0, Number(query.get("limit") ?? 50)) } };
    }
    if (path === `/api/ws/${WS}/airflow` && method === "GET") return { status: 200, body: { enabled: this.airflowEnabled, instances: [] } };
    if (path === `/api/ws/${WS}/databases` && method === "GET") return { status: 200, body: this.connections };
    if (path === `/api/ws/${WS}/members` && method === "GET") return { status: 200, body: this.members };
    if (path === `/api/ws/${WS}/dbt/projects` && method === "GET") return { status: 200, body: [this.project(), ...this.moreProjects] };
    if (path === `/api/ws/${WS}/dbt/change-requests` && method === "GET") return this.pullRequests(query);
    if (path === `${BASE}/branches` && method === "GET") return this.branchList(query);
    if (path === `/api/ws/${WS}/dbt/projects` && method === "POST") {
      if (!this.permissions.includes("dbt:manage")) return err(403, "forbidden", "You need the dbt:manage permission.");
      return {
        status: 201,
        body: {
          ...this.project(),
          id: "p2",
          name: String(b.name ?? "new"),
          repo_url: String(b.repo_url ?? this.repoUrl),
          default_branch: String(b.default_branch ?? this.defaultBranch),
          subdirectory: String(b.subdirectory ?? ""),
          git_secret_id: b.git_secret_id ?? null,
          engine_database_id: String(b.engine_database_id ?? "db1"),
          dev_catalog: String(b.dev_catalog ?? "dev"),
        },
      };
    }
    if (path.startsWith(`/api/ws/${WS}/dbt/pools`)) {
      const pr = this.pools.handle(method, path.slice(`/api/ws/${WS}/dbt`.length), b, this.permissions);
      if (pr) return pr;
    }
    if (path === `/api/ws/${WS}/dbt/runs` && method === "GET") return this.wsRuns.list(query, this.permissions);
    if (path === "/api/control-plane/storage" && method === "GET") {
      if (this.storageConnections === null) return err(403, "forbidden", "You need the storage:read permission.");
      return {
        status: 200,
        body: this.storageConnections.map((name, i) => ({
          id: `stor${i}`, name, provider: "s3", region: "us-east-1", bucket: `bucket-${name}`, access_key: "AK", path_style: true, created_at: "2026-12-01T00:00:00Z",
        })),
      };
    }
    if (path === "/api/control-plane/secrets" && method === "GET") {
      return { status: 200, body: this.workspaceSecrets.map((name, i) => ({ id: `sec${i}`, name, description: null, created_at: "2026-12-01T00:00:00Z", used_by: 0, type: "generic", keys: ["value"] })) };
    }
    if (path === `/api/ws/${WS}/dbt/git-secrets` && method === "GET") {
      if (!this.permissions.includes("dbt:develop")) return err(403, "forbidden", "You need the dbt:develop permission.");
      return { status: 200, body: this.gitSecrets };
    }
    if (path === `/api/ws/${WS}/dbt/git-secrets` && method === "POST") {
      if (!this.permissions.includes("dbt:manage")) return err(403, "forbidden", "You need the dbt:manage permission.");
      if (this.bindForbidden) return err(403, "git_secret_bind_forbidden", "You cannot use workspace secrets.");
      const kind = b.kind;
      if (kind !== "token" && kind !== "deploy_key") return err(400, "bad_request", "kind must be token or deploy_key.");
      if (!String(b.name ?? "").trim() || !String(b.value ?? "")) return err(400, "bad_request", "name and value are required.");
      if (kind === "token" && !String(b.username ?? "").trim()) return err(400, "bad_request", "username is required for a token.");
      if (this.gitSecrets.some((x) => x.name === b.name)) return err(409, "secret_name_taken", "A secret with this name exists.");
      const created = { id: `sec${this.gitSecrets.length + 10}`, name: String(b.name), kind: kind as string };
      this.gitSecrets.push(created);
      return { status: 201, body: created };
    }
    const delSecret = method === "DELETE" ? path.match(new RegExp(`^/api/ws/${WS}/dbt/git-secrets/([^/]+)$`)) : null;
    if (delSecret) {
      if (!this.permissions.includes("dbt:manage")) return err(403, "forbidden", "You need the dbt:manage permission.");
      if (this.bindForbidden) return err(403, "git_secret_bind_forbidden", "You cannot use workspace secrets.");
      const id = delSecret[1];
      if (!this.gitSecrets.some((x) => x.id === id)) return err(404, "not_found", "No such git credential.");
      if (this.inUseSecrets.has(id)) return err(409, "secret_in_use", "Still attached to a project.");
      this.gitSecrets = this.gitSecrets.filter((x) => x.id !== id);
      return { status: 204 };
    }
    if (path === `/api/ws/${WS}/dbt/inbox` && method === "GET") {
      return this.permissions.includes("dbt:read") ? { status: 200, body: { items: this.inbox } } : err(403, "forbidden", "You need the dbt:read permission.");
    }
    // Alerts & Reports, only what the dbt screens touch: list by type, create.
    if (path === `/api/ws/${WS}/alerts`) {
      if (method === "GET") {
        const t = new URLSearchParams(query).get("type");
        return { status: 200, body: this.schedules.filter((x) => !t || x.type === t) };
      }
      if (method === "POST") {
        if (!this.permissions.includes("alert:manage")) return err(403, "forbidden", "You need the alert:manage permission.");
        if (this.alertCreateNotImplemented) return err(501, "not_implemented", "not implemented");
        if (this.alertCreateCoded) return err(this.alertCreateCoded.status, this.alertCreateCoded.code, this.alertCreateCoded.message);
        if (this.alertCreateError) return err(422, "schedule_invalid", this.alertCreateError);
        const created = { id: `sch${this.schedules.length + 1}`, active: true, last_state: null, can_manage: true, ...b };
        this.schedules.push(created);
        return { status: 201, body: this.alertCreateWarnings.length ? { ...created, warnings: this.alertCreateWarnings } : created };
      }
    }
    const obsWs = handleObsWorkspace(this, method, path, query);
    if (obsWs) return obsWs;
    if (path === `/api/ws/${WS}/dbt/designs` && method === "GET") {
      return { status: 200, body: { items: [], total: 0, next_cursor: null } };
    }
    const planReply = this.plan(method, path, query, b);
    if (planReply) return planReply;
    const rel = path.startsWith(BASE) ? path.slice(BASE.length) : null;
    if (rel === null) return { status: 404, body: { error: "not found" } };

    if (rel === "/external-assets" && method === "GET") {
      if (!this.permissions.includes("dbt:read")) return err(403, "forbidden", "You need the dbt:read permission.");
      return { status: 200, body: { items: this.externalAssets } };
    }
    const extHistory = /^\/environments\/([^/]+)\/assets\/([^/]+)\/partitions$/.exec(rel);
    if (extHistory && method === "GET") {
      if (!this.permissions.includes("dbt:read") || !this.permissions.includes("dbt:run:read")) {
        return err(403, "forbidden", "You need the dbt:run:read permission.");
      }
      const env = decodeURIComponent(extHistory[1]);
      const name = decodeURIComponent(extHistory[2]);
      return { status: 200, body: { items: this.externalAssetHistory.get(`${env}/${name}`) ?? [] } };
    }

    const obsReply = handleObservability(this, method, rel, query, b);
    if (obsReply) return obsReply;

    const rgReply = handleReviewGate(this, method, rel, query, b);
    if (rgReply) return rgReply;
    this.backfills.userId = this.userId;
    this.backfills.addRun = (r) => { this.runs.unshift(r as never); };
    const bf = this.backfills.handle(method, rel, query, b, this.permissions);
    if (bf) return bf;
    const pl = this.pipelines.handle(method, rel, query, b, this.permissions, (this.rg.policy?.effective as { run_operations?: string[] } | undefined)?.run_operations ?? []);
    if (pl) return pl;
    const deploy = this.deploy(method, rel, query, b);
    if (deploy) return deploy;
    const release = this.release(method, rel, query, b);
    if (release) return release;
    const cr = this.cr(method, rel, query, b);
    if (cr) return cr;

    if (rel === "/test-connection" && method === "POST") {
      const kind = this.engineKind ?? "trino";
      // The probe answers for the project's engine; an old server that carries no flags still reports the legacy field.
      const caps = this.caps() ?? capabilitiesFor(kind);
      return {
        status: 200,
        body: {
          git: { ok: true, error: null },
          remote_default_branch: null,
          engine: { ok: true, error: null },
          engine_kind: kind,
          adapter_ready: kind === "trino" || kind === "starrocks",
          ...(this.omitTestCapabilities || !caps ? {} : { capabilities: caps }),
          personal_schema_supported: !!caps?.personal_schema,
        },
      };
    }
    if (rel === "" && method === "GET") return { status: 200, body: this.project() };
    if (rel === "" && method === "PATCH") {
      const remote = (u: string) => { const x = new URL(u); return `${x.protocol}//${x.host}`; };
      const attaches = !!b.git_secret_id && b.git_secret_id !== this.attachedSecret;
      const movesHost = !!this.attachedSecret && typeof b.repo_url === "string" && remote(b.repo_url) !== remote(this.repoUrl);
      if (!this.bindRight && (attaches || movesHost)) {
        // Like the real API: the message stays "forbidden", `code` says which rule refused.
        const body = { error: "forbidden", ...(this.bindCode ? { code: attaches ? "git_secret_bind_forbidden" : "git_host_change_requires_bind" } : {}) };
        return { status: 403, body };
      }
      if (typeof b.repo_url === "string") this.repoUrl = b.repo_url;
      if ("git_secret_id" in b) this.attachedSecret = b.git_secret_id ?? null;
      return { status: 200, body: this.project() };
    }
    if (rel === "" && method === "DELETE") {
      if (!this.permissions.includes("dbt:manage")) return err(403, "forbidden", "You need the dbt:manage permission.");
      this.projectDeleted = true;
      return { status: 204 };
    }
    if (rel.startsWith("/session") && !this.permissions.includes("dbt:develop")) {
      return err(403, "forbidden", "You need the dbt:develop permission.");
    }

    if (rel === "/session") {
      if (method === "POST") {
        // A restarted session may come up on another branch with another tree: what the server's new session holds.
        if (this.afterRestart) {
          this.branch = this.afterRestart.branch;
          this.branches.add(this.branch);
          for (const [p2, c] of Object.entries(this.afterRestart.files ?? {})) this.files.set(p2, c);
          this.afterRestart = null;
        }
        return { status: 202, body: this.sessionDto("starting") };
      }
      if (method === "DELETE") return { status: 202, body: this.sessionDto("stopping") };
      const state = this.sessionStates.length ? this.sessionStates.shift()! : "ready";
      return { status: 200, body: this.sessionDto(state) };
    }
    if (this.sessionStates.length) return err(409, "session_not_ready", "The session is not ready.");

    if (rel === "/session/defer" && method === "POST") {
      if (b.environment == null) {
        this.deferred = null;
      } else {
        const env = this.environments.find((e) => e.id === b.environment);
        if (!env) return err(404, "not_found", "environment not found");
        if (!env.state) return err(409, "no_deferral_state", "the environment has no successful run yet");
        this.deferred = { environment: env.id, state_run_id: env.state.run_id, state_at: env.state.at };
      }
      return { status: 200, body: this.sessionDto("ready") };
    }
    if (rel === "/session/files" && method === "GET" && this.openFailure) {
      const f = this.openFailure;
      this.openFailed = `${f.code}: ${f.message}`;
      return err(f.status, f.code, f.message);
    }
    if (rel === "/session/files" && method === "GET") {
      const entries: unknown[] = [];
      const dirs = new Set<string>();
      for (const [p] of [...this.files].sort(([a], [b2]) => a.localeCompare(b2))) {
        const parts = p.split("/");
        for (let i = 1; i < parts.length; i++) dirs.add(parts.slice(0, i).join("/"));
      }
      for (const d of [...dirs].sort()) entries.push({ path: d, name: d.split("/").pop(), kind: "dir" });
      const flags = new Map(this.changes().map((c) => [c.path, c.status]));
      for (const [p, c] of [...this.files].sort(([a], [b2]) => a.localeCompare(b2))) {
        entries.push({ path: p, name: p.split("/").pop(), kind: "file", size: c.length, git_status: flags.get(p) ?? null });
      }
      return { status: 200, body: { path: "", entries } };
    }
    if (rel === "/session/file") {
      const p = query.get("path") ?? "";
      if (method === "GET") {
        const c = this.files.get(p);
        if (c === undefined) return err(404, "not_found", "No such file.");
        return { status: 200, body: { path: p, content: c, encoding: "utf8", size: c.length, sha256: sha(c) } };
      }
      if (method === "PUT") {
        const cur = this.files.get(p);
        if (cur !== undefined && b.base_sha256 && b.base_sha256 !== sha(cur)) {
          return err(409, "file_changed", "The file changed on disk since you opened it.");
        }
        this.files.set(p, String(b.content));
        return { status: 200, body: { path: p, sha256: sha(String(b.content)), size: String(b.content).length } };
      }
      if (method === "DELETE") {
        this.files.delete(p);
        return { status: 204 };
      }
    }
    if (rel === "/session/file/move" && method === "POST") {
      const c = this.files.get(b.from);
      if (c === undefined) return err(404, "not_found", "No such file.");
      if (this.files.has(b.to)) return err(409, "path_exists", "The target already exists.");
      this.files.delete(b.from);
      this.files.set(b.to, c);
      return { status: 204 };
    }

    if (rel === "/session/git/status") return { status: 200, body: this.statusDto() };
    if (rel === "/session/git/branches") {
      return {
        status: 200,
        body: { current: this.branch, branches: [...this.branches].map((n) => ({ name: n, remote: false, current: n === this.branch, sha: "abc1234" })) },
      };
    }
    if (rel === "/session/git/diff") {
      const p = query.get("path") ?? "";
      const ch = this.changes().find((c) => c.path === p);
      return { status: 200, body: { path: p, status: ch?.status ?? "M", old_text: this.committed.get(p) ?? null, new_text: this.files.get(p) ?? null } };
    }
    if (rel === "/session/git/commit") {
      if (this.branch === this.defaultBranch) {
        return err(422, "protected_branch", `${this.branch} is protected. Commit on a branch of your own.`);
      }
      this.committed = new Map(this.files);
      this.ahead += 1;
      return { status: 200, body: { status: this.statusDto(), sha: "def5678", message: b.message } };
    }
    if (rel === "/session/git/push") {
      if (this.pushError) return { status: 500, body: { error: this.pushError } };
      this.ahead = 0;
      this.remoteBranches.add(this.branch);
      return { status: 200, body: { status: this.statusDto() } };
    }
    if (rel === "/session/git/pull") return { status: 200, body: { status: this.statusDto() } };
    if (rel === "/session/git/branch") {
      this.branches.add(b.name);
      this.branch = b.name;
      return { status: 200, body: { status: this.statusDto() } };
    }
    if (rel === "/session/git/checkout") {
      this.branch = b.branch;
      return { status: 200, body: { status: this.statusDto() } };
    }
    if (rel === "/session/git/revert") {
      const only = b.paths as string[] | null;
      for (const c of this.changes()) {
        if (only && !only.includes(c.path)) continue;
        if (this.committed.has(c.path)) this.files.set(c.path, this.committed.get(c.path)!);
        else this.files.delete(c.path);
      }
      return { status: 200, body: { status: this.statusDto() } };
    }
    if (rel === "/session/git/prune") return { status: 200, body: { status: this.statusDto() } };

    // The real server (egret-dbt runs.rs) refuses a body with both `sql` and `path`, or neither.
    if ((rel === "/session/preview" || rel === "/session/compile") && method === "POST") {
      if ((b.sql != null) === (b.path != null)) return err(400, "invalid_request", "exactly one of sql or path is required");
      if (rel === "/session/preview" && b.selection != null && b.sql == null) return err(400, "invalid_request", "selection needs sql");
    }
    if (rel === "/session/preview" && method === "POST" && this.upstreamMissing) {
      const missing = this.upstreamMissing;
      return {
        status: 409,
        body: { error: `upstream models are not built in your personal schema: ${missing.join(", ")}. Press Build upstream.`, code: "upstream_not_built", details: { missing, build_select: missing.map((m) => `+${m}`).join(" ") } },
      };
    }
    if (rel === "/session/build-upstream" && method === "POST") {
      const models = Array.isArray(b.models) ? (b.models as string[]) : [];
      if (models.length === 0 || models.length > 50) return err(400, "invalid_request", "1 to 50 models");
      const inv: Inv = {
        id: `inv${this.nextId++}`,
        argv: ["dbt", "build", "--select", models.map((m) => `+${m}`).join(" "), ...(this.upstreamBuildFails ? ["fail"] : [])],
        kind: "command",
        status: "running",
        started_at: "2026-12-04T08:06:00Z",
        finished_at: null,
        polls: 0,
        deferred_to: null,
      };
      this.invocations.unshift(inv);
      if (!this.upstreamBuildFails) this.upstreamMissing = null;
      return { status: 202, body: this.invDto(inv) };
    }
    if (rel === "/session/preview" && method === "POST") {
      const limit = Math.min(Number(b.limit ?? 500), 10000);
      const rows = Array.from({ length: Math.min(limit, 8) }, (_, i) => [i + 1, `Customer ${i + 1}`, (i + 1) * 12.5]);
      return {
        status: 200,
        body: {
          columns: [{ name: "id", type: "bigint" }, { name: "name", type: "varchar" }, { name: "amount", type: "double" }],
          rows,
          row_count: rows.length,
          truncated: false,
          compiled_sql: String(b.selection || b.sql).replace(/\{\{.*?\}\}/g, "dev.shop.t"),
          elapsed_ms: 42,
        },
      };
    }
    if (rel === "/session/compile" && method === "POST") {
      return { status: 200, body: { compiled_sql: String(b.sql).replace(/\{\{\s*ref\('(\w+)'\)\s*\}\}/g, "dev.dbt_alice.$1").replace(/\{\{[^}]*\}\}/g, "") } };
    }
    if ((rel === "/session/lint" || rel === "/session/format") && method === "POST") {
      const mode = this.lintMode;
      if (mode === "501") return err(501, "not_implemented", "lint is not built yet");
      if (mode === "409") return err(409, "session_busy", "another command is running");
      if (mode === "400") return err(400, "invalid_sql", "Line 2: the SQL could not be parsed (unterminated string).");
      const text = String(b.sql ?? this.files.get(String(b.path)) ?? "");
      // sqlfluff in miniature: lower-case keywords (CP01) and trailing spaces (LT01).
      const tidy = (t: string) => t.replace(/[ \t]+$/gm, "").replace(/\b(select|from|where)\b/g, (m) => m.toUpperCase());
      if (rel === "/session/format") {
        const formatted = tidy(text);
        return { status: 200, body: { formatted, unchanged: formatted === text } };
      }
      const diagnostics: { rule: string; message: string; line: number; column: number; end_line?: number; end_column?: number }[] = [];
      text.split("\n").forEach((line, i) => {
        for (const m of line.matchAll(/\b(select|from|where)\b/g)) {
          diagnostics.push({ rule: "CP01", message: "Keywords must be consistently upper case.", line: i + 1, column: m.index! + 1, end_line: i + 1, end_column: m.index! + 1 + m[0].length });
        }
        const trail = /[ \t]+$/.exec(line);
        if (trail) diagnostics.push({ rule: "LT01", message: "Unnecessary trailing whitespace.", line: i + 1, column: trail.index + 1 });
      });
      return { status: 200, body: { diagnostics, fixed_sql: b.fix ? tidy(text) : null } };
    }
    if (rel === "/session/manifest/lineage") return { status: 200, body: this.lineage() };
    if (rel === "/session/manifest/index") return { status: 200, body: this.manifestIndex };

    if (rel === "/session/invocations" && method === "POST") {
      const sel = b.select ? ["--select", b.select] : [];
      const inv: Inv = {
        id: `inv${this.nextId++}`,
        argv: ["dbt", String(b.command).replace("_", " "), ...sel],
        kind: "command",
        status: "running",
        started_at: "2026-12-04T08:06:00Z",
        finished_at: null,
        polls: 0,
        deferred_to: this.deferred?.environment ?? null,
      };
      this.invocations.unshift(inv);
      return { status: 202, body: this.invDto(inv) };
    }
    if (rel === "/session/invocations" && method === "GET") {
      for (const i of this.invocations) i.polls += 1;
      return { status: 200, body: this.invocations.map((i) => this.invDto(i)) };
    }
    const m = /^\/session\/invocations\/([^/]+)(\/cancel|\/logs)?$/.exec(rel);
    if (m) {
      const inv = this.invocations.find((i) => i.id === m[1]);
      if (!inv) return err(404, "not_found", "No such invocation.");
      if (m[2] === "/cancel") {
        inv.polls = 99;
        inv.status = "cancelled";
        return { status: 202 };
      }
      if (m[2] === "/logs") {
        const lines = ["Running with dbt=1.9", "Found 3 models", "1 of 3 OK created view model dbt_alice.stg_orders", "Done. PASS=3 WARN=0 ERROR=0"];
        return { status: 200, text: lines.map((message, i) => `data: ${JSON.stringify({ seq: i + 1, ts: "2026-12-04T08:06:0" + i + "Z", level: "info", message })}\n\n`).join("") };
      }
      inv.polls += 1;
      return { status: 200, body: { ...this.invDto(inv), results: [] } };
    }

    return err(501, "not_implemented", `The fake dbt server does not handle ${key}.`);
  }

  /** Install into `fetch` (vitest). */
  installFetch(stub: (name: "fetch", value: unknown) => void): void {
    stub("fetch", async (input: string, init?: RequestInit) => {
      const method = (init?.method ?? "GET").toUpperCase();
      const body = typeof init?.body === "string" ? JSON.parse(init.body) : undefined;
      const r = this.handle(method, String(input), body);
      if (r.text !== undefined) return new Response(r.text, { status: r.status, headers: { "content-type": "text/event-stream" } });
      return new Response(r.body === undefined ? null : JSON.stringify(r.body), { status: r.status, headers: { "content-type": "application/json" } });
    });
  }
}
