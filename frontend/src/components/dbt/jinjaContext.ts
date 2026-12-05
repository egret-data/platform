/**
 * Where is the cursor inside a dbt model's Jinja, and what is under it?
 *
 * A pure scanner (no Monaco, no regexes over the whole text) so autocomplete and go-to-definition
 * share one reading of `{{ }}`, `{% %}` and `{# #}`. It follows Jinja's own lexing rules:
 *   - a quote opens a string only INSIDE a Jinja region; SQL quotes outside one mean nothing here,
 *     because Jinja renders `'{{ ref("a") }}'` too;
 *   - a closer (`}}`, `%}`) inside a string does not end the region;
 *   - a backslash escapes the next character in a string;
 *   - `{# #}` comments hold no calls.
 * An unterminated region (the user is mid-typing) runs to the end of the text.
 */

export interface JinjaRegion {
  open: "{{" | "{%";
  /** Offset of the first character after the opener (and its `-`/`+` whitespace flag). */
  innerStart: number;
  /** Offset of the closer, or the text length when the region is still open. */
  innerEnd: number;
  closed: boolean;
}

export interface StringArg {
  /** The literal's content, without quotes. */
  value: string;
  /** Offset of the first content character. */
  start: number;
  /** Offset just past the last content character. */
  end: number;
  quote: "'" | '"';
  /** False while the closing quote has not been typed. */
  complete: boolean;
}

export interface Call {
  /** `ref`, `source`, `dbt_utils.star`… */
  name: string;
  nameStart: number;
  nameEnd: number;
  /** One slot per argument; `null` when the argument is not a plain string literal. */
  args: (StringArg | null)[];
  /** The `(` has no matching `)` before the end of the scanned range. */
  open: boolean;
}

export function jinjaRegions(text: string): JinjaRegion[] {
  const regions: JinjaRegion[] = [];
  const n = text.length;
  let i = 0;
  while (i < n) {
    if (text[i] !== "{" || i + 1 >= n) {
      i++;
      continue;
    }
    const c = text[i + 1];
    if (c === "#") {
      const end = text.indexOf("#}", i + 2);
      i = end < 0 ? n : end + 2;
    } else if (c === "{" || c === "%") {
      const open = c === "{" ? "{{" : "{%";
      const closer = c === "{" ? "}}" : "%}";
      let j = i + 2;
      if (text[j] === "-" || text[j] === "+") j++;
      const innerStart = j;
      let quote: string | null = null;
      let end = -1;
      while (j < n) {
        const ch = text[j];
        if (quote) {
          if (ch === "\\") j++;
          else if (ch === quote) quote = null;
        } else if (ch === "'" || ch === '"') quote = ch;
        else if (ch === closer[0] && text[j + 1] === closer[1]) {
          end = j;
          break;
        }
        j++;
      }
      if (end < 0) {
        regions.push({ open, innerStart, innerEnd: n, closed: false });
        i = n;
      } else {
        // `-}}` strips whitespace: the dash is not part of the expression.
        const innerEnd = text[end - 1] === "-" || text[end - 1] === "+" ? end - 1 : end;
        regions.push({ open, innerStart, innerEnd: Math.max(innerStart, innerEnd), closed: true });
        i = end + 2;
      }
    } else i++;
  }
  return regions;
}

interface Frame {
  /** `""` for a bracket or a parenthesis that is not a call. */
  name: string;
  nameStart: number;
  nameEnd: number;
  args: (StringArg | null)[];
  argIndex: number;
  bracket: ")" | "]" | "}";
}

export interface ExprScan {
  calls: Call[];
  /** The scan ended inside a string literal. */
  str: StringArg | null;
  /** The identifier (maybe dotted) that touches the end of the range, outside any string. */
  word: { text: string; start: number } | null;
  /** The innermost open call (ref/source/…), or null. */
  innermost: Call | null;
  /** Which argument of `innermost` the end of the range is in. */
  argIndex: number;
}

const IDENT_START = /[A-Za-z_]/;
const IDENT_PART = /\w/;

/** Scan `text[from, to)` as one Jinja expression. */
export function scanExpr(text: string, from: number, to: number): ExprScan {
  const done: Call[] = [];
  const stack: Frame[] = [];
  let str: StringArg | null = null;
  let lastIdent: { text: string; start: number; end: number } | null = null;
  let word: ExprScan["word"] = null;
  let i = from;

  while (i < to) {
    const ch = text[i];
    if (ch === "'" || ch === '"') {
      let j = i + 1;
      let value = "";
      let complete = false;
      while (j < to) {
        if (text[j] === "\\" && j + 1 < to) {
          value += text[j + 1];
          j += 2;
          continue;
        }
        if (text[j] === ch) {
          complete = true;
          break;
        }
        value += text[j];
        j++;
      }
      const arg: StringArg = { value, start: i + 1, end: j, quote: ch, complete };
      const top = stack[stack.length - 1];
      if (top && top.args[top.argIndex] === undefined) top.args[top.argIndex] = arg;
      lastIdent = null;
      if (!complete) {
        str = arg;
        i = to;
      } else i = j + 1;
      continue;
    }
    if (IDENT_START.test(ch)) {
      let j = i + 1;
      for (;;) {
        while (j < to && IDENT_PART.test(text[j])) j++;
        if (j + 1 < to && text[j] === "." && IDENT_START.test(text[j + 1])) j++;
        else break;
      }
      lastIdent = { text: text.slice(i, j), start: i, end: j };
      i = j;
      continue;
    }
    if (ch === "(") {
      const callee = lastIdent && /^\s*$/.test(text.slice(lastIdent.end, i)) ? lastIdent : null;
      stack.push({
        name: callee?.text ?? "",
        nameStart: callee?.start ?? i,
        nameEnd: callee?.end ?? i,
        args: [],
        argIndex: 0,
        bracket: ")",
      });
      lastIdent = null;
    } else if (ch === "[" || ch === "{") {
      stack.push({ name: "", nameStart: i, nameEnd: i, args: [], argIndex: 0, bracket: ch === "[" ? "]" : "}" });
      lastIdent = null;
    } else if (ch === ")" || ch === "]" || ch === "}") {
      const top = stack[stack.length - 1];
      if (top && top.bracket === ch) {
        stack.pop();
        if (top.name) done.push(toCall(top, false));
      }
      lastIdent = null;
    } else if (ch === ",") {
      const top = stack[stack.length - 1];
      if (top) top.argIndex++;
      lastIdent = null;
    } else if (!/\s/.test(ch)) lastIdent = null;
    i++;
  }

  if (!str && lastIdent && lastIdent.end === to) word = { text: lastIdent.text, start: lastIdent.start };

  // Only a call (not a list or dict) directly around the end of the range has "an argument here".
  const top = stack[stack.length - 1];
  const innermost = top && top.name && top.bracket === ")" ? toCall(top, true) : null;
  const argIndex = innermost && top ? top.argIndex : 0;
  for (const f of stack) if (f.name) done.push(toCall(f, true));
  done.sort((a, b) => a.nameStart - b.nameStart);
  return { calls: done, str, word, innermost, argIndex };
}

