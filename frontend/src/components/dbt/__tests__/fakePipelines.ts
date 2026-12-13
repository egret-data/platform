import { parse, stringify } from "yaml";
import { PROD_ENV_ID, STG_ENV_ID } from "./fakeBackfills";

/**
 * The P4.4 pipeline-as-code routes of the in-memory mock: `get`, `validate`, `convert`, `step-types`
 * and `selector-preview`. It checks the rules the contract names (`code`s) with plain logic, not the
 * real parser. `selector-preview` mirrors the real route's contract (200 count, 409 `manifest_unavailable`, 422 `selector_invalid`, 400 bad `ref`/`env`); the other routes are still stubs on the server. Proves the editor; proves nothing about the server.
 */
export type PReply = { status: number; body?: unknown };
const err = (status: number, code: string, error: string): PReply => ({ status, body: { error, code } });

type Step = { id: string; label?: string | null; type: string; params?: Record<string, any>; after?: string[]; [k: string]: unknown };
export type Spec = { name: string; description?: string | null; triggers?: any[]; partition?: any; pool?: string | null; steps: Step[]; [k: string]: unknown };

export const DAILY_SALES: Spec = {
  name: "daily_sales",
  description: "Daily sales marts",
  triggers: [{ kind: "schedule", cron: "0 2 * * *", timezone: "Asia/Ho_Chi_Minh" }, { kind: "asset", asset: "raw_orders" }],
  partition: { kind: "daily", timezone: "Asia/Ho_Chi_Minh", start: "2025-01-01" },
  pool: "lake_write",
  steps: [
    { id: "wait_raw_orders", type: "wait_asset", params: { asset: "raw_orders", timeout_s: 21600 } },
    { id: "build_staging", type: "dbt.build", params: { select: "tag:staging" }, after: ["wait_raw_orders"] },
    { id: "build_marts", type: "dbt.build", params: { select: "tag:marts+", exclude: "tag:slow" }, after: ["build_staging"] },
    { id: "test_marts", type: "dbt.test", params: { select: "tag:marts+" }, after: ["build_marts"] },
    { id: "notify_failure", type: "notify", params: { channel: "#data-alerts" }, after: ["test_marts"] },
  ],
};

const MODELS = ["fct_revenue", "fct_orders", "dim_customers", "mart_daily_sales", "stg_orders", "stg_payments", "stg_customers", "fct_refunds"];
const TAGS: Record<string, string[]> = {
  "tag:staging": ["stg_orders", "stg_payments", "stg_customers"],
  "tag:marts+": MODELS.filter((m) => !m.startsWith("stg_")),
  "tag:slow": ["fct_refunds"],
};
const SELECTOR = /^[A-Za-z0-9_.:+*@,\-/]+( [A-Za-z0-9_.:+*@,\-/]+)*$/;

function matchSelector(select: string, exclude: string): string[] | null {
  const pick = (s: string) => (s ? s.split(" ").flatMap((t) => TAGS[t] ?? MODELS.filter((m) => m === t.replace(/^\+|\+$/g, ""))) : MODELS);
  if ((select && !SELECTOR.test(select)) || (exclude && !SELECTOR.test(exclude))) return null;
  const out = new Set(pick(select));
  if (exclude) for (const m of pick(exclude)) out.delete(m);
  return [...out];
}

/**
 * What the real preview refuses (a reason, or null). Its messages are the server's own: `invalid selector: <box>: ...`
 * for a malformed box and `not supported in the preview: ...` for a method or value it does not count (no box named).
 */
function selectorRefusal(box: "select" | "exclude", text: string): string | null {
  if (!text.trim()) return null;
  if (!SELECTOR.test(text.trim()) || text.trim().startsWith("-")) return `invalid selector: ${box}: letters, digits and _ . : + @ * / , - and spaces only, none starting with \`-\``;
  if (text.length > 500) return `invalid selector: ${box} is longer than 500 characters`;
  const terms = text.split(/\s+/).filter(Boolean);
  if (terms.length > 50) return `invalid selector: ${box} has more than 50 terms`;
  for (const t of terms) {
    for (const part of t.split(",")) {
      const [method, value] = part.includes(":") ? [part.slice(0, part.indexOf(":")), part.slice(part.indexOf(":") + 1)] : ["", part];
      if (method && !["tag", "path", "name"].includes(method)) return `not supported in the preview: the method \`${method}:\` is not counted`;
      if (!value) return `invalid selector: \`${part}\` has nothing after the method`;
      if (!method && !part.includes("/") && value.replace(/^\d*\+|\+\d*$|^@/g, "").includes(".")) return `not supported in the preview: \`${part}\` has a \`.\`: package names, fqns and file names are not matched; use a model name, or \`path:\` for a file or directory`;
    }
  }
  return null;
}

