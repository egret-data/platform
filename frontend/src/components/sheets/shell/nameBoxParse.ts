/** What the name box can jump to. Rows and columns are zero-based, like the grids. */
export type Jump =
  | { kind: "cell"; tab?: string; r: number; c: number }
  | { kind: "range"; tab?: string; r0: number; c0: number; r1: number; c1: number }
  | { kind: "tab"; tab: string }
  /** A connected table, by its id; `tab` is the key of its sheet. */
  | { kind: "table"; tab: string; id: string }
  /** A chart on a sheet, the same way. */
  | { kind: "chart"; tab: string; id: string };

/** A connected table or a chart the box knows by name. */
export interface NamedTable {
  id: string;
  name: string;
  /** The key of its sheet. */
  tab: string;
}

export type ParseResult = { ok: true; jump: Jump } | { ok: false; error: string };

export interface NameBoxLimits {
  rows: number;
  cols: number;
}

const REF = /^\$?([A-Za-z]+)\$?(\d+)$/;

function columnIndex(letters: string): number {
  let n = 0;
  for (const ch of letters.toUpperCase()) n = n * 26 + (ch.charCodeAt(0) - 64);
  return n - 1;
}

function parseRef(text: string, limits: NameBoxLimits): { r: number; c: number } | string {
  const m = REF.exec(text);
  if (m === null) return `"${text}" is not a cell address. Try B5 or A1:D20.`;
  const c = columnIndex(m[1]);
  const r = Number(m[2]) - 1;
  if (r < 0) return "Rows start at 1.";
  if (r >= limits.rows) return `This sheet has ${limits.rows} rows.`;
  if (c >= limits.cols) return `This sheet has ${limits.cols} columns.`;
  return { r, c };
}

/** `'It''s'!A1` and `Sheet2!C3` → the tab name and what follows the `!`; null when there is no tab prefix. */
function splitTab(text: string): { tab: string; rest: string } | null {
  if (text.startsWith("'")) {
    let name = "";
    let i = 1;
    for (; i < text.length; i += 1) {
      if (text[i] === "'") {
        if (text[i + 1] === "'") {
          name += "'";
          i += 1;
          continue;
        }
        break;
      }
      name += text[i];
    }
    if (text[i] !== "'" || text[i + 1] !== "!") return null;
    return { tab: name, rest: text.slice(i + 2) };
  }
  const bang = text.indexOf("!");
  return bang <= 0 ? null : { tab: text.slice(0, bang), rest: text.slice(bang + 1) };
}

/**
 * Reads what the user typed in the name box: `B5`, `A1:D20`, `Sheet2!C3`, `'Sheet 2'!C3`, a table's name or a tab's. A cell comes first
 * (a table named Q1 is reached from the list), then a table: a sheet and the table that fills it have one name, and the table is meant.
 * A chart comes last: its sheet may be named after it. Of two charts with one name the first is meant; the list has both.
 */
export function parseNameBox(input: string, tabNames: string[], limits: NameBoxLimits, tables: readonly NamedTable[] = [], charts: readonly NamedTable[] = []): ParseResult {
  const kinds = [...(tables.length > 0 ? ["table"] : []), ...(charts.length > 0 ? ["chart"] : [])];
  const text = input.trim();
  if (text === "") return { ok: false, error: `Type a cell such as B5, a range such as A1:D20, or a ${[...kinds, "tab"].join(", ").replace(/, tab$/, " or tab")} name.` };
  if (text.startsWith("=")) return { ok: false, error: "The name box takes an address, not a formula." };
  const findTab = (name: string) => tabNames.find(t => t.toLowerCase() === name.toLowerCase());

  let tab: string | undefined;
  let body = text;
  const prefixed = splitTab(text);
  if (prefixed !== null) {
    tab = findTab(prefixed.tab);
    if (tab === undefined) return { ok: false, error: `There is no tab named "${prefixed.tab}".` };
    body = prefixed.rest.trim();
  }

  const parts = body.split(":");
  if (parts.length <= 2 && parts.every(p => REF.test(p.trim()))) {
    const a = parseRef(parts[0].trim(), limits);
    if (typeof a === "string") return { ok: false, error: a };
    const withTab = tab === undefined ? {} : { tab };
    if (parts.length === 1) return { ok: true, jump: { kind: "cell", ...withTab, r: a.r, c: a.c } };
    const b = parseRef(parts[1].trim(), limits);
    if (typeof b === "string") return { ok: false, error: b };
    return { ok: true, jump: { kind: "range", ...withTab, r0: Math.min(a.r, b.r), c0: Math.min(a.c, b.c), r1: Math.max(a.r, b.r), c1: Math.max(a.c, b.c) } };
  }

  if (tab === undefined) {
    const table = tables.find(t => t.name.toLowerCase() === text.toLowerCase());
    if (table !== undefined) return { ok: true, jump: { kind: "table", tab: table.tab, id: table.id } };
    const named = findTab(text);
    if (named !== undefined) return { ok: true, jump: { kind: "tab", tab: named } };
    const chart = charts.find(t => t.name.toLowerCase() === text.toLowerCase());
    if (chart !== undefined) return { ok: true, jump: { kind: "chart", tab: chart.tab, id: chart.id } };
    // Looks like an address but is out of range (AAA1, A0): say what is wrong with it.
    const single = parseRef(text, limits);
    if (typeof single === "string" && REF.test(text)) return { ok: false, error: single };
    return { ok: false, error: `There is no ${["cell", ...kinds].join(", ")} or tab named "${text}".` };
  }
  return { ok: false, error: `"${body}" is not a cell address. Try ${prefixed?.tab ?? ""}!B5.` };
}

/** `B5`, or `A1:D20` for a range (top-left first). */
export function formatAddress(r0: number, c0: number, r1 = r0, c1 = c0): string {
  const letters = (c: number) => {
    let n = c + 1;
    let s = "";
    while (n > 0) {
      s = String.fromCharCode(65 + ((n - 1) % 26)) + s;
      n = Math.floor((n - 1) / 26);
    }
    return s;
  };
  const one = (r: number, c: number) => `${letters(c)}${r + 1}`;
  return r0 === r1 && c0 === c1 ? one(r0, c0) : `${one(r0, c0)}:${one(r1, c1)}`;
}
