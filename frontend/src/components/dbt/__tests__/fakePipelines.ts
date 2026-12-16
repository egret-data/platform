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
    { id: "notify_failure", type: "notify", params: { channel: "email", to: "ops@x.test" }, after: ["test_marts"] },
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

const MACRO_SHAPE = "macro must be a plain macro name: lowercase letters, digits and _ (no package prefix)";
const BAD_VALUE = "an args value must be a string, an integer, a boolean or a list of those";

/** `crates/egret-dbt/src/step_http.rs` `parse_call`: `{{ secret('NAME') }}`. */
function isSecretCall(inner: string): boolean {
  const t = inner.trim();
  if (!t.startsWith("secret")) return false;
  const rest = t.slice(6).trimStart();
  if (!rest.startsWith("(") || !rest.endsWith(")")) return false;
  const arg = rest.slice(1, -1).trim();
  const q = arg[0];
  if (q !== "'" && q !== '"') return false;
  if (!arg.endsWith(q)) return false;
  const name = arg.slice(1, -1);
  return name !== "" && !name.includes(q);
}

/** `crates/egret-dbt/src/pipeline_template.rs` `holds_secret_call`: a `{{ secret(...) }}` segment. */
function holdsSecretCall(s: string): boolean {
  let rest = s;
  while (true) {
    const i = rest.indexOf("{{");
    if (i < 0) return false;
    const after = rest.slice(i + 2);
    const j = after.indexOf("}}");
    if (j < 0) return false;
    if (isSecretCall(after.slice(0, j))) return true;
    rest = after.slice(j + 2);
  }
}

/** `char::is_control` of Rust: C0 (U+0000–U+001F) and C1 (U+007F–U+009F). */
function isControl(c: string): boolean {
  const n = c.charCodeAt(0);
  return n <= 0x1f || (n >= 0x7f && n <= 0x9f);
}

