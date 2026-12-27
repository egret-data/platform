/** Pure parts of Extract, Update extract and Explode (G6 T7): what the dialog asks, says and sends. */
import type { CellRange, ExtractBlock, LinkedBlock, ExtractMode, ExtractPreview, ExtractReport } from "@/api/generated/model";
import { footprintOf, type TableObject } from "../doc/objects";
import type { ExtractOp } from "../grid/sheet/types";
import { formatAddress, parseNameBox } from "../shell/nameBoxParse";

/** The most a sheet can have (`content.rs`); the server also knows the workspace's own limit. */
const SHEET = { rows: 100_000, cols: 702 };

export interface CellAt {
  r: number;
  c: number;
}

/** One question to the preview route; the preview answers this one only. */
export interface ExtractAsk {
  mode: ExtractMode;
  /** The table to read; an update names its link's, also when that table is gone. */
  object: string;
  at: CellAt | null;
  header: boolean;
  link: LinkedBlock | null;
}

const count = (n: number) => n.toLocaleString("en-US");
const plural = (n: number, one: string, many: string) => `${count(n)} ${n === 1 ? one : many}`;

export const rangeText = (r: CellRange) => formatAddress(r.r0, r.c0, r.r1, r.c1);

export const AUDIENCE_TEXT = "Everyone who can open this workbook will see these values, even if they cannot open the table.";
export const HISTORY_TEXT = "Undo removes the cells, but the version history keeps the values.";
export const UPDATE_TEXT = "Changes you made inside this block will be replaced.";
export const UPDATE_COLUMNS_TEXT = "The block keeps its own columns and their places: one that is masked for you, or that the table no longer has, becomes empty, and a new column does not join it.";
export const blankText = (names: readonly string[]) => `Empty after this update: ${names.join(", ")}.`;
export const EXPLODE_TEXT = "The table is removed and will no longer refresh.";
export const rowsText = (p: Pick<ExtractPreview, "rows" | "columns">) => `${plural(p.rows, "row", "rows")} and ${plural(p.columns, "column", "columns")}. Rows you cannot see are not included.`;
export const maskedText = (names: readonly string[]) => `Left out because they are masked for you: ${names.join(", ")}.`;
export const unknownText = (names: readonly string[]) => `Egret cannot tell whether these columns are masked: ${names.join(", ")}. Include them.`;
export const usedByText = (names: readonly string[]) => `These will stop working: ${names.join(", ")}.`;

/** The server's own sentences for a target in the way and for a table over the limit, said before anything is sent. */
export function blockedText(b: ExtractBlock): string {
  const at = rangeText(b.range);
  return b.kind === "sheet_edge" ? `${at} does not fit on this sheet.` : `${at} is not empty. Choose another cell or clear it first.`;
}
export const tooLargeText = (p: Pick<ExtractPreview, "cells" | "max_cells">) => `This table has ${count(p.cells)} cells. You can extract up to ${count(p.max_cells)}; add a filter or hide columns.`;

/** Why the preview leaves nothing to press, or null. */
export function nothingText(p: ExtractPreview): string | null {
  if (p.columns === 0) return "There is nothing to write: every column of this table is masked for you.";
  return p.range === null ? "There is nothing to write: the table has no rows for you." : null;
}

/** What was written, with what did not survive as it was. */
export function reportText(mode: ExtractMode, r: ExtractReport | null | undefined): string {
  const verb = mode === "update" ? "Updated" : "Wrote";
  if (r === null || r === undefined) return `${verb} the cells.`;
  const parts = [`${verb} ${plural(r.rows, "row", "rows")} and ${plural(r.columns, "column", "columns")}.`];
  if (r.long_numbers > 0) parts.push(`${plural(r.long_numbers, "long number is", "long numbers are")} text, so no digit is lost.`);
  if (r.truncated > 0) parts.push(`${plural(r.truncated, "text", "texts")} lost characters a cell cannot hold.`);
  return parts.join(" ");
}

/** A typed target: one cell of this sheet. */
export function parseTarget(text: string): { at: CellAt } | { error: string } {
  const parsed = parseNameBox(text, [], SHEET);
  if (parsed.ok && parsed.jump.kind === "cell") return { at: { r: parsed.jump.r, c: parsed.jump.c } };
  return { error: "Type one cell of this sheet, such as F1." };
}

/** Where the cells go unless the person says otherwise: the selected cell when the block passes the table there, else right of the table. */
export function suggestTarget(table: TableObject, active: CellRange | null): CellAt {
  const box = footprintOf(table)!;
  const width = box.c1 - box.c0 + 1;
  if (active !== null) {
    const at = { r: Math.min(active.r0, active.r1), c: Math.min(active.c0, active.c1) };
    if (at.r > box.r1 || at.c > box.c1 || at.c + width - 1 < box.c0) return at;
  }
  return { r: box.r0, c: Math.min(box.c1 + 2, SHEET.cols - 1) };
}

/** The link whose block holds this cell. */
export function linkAt(links: readonly LinkedBlock[], active: CellRange | null): LinkedBlock | null {
  if (active === null) return null;
  return links.find(({ range: b }) => active.r0 >= b.r0 && active.r0 <= b.r1 && active.c0 >= b.c0 && active.c0 <= b.c1) ?? null;
}

/** The op for what the person reviewed: every masked column is named as skipped, every unknown one as accepted. */
export function opOf(ask: ExtractAsk, preview: ExtractPreview, session: string | null, keepLink: boolean): ExtractOp {
  const reviewed = { source_session: session, review: preview.review, skip_columns: preview.masked, accept_unknown: preview.unknown };
  if (ask.mode === "update") return { op: "extract_update", id: ask.link!.id, ...reviewed };
  if (ask.mode === "explode") return { op: "explode", object: ask.object, header: ask.header, ...reviewed };
  return { op: "extract", object: ask.object, at: ask.at!, header: ask.header, link: keepLink, ...reviewed };
}
