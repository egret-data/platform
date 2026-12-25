import { GridCellKind, type GridCell } from "@glide-grid";
import type { ColumnType } from "@/api/generated/model";
import { formatCell } from "../doc/formatCell";
import type { ViewColumn } from "../doc/docOps";
import type { Cell } from "./source/CellSource";
import { fitCellText, measureSheetText } from "./theme/sheetTheme";

const LOADING: GridCell = { kind: GridCellKind.Loading, allowOverlay: false, skeletonWidth: 64 };
const EMPTY: GridCell = { kind: GridCellKind.Text, data: "", displayData: "", allowOverlay: false, readonly: true };

/** Numbers and dates sit on the right, as in Google Sheets; text on the left. */
export function alignFor(type: ColumnType): "left" | "right" | "center" {
  return type === "n" || type === "d" || type === "ts" ? "right" : "left";
}

/** The text of one cell as the grid paints it: what auto-fit measures and what a cell shows. */
export function cellDisplayText(cell: Cell, column: ViewColumn): string {
  if (cell.t === "null") return "";
  if (cell.t === "b" && (column.format === undefined || column.format.kind === "general")) return cell.v ? "✓" : "";
  return formatCell(cell, column.format);
}

/** What the grid paints for one source cell at a zoom (1 is 100 %, as `column.width` is): `undefined` means its window has not arrived yet. */
export function toGridCell(cell: Cell | undefined, column: ViewColumn, zoom = 1): GridCell {
  if (cell === undefined) return LOADING;
  if (cell.t === "null") return EMPTY;
  if (cell.t === "b" && (column.format === undefined || column.format.kind === "general")) {
    // A drawn checkbox that cannot be toggled; copy stays TRUE/FALSE.
    return {
      kind: GridCellKind.Boolean,
      data: cell.v,
      readonly: true,
      allowOverlay: false,
      contentAlign: "center",
      // A read-only boolean is drawn at 40% alpha by default, which washes the tick out; draw it solid.
      hoverEffectIntensity: 0,
      copyData: cell.v ? "TRUE" : "FALSE",
    };
  }
  const text = formatCell(cell, column.format);
  return {
    kind: GridCellKind.Text,
    data: text,
    displayData: fitCellText(text, column.width, t => measureSheetText(t, zoom)),
    allowOverlay: false,
    readonly: true,
    contentAlign: cell.t === "e" ? "left" : alignFor(column.type),
    style: cell.t === "e" ? "faded" : undefined,
  };
}
