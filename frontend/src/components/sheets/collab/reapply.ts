// S5 §5.3: whether kept ops may be sent again, and the list the recovery banner shows. Pure functions.
import type { CellRange, StylePatch } from "@/api/generated/model";
import { tabOf } from "../grid/sheet/opTab";
import type { CellOp } from "../grid/sheet/types";
import { cellName, columnLetter } from "../grid/theme/sheetTheme";
import type { Unsent } from "./unsentStore";

/** The banner lists at most this many rows; one more row counts the rest. */
export const DESCRIBE_LIMIT = 500;

export interface OpRow {
  /** The tab key the op names; empty for the active tab. */
  tab: string;
  /** A1 cell or range, `3:5` rows, `C:D` columns, or empty for the whole tab. */
  cell: string;
  /** What I typed or did, in words. */
  text: string;
}

/**
 * True when no row, column, tab or object moved since the ops were made (`baseRev >= layout_rev`), so "B7" still
 * means the same cell. Anything that is not a revision number refuses.
 */
export function canReapply(u: Unsent, now: { layout_rev: number }): boolean {
  if (!Number.isFinite(u.baseRev) || !Number.isFinite(now.layout_rev) || u.baseRev < 0) return false;
  return u.baseRev >= now.layout_rev;
}

const plural = (n: number, one: string, many: string) => `${n.toLocaleString("en-US")} ${n === 1 ? one : many}`;

function rangeName(r: CellRange): string {
  const r0 = Math.min(r.r0, r.r1);
  const r1 = Math.max(r.r0, r.r1);
  const c0 = Math.min(r.c0, r.c1);
  const c1 = Math.max(r.c0, r.c1);
  const first = cellName(r0, c0);
  return r0 === r1 && c0 === c1 ? first : `${first}:${cellName(r1, c1)}`;
}

const lines = (at: number, count: number, name: (i: number) => string) =>
  count <= 1 ? name(at) : `${name(at)}:${name(at + count - 1)}`;

function styleText(style: StylePatch): string {
  const parts: string[] = [];
  const flag = (v: boolean | null | undefined, word: string) => {
    if (v === undefined) return;
    parts.push(v === true ? word[0]!.toUpperCase() + word.slice(1) : `not ${word}`);
  };
  flag(style.b, "bold");
  flag(style.i, "italic");
  flag(style.u, "underlined");
  if (style.num_fmt !== undefined) parts.push(style.num_fmt === null ? "automatic number format" : `number format ${style.num_fmt}`);
  if (style.h !== undefined) parts.push(style.h === null ? "default alignment" : `align ${style.h}`);
  if (style.v !== undefined) parts.push(style.v === null ? "default vertical alignment" : `align ${style.v}`);
  if (style.wrap !== undefined) parts.push(style.wrap === null ? "default wrapping" : `${style.wrap} text`);
  if (style.font !== undefined) parts.push(style.font === null ? "default font" : `font ${style.font}`);
  if (style.size !== undefined) parts.push(style.size === null ? "default size" : `size ${style.size}`);
  if (style.color !== undefined) parts.push(style.color === null ? "default text colour" : `text colour ${style.color}`);
  if (style.fill !== undefined) parts.push(style.fill === null ? "no fill" : `fill ${style.fill}`);
  flag(style.strike, "struck through");
  if (style.borders !== undefined) parts.push(style.borders === null ? "default borders" : "borders");
  const text = parts.join(", ");
  return text === "" ? "Formatted" : text[0]!.toUpperCase() + text.slice(1);
}

const CLEARED = { contents: "Cleared values", formats: "Cleared formatting", all: "Cleared values and formatting" } as const;
const COPIED = { all: "Copied from", values: "Copied values from", formulas: "Copied formulas from", formats: "Copied formats from" } as const;

/** What a `merge` op says, and (for the "now" column) what the sheet has to show for it to still be true. */
export const MERGE_TEXT = { all: "Merged cells", horizontal: "Merged cells across rows", vertical: "Merged cells down columns" } as const;
export const UNMERGE_TEXT = "Unmerged cells";

const BORDER_TEXT = { all: "all borders", outer: "outer borders", inner: "inner borders", horizontal: "horizontal borders", vertical: "vertical borders", top: "top border", bottom: "bottom border", left: "left border", right: "right border", none: "no borders" } as const;

/** How many rows one op gives (a `set_range` gives one per cell it has). */
function rowCount(op: CellOp): number {
  return op.op === "set_range" ? op.inputs.reduce((n, row) => n + row.length, 0) : 1;
}

