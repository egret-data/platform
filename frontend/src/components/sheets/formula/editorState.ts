import { tokenize } from "./tokenize";
import type { FunctionDoc } from "./types";

export interface CompletionContext {
  start: number;
  end: number;
  prefix: string;
}

const NAME_CHARS = /[A-Za-z0-9._]/;
const SEPARATORS = "=(,+-*/^&<>;:%";

/** The word being typed at the caret where a function name may start; null in strings, after refs, mid-composition etc. */
export function completionContext(buffer: string, caret: number): CompletionContext | null {
  if (!buffer.trimStart().startsWith("=")) return null;
  const limit = Math.min(caret, buffer.length);
  let start = limit;
  while (start > 0 && NAME_CHARS.test(buffer[start - 1])) start--;
  if (start === limit) return null;
  const prefix = buffer.slice(start, limit);
  if (!/^[A-Za-z_]/.test(prefix)) return null;
  const inString = tokenize(buffer).some(
    (t) => t.kind === "string" && t.start < limit && (t.unterminated === true ? limit <= t.end : limit < t.end)
  );
  if (inString) return null;
  const before = start > 0 ? buffer[start - 1] : "";
  if (before !== "" && !SEPARATORS.includes(before) && !/\s/.test(before)) return null;
  if (/\s/.test(before)) {
    const prev = buffer.slice(0, start).trimEnd().at(-1);
    if (prev === undefined || !SEPARATORS.includes(prev)) return null;
  }
  if (buffer[limit] === "(") return null;
  return { start, end: limit, prefix };
}

/** Prefix matches first (shorter names first, then A→Z), then names that merely contain the text. Max `limit`. */
export function matchFunctions(functions: readonly FunctionDoc[], prefix: string, limit = 8): FunctionDoc[] {
  const p = prefix.toUpperCase();
  if (p === "") return [];
  const starts = functions.filter((f) => f.name.startsWith(p)).sort((a, b) => a.name.length - b.name.length || a.name.localeCompare(b.name));
  const contains = functions.filter((f) => !f.name.startsWith(p) && f.name.includes(p)).sort((a, b) => a.name.localeCompare(b.name));
  return [...starts, ...contains].slice(0, limit);
}

export interface ArgContext {
  fn: string;
  /** Zero-based index of the argument the caret is in. */
  index: number;
  start: number;
}

/** The innermost open call at the caret and which argument the caret is in; commas in strings or nested calls don't count. */
export function argContext(buffer: string, caret: number): ArgContext | null {
  if (!buffer.trimStart().startsWith("=")) return null;
  const stack: { fn: string | null; index: number; start: number }[] = [];
  let lastFn: { name: string; end: number } | null = null;
  for (const t of tokenize(buffer)) {
    if (t.start >= caret) break;
    if (t.kind === "function") {
      lastFn = { name: t.text, end: t.end };
    } else if (t.kind === "paren" && t.text === "(") {
      const isCall = lastFn !== null && lastFn.end === t.start;
      stack.push({ fn: isCall ? lastFn!.name : null, index: 0, start: t.start });
      lastFn = null;
    } else if (t.kind === "paren") {
      if (t.end <= caret) stack.pop();
    } else if (t.kind === "comma") {
      const top = stack.at(-1);
      if (top !== undefined) top.index++;
    }
  }
  for (let i = stack.length - 1; i >= 0; i--) {
    const f = stack[i];
    if (f.fn !== null) return { fn: f.fn.toUpperCase(), index: f.index, start: f.start };
  }
  return null;
}

/** Which documented argument an index lands on: a repeating last argument absorbs every later index. */
export function argAt(doc: FunctionDoc, index: number): number {
  if (doc.args.length === 0) return -1;
  if (index < doc.args.length) return index;
  return doc.args.at(-1)?.repeat === true ? doc.args.length - 1 : -1;
}
