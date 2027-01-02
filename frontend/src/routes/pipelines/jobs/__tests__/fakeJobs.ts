/**
 * An in-memory stand-in for the routes of section "API" of the A6 plan, for vitest and for
 * `tests/e2e/scheduled-jobs-mock.spec.ts`. It follows the contract's shapes, codes and sentences and a plain
 * version of the selection rules; it is not the server's parser and proves nothing about the server.
 */
import type { DbtJobIssue, DbtJobOptions, DbtJobPreview, DbtJobValues } from "../jobTypes";

export const WS = "sales";
export const PROJECT = "11111111-1111-4111-8111-111111111111";
export const OTHER_PROJECT = "22222222-2222-4222-8222-222222222222";

export interface Reply {
  status: number;
  body?: unknown;
}

export interface Call {
  method: string;
  path: string;
  query: URLSearchParams;
  body: unknown;
}

const err = (status: number, code: string, error: string, details: unknown = null): Reply => ({
  status,
  body: { error, code, details },
});

export const ME = { id: "u1", display_name: "Hoa Le" };
const PEOPLE = [ME, { id: "u2", display_name: "Minh Tran" }, { id: "u3", display_name: "Lan Pham" }];

export const MODELS = ["dim_products", "product_sales", "dim_customers", "fct_orders", "stg_orders"];

const NAME = /^[a-z][a-z0-9_]{0,59}$/;

export function defaultOptions(): DbtJobOptions {
  return {
    available: true,
    refusal: null,
    owner: ME.display_name,
    dags_folder: "dags",
    environments: [
      { id: "e1", name: "staging", deployment_type: "staging" },
      { id: "e2", name: "production", deployment_type: "production" },
    ],
    pull_requests: true,
    can_write_files: true,
    tell: { allowed: true, refusal: null, slack: true, people: PEOPLE },
  };
}

function selectionIssues(field: "select" | "exclude", text: string): DbtJobIssue[] {
  const issue = (code: string, entry: string | null, message: string) => [{ field, code, entry, message }];
  const entries = text.split(/\s+/).filter(Boolean);
  if (text.length > 500) return issue("too_long", null, "use at most 500 characters");
  if (entries.length > 50) return issue("too_many", null, "use at most 50 entries");
  for (const entry of entries) {
    if (entry.includes("*")) return issue("wildcard", entry, "wildcards are not read the same everywhere. Use `path:` or a tag");
    const parts = entry.split(",");
    for (const part of parts) {
      const core = part.replace(/^(@|\d*\+)/, "").replace(/\+\d*$/, "");
      if (core.includes(":") && !/^(tag|path):/.test(core)) {
        return issue("method_not_supported", entry, "only names, `tag:` and `path:` work here");
      }
      if (part.startsWith("@") && core.includes(":")) return issue("at_with_method", entry, "`@` works with a model name only");
      if (core.startsWith("path:") && part !== core) return issue("path_with_plus", entry, "`path:` cannot be used with `+`");
    }
    if (parts.length > 1 && parts.every((p) => !p.includes(":"))) {
      return issue("two_names", entry, "two names with a comma build nothing. Use a space");
    }
    if (parts.length > 1 && parts.every((p) => p.startsWith("path:"))) {
      return issue("two_paths", entry, "two paths with a comma are not read the same everywhere");
    }
  }
  return [];
}

