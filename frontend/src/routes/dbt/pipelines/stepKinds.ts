import type { DbtPipelineIssue, DbtStepKind, DbtStepTypeDto } from "@/api/generated/model";

/** Pure helpers for the step kinds of R1.5 (sql, http, wait, script): no React, no network. */

/** The order of the groups in the type picker. */
export const KIND_ORDER: DbtStepKind[] = ["dbt", "sql", "http", "wait", "script", "notify", "asset"];

export const KIND_LABEL: Record<DbtStepKind, string> = {
  dbt: "dbt",
  sql: "SQL",
  http: "HTTP",
  wait: "Wait",
  script: "Script",
  notify: "Notify",
  asset: "Asset",
};

/** The kind of a step type, for a run step the server did not label (an older run). */
export function kindOfType(type: string | null | undefined): DbtStepKind | null {
  if (!type) return null;
  if (type === "wait_asset") return "asset";
  if (type === "notify") return "notify";
  const head = type.split(".")[0] as DbtStepKind;
  return KIND_ORDER.includes(head) ? head : null;
}

/** Why a type is switched off, in words. An unknown reason is shown as a generic sentence, never as a raw code. */
/** Every step kind has text params the run renders (`select`, `exclude`, `asset`, `message`, `sql`, `url`…). */
export const rendersTemplates = (type: string | null | undefined): boolean => kindOfType(type) !== null;

export const DISABLED_TEXT: Record<string, string> = {
  kind_not_supported: "Not available on this server yet",
  script_disabled: "Container scripts are off for this workspace",
  engine_runtime_required: "Needs the Workflows engine",
};
export const disabledText = (reason: string | null | undefined): string => (reason ? (DISABLED_TEXT[reason] ?? "Not available here") : "");

export type TypeItem = Pick<DbtStepTypeDto, "type" | "label" | "kind" | "enabled" | "disabled_reason"> & { params_schema?: DbtStepTypeDto["params_schema"] };

/** The types grouped by kind, groups in `KIND_ORDER`, types in the order the server sent them. Empty groups are left out. */
export function groupTypes<T extends { kind: DbtStepKind }>(items: T[]): { kind: DbtStepKind; items: T[] }[] {
  return KIND_ORDER.map((kind) => ({ kind, items: items.filter((t) => t.kind === kind) })).filter((g) => g.items.length > 0);
}

/** The words for the codes of the new kinds, shown at the field they name. */
export const ENGINE_ISSUE_TEXT: Record<string, string> = {
  kind_not_supported: "This kind of step cannot run on this server yet. Pick another type, or ask an administrator.",
  timeout_required: "Set a time limit in seconds.",
  connection_unknown: "This workspace has no connection with that name.",
  connection_not_permitted: "You are not allowed to use this connection.",
  host_not_allowed: "This address is not allowed. Steps cannot call internal hosts.",
  http_url_origin_templated: "Write the scheme, host and port of the address as they are. A variable is for the path and the query only.",
  template_not_rendered_here: "A variable is filled in only in a text value of the step itself (the address path or query, the body, a selector). Inside a list or an object, such as headers, env or commands, only a secret is allowed.",
  script_disabled: "Container scripts are switched off for this workspace, or you lack the pipeline:script permission.",
  image_not_allowed: "This image is not on the workspace's list of allowed images.",
  slack_not_configured: "This workspace has no Slack app yet. The step fails when it runs until an administrator sets one up in Settings, Notifications.",
  secret_not_permitted: "Using a secret needs the workflow:use_secrets permission.",
  location_unknown: "This workspace has no storage connection with that name.",
  key_invalid: "The object key must be a plain path: no .. or empty segment, no backslash.",
  asset_condition_empty: "An all or any condition needs at least one asset.",
  asset_condition_too_deep: "A condition can nest at most four levels deep.",
  asset_condition_too_large: "A condition can have at most 32 assets.",
  asset_condition_ambiguous: "Use either asset or condition, not both; a condition node is one of asset, all or any.",
};

const LOCATION_NOT_PERMITTED_TEXT = {
  location: "The account running the step may not read storage: it lacks the platform storage:read permission. Give the run's service account storage:read.",
  key: "This key is inside a prefix the platform keeps for its own data. Use another key.",
};

/** The docs section on `wait.object` storage permissions. */
export const WAIT_OBJECT_PERMISSIONS_DOCS_URL = "https://egret-data.github.io/docs/platform/explore/dbt-studio/pipelines#storage-permissions-for-waitobject";

/** The codes a `wait.object` step can fail with at run time, in words. Validation shares `location_unknown` and `key_invalid`. */
export const WAIT_OBJECT_RUN_ERROR_TEXT: Record<string, string> = {
  location_not_permitted: "The run-as service account of this environment lacks the platform storage:read permission. A platform admin must grant it (for example the data_steward role).",
  location_unknown: ENGINE_ISSUE_TEXT.location_unknown,
  key_invalid: ENGINE_ISSUE_TEXT.key_invalid,
  storage_unavailable: "The storage could not be reached after three tries. Check the storage connection, then rerun.",
};

