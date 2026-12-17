/**
 * A small tokenizer-level scan of SQL Lab text for table aliases (KI-090).
 *
 * It answers two questions for the completion provider, both scoped to the
 * statement under the cursor:
 *  - what aliases are in scope (`FROM orders o` → `o` → `orders`), and
 *  - what dotted qualifier ends at the cursor (`o.`, `"o".`, `tpch.tiny.`).
 *
 * Strings, quoted identifiers, comments and subqueries are handled so text
 * inside them never becomes an alias. A subquery alias (`FROM (SELECT …) s`)
 * is recorded with a `null` target so `s.` can answer "no columns" instead of
 * falling back to an unrelated table.
 */

export type SqlTokenType = "ident" | "punct" | "string" | "number" | "other";

export interface SqlToken {
  type: SqlTokenType;
  /** Unescaped value for quoted identifiers; raw text otherwise. */
  value: string;
  quoted: boolean;
  start: number;
  end: number;
  /** Parenthesis nesting *outside* this token; `(` is at the outer depth and `)` too. */
  depth: number;
}

/** A table reference as written, unescaped and without surrounding quotes. */
export interface TableRef {
  parts: string[];
}

export type AliasTarget = TableRef | null;
export type AliasMap = Map<string, AliasTarget>;

export function tableRefKey(ref: TableRef): string {
  return ref.parts.join(".").toLowerCase();
}

const NON_ALIAS_KEYWORDS = new Set([
  "where", "on", "group", "order", "having", "limit", "offset", "fetch", "join",
  "inner", "left", "right", "full", "outer", "cross", "natural", "union", "except",
  "intersect", "using", "as", "select", "from", "into", "values", "with", "window",
  "qualify", "for", "returning", "set", "tablesample", "lateral", "and", "or",
  "when", "then", "else", "end", "by", "asc", "desc", "nulls", "partition", "over",
  "rows", "range", "distinct", "all", "not", "in", "is", "null", "true", "false",
  "exists", "between", "like", "ilike",
]);

export function tokenizeSql(sql: string): SqlToken[] {
  const tokens: SqlToken[] = [];
  const len = sql.length;
  let i = 0;
  let depth = 0;

  while (i < len) {
    const ch = sql[i];
    if (/\s/.test(ch)) { i++; continue; }

    // -- line comment
    if (ch === "-" && sql[i + 1] === "-") {
      i += 2;
      while (i < len && sql[i] !== "\n") i++;
      continue;
    }
    // /* block comment */ (nested, as Trino allows)
    if (ch === "/" && sql[i + 1] === "*") {
      let nest = 1;
      i += 2;
      while (i < len && nest > 0) {
        if (sql[i] === "/" && sql[i + 1] === "*") { nest++; i += 2; }
        else if (sql[i] === "*" && sql[i + 1] === "/") { nest--; i += 2; }
        else i++;
      }
      continue;
    }

    // single-quoted string literal
    if (ch === "'") {
      const start = i;
      i++;
      while (i < len) {
        if (sql[i] === "'") {
          if (sql[i + 1] === "'") { i += 2; continue; }
          i++;
          break;
        }
        if (sql[i] === "\\" && i + 1 < len) { i += 2; continue; }
        i++;
      }
      tokens.push({ type: "string", value: sql.slice(start, i), quoted: true, start, end: i, depth });
      continue;
    }

    // quoted identifier: "..." (Trino) or `...` (StarRocks / MySQL)
    if (ch === '"' || ch === "`") {
      const quote = ch;
      const start = i;
      let value = "";
      i++;
      while (i < len) {
        if (sql[i] === quote) {
          if (sql[i + 1] === quote) { value += quote; i += 2; continue; }
          i++;
          break;
        }
        value += sql[i];
        i++;
      }
      tokens.push({ type: "ident", value, quoted: true, start, end: i, depth });
      continue;
    }

    // unquoted identifier
    if (/[A-Za-z_$@]/.test(ch)) {
      const start = i;
      i++;
      while (i < len && /[A-Za-z0-9_$]/.test(sql[i])) i++;
      tokens.push({ type: "ident", value: sql.slice(start, i), quoted: false, start, end: i, depth });
      continue;
    }

    // number (consume decimal dots so `1.` is never read as a qualifier dot)
    if (/[0-9]/.test(ch)) {
      const start = i;
      i++;
      while (i < len && /[0-9.]/.test(sql[i])) i++;
      tokens.push({ type: "number", value: sql.slice(start, i), quoted: false, start, end: i, depth });
      continue;
    }

    if (ch === "(") {
      tokens.push({ type: "punct", value: "(", quoted: false, start: i, end: i + 1, depth });
      depth++;
      i++;
      continue;
    }
    if (ch === ")") {
      depth = Math.max(0, depth - 1);
      tokens.push({ type: "punct", value: ")", quoted: false, start: i, end: i + 1, depth });
      i++;
      continue;
    }

    if (ch === "." || ch === "," || ch === ";") {
      tokens.push({ type: "punct", value: ch, quoted: false, start: i, end: i + 1, depth });
      i++;
      continue;
    }

    tokens.push({ type: "other", value: ch, quoted: false, start: i, end: i + 1, depth });
    i++;
  }

  return tokens;
}

