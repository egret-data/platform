/**
 * The `dbt.run_operation` step's params: pure helpers, no React.
 *
 * TODO(BE contract): the generated client has no `dbt.run_operation` step type and no `run_operations` on the
 * project policy yet. The rules and the messages below are the spec's "Shared format"
 * (docs/en/specs/2026-12-15-pipelines-step-run-operation-design.md), word for word. Drop the local types when `gen:api` has them.
 */

export const RUN_OPERATION_TYPE: string = "dbt.run_operation";
export const RUN_OPERATION_PERMISSION = "pipeline:run_operation";

export const MACRO_RE = /^[a-z_][a-z0-9_]{0,63}$/;
export const ARG_NAME_RE = /^[A-Za-z_][A-Za-z0-9_]{0,63}$/;
export const MAX_ARGS = 32;
export const MAX_LIST = 100;
export const MAX_STRING = 1024;
export const MAX_ARGS_BYTES = 16 * 1024;

export const MSG = {
  macroRequired: "macro is required",
  macroPlain: "macro must be a plain macro name: lowercase letters, digits and _ (no package prefix)",
  macroNotAllowed: "macro is not listed in run_operations of egret.yml",
  argsObject: "args must be an object",
  argsMax: "args has at most 32 keys",
  argName: "an args name must be letters, digits and _",
  argValue: "an args value must be a string, an integer, a boolean or a list of those",
  argBrace: "an args value cannot hold { or }",
  argControl: "an args value cannot hold a control character",
  argLong: "an args string is at most 1024 characters",
  secret: "secret() cannot be used in a run_operation",
  argsBig: "args are over 16 KiB",
  listMax: "a list has at most 100 items",
} as const;

export type ArgKind = "string" | "integer" | "boolean" | "list" | "raw";
/** One line of the args editor. `list` keeps one item per line in `value`. `raw` is a value the editor cannot draw, kept as it came. */
export interface ArgRow {
  name: string;
  kind: ArgKind;
  value: string;
  raw?: unknown;
}

const SECRET = /secret\s*\(/i;
// eslint-disable-next-line no-control-regex
const CONTROL = /[\u0000-\u001f\u007f]/;
const TEMPLATE = /\{\{[^{}]*\}\}/g;

export function macroProblem(macro: unknown): string | null {
  if (typeof macro !== "string" || macro === "") return MSG.macroRequired;
  if (SECRET.test(macro)) return MSG.secret;
  return MACRO_RE.test(macro) ? null : MSG.macroPlain;
}

const isScalar = (v: unknown) => typeof v === "string" || typeof v === "boolean" || (typeof v === "number" && Number.isSafeInteger(v));

export function rowsFromArgs(args: unknown): { rows: ArgRow[]; problem: string | null } {
  if (args === undefined) return { rows: [], problem: null };
  if (args === null || typeof args !== "object" || Array.isArray(args)) return { rows: [], problem: MSG.argsObject };
  const rows = Object.entries(args as Record<string, unknown>).map(([name, v]): ArgRow => {
    if (typeof v === "string") return { name, kind: "string", value: v };
    if (typeof v === "boolean") return { name, kind: "boolean", value: String(v) };
    if (typeof v === "number" && Number.isSafeInteger(v)) return { name, kind: "integer", value: String(v) };
    if (Array.isArray(v) && v.every((x) => typeof x === "string")) return { name, kind: "list", value: v.join("\n") };
    return { name, kind: "raw", value: "", raw: v };
  });
  return { rows, problem: null };
}

const items = (value: string) => value.split("\n").map((s) => s.trim()).filter((s) => s !== "");
const INT = /^-?\d+$/;

function valueOf(r: ArgRow): unknown {
  switch (r.kind) {
    case "raw": return r.raw;
    case "boolean": return r.value === "true" ? true : r.value === "false" ? false : r.value;
    case "integer": return INT.test(r.value) && Number.isSafeInteger(Number(r.value)) ? Number(r.value) : r.value;
    case "list": return items(r.value);
    default: return r.value;
  }
}

/** The `args` object the rows stand for. A row with no name is not in it yet. */
export function argsFromRows(rows: ArgRow[]): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const r of rows) if (r.name !== "") out[r.name] = valueOf(r);
  return out;
}

function stringProblem(s: string): string | null {
  if (SECRET.test(s)) return MSG.secret;
  if (CONTROL.test(s)) return MSG.argControl;
  if (s.replace(TEMPLATE, "").search(/[{}]/) >= 0) return MSG.argBrace;
  if (s.length > MAX_STRING) return MSG.argLong;
  return null;
}

function rawProblem(v: unknown): string | null {
  if (isScalar(v)) return typeof v === "string" ? stringProblem(v) : null;
  if (Array.isArray(v) && v.every(isScalar)) {
    if (v.length > MAX_LIST) return MSG.listMax;
    for (const x of v) if (typeof x === "string") { const p = stringProblem(x); if (p) return p; }
    return null;
  }
  return MSG.argValue;
}

/** The one message for a row, or null. `rows` is every row, to catch a name used twice. */
export function rowProblem(r: ArgRow, rows: ArgRow[]): string | null {
  if (!ARG_NAME_RE.test(r.name)) return MSG.argName;
  if (rows.filter((x) => x.name === r.name).length > 1) return `Two args are called ${r.name}. Give each its own name.`;
  switch (r.kind) {
    case "raw": return rawProblem(r.raw);
    case "boolean": return r.value === "true" || r.value === "false" ? null : MSG.argValue;
    case "integer": return INT.test(r.value) && Number.isSafeInteger(Number(r.value)) ? null : MSG.argValue;
    case "list": {
      const list = items(r.value);
      if (list.length > MAX_LIST) return MSG.listMax;
      for (const x of list) { const p = stringProblem(x); if (p) return p; }
      return null;
    }
    default: return stringProblem(r.value);
  }
}

/** A problem with the args as a whole: too many keys, too big. */
export function argsProblem(rows: ArgRow[]): string | null {
  if (rows.length > MAX_ARGS) return MSG.argsMax;
  const size = new TextEncoder().encode(JSON.stringify(argsFromRows(rows))).length;
  return size > MAX_ARGS_BYTES ? MSG.argsBig : null;
}
