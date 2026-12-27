import type { ObjectHeader, PivotView, SheetCell, SheetObject, SheetSnapshot } from "@/api/generated/model";
import type { ApplyOpsResponse } from "../../../grid/sheet/types";

/** A pivot at B2: a header row, then North and South (both open groups) with a revenue. */
export const PIVOT: Extract<SheetObject, { type: "pivot" }> = {
  type: "pivot",
  id: "p1",
  name: "Pivot 1",
  anchor: { r: 1, c: 1 },
  viz: { source: { tab: "o1" }, viz_type: "pivot_table", params: {}, filters: [] } as unknown as Extract<SheetObject, { type: "pivot" }>["viz"],
};

export const text = (r: number, c: number, v: string, i: string | null = null): SheetCell => ({ r, c, i, v: { t: "s", v }, f: null, s: 0 });
export const num = (r: number, c: number, v: string, i: string | null = null): SheetCell => ({ r, c, i, v: { t: "n", v }, f: null, s: 0 });
export const na = (r: number, c: number, i: string | null = null): SheetCell => ({ r, c, i, v: { t: "e", v: "#N/A" }, f: null, s: 0 });
export const gone = (r: number, c: number): SheetCell => ({ r, c, i: null, v: { t: "null" }, f: null, s: 0 });

export const snap = (cells: SheetCell[] = [], more: Partial<SheetSnapshot> = {}): SheetSnapshot => ({
  rows: 100,
  cols: 26,
  cells,
  styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }],
  col_widths: {},
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  merges: [],
  truncated: false,
  ...more,
});

/** The pivot's cells, moved down by `dr`. */
export const placedCells = (north = "111", dr = 0): SheetCell[] => [text(1 + dr, 1, "Region"), text(1 + dr, 2, "Revenue"), text(2 + dr, 1, "North"), num(2 + dr, 2, north), text(3 + dr, 1, "South"), num(3 + dr, 2, "222")];

export const view = (more: Partial<PivotView> = {}): PivotView => ({ state: "ok", message: null, code: null, extent: { rows: 3, cols: 2 }, header_rows: 1, label_cols: 1, toggles: [], warnings: [], masked_fields: [], data_as_of: "2026-12-26T10:00:00Z", ...more });
export const PENDING = view({ state: "pending", extent: null, header_rows: 0, label_cols: 0, data_as_of: null });
export const failedView = (state: "blocked" | "too_many_cells" | "error" | "empty", message: string | null, code: string | null = null) => view({ state, message, code, extent: null, header_rows: 0, label_cols: 0, data_as_of: null });

export function header(pivot: PivotView = view(), anchor = { r: 1, c: 1 }, id = "p1", name = "Pivot 1"): ObjectHeader {
  const size = pivot.state === "ok" ? pivot.extent! : { rows: 1, cols: 1 };
  return { id, type: "pivot", name, anchor, footprint: { r0: anchor.r, c0: anchor.c, r1: anchor.r + size.rows - 1, c1: anchor.c + size.cols - 1 }, columns: [], data_as_of: null, pinned: false, px: null, fill_sheet: false, viz_type: null, pivot };
}

export const applied = (rev: number, more: Partial<ApplyOpsResponse> = {}): ApplyOpsResponse => ({ rev, version: rev, changed: [], styles: [], inverse: [], rows: 100, cols: 26, reload: false, ...more });