/** Range of the statement containing `offset` (semicolons outside strings/comments). */
export function statementRangeAt(sql: string, offset: number): { start: number; end: number } {
  const at = Math.max(0, Math.min(offset, sql.length));
  let start = 0;
  let end = sql.length;
  for (const t of tokenizeSql(sql)) {
    if (t.type !== "punct" || t.value !== ";") continue;
    if (t.end <= at) start = t.end;
    else if (t.start >= at) { end = t.start; break; }
  }
  return { start, end };
}

export function currentStatement(sql: string, offset: number): string {
  const { start, end } = statementRangeAt(sql, offset);
  return sql.slice(start, end);
}

function statementTokens(sql: string, offset: number): SqlToken[] {
  const { start, end } = statementRangeAt(sql, offset);
  return tokenizeSql(sql).filter((t) => t.start >= start && t.end <= end);
}

function isIdent(t: SqlToken | undefined): t is SqlToken {
  return !!t && t.type === "ident";
}

function isPunct(t: SqlToken | undefined, value: string): boolean {
  return !!t && t.type === "punct" && t.value === value;
}

function isKeyword(t: SqlToken | undefined, word: string): boolean {
  return !!t && t.type === "ident" && !t.quoted && t.value.toLowerCase() === word;
}

function closingParen(tokens: SqlToken[], openIdx: number): number {
  const openDepth = tokens[openIdx].depth;
  for (let i = openIdx + 1; i < tokens.length; i++) {
    if (isPunct(tokens[i], ")") && tokens[i].depth === openDepth) return i;
  }
  return tokens.length - 1;
}

function readDottedRef(tokens: SqlToken[], i: number): { ref: TableRef; next: number } | null {
  const first = tokens[i];
  if (!isIdent(first) || first.depth !== 0) return null;
  const parts = [first.value];
  let j = i + 1;
  while (isPunct(tokens[j], ".") && tokens[j].depth === 0 && isIdent(tokens[j + 1]) && tokens[j + 1].depth === 0) {
    parts.push(tokens[j + 1].value);
    j += 2;
  }
  return { ref: { parts }, next: j };
}

function consumeAlias(tokens: SqlToken[], i: number, aliases: AliasMap, target: AliasTarget): number {
  let k = i;
  let viaAs = false;
  if (isKeyword(tokens[k], "as")) { viaAs = true; k++; }
  const alias = tokens[k];
  if (!isIdent(alias) || alias.depth !== 0) return i;
  if (!alias.quoted && (NON_ALIAS_KEYWORDS.has(alias.value.toLowerCase()) || (viaAs && NON_ALIAS_KEYWORDS.has(alias.value.toLowerCase())))) {
    return i;
  }
  aliases.set(alias.value.toLowerCase(), target);
  return k + 1;
}

function parseTableSource(tokens: SqlToken[], i: number, aliases: AliasMap): number {
  const tok = tokens[i];
  if (!tok) return i;
  if (isPunct(tok, "(") && tok.depth === 0) {
    const close = closingParen(tokens, i);
    // Alias of a derived table: in scope by name but no columns to suggest.
    return consumeAlias(tokens, close + 1, aliases, null);
  }
  const parsed = readDottedRef(tokens, i);
  if (!parsed) return i;
  return consumeAlias(tokens, parsed.next, aliases, parsed.ref);
}

function parseTableList(tokens: SqlToken[], i: number, aliases: AliasMap): number {
  let next = i;
  for (;;) {
    const after = parseTableSource(tokens, next, aliases);
    if (after === next) return next;
    next = after;
    if (isPunct(tokens[next], ",") && tokens[next].depth === 0) { next++; continue; }
    return next;
  }
}

/** Aliases declared at the top level of one statement's tokens. */
export function aliasesInTokens(tokens: SqlToken[]): AliasMap {
  const aliases: AliasMap = new Map();
  let i = 0;
  while (i < tokens.length) {
    const tok = tokens[i];
    if (tok.depth === 0 && (isKeyword(tok, "from") || isKeyword(tok, "join"))) {
      const next = parseTableList(tokens, i + 1, aliases);
      i = Math.max(i + 1, next);
      continue;
    }
    i++;
  }
  return aliases;
}

/** Aliases in the statement containing `offset` (cursor offset in characters). */
export function aliasesAt(sql: string, offset: number): AliasMap {
  return aliasesInTokens(statementTokens(sql, offset));
}

/**
 * The dotted qualifier ending at the cursor: `o.` → `["o"]`,
 * `tpch.tiny.` → `["tpch", "tiny"]`. Null when the cursor is not after a dot
 * outside strings and comments.
 */
export function qualifierAt(sql: string, offset: number): string[] | null {
  const prefix = sql.slice(0, Math.max(0, Math.min(offset, sql.length)));
  const toks = tokenizeSql(prefix);
  let idx = toks.length - 1;
  if (idx < 0) return null;
  // A partial word typed after the dot (`o.col`): skip it to the dot.
  if (isIdent(toks[idx]) && isPunct(toks[idx - 1], ".") && toks[idx - 1].depth === toks[idx].depth) {
    idx -= 1;
  }
  const dot = toks[idx];
  if (!isPunct(dot, ".")) return null;
  const depth = dot.depth;
  const parts: string[] = [];
  let j = idx - 1;
  while (j >= 0 && isIdent(toks[j]) && toks[j].depth === depth) {
    parts.unshift(toks[j].value);
    if (j >= 2 && isPunct(toks[j - 1], ".") && toks[j - 1].depth === depth) {
      j -= 2;
    } else {
      break;
    }
  }
  return parts.length ? parts : null;
}
