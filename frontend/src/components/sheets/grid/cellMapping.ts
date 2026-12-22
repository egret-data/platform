import { GridCellKind, type GridCell } from "@glide-grid";
import type { ColumnType } from "@/api/generated/model";
import { formatCell } from "../doc/formatCell";
import type { ViewColumn } from "../doc/docOps";
import type { Cell } from "./source/CellSource";
import { fitCellText } from "./theme/sheetTheme";

const LOADING: GridCell = { kind: GridCellKind.Loading, allowOverlay: false, skeletonWidth: 64 };
const EMPTY: GridCell = { kind: GridCellKind.Text, data: "", displayData: "", allowOverlay: false, readonly: true };

/** Numbers and dates sit on the right, as in Google Sheets; text on the left. */
export function alignFor(type: ColumnType): "left" | "right" | "center" {
  return type === "n" || type === "d" || type === "ts" ? "right" : "left";
}

/** What the grid paints for one source cell: `undefined` means its window has not arrived yet. */
export function toGridCell(cell: Cell | undefined, column: ViewColumn): GridCell {
  if (cell === undefined) return LOADING;
  if (cell.t === "null") return EMPTY;
  if (cell.t === "b" && (column.format === undefined || column.format.kind === "general")) {
    return { kind: GridCellKind.Boolean, data: cell.v, allowOverlay: false, readonly: true };
  }
  const text = formatCell(cell, column.format);
  return {
    kind: GridCellKind.Text,
    data: text,
    displayData: fitCellText(text, column.width),
    allowOverlay: false,
    readonly: true,
    contentAlign: cell.t === "e" ? "left" : alignFor(column.type),
    style: cell.t === "e" ? "faded" : undefined,
  };
}