/** The rows of one op, at most `room` of them. */
function rowsOf(op: CellOp, room: number): OpRow[] {
  const tab = tabOf(op) ?? "";
  const one = (cell: string, text: string): OpRow[] => [{ tab, cell, text }];
  switch (op.op) {
    case "set":
      return one(cellName(op.r, op.c), op.input === "" ? "Empty" : op.input);
    case "set_range": {
      const out: OpRow[] = [];
      for (let i = 0; i < op.inputs.length && out.length < room; i++) {
        const row = op.inputs[i]!;
        for (let j = 0; j < row.length && out.length < room; j++) {
          const input = row[j]!;
          out.push({ tab, cell: cellName(op.r + i, op.c + j), text: input === "" ? "Empty" : input });
        }
      }
      return out;
    }
    case "set_all":
      return one(rangeName(op.range), op.input === "" ? "Empty" : op.input);
    case "copy":
      return one(rangeName(op.dst), `${COPIED[op.mode]} ${rangeName(op.src.range)}`);
    case "move":
      return one(cellName(op.dst.r, op.dst.c), `Moved from ${rangeName(op.src.range)}`);
    case "fill":
      return one(rangeName(op.dst), `${op.series ? "Filled a series from" : "Filled from"} ${rangeName(op.src)}`);
    case "clear":
      return one(rangeName(op.range), CLEARED[op.what]);
    case "format":
      return one(rangeName(op.range), styleText(op.style));
    case "insert_rows":
      return one(lines(op.at, op.count, i => String(i + 1)), `Inserted ${plural(op.count, "row", "rows")}`);
    case "delete_rows":
      return one(lines(op.at, op.count, i => String(i + 1)), `Deleted ${plural(op.count, "row", "rows")}`);
    case "insert_cols":
      return one(lines(op.at, op.count, columnLetter), `Inserted ${plural(op.count, "column", "columns")}`);
    case "delete_cols":
      return one(lines(op.at, op.count, columnLetter), `Deleted ${plural(op.count, "column", "columns")}`);
    case "resize": {
      const cols = Object.keys(op.cols ?? {}).length;
      const rows = Object.keys(op.rows ?? {}).length;
      return one("", `Resized ${plural(cols, "column", "columns")} and ${plural(rows, "row", "rows")}`);
    }
    case "borders":
      return one(rangeName(op.range), `Set ${BORDER_TEXT[op.preset]}${op.side === undefined || op.side === null ? "" : ` (${op.side.style} ${op.side.color})`}`);
    case "merge":
      return one(rangeName(op.range), MERGE_TEXT[op.mode]);
    case "unmerge":
      return one(rangeName(op.range), UNMERGE_TEXT);
    case "freeze":
      if (op.rows === 0 && op.columns === 0) return one("", "Unfroze rows and columns");
      return one("", `Froze ${plural(op.rows, "row", "rows")} and ${plural(op.columns, "column", "columns")}`);
    case "object_insert":
      return one(cellName(op.object.anchor.r, op.object.anchor.c), `Added the ${op.object.type} "${op.object.name}"`);
    case "object_update":
      return one(cellName(op.object.anchor.r, op.object.anchor.c), `Changed the ${op.object.type} "${op.object.name}"`);
    case "object_move":
      return one(cellName(op.anchor.r, op.anchor.c), "Moved a table, pivot or chart here");
    case "object_resize":
      return one("", "Resized a table, pivot or chart");
    case "pivot_toggle":
      return one("", "Opened or closed a group of a pivot");
    case "cond_insert":
      return one("", "Added a conditional formatting rule");
    case "cond_update":
      return one("", "Changed a conditional formatting rule");
    case "cond_delete":
      return one("", "Deleted a conditional formatting rule");
    case "cond_move":
      return one("", "Moved a conditional formatting rule");
    case "band_set":
      return one(rangeName(op.band.range), "Set alternating colours");
    case "band_delete":
      return one("", "Removed alternating colours");
    case "object_delete":
      return one("", "Deleted a table, pivot or chart");
    default:
      // An op kind added after this client was built (B6 comment_attach): still one row.
      return [{ tab: (op as { tab?: string | null }).tab ?? "", cell: "", text: "Other change" }];
  }
}

/**
 * The kept ops as the recovery banner lists them, in typing order: one row per cell for typed values, one per op
 * otherwise. At most 500 rows; beyond that a last row says how many more there are.
 */
export function describeOps(ops: CellOp[]): OpRow[] {
  const out: OpRow[] = [];
  let rest = 0;
  for (const op of ops) {
    const count = rowCount(op);
    const room = DESCRIBE_LIMIT - out.length;
    if (room <= 0) {
      rest += count;
      continue;
    }
    const rows = rowsOf(op, room);
    out.push(...rows);
    rest += Math.max(0, count - rows.length);
  }
  if (rest > 0) out.push({ tab: "", cell: "", text: plural(rest, "more change", "more changes") });
  return out;
}

/** Every change of the ops as `address<TAB>text`, with no cap. */
export function copyTextOf(ops: readonly CellOp[]): string {
  const lines: string[] = [];
  const typed = (r: number, c: number, input: string) => lines.push(`${cellName(r, c)}\t${input === "" ? "Empty" : input}`);
  for (const op of ops) {
    if (op.op === "set") typed(op.r, op.c, op.input);
    else if (op.op === "set_range") op.inputs.forEach((row, i) => row.forEach((input, j) => typed(op.r + i, op.c + j, input)));
    else for (const row of describeOps([op])) lines.push(`${row.cell}\t${row.text}`);
  }
  return lines.join("\n");
}