export function issuesOf(v: DbtJobValues): DbtJobIssue[] {
  const one = (field: string, code: string, message: string): DbtJobIssue => ({ field, code, entry: null, message });
  const issues: DbtJobIssue[] = [];
  if (!v.name) issues.push(one("name", "required", "enter a name"));
  else if (!NAME.test(v.name)) issues.push(one("name", "name_invalid", "use a-z, 0-9 and _, starting with a letter, at most 60"));
  if (!v.all_models && !v.select.trim()) issues.push(one("select", "required", "enter what to build, or choose All models"));
  issues.push(...selectionIssues("select", v.select), ...selectionIssues("exclude", v.exclude));
  const fields = v.cron.trim().split(/\s+/);
  if (fields.length !== 5) issues.push(one("cron", "cron_invalid", "write five fields: minute hour day month weekday"));
  else if (fields.some((f) => !/^[\d*,\-/]+$/.test(f))) issues.push(one("cron", "cron_letters", "use digits, *, comma, - and / only"));
  else if (fields[2] !== "*" && fields[4] !== "*") issues.push(one("cron", "two_days", "choose a day of the month or a weekday, not both"));
  else if (fields[0] === "*" || /^\*\/[1-4]$/.test(fields[0])) issues.push(one("cron", "too_often", "at most every 5 minutes"));
  if (v.timezone.startsWith("Etc/Unknown")) issues.push(one("timezone", "timezone_unknown", "the server does not know this time zone"));
  if (v.retries < 0 || v.retries > 5) issues.push(one("retries", "retries_out_of_range", "choose 0 to 5"));
  return issues;
}

export function fileText(v: DbtJobValues): string {
  const list = (s: string) => JSON.stringify(s.split(/\s+/).filter(Boolean));
  return [
    `"""Scheduled dbt job ${v.name}."""`,
    "from cosmos import DbtDag, RenderConfig",
    "",
    `${v.name} = DbtDag(`,
    `    dag_id=${JSON.stringify(v.name)},`,
    `    schedule=${JSON.stringify(v.cron)},`,
    "    catchup=False,",
    `    default_args={"owner": ${JSON.stringify(ME.display_name)}, "retries": ${v.retries}},`,
    `    render_config=RenderConfig(select=${list(v.select)}, exclude=${list(v.exclude)}),`,
    ")",
    "",
  ].join("\n");
}

/** The two starts after the fake's "now" (the e2e clock), for the cron forms the tests use: numbers, lists, ranges, steps. */
export function nextStartsOf(cron: string, timeZone: string): string[] {
  const fields = cron.trim().split(/\s+/);
  const hit = (field: string, value: number) =>
    field.split(",").some((part) => {
      const [range, step = "1"] = part.split("/");
      const [from, to] = range === "*" ? [0, 59] : range.split("-").map(Number);
      return value >= from && value <= (to ?? from) && (value - from) % Number(step) === 0;
    });
  const parts = new Intl.DateTimeFormat("en-US", { timeZone, hourCycle: "h23", weekday: "short", month: "numeric", day: "numeric", hour: "numeric", minute: "numeric" });
  const found: string[] = [];
  for (let at = Date.parse("2027-01-02T08:01:00Z"), i = 0; i < 400 * 24 * 60 && found.length < 2; i++, at += 60_000) {
    const p = Object.fromEntries(parts.formatToParts(at).map((x) => [x.type, x.value]));
    const weekday = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"].indexOf(p.weekday);
    const values = [p.minute, p.hour, p.day, p.month, weekday].map(Number);
    if (fields.every((f, n) => hit(f, values[n]))) found.push(new Date(at).toISOString());
  }
  return found;
}

export class FakeJobsServer {
  options: DbtJobOptions = defaultOptions();
  /** Options of a project that differ from `options`. */
  optionsByProject: Record<string, Partial<DbtJobOptions>> = { [OTHER_PROJECT]: { environments: [] } };
  projects = [
    { id: PROJECT, name: "shop" },
    { id: OTHER_PROJECT, name: "finance" },
  ];
  noManifest = false;
  /** The manifest does not say which package is the project, so no `path:` can be checked. */
  pathNotPlaced = false;
  models = [...MODELS];
  /** Set by a test to answer these; otherwise they follow the schedule. */
  nextStarts: string[] | null = null;
  clockChanges = false;
  /** Replies handed out by the next create calls, before the normal 202. */
  createReplies: Reply[] = [];
  calls: Call[] = [];
  permissions = ["dbt:read", "dbt:develop", "alert:manage"];