const issue = (path: string, code: string, message: string, extra: Record<string, unknown> = {}) => ({ path, code, message, line: null, ...extra });

export function validateSpec(spec: Spec) {
  const errors: any[] = [];
  const warnings: any[] = [];
  const ids = new Set<string>();
  spec.steps.forEach((s, i) => {
    if (ids.has(s.id)) errors.push(issue(`steps[${i}].id`, "step_id_duplicate", `Two steps are called ${s.id}. Give each step its own name.`, { step_id: s.id }));
    ids.add(s.id);
  });
  spec.steps.forEach((s, i) => {
    for (const a of s.after ?? []) {
      if (!ids.has(a)) errors.push(issue(`steps[${i}].after`, "step_id_unknown_after", `This step waits for ${a}, but there is no step with that name.`, { step_id: s.id }));
    }
    const p = s.params ?? {};
    if (s.type.startsWith("dbt.")) {
      if (p.full_refresh) errors.push(issue(`steps[${i}].params.full_refresh`, "full_refresh_in_code", "Full refresh cannot be set in the file. Choose it when you run the pipeline.", { step_id: s.id }));
      if (typeof p.select === "string" && p.select && !SELECTOR.test(p.select)) errors.push(issue(`steps[${i}].params.select`, "selector_invalid", `"${p.select}" is not a dbt selector.`, { step_id: s.id }));
    }
    if (s.type === "wait_asset" && !p.asset) errors.push(issue(`steps[${i}].params.asset`, "asset_unknown", "Choose the asset to wait for.", { step_id: s.id }));
    if (s.type === "notify" && !p.channel) errors.push(issue(`steps[${i}].params.channel`, "channel_required", "Choose where to send the message.", { step_id: s.id }));
  });
  // A cycle: a step that can reach itself through `after`.
  const after = new Map(spec.steps.map((s) => [s.id, s.after ?? []]));
  const reaches = (from: string, target: string, seen = new Set<string>()): boolean =>
    (after.get(from) ?? []).some((n) => n === target || (!seen.has(n) && (seen.add(n), reaches(n, target, seen))));
  spec.steps.forEach((s, i) => {
    if (reaches(s.id, s.id)) errors.push(issue(`steps[${i}].after`, "cycle", "These steps wait for each other in a circle.", { step_id: s.id }));
  });
  if (spec.steps.length === 0) errors.push(issue("steps", "limit_exceeded", "Add at least one step."));
  const dbt = spec.steps.filter((s) => s.type.startsWith("dbt."));
  if (dbt.length > 1 && dbt.every((s) => !s.after?.length)) warnings.push(issue("steps", "steps_serialized", "No step waits for another, so they all start together."));
  const matches: Record<string, unknown> = {};
  spec.steps.forEach((s) => {
    if (!s.type.startsWith("dbt.")) return;
    const m = matchSelector(String(s.params?.select ?? ""), String(s.params?.exclude ?? ""));
    if (m) matches[s.id] = { count: m.length, unit: s.type === "dbt.test" ? "tests" : "models", truncated: false };
  });
  const nodes = spec.steps.map((s, i) => ({ id: s.id, type: s.type, label: s.label ?? s.id, order: i + 1 }));
  const edges = spec.steps.flatMap((s) => (s.after ?? []).filter((a) => ids.has(a)).map((a) => ({ from: a, to: s.id })));
  return { valid: errors.length === 0, errors, warnings, graph: { nodes, edges, parallel: false }, selector_matches: matches };
}

function fromYaml(text: string): { spec: Spec } | { error: any } {
  try {
    const v = parse(text);
    if (!v || typeof v !== "object" || !Array.isArray((v as any).steps)) return { error: issue("", "yaml_syntax", "The file needs a name and a list of steps.", { line: 1 }) };
    return { spec: v as Spec };
  } catch (e: any) {
    // The real server sends the parser's own text (backticks, "at line N column M") in `message` and the
    // place in `line` and `column`.
    const line = e?.linePos?.[0]?.line ?? 1;
    const column = e?.linePos?.[0]?.col ?? 1;
    const raw = `steps[0]: unknown field \`foo\`, expected one of \`id\`, \`type\` at line ${line} column ${column}`;
    return { error: issue("", "yaml_syntax", raw, { line, column }) };
  }
}
const toYaml = (spec: Spec) => stringify(spec, { lineWidth: 0 });

export class FakePipelines {
  /** True: the selector preview has no stored manifest to read and answers 409 `manifest_unavailable`. */
  noManifest = false;
  /** The file the pipeline is read from. A `#` comment in it makes `has_comments` true. */
  yaml = toYaml(DAILY_SALES);
  setYaml(text: string) { this.yaml = text; }

