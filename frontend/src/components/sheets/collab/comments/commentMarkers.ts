import type { CommentThread } from "@/api/generated/model";
import { columnLetter } from "../../grid/theme/sheetTheme";

/** Where the open comments of one sheet tab sit: the grid asks per cell while it paints. */
export interface CommentMarks {
  has: (row: number, col: number) => boolean;
  hasRow: (row: number) => boolean;
  /** How many places are marked. */
  count: number;
}

export const NO_MARKS: CommentMarks = { has: () => false, hasRow: () => false, count: 0 };

/**
 * The marks of `tab` from the threads the screen has: open (not resolved), attached, `cell` or `row`. A detached thread
 * has no cell to mark (its place is the last it had), and `table_row` threads are F6's.
 */
export function commentMarks(threads: readonly CommentThread[], tab: string): CommentMarks {
  const cells = new Set<string>();
  const rows = new Set<number>();
  for (const t of threads) {
    const p = t.anchor;
    if (t.resolved !== null || p.detached !== null || p.tab !== tab || p.r === null) continue;
    if (p.kind === "cell" && p.c !== null) cells.add(`${p.r}:${p.c}`);
    else if (p.kind === "row") rows.add(p.r);
  }
  if (cells.size === 0 && rows.size === 0) return NO_MARKS;
  return { has: (r, c) => cells.has(`${r}:${c}`), hasRow: r => rows.has(r), count: cells.size + rows.size };
}

const SIZE = 7;

type MarkerCtx = Pick<CanvasRenderingContext2D, "save" | "restore" | "beginPath" | "moveTo" | "lineTo" | "closePath" | "fill"> & { fillStyle: unknown };

/** The marker: a small filled triangle in the top-right corner of a cell (or of a row's header). `rect` is on screen, so the triangle takes the viewer's zoom. */
export function drawCommentMarker(ctx: MarkerCtx, rect: { x: number; y: number; width: number; height: number }, color: string, zoom = 1): void {
  const size = SIZE * zoom;
  if (rect.width < size * 2 || rect.height < size) return;
  const right = rect.x + rect.width;
  ctx.save();
  ctx.beginPath();
  ctx.moveTo(right - size, rect.y);
  ctx.lineTo(right, rect.y);
  ctx.lineTo(right, rect.y + size);
  ctx.closePath();
  ctx.fillStyle = color;
  ctx.fill();
  ctx.restore();
}

/** The screen reader's words for a marked place: the canvas itself says nothing. */
export function markerLabel(place: { kind: "cell"; r: number; c: number } | { kind: "row"; r: number }): string {
  return place.kind === "cell" ? `${columnLetter(place.c)}${place.r + 1} has a comment` : `Row ${place.r + 1} has a comment`;
}

/** The marker's colour: amber, readable on the light and the dark grid. */
export const MARKER_COLOR = "#f59e0b";