  creates() {
    return this.calls.filter((c) => c.method === "POST" && c.path.endsWith("/scheduled-job-changes"));
  }
  renders() {
    return this.calls.filter((c) => c.path.endsWith("/scheduled-jobs/render"));
  }

  handle(method: string, url: string, body?: unknown): Reply {
    const [path, qs] = url.split("?");
    const query = new URLSearchParams(qs ?? "");
    this.calls.push({ method, path, query, body });
    if (path === "/api/auth/me") return { status: 200, body: { user_id: ME.id, email: "hoa@example.com", platform_roles: [], permissions: [] } };
    if (path === "/api/auth/config") return { status: 200, body: { local_login: true, oidc: false } };
    if (path === "/api/me/workspaces") {
      return {
        status: 200,
        body: [{ id: "w1", slug: WS, name: "Sales", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt"], permissions: this.permissions }],
      };
    }
    if (path === `/api/ws/${WS}/dbt/projects`) return { status: 200, body: this.projects };
    const m = path.match(new RegExp(`^/api/ws/${WS}/dbt/projects/([^/]+)/(.+)$`));
    if (!m) return err(404, "not_found", "not found");
    const [, project, rest] = m;
    const options = { ...this.options, ...this.optionsByProject[project] };
    if (rest === "scheduled-job-options") {
      const q = query.get("person")?.toLowerCase();
      const people = q ? options.tell.people.filter((p) => p.display_name.toLowerCase().includes(q)) : options.tell.people;
      return { status: 200, body: { ...options, tell: { ...options.tell, people } } };
    }
    if (rest === "pipelines/selector-preview") {
      if (this.noManifest) return err(409, "manifest_unavailable", "there is no manifest for this ref yet");
      const select = (query.get("select") ?? "").split(/\s+/).filter(Boolean);
      const hit = select.length === 0 ? this.models : this.models.filter((name) => select.some((s) => {
        const core = s.replace(/^(@|\d*\+)/, "").replace(/\+\d*$/, "");
        return core === name || (s === "dim_products+" && name === "product_sales");
      }));
      return {
        status: 200,
        body: { count: hit.length, models: hit.slice(0, 50).map((name) => ({ name, unique_id: `model.shop.${name}`, resource_type: "model" })), truncated: hit.length > 50, source: { kind: "release" } },
      };
    }
    if (rest === "scheduled-jobs/render") {
      if (!options.available) return err(422, "airflow_not_available", "Airflow is not switched on for this Egret.");
      const values = (body as { values: DbtJobValues }).values;
      const issues = issuesOf(values);
      if (this.pathNotPlaced && /(^|\s|\+|@)path:/.test(values.select)) {
        issues.push({
          field: "select",
          code: "path_not_placed",
          entry: null,
          message: "The manifest does not say which package is your project, so a path cannot be checked. Write a model's name or a tag.",
        });
      }
      const preview: DbtJobPreview = {
        path: `${options.dags_folder}/${values.name || "job"}.py`,
        text: issues.length ? null : fileText(values),
        values: issues.length ? null : values,
        issues,
        next_starts: issues.some((i) => i.field === "cron" || i.field === "timezone") ? [] : this.nextStarts ?? nextStartsOf(values.cron, values.timezone),
        clock_changes: this.clockChanges,
      };
      return { status: 200, body: preview };
    }
    if (rest === "scheduled-job-changes" && method === "POST") {
      const queued = this.createReplies.shift();
      if (queued) return queued;
      const req = body as { request_id: string; name: string; values: DbtJobValues };
      const issues = issuesOf(req.values);
      if (issues.length) return err(422, "scheduled_job_invalid", "the job is not valid", { issues });
      return { status: 202, body: { id: req.request_id, name: req.name, state: "writing" } };
    }
    return err(404, "not_found", "not found");
  }
}
