import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import type { AssetCondition, DbtPipelineIssue, DbtPipelineRetry, DbtPipelineSpec, DbtPipelineStepDto, DbtStepType } from "@/api/generated/model";
import { defaultParams, engineIssueText, engineSummary } from "./stepKinds";
import { RUN_OPERATION_TYPE } from "./runOperationModel";

/** Pure helpers of the pipeline editor: no React, no network. */

export const STEP_LABEL: Record<string, string> = {
  "dbt.build": "dbt build",
  "dbt.run": "dbt run",
  "dbt.test": "dbt test",
  "dbt.seed": "dbt seed",
  "dbt.snapshot": "dbt snapshot",
  "dbt.source_freshness": "Source freshness",
  "dbt.run_operation": "dbt run-operation",
  wait_asset: "Wait for asset",
  notify: "Notify",
  "sql.query": "SQL query",
  "http.request": "HTTP request",
  "wait.time": "Wait for a time",
  "wait.sql": "Wait for SQL",
  "wait.http": "Wait for HTTP",
  "wait.object": "Wait for a file",
  "script.container": "Container script",
};

export const isDbtStep = (t: string) => t.startsWith("dbt.");
/** A dbt command that takes Select and Exclude: every dbt step but run-operation, which has a macro and args instead. */
export const takesSelector = (t: string) => isDbtStep(t) && t !== RUN_OPERATION_TYPE;

const str = (v: unknown) => (typeof v === "string" ? v : "");

/** The one line under a step's name in the list. */
export function stepSummary(step: DbtPipelineStepDto): string {
  const p = step.params ?? {};
  if (step.type === "wait_asset") {
    const h = typeof p.timeout_s === "number" ? ` up to ${p.timeout_s % 3600 === 0 ? `${p.timeout_s / 3600} h` : `${Math.round(p.timeout_s / 60)} min`}` : "";
    return `${str(p.asset) || "no asset yet"}${h}`;
  }
  if (step.type === RUN_OPERATION_TYPE) return str(p.macro) ? `macro ${str(p.macro)}` : "no macro yet";
  if (step.type === "notify") {
    const channel = str(p.channel);
    const when = str(p.when) || "failure";
    const whenText = when === "success" ? "on success" : when === "always" ? "always" : "on failure";
    if (channel === "email") return `Email ${str(p.to) || "no recipient yet"}, ${whenText}`;
    if (channel === "slack") return `Slack ${str(p.to) || "no channel yet"}, ${whenText}`;
    if (channel === "webhook") return `Webhook ${webhookHost(str(p.url)) || "no URL yet"}, ${whenText}`;
    return channel ? `Channel ${channel}` : "No channel yet";
  }
  if (/^(sql|http|wait|script)\./.test(step.type)) return engineSummary(step.type, p);
  const sel = str(p.select);
  const ex = str(p.exclude);
  return `${sel ? `select ${sel}` : "all models"}${ex ? `, exclude ${ex}` : ""}`;
}

/** The host of a webhook URL, never its path or query (those can hold a token). */
function webhookHost(raw: string): string {
  if (!raw.trim()) return "";
  try {
    return new URL(raw).host;
  } catch {
    return "";
  }
}

/** A free step id like `build_2`, so a new step never collides with a name in use. */
export function uniqueStepId(type: DbtStepType | string, steps: DbtPipelineStepDto[]): string {
  const base = type.startsWith("dbt.") ? type.slice(4).replace("source_freshness", "freshness") : type.replace("_asset", "").replace(".", "_");
  const used = new Set(steps.map((s) => s.id));
  if (!used.has(base)) return base;
  for (let n = 2; ; n++) if (!used.has(`${base}_${n}`)) return `${base}_${n}`;
}

/** A new step that runs after the last one, with the params its type needs to be valid. */
export function newStep(type: DbtStepType, steps: DbtPipelineStepDto[], schema?: unknown): DbtPipelineStepDto {
  const last = steps[steps.length - 1];
  // A type of R1.5 starts with the defaults of its `params_schema` (the time limit), so it is valid on that field.
  const params: Record<string, unknown> =
    type === "wait_asset"
      ? { asset: "", timeout_s: 3600 }
      : type === "notify"
        ? { channel: "email" }
        : type === "wait.object"
          ? { interval_s: 60, ...defaultParams(schema) }
          : defaultParams(schema);
  return { id: uniqueStepId(type, steps), type, params, ...(last ? { after: [last.id] } : {}) };
}

/** A new channel for a notify step: keep message/when, drop the old channel's target fields. */
export function setNotifyChannel(params: Record<string, unknown>, channel: string): Record<string, unknown> {
  const next: Record<string, unknown> = { channel };
  if ("message" in params) next.message = params.message;
  if ("when" in params) next.when = params.when;
  return next;
}

export function setStep(spec: DbtPipelineSpec, index: number, patch: Partial<DbtPipelineStepDto>): DbtPipelineSpec {
  const old = spec.steps[index];
  if (!old) return spec;
  const next = { ...old, ...patch };
  const steps = spec.steps.map((s, i) => {
    if (i === index) return next;
    // Renaming a step keeps the steps that wait for it pointing at it.
    return patch.id && patch.id !== old.id && s.after?.includes(old.id) ? { ...s, after: s.after.map((a) => (a === old.id ? patch.id! : a)) } : s;
  });
  return { ...spec, steps };
}