export interface RunErrorText {
  text: string;
  code: string;
  known: boolean;
  docsUrl?: string;
}

/** A run's error in words, keeping the raw code for support (`null` when there is none). An unknown code stays the server's own text. */
export function runErrorText(error: string | null | undefined): RunErrorText | null {
  const code = error?.trim();
  if (!code) return null;
  const known = WAIT_OBJECT_RUN_ERROR_TEXT[code];
  if (!known) return { text: code, code, known: false };
  return { text: known, code, known: true, ...(code === "location_not_permitted" ? { docsUrl: WAIT_OBJECT_PERMISSIONS_DOCS_URL } : {}) };
}

/** A sentence for an issue of one of the new codes; `null` when the code is not one of them. */
export function engineIssueText(issue: DbtPipelineIssue): string | null {
  if (issue.code === "location_not_permitted") return issue.path.endsWith("params.key") ? LOCATION_NOT_PERMITTED_TEXT.key : LOCATION_NOT_PERMITTED_TEXT.location;
  if (issue.code === "limit_exceeded" && issue.path.endsWith("params.timeout_s")) return "The time limit is outside what this kind of step allows.";
  if (issue.code === "asset_unknown") {
    const message = issue.message.replace(/`/g, "").trim();
    if (message && !/^[a-z][a-z0-9_]*$/.test(message)) return message;
    return issue.path.includes(".condition") || issue.path.startsWith("triggers[")
      ? "Name an asset, or declare the external asset in this project first."
      : "Choose an asset to wait for.";
  }
  // The same code covers an `all`/`any` left empty and a trigger with neither `asset` nor `condition`.
  if (issue.code === "asset_condition_empty") {
    if (/give\s+`?asset`?\s+or\s+`?condition`?/i.test(issue.message)) return "Give an asset or a condition.";
    return ENGINE_ISSUE_TEXT.asset_condition_empty;
  }
  // A param the server refuses (a template that does not render, a missing or unknown param): its message names the param.
  if (issue.code === "param_invalid" && issue.message) return issue.message.replace(/`/g, "");
  return ENGINE_ISSUE_TEXT[issue.code] ?? null;
}

// ── params_schema → form ────────────────────────────────────────────────────

type Json = Record<string, unknown>;

export type FieldKind = "string" | "text" | "integer" | "enum" | "list" | "ints" | "map" | "boolean";

export interface SchemaField {
  key: string;
  kind: FieldKind;
  label: string;
  required: boolean;
  description?: string;
  min?: number;
  max?: number;
  default?: unknown;
  options?: string[];
  pattern?: string;
}

const LABELS: Record<string, string> = {
  sql: "SQL",
  url: "URL",
  timeout_s: "Time limit (seconds)",
  interval_s: "Check every (seconds)",
  duration_s: "Wait for (seconds)",
  until: "Wait until (HH:MM)",
  expect: "Accepted status codes",
  commands: "Commands (one per line)",
  headers: "Headers (name: value, one per line)",
  env: "Environment (NAME=value, one per line)",
  location: "Storage location",
  key: "Object key or prefix (ends with /)",
  min_size_bytes: "Minimum size (bytes)",
  soft_fail: "Skip the rest if this times out",
};
const label = (key: string) => LABELS[key] ?? key.charAt(0).toUpperCase() + key.slice(1).replace(/_/g, " ");

/** Keys the schema may not say, that the editor shows first. */
const FIRST = ["connection", "catalog", "method", "url", "location", "key", "image", "commands", "sql", "duration_s", "until", "timezone", "interval_s"];

const isObj = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);

/**
 * The fields of a `params_schema` the generated form can draw. A property of a shape it cannot draw
 * (an object with free keys that is not a string map) is left out, not guessed; `timeout_s` goes last.
 */
export function schemaFields(schema: unknown): SchemaField[] {
  if (!isObj(schema) || !isObj(schema.properties)) return [];
  const required = new Set(Array.isArray(schema.required) ? (schema.required as string[]) : []);
  const out: SchemaField[] = [];
  for (const [key, raw] of Object.entries(schema.properties)) {
    if (!isObj(raw)) continue;
    const base = { key, label: label(key), required: required.has(key), description: typeof raw.description === "string" ? raw.description : undefined, default: raw.default };
    if (Array.isArray(raw.enum)) {
      out.push({ ...base, kind: "enum", options: raw.enum.map(String) });
    } else if (raw.type === "boolean") {
      out.push({ ...base, kind: "boolean" });
    } else if (raw.type === "integer") {
      out.push({ ...base, kind: "integer", min: typeof raw.minimum === "number" ? raw.minimum : undefined, max: typeof raw.maximum === "number" ? raw.maximum : undefined });
    } else if (raw.type === "string") {
      const long = typeof raw.maxLength === "number" && raw.maxLength >= 1000;
      out.push({ ...base, kind: long || key === "body" ? "text" : "string", pattern: typeof raw.pattern === "string" ? raw.pattern : undefined });
    } else if (raw.type === "array" && isObj(raw.items) && raw.items.type === "string") {
      out.push({ ...base, kind: "list" });
    } else if (raw.type === "array" && isObj(raw.items) && raw.items.type === "integer") {
      out.push({ ...base, kind: "ints" });
    } else if (raw.type === "object" && isObj(raw.additionalProperties) && raw.additionalProperties.type === "string") {
      out.push({ ...base, kind: "map" });
    }
  }
  const rank = (f: SchemaField) => (f.key === "timeout_s" ? 1000 : FIRST.includes(f.key) ? FIRST.indexOf(f.key) : 100);
  return out.sort((a, b) => rank(a) - rank(b));
}