function toCall(f: Frame, open: boolean): Call {
  const args: (StringArg | null)[] = [];
  for (let k = 0; k <= f.argIndex || k < f.args.length; k++) args.push(f.args[k] ?? null);
  return { name: f.name, nameStart: f.nameStart, nameEnd: f.nameEnd, args, open };
}

export type CompletionContext =
  | { kind: "ref"; prefix: string; start: number; end: number }
  | { kind: "source"; level: 0 | 1; source: string | null; prefix: string; start: number; end: number }
  | { kind: "macro"; prefix: string; start: number; end: number }
  /** Plain SQL, outside any Jinja: column names apply. */
  | { kind: "sql" };

/** What can be completed at `offset`, or `null` when nothing in dbt's vocabulary applies. */
export function completionContextAt(text: string, offset: number): CompletionContext | null {
  const region = jinjaRegions(text).find((r) => offset >= r.innerStart && offset <= r.innerEnd);
  if (!region) return { kind: "sql" };
  const s = scanExpr(text, region.innerStart, offset);
  if (s.str) {
    const call = s.innermost;
    const name = call?.name.split(".").pop();
    if (!call || (name !== "ref" && name !== "source") || call.name.includes(".")) return null;
    const a = s.str;
    if (name === "ref") return { kind: "ref", prefix: a.value, start: a.start, end: offset };
    if (s.argIndex > 1) return null;
    const first = call.args[0];
    return {
      kind: "source",
      level: s.argIndex === 0 ? 0 : 1,
      source: s.argIndex === 1 ? (first?.value ?? null) : null,
      prefix: a.value,
      start: a.start,
      end: offset,
    };
  }
  // A call's argument that is not a string yet (`ref(` + Ctrl+Space): quotes first.
  if (s.innermost && /^(ref|source)$/.test(s.innermost.name)) return null;
  const word = s.word;
  return { kind: "macro", prefix: word?.text ?? "", start: word?.start ?? offset, end: offset };
}

export type DefinitionTarget =
  | { kind: "ref"; name: string; package: string | null }
  | { kind: "source"; source: string; table: string }
  | { kind: "macro"; name: string; package: string | null };

/** What the cursor is on, for go-to-definition: a `ref`/`source` call or a macro call. */
export function definitionAt(text: string, offset: number): DefinitionTarget | null {
  for (const region of jinjaRegions(text)) {
    if (offset < region.innerStart || offset > region.innerEnd) continue;
    const s = scanExpr(text, region.innerStart, region.innerEnd);
    // The innermost call whose name or string argument contains the cursor.
    const hits = s.calls.filter((c) => {
      if (offset >= c.nameStart && offset <= c.nameEnd) return true;
      return c.args.some((a) => a && offset >= a.start && offset <= a.end);
    });
    const call = hits[hits.length - 1];
    if (!call) return null;
    const strings = call.args.filter((a): a is StringArg => a !== null).map((a) => a.value);
    if (call.name === "ref") {
      if (strings.length === 0) return null;
      return { kind: "ref", name: strings[strings.length - 1], package: strings.length > 1 ? strings[0] : null };
    }
    if (call.name === "source") {
      return strings.length >= 2 ? { kind: "source", source: strings[0], table: strings[1] } : null;
    }
    // Only the macro's own name is "on" the macro, not its arguments.
    if (offset < call.nameStart || offset > call.nameEnd) return null;
    const dot = call.name.lastIndexOf(".");
    return { kind: "macro", name: call.name.slice(dot + 1), package: dot < 0 ? null : call.name.slice(0, dot) };
  }
  return null;
}

/** Every `ref`/`source` the file names, for the column suggestions of plain SQL. */
export function referencedNodes(text: string): { refs: string[]; sources: { source: string; table: string }[] } {
  const refs = new Set<string>();
  const sources = new Map<string, { source: string; table: string }>();
  for (const region of jinjaRegions(text)) {
    for (const c of scanExpr(text, region.innerStart, region.innerEnd).calls) {
      const v = c.args.filter((a): a is StringArg => a !== null && a.complete).map((a) => a.value);
      if (c.name === "ref" && v.length > 0) refs.add(v[v.length - 1]);
      else if (c.name === "source" && v.length >= 2) sources.set(`${v[0]}.${v[1]}`, { source: v[0], table: v[1] });
    }
  }
  return { refs: [...refs], sources: [...sources.values()] };
}