export function setParam(spec: DbtPipelineSpec, index: number, key: string, value: unknown): DbtPipelineSpec {
  const params = { ...(spec.steps[index]?.params ?? {}) };
  if (value === "" || value === undefined || (key === "soft_fail" && value === false)) delete params[key];
  else params[key] = value;
  return setStep(spec, index, { params });
}

/** A step's retry override; `undefined` removes the key so the pipeline default applies again. */
export function setStepRetry(step: DbtPipelineStepDto, retry: DbtPipelineRetry | undefined): DbtPipelineStepDto {
  const next = { ...step };
  if (retry === undefined) delete next.retry;
  else next.retry = retry;
  return next;
}

/** Removing a step also drops it from the `after` of the others, so no step waits for a ghost. */
export function removeStep(spec: DbtPipelineSpec, index: number): DbtPipelineSpec {
  const gone = spec.steps[index];
  if (!gone) return spec;
  return {
    ...spec,
    steps: spec.steps
      .filter((_, i) => i !== index)
      .map((s) => (s.after?.includes(gone.id) ? { ...s, after: s.after.filter((a) => a !== gone.id) } : s)),
  };
}

/** The step an issue points at: its `step_id`, else the index in a path like `steps[2].params.select`. */
export function issueStepIndex(issue: DbtPipelineIssue, spec: DbtPipelineSpec): number {
  if (issue.step_id) {
    const i = spec.steps.findIndex((s) => s.id === issue.step_id);
    if (i >= 0) return i;
  }
  const m = /^steps\[(\d+)\]/.exec(issue.path);
  const n = m ? Number(m[1]) : -1;
  return n >= 0 && n < spec.steps.length ? n : -1;
}

export const problemsText = (n: number) => (n === 0 ? "Valid" : n === 1 ? "1 problem" : `${n} problems`);

const YAML_TEXT = "The code is not valid YAML.";
const ISSUE_FALLBACK = "This pipeline has a problem here.";

/** A message a person can read: it has words, and is not a bare code or a parser's text with backticks. */
function readable(message: string | null | undefined): message is string {
  const m = (message ?? "").trim();
  return m !== "" && !/^[a-z][a-z0-9_]*$/.test(m) && !m.includes("`");
}

/**
 * The words for one problem of `validate`. `yaml_syntax` carries the parser's own text (backticks, "at line N
 * column M"), so it gets a sentence of ours; the place is shown by `issueWhere`. The server's other messages
 * are written in English; one that is only a code, or has backticks from a parser, is replaced.
 */