/** The time-limit bounds of a type: `max` is what the form blocks above. Types without `timeout_s` have none. */
export function timeoutBounds(schema: unknown): { max: number; default?: number } | null {
  const f = schemaFields(schema).find((x) => x.key === "timeout_s");
  if (!f || f.max === undefined) return null;
  return { max: f.max, default: typeof f.default === "number" ? f.default : undefined };
}

/** The params a new step of the type starts with: the default of every required property that has one (`timeout_s`). */
export function defaultParams(schema: unknown): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const f of schemaFields(schema)) if (f.required && f.default !== undefined) out[f.key] = f.default;
  return out;
}

/** "5 min", "2 h", "48 h"; seconds for anything that is not a whole minute. */
export function durationText(seconds: number): string {
  if (seconds >= 3600 && seconds % 3600 === 0) return `${seconds / 3600} h`;
  if (seconds >= 60 && seconds % 60 === 0) return `${seconds / 60} min`;
  return `${seconds} s`;
}

/** The message for a whole number typed in a box with bounds; `null` when it is fine. `seconds` adds the unit to the maximum. */
export function integerProblem(raw: string, min: number, max: number | undefined, seconds: boolean): string | null {
  const n = Number(raw);
  if (raw.trim() === "" || !Number.isInteger(n)) return "Enter a whole number.";
  if (n < min) return `At least ${min}.`;
  if (max !== undefined && n > max) return seconds ? `At most ${max} seconds (${durationText(max)}).` : `At most ${max}.`;
  return null;
}

// ── text ⇄ value for the list and map boxes ─────────────────────────────────

export const linesToList = (text: string): string[] => text.split("\n").map((l) => l.trim()).filter(Boolean);

export function intsFromText(text: string): number[] | null {
  const parts = text.split(/[,\s]+/).filter(Boolean);
  const nums = parts.map(Number);
  return nums.every((n) => Number.isInteger(n)) ? nums : null;
}

/** `Name: value` or `NAME=value` per line; a line without the separator is dropped. */
export function linesToMap(text: string, sep: ":" | "="): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of text.split("\n")) {
    const i = line.indexOf(sep);
    if (i <= 0) continue;
    const k = line.slice(0, i).trim();
    if (k) out[k] = line.slice(i + 1).trim();
  }
  return out;
}

export const mapToLines = (m: unknown, sep: ":" | "="): string =>
  isObj(m) ? Object.entries(m).map(([k, v]) => `${k}${sep === ":" ? ": " : "="}${String(v)}`).join("\n") : "";

export const mapSeparator = (key: string): ":" | "=" => (key === "headers" ? ":" : "=");

/** The one line under a step of a new kind in the step list. */
export function engineSummary(type: string, p: Record<string, unknown>): string {
  const s = (v: unknown) => (typeof v === "string" ? v : "");
  const limit = typeof p.timeout_s === "number" ? ` · up to ${durationText(p.timeout_s)}` : "";
  switch (type) {
    case "sql.query":
      return `${s(p.connection) || "no connection yet"}${limit}`;
    case "http.request":
      return `${s(p.method) || "GET"} ${s(p.url) || "no URL yet"}${limit}`;
    case "wait.time":
      return `${typeof p.duration_s === "number" ? `for ${durationText(p.duration_s)}` : s(p.until) ? `until ${s(p.until)}` : "no time yet"}${limit}`;
    case "wait.sql":
      return `${s(p.connection) || "no connection yet"}${limit}`;
    case "wait.http":
      return `${s(p.url) || "no URL yet"}${limit}`;
    case "wait.object": {
      const key = s(p.key);
      const shown = key.length > 80 ? `${key.slice(0, 79)}…` : key;
      return `${s(p.location) || "no location yet"} / ${shown || "no key yet"}${limit}`;
    }
    case "script.container":
      return `${s(p.image) || "no image yet"}${limit}`;
    default:
      return "";
  }
}

/** The variables a step's text params can use, written `{{ name }}`. Shown as help under the step's params. */
export const TEMPLATE_VARS: { name: string; text: string }[] = [
  { name: "ds", text: "The partition day, YYYY-MM-DD (same as partition)." },
  { name: "partition", text: "The partition key of the run." },
  { name: "logical_date", text: "The day the run stands for." },
  { name: "data_interval_start", text: "Start of the data interval of the run." },
  { name: "data_interval_end", text: "End of the data interval of the run." },
  { name: "params.<name>", text: "A parameter given when the pipeline is started." },
  { name: "outputs.<step>.<key>", text: "An output of an earlier step. Checked when you validate; not available at run time yet." },
];
