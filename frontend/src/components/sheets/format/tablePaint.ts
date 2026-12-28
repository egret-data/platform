import type { GridCell } from "@glide-grid";
import { cellTheme } from "../grid/sheet/cellPaint";
import { drawUnderline } from "../grid/sheet/cellPaint";
import type { CellStyle } from "../grid/sheet/types";
import { layerStyle } from "./condPaint";
import type { CondStyle } from "./condTypes";

const PLAIN: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };

/** A cell of a connected table with what the table's rules set on it. */
export function withCond(cell: GridCell, cond: CondStyle | undefined, theme: { baseFontStyle: string; fontFamily: string; textDark: string }, zoom = 1): GridCell {
  if (cond === undefined) return cell;
  // `theme` is zoomed already, and a rule sets no font size.
  return { ...cell, themeOverride: { ...cell.themeOverride, ...cellTheme(layerStyle(PLAIN, undefined, cond, theme.textDark), theme, false, zoom) } };
}

type Ctx = Parameters<typeof drawUnderline>[0];

/** The lines a rule puts under or through the text just drawn: the canvas text has none of its own. */
export function drawCondLines(ctx: Ctx, rect: { x: number; y: number; width: number; height: number }, cell: GridCell, cond: CondStyle, color: string, zoom = 1): void {
  if (!("displayData" in cell) || typeof cell.displayData !== "string") return;
  const align = cell.contentAlign === "right" || cell.contentAlign === "center" ? cell.contentAlign : "left";
  if (cond.u === true) drawUnderline(ctx, rect, cell.displayData, align, color, zoom);
  // The same line, at the middle of the text instead of under it.
  if (cond.strike === true) drawUnderline(ctx, { ...rect, y: rect.y - 7 * zoom }, cell.displayData, align, color, zoom);
}