export function issueText(issue: DbtPipelineIssue): string {
  if (issue.code === "yaml_syntax") return YAML_TEXT;
  if (issue.code === "retry_invalid" && issue.message) return issue.message.replace(/`/g, "");
  const own = engineIssueText(issue);
  if (own) return own;
  return readable(issue.message) ? issue.message : ISSUE_FALLBACK;
}

/** The place of a syntax error that `convert` appends to its message: "(line L, column C)". */
export function syntaxPlace(message: string | null | undefined): string {
  const m = /\(line (\d+), column (\d+)\)\s*$/.exec(message ?? "");
  return m ? ` at line ${m[1]}, column ${m[2]}` : "";
}

/** Where an issue is, for a person: the line in the code, else the step and the path in the spec. */
export function issueWhere(issue: DbtPipelineIssue, spec: DbtPipelineSpec | null): string {
  if (issue.line) return issue.column ? `Line ${issue.line}, column ${issue.column}` : `Line ${issue.line}`;
  const i = spec ? issueStepIndex(issue, spec) : -1;
  const step = i >= 0 && spec ? `Step ${spec.steps[i].id}` : "";
  if (step && issue.path) return `${step} · ${issue.path}`;
  return step || issue.path || "";
}

/**
 * The Design list: one row per "level". A step with no `after` is level 0; any other is one level below its
 * deepest `after`. Steps in a row do not wait for each other (today they still run one at a time). Rows are
 * in the order the pipeline runs; inside a row, in file order. An unknown or circular `after` is ignored here:
 * `validate` reports it.
 */
export function stepRows(steps: DbtPipelineStepDto[]): number[][] {
  const byId = new Map(steps.map((s, i) => [s.id, i]));
  const level: number[] = [];
  const depth = (i: number, seen: Set<number>): number => {
    if (level[i] !== undefined) return level[i];
    if (seen.has(i)) return 0;
    seen.add(i);
    let d = 0;
    for (const a of steps[i].after ?? []) {
      const j = byId.get(a);
      if (j !== undefined && j !== i) d = Math.max(d, depth(j, seen) + 1);
    }
    seen.delete(i);
    return (level[i] = d);
  };
  steps.forEach((_, i) => depth(i, new Set()));
  const rows: number[][] = [];
  steps.forEach((_, i) => (rows[level[i]] ??= []).push(i));
  return rows.filter(Boolean);
}

export const MAX_STEPS = 30;
export const MIN_WAIT_MIN = 1;
export const MAX_WAIT_MIN = 2880;
/** `timeout_s` as whole minutes for the box (never rounds a short wait down to 0). */
export const timeoutMinutes = (seconds: number) => Math.max(MIN_WAIT_MIN, Math.ceil((Number.isFinite(seconds) ? seconds : 3600) / 60));

/** The params that survive a change of command: select and exclude stay between dbt commands, the rest go. */
export function keptParams(from: string, to: string, params: Record<string, unknown>): Record<string, unknown> {
  if (takesSelector(from) && takesSelector(to)) return { ...params };
  return from === to ? { ...params } : {};
}

/** One plain sentence for a call that did not work: not "syntax error" for everything. `doing` is e.g. "check the pipeline". */
export function callProblem(err: unknown, doing: string): string {
  if (err instanceof ApiError) {
    if (err.status === 501 || err.code === "not_implemented") return `The server cannot ${doing} yet.`;
    if (err.status === 401 || err.status === 403) return `You are not allowed to ${doing}.`;
    if (err.code === "yaml_syntax") return YAML_TEXT;
    if ((err.status === 400 || err.status === 422) && readable(err.message)) {
      return errorText(err, `Could not ${doing}. Check your connection and try again.`);
    }
    if (err.status >= 500) return `The server could not ${doing}. Try again in a moment.`;
  }
  return `Could not ${doing}. Check your connection and try again.`;
}

export const MAX_TRIGGER_LEAVES = 3;

type ConditionText = { text: string; hidden: number };

function isConditionGroup(node: unknown): boolean {
  if (!node || typeof node !== "object") return false;
  const obj = node as { all?: unknown; any?: unknown };
  return Array.isArray(obj.all) || Array.isArray(obj.any);
}

/** One condition node in words; nested groups are parenthesised by their parent. */
function conditionNode(node: unknown, budget: { left: number }): ConditionText {
  if (!node || typeof node !== "object") return { text: "", hidden: 0 };
  const obj = node as { asset?: unknown; all?: unknown; any?: unknown };
  if (typeof obj.asset === "string") {
    if (!obj.asset) return { text: "", hidden: 0 };
    if (budget.left <= 0) return { text: "", hidden: 1 };
    budget.left -= 1;
    return { text: obj.asset, hidden: 0 };
  }
  const all = Array.isArray(obj.all) ? obj.all : null;
  const list = all ?? (Array.isArray(obj.any) ? obj.any : null);
  if (!list) return { text: "", hidden: 0 };
  const isAll = all !== null;
  const parts: string[] = [];
  let hidden = 0;
  for (const child of list) {
    const r = conditionNode(child, budget);
    hidden += r.hidden;
    if (!r.text) continue;
    parts.push(isConditionGroup(child) ? `(${r.text})` : r.text);
  }
  if (!parts.length) return { text: "", hidden };
  return { text: `${isAll ? "all" : "any"} of: ${parts.join(", ")}`, hidden };
}

/** A condition trigger in words. `maxLeaves` caps the leaves shown; the rest are `+N more`. */
function conditionSummary(condition: AssetCondition | null | undefined, maxLeaves: number | null): { text: string; truncated: boolean } {
  if (!condition) return { text: "", truncated: false };
  const { text, hidden } = conditionNode(condition, { left: maxLeaves ?? Number.POSITIVE_INFINITY });
  if (!text) return { text: "", truncated: false };
  return hidden > 0 ? { text: `${text}, +${hidden} more`, truncated: true } : { text, truncated: false };
}

export type TriggerRow = { label: string; value: string; title?: string };

/** A short line for the Triggers card. */
export function triggersText(spec: DbtPipelineSpec): TriggerRow[] {
  const out: TriggerRow[] = [];
  for (const t of spec.triggers ?? []) {
    if (t.kind === "schedule") {
      out.push({ label: "Schedule", value: `${t.cron}, ${t.timezone}` });
      continue;
    }
    const asset = typeof t.asset === "string" ? t.asset.trim() : "";
    if (asset) {
      out.push({ label: "Asset trigger", value: `${asset}, same partition` });
      continue;
    }
    const capped = conditionSummary(t.condition, MAX_TRIGGER_LEAVES);
    if (!capped.text) {
      out.push({ label: "Asset trigger", value: "Asset trigger" });
      continue;
    }
    const title = capped.truncated ? conditionSummary(t.condition, null).text : undefined;
    out.push({ label: "Asset trigger", value: capped.text, ...(title ? { title } : {}) });
  }
  if (!(spec.triggers ?? []).length) out.push({ label: "Trigger", value: "Manual only" });
  out.push({ label: "Partition", value: spec.partition ? `Daily from ${spec.partition.start}, ${spec.partition.timezone}` : "Not partitioned" });
  if (spec.partition) out.push({ label: "Partition variable", value: `var('${spec.partition.partition_var ?? "egret_partition"}')` });
  out.push({ label: "Pool", value: spec.pool ?? "None" });
  return out;
}
