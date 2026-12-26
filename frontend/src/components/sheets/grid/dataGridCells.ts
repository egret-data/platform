import type { DataEditorProps, GridCell, GridColumn, Item } from "@glide-grid";
import type { SortDir } from "@/api/generated/model";
import { columnTitle, type ViewColumn } from "../doc/docOps";
import { toGridCell } from "./cellMapping";
import { drawMaskMark, MASK_MARK_WIDTH } from "./maskedHeader";
import type { CellSource } from "./source/CellSource";
import { drawTypeIcon, TYPE_ICON_WIDTH } from "./typeIcons";

/** What a grid over a source's rows paints at one place: a data tab's grid and a connected table's use the same. Column widths are at 100 %. */
export function dataGridCell(source: Pick<CellSource, "peek">, columns: readonly ViewColumn[], [col, row]: Item, zoom = 1): GridCell {
  const column = columns[col];
  if (column === undefined) return toGridCell({ t: "null" }, columns[0]!);
  return toGridCell(source.peek(row, column.index), column, zoom);
}

/** The grid's columns, titled as the document says. */
export function dataGridColumns(columns: readonly ViewColumn[], widthOf: (column: ViewColumn, at: number) => number, hasMenu = true) {
  return columns.map((c, i) => ({ id: c.id, title: columnTitle(c), width: widthOf(c, i), hasMenu })) satisfies GridColumn[];
}

export interface HeaderMarks {
  /** The A, B, C line above the name; null draws the name alone, in the middle (a table under the sheet's own letters). */
  letter: string | null;
  dir: SortDir | undefined;
  filtered: boolean;
  /** No menu mark when the header opens none. */
  menu?: boolean;
  /** The drawing is made at 100 % and scaled as a whole. */
  zoom?: number;
}

/** One column header: type icon, name, and the marks for the menu, the sort, a filter and a masked column. */
export function drawDataHeader({ ctx, rect: onScreen, theme: t, isSelected, hasSelectedCell, isHovered }: Parameters<NonNullable<DataEditorProps["drawHeader"]>>[0], view: ViewColumn, { letter, dir, filtered, menu = true, zoom = 1 }: HeaderMarks): void {
  const active = isSelected || hasSelectedCell;
  ctx.save();
  let rect = onScreen;
  if (zoom !== 1) {
    ctx.translate(onScreen.x, onScreen.y);
    ctx.scale(zoom, zoom);
    rect = { x: 0, y: 0, width: onScreen.width / zoom, height: onScreen.height / zoom };
  }
  const line = letter === null ? rect.y + rect.height / 2 : rect.y + 30;
  ctx.beginPath();
  ctx.rect(rect.x, rect.y, rect.width, rect.height);
  ctx.clip();
  ctx.fillStyle = isSelected ? t.accentColor : active ? t.bgHeaderHasFocus : isHovered ? t.bgHeaderHovered : t.bgHeader;
  ctx.fillRect(rect.x, rect.y, rect.width, rect.height);
  ctx.textBaseline = "middle";
  if (letter !== null) {
    ctx.textAlign = "center";
    ctx.font = `500 11px ${t.fontFamily}`;
    ctx.fillStyle = isSelected ? t.textHeaderSelected : active ? t.accentColor : t.textLight;
    ctx.fillText(letter, rect.x + rect.width / 2, rect.y + 13);
  }
  ctx.textAlign = "left";
  ctx.font = `600 12px ${t.fontFamily}`;
  ctx.fillStyle = isSelected ? t.textHeaderSelected : t.textMedium;
  const left = rect.x + 8;
  drawTypeIcon(ctx, view.type, left, line);
  const iconWidth = TYPE_ICON_WIDTH;
  const masked = view.masked === true;
  const reserved = 8 + (masked ? MASK_MARK_WIDTH : 0) + (dir !== undefined ? 14 : 0) + (filtered ? 12 : 0) + 18;
  const maxText = Math.max(0, rect.width - 8 - iconWidth - reserved);
  ctx.font = `600 13px ${t.fontFamily}`;
  ctx.fillStyle = isSelected ? t.textHeaderSelected : t.textHeader;
  let label = columnTitle(view);
  if (ctx.measureText(label).width > maxText) {
    while (label.length > 1 && ctx.measureText(`${label}…`).width > maxText) label = label.slice(0, -1);
    label = `${label}…`;
  }
  ctx.fillText(label, left + iconWidth, line);
  let right = rect.x + rect.width - 8;
  if (menu && (isHovered || active)) {
    ctx.fillStyle = isSelected ? t.textHeaderSelected : t.textMedium;
    ctx.textAlign = "right";
    ctx.fillText("▾", right, line);
    right -= 14;
  }
  if (dir !== undefined) {
    ctx.fillStyle = t.accentColor;
    ctx.textAlign = "right";
    ctx.fillText(dir === "asc" ? "↑" : "↓", right, line);
    right -= 14;
  }
  if (filtered) {
    ctx.fillStyle = t.accentColor;
    ctx.beginPath();
    ctx.arc(right - 4, line, 3, 0, Math.PI * 2);
    ctx.fill();
    right -= 12;
  }
  if (masked) {
    ctx.fillStyle = isSelected ? t.textHeaderSelected : t.textMedium;
    drawMaskMark(ctx, right - 12, line);
  }
  ctx.restore();
}