/** `crates/egret-dbt/src/run_operation.rs` `encode_args`: compact, sorted keys, whitespace and control chars as `\uXXXX`. */
function encodeArgs(args: Record<string, unknown>): string {
  const sorted = Object.fromEntries(Object.entries(args).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
  let out = "";
  for (const c of JSON.stringify(sorted)) {
    out += /\s/.test(c) || isControl(c) ? `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}` : c;
  }
  return out;
}

function argsStringProblem(s: string): string | null {
  if (Array.from(s).length > 1024) return "an args string is at most 1024 characters";
  if (s.includes("{") || s.includes("}")) return "an args value cannot hold { or }";
  if (Array.from(s).some(isControl)) return "an args value cannot hold a control character";
  return null;
}

function argsScalarProblem(v: unknown): string | null {
  if (typeof v === "string") return argsStringProblem(v);
  if (typeof v === "boolean") return null;
  if (typeof v === "number" && Number.isSafeInteger(v)) return null;
  return BAD_VALUE;
}

function argsValueProblem(v: unknown): string | null {
  if (Array.isArray(v)) {
    if (v.length > 100) return "an args list has at most 100 items";
    for (const x of v) {
      const p = argsScalarProblem(x);
      if (p) return p;
    }
    return null;
  }
  return argsScalarProblem(v);
}

/** The spec's "Shared format" for `dbt.run_operation`, with its messages word for word (crates/egret-dbt/src/pipeline_spec.rs). */
function runOperationIssues(i: number, s: Step, p: Record<string, any>, allowed: string[]) {
  const out: any[] = [];
  const at = (k: string, code: string, m: string) => out.push(issue(`steps[${i}].${k}`, code, m, { step_id: s.id }));
  for (const k of Object.keys(p).filter((k) => k !== "macro" && k !== "args").sort()) at(`params.${k}`, "param_invalid", `\`${k}\` is not a parameter of \`dbt.run_operation\``);
  if (typeof p.macro === "string" && holdsSecretCall(p.macro)) at("params.macro", "param_invalid", "secret() cannot be used in a run_operation");
  else if (typeof p.macro === "string" && /^[a-z_][a-z0-9_]{0,63}$/.test(p.macro)) {
    if (!allowed.includes(p.macro)) at("params.macro", "macro_not_allowed", "macro is not listed in run_operations of egret.yml");
  } else if (typeof p.macro === "string") at("params.macro", "param_invalid", MACRO_SHAPE);
  else at("params.macro", "param_invalid", "macro is required");
  if (p.args === undefined || p.args === null) return out;
  if (typeof p.args !== "object" || Array.isArray(p.args)) {
    at("params.args", "param_invalid", "args must be an object");
    return out;
  }
  // A template string is checked as its empty rendered word, after secret() is refused.
  const secretAt: string[] = [];
  const standIn: Record<string, unknown> = {};
  const stand = (v: unknown, path: string): unknown => {
    if (typeof v === "string" && v.includes("{{")) {
      if (holdsSecretCall(v)) secretAt.push(path);
      return "";
    }
    return v;
  };
  for (const [k, v] of Object.entries(p.args as Record<string, unknown>)) {
    if (Array.isArray(v)) standIn[k] = v.map((x, n) => stand(x, `params.args.${k}[${n}]`));
    else standIn[k] = stand(v, `params.args.${k}`);
  }
  for (const path of secretAt) at(path, "param_invalid", "secret() cannot be used in a run_operation");
  if (secretAt.length > 0) return out;
  const entries = Object.entries(standIn);
  if (entries.length > 32) {
    at("params.args", "param_invalid", "args has at most 32 keys");
    return out;
  }
  let bad: { path: string; message: string } | null = null;
  for (const [k, v] of entries) {
    if (!/^[A-Za-z_][A-Za-z0-9_]{0,63}$/.test(k)) {
      bad = { path: "params.args", message: "an args name must be letters, digits and _" };
      break;
    }
    const problem = argsValueProblem(v);
    if (problem) {
      bad = { path: `params.args.${k}`, message: problem };
      break;
    }
  }
  if (bad) {
    at(bad.path, "param_invalid", bad.message);
    return out;
  }
  if (new TextEncoder().encode(encodeArgs(standIn)).length > 16 * 1024) at("params.args", "param_invalid", "args are over 16 KiB");
  return out;
}

const MAX_CONDITION_DEPTH = 4;
const MAX_CONDITION_LEAVES = 32;

function conditionLeafCount(c: any): number {
  if (!c || typeof c !== "object" || Array.isArray(c)) return 0;
  if ("asset" in c) return 1;
  const kids = Array.isArray(c.all) ? c.all : Array.isArray(c.any) ? c.any : [];
  return kids.reduce((n: number, k: any) => n + conditionLeafCount(k), 0);
}

/** Mirrors `crates/egret-dbt/src/pipeline_spec.rs` condition_issues: paths and codes as the server sends them. */
function conditionProblems(cond: any, base: string, declared: Set<string>, stepId?: string): any[] {
  const out: any[] = [];
  const add = (rel: string, code: string, message: string) => out.push(issue(base + rel, code, message, stepId ? { step_id: stepId } : {}));
  if (conditionLeafCount(cond) > MAX_CONDITION_LEAVES) add("", "asset_condition_too_large", "a condition has at most 32 leaves");
  const walk = (c: any, rel: string, above: number) => {
    if (!c || typeof c !== "object" || Array.isArray(c)) return;
    const keys = Object.keys(c);
    if (keys.length !== 1) {
      add(rel, "asset_condition_ambiguous", "a condition node is exactly one of `asset`, `all` and `any`");
      return;
    }
    const key = keys[0];
    const val = (c as Record<string, any>)[key];
    if (key === "asset") {
      const name = typeof val === "string" ? val.trim() : "";
      if (!name) add(rel, "asset_unknown", "name the asset");
      else if (name.startsWith("ext.") && !declared.has(name)) add(rel, "asset_unknown", `\`${name}\` is not a declared external asset`);
      return;
    }
    if (key === "all" || key === "any") {
      const depth = above + 1;
      if (depth > MAX_CONDITION_DEPTH) {
        add(rel, "asset_condition_too_deep", "a condition nests at most 4 levels deep");
        return;
      }
      const kids = Array.isArray(val) ? val : [];
      if (kids.length === 0) add(rel, "asset_condition_empty", `\`${key}\` needs at least one condition`);
      kids.forEach((kid, i) => walk(kid, `${rel}.${key}[${i}]`, depth));
      return;
    }
    add(rel, "asset_condition_ambiguous", "a condition node is exactly one of `asset`, `all` and `any`");
  };
  walk(cond, "", 0);
  return out;
}

export function validateSpec(spec: Spec, engineKinds = false, runOperations: string[] = [], declaredExternal: Set<string> = new Set()) {
  const errors: any[] = [];
  const warnings: any[] = [];
  const ids = new Set<string>();
  (spec.triggers ?? []).forEach((t, i) => {
    if (!t || t.kind !== "asset") return;
    const hasAsset = t.asset !== undefined && t.asset !== null && t.asset !== "";
    const hasCondition = t.condition !== undefined && t.condition !== null;
    if (hasAsset && hasCondition) errors.push(issue(`triggers[${i}].condition`, "asset_condition_ambiguous", "use `asset` or `condition`, not both"));
    else if (!hasAsset && !hasCondition) errors.push(issue(`triggers[${i}].condition`, "asset_condition_empty", "give `asset` or `condition`"));
    else if (hasCondition) errors.push(...conditionProblems(t.condition, `triggers[${i}].condition`, declaredExternal));
    else {
      const name = String(t.asset).trim();
      if (!name) errors.push(issue(`triggers[${i}].asset`, "asset_unknown", "name the asset"));
      else if (name.startsWith("ext.") && !declaredExternal.has(name)) errors.push(issue(`triggers[${i}].asset`, "asset_unknown", `\`${name}\` is not a declared external asset`));
    }
  });
  spec.steps.forEach((s, i) => {
    if (ids.has(s.id)) errors.push(issue(`steps[${i}].id`, "step_id_duplicate", `Two steps are called ${s.id}. Give each step its own name.`, { step_id: s.id }));
    ids.add(s.id);
  });
  spec.steps.forEach((s, i) => {
    for (const a of s.after ?? []) {
      if (!ids.has(a)) errors.push(issue(`steps[${i}].after`, "step_id_unknown_after", `This step waits for ${a}, but there is no step with that name.`, { step_id: s.id }));
    }
    const p = s.params ?? {};
    if (s.type === "dbt.run_operation") errors.push(...runOperationIssues(i, s, p, runOperations));
    else if (s.type.startsWith("dbt.")) {
      if (p.full_refresh) errors.push(issue(`steps[${i}].params.full_refresh`, "full_refresh_in_code", "Full refresh cannot be set in the file. Choose it when you run the pipeline.", { step_id: s.id }));
      if (typeof p.select === "string" && p.select && !SELECTOR.test(p.select)) errors.push(issue(`steps[${i}].params.select`, "selector_invalid", `"${p.select}" is not a dbt selector.`, { step_id: s.id }));
    }
    if (s.type === "wait_asset") {
      const hasAsset = p.asset !== undefined && p.asset !== null && p.asset !== "";
      const hasCondition = p.condition !== undefined && p.condition !== null;
      if (hasAsset && hasCondition) errors.push(issue(`steps[${i}].params.condition`, "asset_condition_ambiguous", "use `params.asset` or `params.condition`, not both", { step_id: s.id }));
      else if (!hasAsset && !hasCondition) errors.push(issue(`steps[${i}].params.asset`, "asset_unknown", "Choose the asset to wait for.", { step_id: s.id }));
      else if (hasCondition) errors.push(...conditionProblems(p.condition, `steps[${i}].params.condition`, declaredExternal, s.id));
      else {
        const name = String(p.asset).trim();
        if (!name) errors.push(issue(`steps[${i}].params.asset`, "asset_unknown", "Choose the asset to wait for.", { step_id: s.id }));
        else if (name.startsWith("ext.") && !declaredExternal.has(name)) errors.push(issue(`steps[${i}].params.asset`, "asset_unknown", `\`${name}\` is not a declared external asset`, { step_id: s.id }));
      }
    }
    if (s.type in TIMEOUT_MAX) {
      const max = TIMEOUT_MAX[s.type];
      if (p.timeout_s === undefined || p.timeout_s === null) errors.push(issue(`steps[${i}].params.timeout_s`, "timeout_required", `\`${s.type}\` needs \`timeout_s\` (at most ${max})`, { step_id: s.id }));
      else if (!Number.isInteger(p.timeout_s) || (p.timeout_s as number) < 1 || (p.timeout_s as number) > max) errors.push(issue(`steps[${i}].params.timeout_s`, "limit_exceeded", `timeout_s is 1 to ${max}`, { step_id: s.id }));
      if (!engineKinds) errors.push(issue(`steps[${i}].type`, "kind_not_supported", `\`${s.type}\` cannot run in this build`, { step_id: s.id }));
    }
    // A template that does not render is `param_invalid` at the param's own path.
    for (const [k, v] of Object.entries(p)) if (engineKinds && typeof v === "string" && /\{\{[^}]*$/.test(v)) errors.push(issue(`steps[${i}].params.${k}`, "param_invalid", `\`${k}\` has a template that is not closed`, { step_id: s.id }));
    if (s.type === "sql.query" || s.type === "wait.sql") {
      if (typeof p.catalog !== "string" || !/^[A-Za-z0-9_-]{1,128}$/.test(p.catalog)) errors.push(issue(`steps[${i}].params.catalog`, "param_invalid", "`catalog` is letters, digits, `_` or `-`, at most 128", { step_id: s.id }));
      if (typeof p.sql === "string" && (p.sql.includes("{{") || p.sql.includes("{%"))) errors.push(issue(`steps[${i}].params.sql`, "param_invalid", "`sql` is sent as written: templating is not supported", { step_id: s.id }));
    }
    if (s.type === "wait.object") {
      if (typeof p.location !== "string" || !p.location.trim()) errors.push(issue(`steps[${i}].params.location`, "param_invalid", "location is the name of a storage connection", { step_id: s.id }));
      else if (p.location.includes("{{")) errors.push(issue(`steps[${i}].params.location`, "param_invalid", "location is written as it is: no variable or secret here", { step_id: s.id }));
      if (typeof p.key !== "string" || !p.key.trim()) errors.push(issue(`steps[${i}].params.key`, "param_invalid", "key is required", { step_id: s.id }));
      else if (p.key.length > 1024) errors.push(issue(`steps[${i}].params.key`, "limit_exceeded", "key is at most 1024 characters", { step_id: s.id }));
      else if (/(^|\/)\.\.(\/|$)|\/\/|\\/.test(p.key)) errors.push(issue(`steps[${i}].params.key`, "key_invalid", "key is a plain object key: no .. or empty segment, no backslash", { step_id: s.id }));
      if (p.min_size_bytes !== undefined) {
        if (!Number.isInteger(p.min_size_bytes) || p.min_size_bytes < 1 || p.min_size_bytes > 1099511627776) errors.push(issue(`steps[${i}].params.min_size_bytes`, "param_invalid", "min_size_bytes is 1 to 1099511627776", { step_id: s.id }));
        else if (typeof p.key === "string" && p.key.endsWith("/")) errors.push(issue(`steps[${i}].params.min_size_bytes`, "param_invalid", "min_size_bytes needs an object key, not a prefix", { step_id: s.id }));
      }
      if (!Number.isInteger(p.interval_s) || p.interval_s < 30 || p.interval_s > 86400) errors.push(issue(`steps[${i}].params.interval_s`, "param_invalid", "interval_s is 30 to 86400", { step_id: s.id }));
      else if (Number.isInteger(p.timeout_s) && p.interval_s > p.timeout_s) errors.push(issue(`steps[${i}].params.interval_s`, "param_invalid", "interval_s is longer than timeout_s", { step_id: s.id }));
    }
    if (["wait.sql", "wait.http", "wait.object"].includes(s.type) || s.type === "wait_asset") {
      if (p.soft_fail !== undefined && typeof p.soft_fail !== "boolean") errors.push(issue(`steps[${i}].params.soft_fail`, "param_invalid", "soft_fail is true or false", { step_id: s.id }));
    }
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
    if (!s.type.startsWith("dbt.") || s.type === "dbt.run_operation") return;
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

const TIMEOUT = (def: number, max: number) => ({ type: "integer", minimum: 1, maximum: max, default: def });
const SOFT_FAIL = { type: "boolean", default: false, description: "when the wait times out, skip this step and the steps after it instead of failing the run" };
/** The six R1.5 types, with the `params_schema` the server sends (crates/egret-dbt/src/pipeline_spec.rs). */
export const ENGINE_TYPES = [
  { type: "sql.query", label: "SQL query", kind: "sql", requires: ["connection"], params_schema: { type: "object", required: ["connection", "catalog", "sql", "timeout_s"], additionalProperties: false, properties: {
    connection: { type: "string", minLength: 1, maxLength: 128, description: "name of a connection of the workspace" },
    catalog: { type: "string", minLength: 1, maxLength: 128, pattern: "^[A-Za-z0-9_-]+$", description: "catalog the statement runs in: letters, digits, `_` or `-`" },
    sql: { type: "string", minLength: 1, maxLength: 20000, description: "One statement, written as it runs: `{{ }}` is refused, nothing is substituted into it. It should be idempotent: a retry runs it again. Cancelling the run does not stop the statement on the engine. No rows are kept." },
    timeout_s: TIMEOUT(300, 3600) } } },
  { type: "http.request", label: "HTTP request", kind: "http", requires: [], params_schema: { type: "object", required: ["method", "url", "timeout_s"], additionalProperties: false, properties: {
    method: { enum: ["GET", "POST", "PUT", "PATCH", "DELETE"] }, url: { type: "string", minLength: 1 }, headers: { type: "object", additionalProperties: { type: "string" } }, body: { type: "string" },
    expect: { type: "array", items: { type: "integer", minimum: 100, maximum: 599 } }, timeout_s: TIMEOUT(60, 600) } } },
  { type: "wait.time", label: "Wait for a time", kind: "wait", requires: [], params_schema: { type: "object", required: ["timeout_s"], additionalProperties: false, properties: {
    duration_s: { type: "integer", minimum: 1, description: "wait this long; give this or `until`" }, until: { type: "string", pattern: "^[0-2][0-9]:[0-5][0-9]$", description: "wait until this time of day (`HH:MM`) in `timezone`" },
    timezone: { type: "string" }, timeout_s: TIMEOUT(3600, 172800) } } },
  { type: "wait.sql", label: "Wait for SQL", kind: "wait", requires: ["connection"], params_schema: { type: "object", required: ["connection", "catalog", "sql", "interval_s", "timeout_s"], additionalProperties: false, properties: {
    connection: { type: "string", minLength: 1, maxLength: 128 }, catalog: { type: "string", minLength: 1, maxLength: 128, pattern: "^[A-Za-z0-9_-]+$" },
    sql: { type: "string", minLength: 1, maxLength: 20000, description: "One read-only statement, sent as written (`{{ }}` is refused). Done when it returns a row whose first cell is not null, false, 0 or empty. No rows are kept." },
    interval_s: { type: "integer", minimum: 30, maximum: 86400, description: "seconds between two probes; at most timeout_s" }, timeout_s: TIMEOUT(3600, 172800), soft_fail: SOFT_FAIL } } },
  { type: "wait.http", label: "Wait for HTTP", kind: "wait", requires: [], params_schema: { type: "object", required: ["url", "interval_s", "timeout_s"], additionalProperties: false, properties: {
    url: { type: "string", minLength: 1, description: "http or https; no template or secret in the URL" },
    headers: { type: "object", additionalProperties: { type: "string" }, description: "values may call secret('NAME'); the author needs workflow:use_secrets" },
    expect: { type: "array", items: { type: "integer", minimum: 100, maximum: 599 }, description: "statuses that count as yes; default any 2xx" },
    json_path: { type: "string", maxLength: 200, description: "names and [n] indexes joined by dots, read from a JSON body of at most 256 KiB" },
    json_equals: { description: "the value json_path must hold; without it json_path must be there and not null, false, 0 or empty" },
    interval_s: { type: "integer", minimum: 30, maximum: 86400, description: "seconds between two probes; at most timeout_s" }, timeout_s: TIMEOUT(3600, 172800), soft_fail: SOFT_FAIL } } },
  { type: "wait.object", label: "Wait for a file", kind: "wait", requires: ["engine_runtime", "storage_access"], params_schema: { type: "object", required: ["location", "key", "interval_s", "timeout_s"], additionalProperties: false, properties: {
    location: { type: "string", minLength: 1, maxLength: 128, description: "name of a storage connection of the workspace" },
    key: { type: "string", minLength: 1, maxLength: 1024, description: "an object key under the connection's prefix; a key ending in / is a prefix and is done when anything lies under it. May use run variables such as {{ ds }}" },
    min_size_bytes: { type: "integer", minimum: 1, maximum: 1099511627776, description: "objects only: done when the object is at least this large" },
    interval_s: { type: "integer", minimum: 30, maximum: 86400, description: "seconds between two probes; at most timeout_s" },
    timeout_s: TIMEOUT(3600, 172800), soft_fail: SOFT_FAIL } } },
  { type: "script.container", label: "Container script", kind: "script", requires: ["container"], params_schema: { type: "object", required: ["image", "commands", "timeout_s"], additionalProperties: false, properties: {
    image: { type: "string", minLength: 1, description: "must be on the workspace's image allowlist" }, commands: { type: "array", minItems: 1, items: { type: "string" } },
    env: { type: "object", additionalProperties: { type: "string" }, description: "values may be `{{ secret('NAME') }}`" }, timeout_s: TIMEOUT(600, 3600) } } },
];
const TIMEOUT_MAX: Record<string, number> = { "sql.query": 3600, "http.request": 600, "wait.time": 172800, "wait.sql": 172800, "wait.http": 172800, "wait.object": 172800, "script.container": 3600 };

export class FakePipelines {
  /** True: the R1.5 types are runnable (`enabled`); false (today's server): listed but `kind_not_supported`. */
  engineKinds = false;
  /** True: the selector preview has no stored manifest to read and answers 409 `manifest_unavailable`. */
  noManifest = false;
  /** External assets declared in the project, for `asset_unknown` validation. */
  declaredExternal = new Set<string>();
  /** The file the pipeline is read from. A `#` comment in it makes `has_comments` true. */
  yaml = toYaml(DAILY_SALES);
  setYaml(text: string) { this.yaml = text; }

  handle(method: string, rel: string, query: URLSearchParams, b: Record<string, any>, perms: string[], runOperations: string[] = []): PReply | null {
    const need = (p: string): PReply | null => (perms.includes(p) ? null : err(403, "forbidden", `You need the ${p} permission.`));
    if (rel === "/pipelines/step-types" && method === "GET") {
      const d = need("dbt:read");
      if (d) return d;
      const dbt = (type: string, label: string) => ({ type, label, kind: "dbt", requires: [], enabled: true, params_schema: { type: "object", properties: { select: { type: "string" }, exclude: { type: "string" } } } });
      return { status: 200, body: { items: [
        dbt("dbt.build", "dbt build"), dbt("dbt.run", "dbt run"), dbt("dbt.test", "dbt test"), dbt("dbt.seed", "dbt seed"), dbt("dbt.snapshot", "dbt snapshot"),
        dbt("dbt.source_freshness", "Source freshness"),
        { type: "dbt.run_operation", label: "dbt run-operation", kind: "dbt", requires: ["pipeline:run_operation"], enabled: true, params_schema: {
          type: "object",
          required: ["macro"],
          properties: {
            macro: { type: "string", pattern: "^[a-z_][a-z0-9_]{0,63}$", description: "a project macro, listed in `run_operations` of egret.yml; no package prefix, no template" },
            args: {
              type: "object", maxProperties: 32,
              propertyNames: { pattern: "^[A-Za-z_][A-Za-z0-9_]{0,63}$" },
              additionalProperties: { oneOf: [
                { type: "string", maxLength: 1024, description: "no { or }, no control character; may use {{ var }}" },
                { type: "integer" },
                { type: "boolean" },
                { type: "array", maxItems: 100, items: { oneOf: [
                  { type: "string", maxLength: 1024 }, { type: "integer" }, { type: "boolean" },
                ] } },
              ] },
              description: "at most 16 KiB once encoded; no nested object, no float, no null; secret() is refused",
            },
          },
          additionalProperties: false,
        } },
        { type: "wait_asset", label: "Wait for asset", kind: "asset", requires: [], enabled: true, params_schema: { type: "object", properties: { soft_fail: SOFT_FAIL } } },
        { type: "notify", label: "Notify", kind: "notify", requires: [], enabled: true, params_schema: {
          type: "object",
          required: ["channel"],
          properties: {
            channel: { enum: ["email", "slack", "webhook"] },
            to: { type: "string", description: "email: an address, or the id of a user who is a member of the workspace; slack: a channel, #name or its id" },
            url: { type: "string", maxLength: 2048, description: "webhook: an https address, written as it is (no variable, no secret)" },
            secret: { type: "string", maxLength: 128, description: "webhook: the name of a workspace secret that signs the body (X-Egret-Signature); the author needs workflow:use_secrets" },
            message: { type: "string", maxLength: 2000 },
            when: { enum: ["failure", "success", "always"], default: "failure" },
          },
          additionalProperties: false,
        } },
        ...ENGINE_TYPES.map((t) => ({ ...t, enabled: this.engineKinds, disabled_reason: this.engineKinds ? null : "kind_not_supported" })),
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
      return { status: 200, body: validateSpec(spec, this.engineKinds, runOperations, this.declaredExternal) };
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