  handle(method: string, rel: string, query: URLSearchParams, b: Record<string, any>, perms: string[]): PReply | null {
    const need = (p: string): PReply | null => (perms.includes(p) ? null : err(403, "forbidden", `You need the ${p} permission.`));
    if (rel === "/pipelines/step-types" && method === "GET") {
      const d = need("dbt:read");
      if (d) return d;
      const dbt = (type: string, label: string) => ({ type, label, params_schema: { type: "object", properties: { select: { type: "string" }, exclude: { type: "string" } } } });
      return { status: 200, body: { items: [
        dbt("dbt.build", "dbt build"), dbt("dbt.run", "dbt run"), dbt("dbt.test", "dbt test"), dbt("dbt.seed", "dbt seed"), dbt("dbt.snapshot", "dbt snapshot"),
        dbt("dbt.source_freshness", "Source freshness"),
        { type: "wait_asset", label: "Wait for asset", params_schema: { type: "object" } }, { type: "notify", label: "Notify", params_schema: { type: "object" } },
      ] } };
    }
    if (rel === "/pipelines/selector-preview" && method === "GET") {
      const d = need("dbt:read");
      if (d) return d;
      // Same order as the real route: ref and env are read first (400), then the manifest (409), then the selector (422).
      const ref = query.get("ref");
      if (ref !== null && !/^(release:[1-9][0-9]*|branch:.{1,255})$/.test(ref)) return err(400, "", "ref is `release:<n>` or `branch:<name>`");
      const env = query.get("env");
      if (env !== null && !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(env)) return err(400, "", "env is not an id");
      if (this.noManifest) return err(409, "manifest_unavailable", "there is no manifest for this ref yet; build or release first");
      const bad = selectorRefusal("select", query.get("select") ?? "") ?? selectorRefusal("exclude", query.get("exclude") ?? "");
      if (bad) return err(422, "selector_invalid", bad);
      const m = matchSelector(query.get("select") ?? "", query.get("exclude") ?? "") ?? [];
      return { status: 200, body: { count: m.length, models: m.slice(0, 50).map((n) => ({ unique_id: `model.shop.${n}`, name: n, path: `models/${n}.sql` })), truncated: m.length > 50, source: { ref: ref ?? "release:12", sha: "9f3c2a1d0e" } } };
    }
    if (rel === "/pipelines/validate" && method === "POST") {
      const d = need("dbt:develop");
      if (d) return d;
      let spec: Spec | undefined = b.spec;
      if (!spec && typeof b.yaml === "string") {
        const r = fromYaml(b.yaml);
        if ("error" in r) return { status: 200, body: { valid: false, errors: [r.error], warnings: [], graph: { nodes: [], edges: [], parallel: false }, selector_matches: null } };
        spec = r.spec;
      }
      if (!spec) return err(422, "invalid_request", "Send a spec or a yaml.");
      return { status: 200, body: validateSpec(spec) };
    }
    if (rel === "/pipelines/convert" && method === "POST") {
      const d = need("dbt:develop");
      if (d) return d;
      if (b.spec) return { status: 200, body: { yaml: toYaml(b.spec), has_comments: false } };
      const r = fromYaml(String(b.yaml ?? ""));
      if ("error" in r) return err(422, "yaml_syntax", `${r.error.message} (line ${r.error.line}, column ${r.error.column})`);
      return { status: 200, body: { spec: r.spec, has_comments: /^\s*#/m.test(String(b.yaml)) } };
    }
    const m = /^\/pipelines\/([^/]+)$/.exec(rel);
    if (m && method === "GET") {
      const d = need("dbt:read");
      if (d) return d;
      if (m[1] !== DAILY_SALES.name) return err(404, "pipeline_not_found", "No such pipeline.");
      const parsed = fromYaml(this.yaml);
      return { status: 200, body: {
        name: DAILY_SALES.name, path: "pipelines/daily_sales.yml", ref: "branch:main", sha: "b1c2d3", spec: "spec" in parsed ? parsed.spec : DAILY_SALES,
        source_yaml: this.yaml, has_comments: /^\s*#/m.test(this.yaml), compiled: null, triggers_status: [], pool: { name: "lake_write", slots: 1, used: 1, waiting: 1 },
        envs: [
          { env: { id: PROD_ENV_ID, name: "prod", deployment_type: "production" }, release_id: "rel-12", status: "failing", paused: false },
          { env: { id: STG_ENV_ID, name: "stg", deployment_type: "staging" }, release_id: "rel-12", status: "ok", paused: false },
        ],
      } };
    }
    return null;
  }
}
