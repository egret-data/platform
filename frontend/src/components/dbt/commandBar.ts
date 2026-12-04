import type { DbtCommand, DbtStartInvocationRequest } from "@/api/generated/model";

/**
 * The command bar's grammar: `dbt <command> [--select <selector>] [flags]`.
 *
 * The server builds argv from an allowlist and never accepts a shell line
 * (spec §6), so this parses the line into the request the API takes and
 * refuses anything it cannot map, instead of sending it on.
 */
const COMMANDS: ReadonlyArray<{ words: string[]; command: DbtCommand }> = [
  { words: ["docs", "generate"], command: "docs_generate" },
  { words: ["build"], command: "build" },
  { words: ["run"], command: "run" },
  { words: ["test"], command: "test" },
  { words: ["seed"], command: "seed" },
  { words: ["snapshot"], command: "snapshot" },
  { words: ["compile"], command: "compile" },
  { words: ["parse"], command: "parse" },
  { words: ["deps"], command: "deps" },
  { words: ["ls"], command: "ls" },
  { words: ["list"], command: "ls" },
  { words: ["clean"], command: "clean" },
  { words: ["debug"], command: "debug" },
];

/** Boolean flags the line may carry, sent as `flags[name] = true`. */
const BOOLEAN_FLAGS = new Set(["full-refresh", "fail-fast", "warn-error", "empty", "store-failures"]);
/** Flags that take a value. `select` is lifted out of them into the request's own field. */
const VALUE_FLAGS = new Set(["select", "exclude", "vars", "threads", "target", "resource-type", "defer-state"]);

export type ParsedCommand =
  | { ok: true; request: DbtStartInvocationRequest }
  | { ok: false; error: string };

/** Split on spaces, keeping quoted runs (`--vars '{"a": 1}'`) whole. */
export function tokenize(line: string): string[] | null {
  const out: string[] = [];
  let cur = "";
  let quote: string | null = null;
  let has = false;
  for (const ch of line) {
    if (quote) {
      if (ch === quote) quote = null;
      else cur += ch;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      has = true;
    } else if (/\s/.test(ch)) {
      if (cur !== "" || has) out.push(cur);
      cur = "";
      has = false;
    } else {
      cur += ch;
    }
  }
  if (quote) return null;
  if (cur !== "" || has) out.push(cur);
  return out;
}

export function parseCommandLine(line: string): ParsedCommand {
  const tokens = tokenize(line.trim());
  if (tokens === null) return { ok: false, error: "A quote is not closed." };
  if (tokens[0]?.toLowerCase() === "dbt") tokens.shift();
  if (tokens.length === 0) return { ok: false, error: "Type a dbt command, for example: dbt build --select my_model" };

  const hit = COMMANDS.find((c) => c.words.every((w, i) => tokens[i]?.toLowerCase() === w));
  if (!hit) {
    return { ok: false, error: `"${tokens[0]}" is not a command dbt Studio can run. Use build, run, test, seed, snapshot, compile, parse, deps, ls, docs generate, clean or debug.` };
  }
  const rest = tokens.slice(hit.words.length);

  let select: string | undefined;
  const flags: Record<string, unknown> = {};
  for (let i = 0; i < rest.length; i++) {
    const tok = rest[i];
    // `-s` is dbt's short form of `--select`.
    const eq = tok.startsWith("--") ? tok.indexOf("=") : -1;
    const name = tok === "-s" ? "select" : tok.startsWith("--") ? tok.slice(2, eq < 0 ? undefined : eq) : null;
    if (name === null) {
      return { ok: false, error: `"${tok}" is not understood. Put selectors after --select, for example: dbt ${hit.words.join(" ")} --select my_model` };
    }
    if (BOOLEAN_FLAGS.has(name)) {
      flags[name] = true;
      continue;
    }
    if (!VALUE_FLAGS.has(name)) return { ok: false, error: `--${name} is not a flag dbt Studio accepts.` };
    // `--select a b c` (several selectors) is valid dbt: take words until the next flag.
    let value: string;
    if (eq >= 0) {
      value = tok.slice(eq + 1);
    } else {
      const words: string[] = [];
      while (i + 1 < rest.length && !rest[i + 1].startsWith("-")) words.push(rest[++i]);
      value = words.join(" ");
    }
    if (value === "") return { ok: false, error: `--${name} needs a value.` };
    if (name === "select") select = value;
    else flags[name] = name === "threads" && /^\d+$/.test(value) ? Number(value) : value;
  }

  const request: DbtStartInvocationRequest = { command: hit.command };
  if (select !== undefined) request.select = select;
  if (Object.keys(flags).length > 0) request.flags = flags;
  return { ok: true, request };
}

/** The line a request reads back as, for the history list. */
export function formatCommand(command: DbtCommand, select?: string | null): string {
  const name = command === "docs_generate" ? "docs generate" : command;
  return `dbt ${name}${select ? ` --select ${select}` : ""}`;
}

const historyKey = (user: string) => `egret:dbt:command-history:${user}`;
const HISTORY_MAX = 50;

/** The command bar's history: a per-viewer preference (FE-DATA-3), every access wrapped. */
export function loadHistory(user: string): string[] {
  try {
    const raw = localStorage.getItem(historyKey(user));
    const parsed: unknown = raw ? JSON.parse(raw) : [];
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === "string").slice(0, HISTORY_MAX) : [];
  } catch {
    return [];
  }
}

/** Newest first, no consecutive duplicates, capped. Returns the new list. */
export function pushHistory(user: string, line: string): string[] {
  const trimmed = line.trim();
  const prev = loadHistory(user);
  if (trimmed === "") return prev;
  const next = [trimmed, ...prev.filter((l) => l !== trimmed)].slice(0, HISTORY_MAX);
  try {
    localStorage.setItem(historyKey(user), JSON.stringify(next));
  } catch {
    /* storage full or blocked: the history is a convenience */
  }
  return next;
}
