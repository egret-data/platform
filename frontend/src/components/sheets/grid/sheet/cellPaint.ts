import type { CellStyle } from "./types";

/** The font a styled cell is drawn in, or null when the style adds nothing to the base font. */
export function cellFontStyle(style: Pick<CellStyle, "b" | "i">, base: string): string | null {
  if (!style.b && !style.i) return null;
  return `${style.i ? "italic " : ""}${style.b ? "bold " : ""}${base}`;
}

const PAD = 8;

/** Underlines the text just drawn in a cell: the canvas text has no underline of its own. */
export function drawUnderline(
  ctx: Pick<CanvasRenderingContext2D, "measureText" | "beginPath" | "moveTo" | "lineTo" | "stroke" | "save" | "restore"> & { strokeStyle: unknown; lineWidth: number },
  rect: { x: number; y: number; width: number; height: number },
  text: string,
  align: "left" | "center" | "right",
  color: string,
): void {
  if (text === "") return;
  const width = Math.min(ctx.measureText(text).width, Math.max(0, rect.width - 2 * PAD));
  const x = align === "left" ? rect.x + PAD : align === "right" ? rect.x + rect.width - PAD - width : rect.x + (rect.width - width) / 2;
  const y = Math.round(rect.y + rect.height / 2 + 7) + 0.5;
  ctx.save();
  ctx.strokeStyle = color;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(x, y);
  ctx.lineTo(x + width, y);
  ctx.stroke();
  ctx.restore();
}

/** What a right click on `[col, row]` opens: the row marker (col < 0) a row menu, a cell its column's menu. */
export function contextTarget([col, row]: readonly [number, number]): { axis: "row" | "col"; index: number } {
  return col < 0 ? { axis: "row", index: row } : { axis: "col", index: col };
}
