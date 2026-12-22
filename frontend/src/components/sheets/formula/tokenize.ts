// Lexing for colours, argument tracking and F4 only — it mirrors how IronCalc reads a formula but never
// evaluates one (decision O1: recalculation is server-side). Pure; never throws; the tokens always tile the
// input exactly (`tokens.map(t => t.text).join("") === formula`).

export type TokenKind = "op" | "number" | "string" | "function" | "ref" | "name" | "bool" | "paren" | "comma" | "ws" | "unknown";

export type RefKind = "cell" | "range" | "column" | "row" | "structured";

export interface RefInfo {
  kind: RefKind;
  /** Sheet prefix of an A1-style ref (`Inputs!B2`), unquoted. */
  sheet: string | null;
  /** Structured refs: the table (tab) name, null for `[@Col]`. */
  tab: string | null;
  column: string | null;
  thisRow: boolean;
}

export interface Token {
  kind: TokenKind;
  text: string;
  start: number;
  end: number;
  unterminated?: boolean;
  ref?: RefInfo;
}

const CELL = String.raw`\$?[A-Za-z]{1,3}\$?\d+`;
const COL = String.raw`\$?[A-Za-z]{1,3}`;
const ROW = String.raw`\$?\d+`;
const A1_RE = new RegExp(`^(?:${CELL}(?::${CELL})?|${COL}:${COL}|${ROW}:${ROW})`);
const NUMBER_RE = /^(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?/;
const IDENT_RE = /^[A-Za-z_][A-Za-z0-9_.]*/;
const OPS = ["<>", "<=", ">=", "=", "<", ">", "+", "-", "*", "/", "^", "&", "%", ":"];

function a1Kind(text: string): RefKind {
  if (!text.includes(":")) return "cell";
  const [a] = text.split(":");
  if (/^\$?\d+$/.test(a)) return "row";
  if (/^\$?[A-Za-z]+$/.test(a)) return "column";
  return "range";
}

/** End index (exclusive) of a quoted run starting at `i` (which holds `quote`); `''` is an escaped quote. */
function quotedEnd(s: string, i: number, quote: string): { end: number; closed: boolean } {
  let j = i + 1;
  while (j < s.length) {
    if (s[j] === quote) {
      if (s[j + 1] === quote) {
        j += 2;
        continue;
      }
      return { end: j + 1, closed: true };
    }
    j++;
  }
  return { end: s.length, closed: false };
}

/** `[...]` with nesting (`[@[Unit price]]`); `'` escapes the next character. Returns null when unbalanced. */
function bracketEnd(s: string, i: number): number | null {
  let depth = 0;
  for (let j = i; j < s.length; j++) {
    const ch = s[j];
    if (ch === "'") {
      j++;
      continue;
    }
    if (ch === "[") depth++;
    else if (ch === "]") {
      depth--;
      if (depth === 0) return j + 1;
    }
  }
  return null;
}

function unescapeColumn(raw: string): string {
  return raw.replace(/'(.)/g, "$1");
}

function parseStructured(text: string, tab: string | null): RefInfo {
  // text is the bracket part only: `[@Net]`, `[Revenue]`, `[@[Unit price]]`, `[[Unit price]]`
  let inner = text.slice(1, -1);
  let thisRow = false;
  if (inner.startsWith("@")) {
    thisRow = true;
    inner = inner.slice(1);
  }
  if (inner.startsWith("[") && inner.endsWith("]")) inner = inner.slice(1, -1);
  return { kind: "structured", sheet: null, tab, column: unescapeColumn(inner), thisRow };
}

function unquoteName(raw: string): string {
  return raw.slice(1, -1).replace(/''/g, "'");
}

export function tokenize(formula: string): Token[] {
  const out: Token[] = [];
  const n = formula.length;
  let i = 0;
  const push = (kind: TokenKind, start: number, end: number, extra: Partial<Token> = {}) => {
    out.push({ kind, text: formula.slice(start, end), start, end, ...extra });
    i = end;
  };

  while (i < n) {
    const ch = formula[i];
    const rest = formula.slice(i);

    if (/\s/.test(ch)) {
      let j = i + 1;
      while (j < n && /\s/.test(formula[j])) j++;
      push("ws", i, j);
      continue;
    }

    if (ch === '"') {
      const { end, closed } = quotedEnd(formula, i, '"');
      push("string", i, end, closed ? {} : { unterminated: true });
      continue;
    }

    if (ch === "'") {
      const { end, closed } = quotedEnd(formula, i, "'");
      if (closed) {
        const name = unquoteName(formula.slice(i, end));
        if (formula[end] === "!") {
          const m = A1_RE.exec(formula.slice(end + 1));
          if (m !== null) {
            push("ref", i, end + 1 + m[0].length, { ref: { kind: a1Kind(m[0]), sheet: name, tab: null, column: null, thisRow: false } });
            continue;
          }
        } else if (formula[end] === "[") {
          const be = bracketEnd(formula, end);
          if (be !== null) {
            push("ref", i, be, { ref: parseStructured(formula.slice(end, be), name) });
            continue;
          }
        }
      }
      push("unknown", i, closed ? end : n);
      continue;
    }

    if (ch === "[") {
      const be = bracketEnd(formula, i);
      if (be !== null) {
        push("ref", i, be, { ref: parseStructured(formula.slice(i, be), null) });
        continue;
      }
      push("unknown", i, i + 1);
      continue;
    }

    const num = NUMBER_RE.exec(rest);
    // `2:5` is a row range, not a number followed by a colon.
    const row = new RegExp(`^${ROW}:${ROW}`).exec(rest);
    if (row !== null && /\d/.test(ch)) {
      push("ref", i, i + row[0].length, { ref: { kind: "row", sheet: null, tab: null, column: null, thisRow: false } });
      continue;
    }
    if (num !== null) {
      push("number", i, i + num[0].length);
      continue;
    }

    if (ch === "(" || ch === ")") {
      push("paren", i, i + 1);
      continue;
    }
    if (ch === "," || ch === ";") {
      push("comma", i, i + 1);
      continue;
    }

    if (ch === "$" || /[A-Za-z_]/.test(ch)) {
      const id = IDENT_RE.exec(rest);
      const after = id === null ? "" : formula[i + id[0].length];
      if (id !== null && after === "(") {
        push("function", i, i + id[0].length);
        continue;
      }
      if (id !== null && after === "!") {
        const m = A1_RE.exec(formula.slice(i + id[0].length + 1));
        if (m !== null) {
          push("ref", i, i + id[0].length + 1 + m[0].length, { ref: { kind: a1Kind(m[0]), sheet: id[0], tab: null, column: null, thisRow: false } });
          continue;
        }
      }
      if (id !== null && after === "[") {
        const be = bracketEnd(formula, i + id[0].length);
        if (be !== null) {
          push("ref", i, be, { ref: parseStructured(formula.slice(i + id[0].length, be), id[0]) });
          continue;
        }
      }
      const a1 = A1_RE.exec(rest);
      if (a1 !== null) {
        const endCh = formula[i + a1[0].length];
        // `A1B` or `A1.5` is a name, not a ref followed by something.
        if (endCh === undefined || !/[A-Za-z0-9_.]/.test(endCh)) {
          push("ref", i, i + a1[0].length, { ref: { kind: a1Kind(a1[0]), sheet: null, tab: null, column: null, thisRow: false } });
          continue;
        }
      }
      if (id !== null) {
        const upper = id[0].toUpperCase();
        push(upper === "TRUE" || upper === "FALSE" ? "bool" : "name", i, i + id[0].length);
        continue;
      }
    }

    const op = OPS.find((o) => rest.startsWith(o));
    if (op !== undefined) {
      push("op", i, i + op.length);
      continue;
    }
    push("unknown", i, i + 1);
  }
  return out;
}
