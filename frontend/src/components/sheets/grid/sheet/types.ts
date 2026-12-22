// Wire shapes of the sheet-tab endpoints, copied from spec §6.3 and §7.2 (R5 S2). B1 generates the real ones from
// openapi.json; until it lands these local types stand in and every field the client relies on is listed in the F3
// report. Swap for the generated types when B1 merges.
import type { Cell } from "../source/CellSource";

export interface CellRange {
  r0: number;
  c0: number;
  r1: number;
  c1: number;
}

export interface CellStyle {
  id: number;
  num_fmt: string | null;
  b: boolean;
  i: boolean;
  u: boolean;
  h: "left" | "center" | "right" | null;
}

/** A patch of a style: a missing key keeps the field, `null` resets it (`b`/`i`/`u` use `false`). */
export interface CellStylePatch {
  num_fmt?: string | null;
  b?: boolean;
  i?: boolean;
  u?: boolean;
  h?: "left" | "center" | "right" | null;
}

export interface SheetCell {
  r: number;
  c: number;
  /** What the user typed (`=…` for formulas); null for an empty cell that only carries a style. */
  i: string | null;
  v: Cell;
  /** Formatted text. */
  f: string | null;
  /** Style id. */
  s: number;
  /** ASSUMED: `changed` spans every sheet tab (spec §6.2), so a changed cell may name its tab; absent means "this tab". */
  tab?: string;
}

export interface SheetSnapshot {
  rows: number;
  cols: number;
  cells: SheetCell[];
  styles: CellStyle[];
  col_widths: Record<string, number>;
  row_heights: Record<string, number>;
  frozen: { rows: number; columns: number };
  /** True when the snapshot carries only the first 50,000 cells by row; `cells/read` returns the rest. */
  truncated: boolean;
}

interface TabRange {
  tab: string;
  range: CellRange;
}

export type CellOp =
  | { op: "set"; r: number; c: number; input: string; tab?: string }
  // TODO(B1): generated type. `from_data_tab` names the data tab pasted values came from (decision O2, `sheet.paste` audit).
  | { op: "set_range"; r: number; c: number; inputs: string[][]; from_data_tab?: string; tab?: string }
  | { op: "set_all"; range: CellRange; input: string; tab?: string }
  | { op: "copy"; src: TabRange; dst: CellRange; mode: "all" | "values" | "formulas"; tab?: string }
  | { op: "move"; src: TabRange; dst: { r: number; c: number }; tab?: string }
  | { op: "fill"; src: CellRange; dst: CellRange; series: boolean; tab?: string }
  | { op: "clear"; range: CellRange; what: "contents" | "formats" | "all"; tab?: string }
  | { op: "format"; range: CellRange; style: CellStylePatch; tab?: string }
  | { op: "insert_rows" | "delete_rows" | "insert_cols" | "delete_cols"; at: number; count: number; tab?: string }
  | { op: "resize"; cols?: Record<string, number>; rows?: Record<string, number>; tab?: string }
  | { op: "freeze"; rows: number; columns: number; tab?: string };

export interface ApplyOpsRequest {
  session: string;
  ops: CellOp[];
}

export interface ApplyOpsResponse {
  rev: number;
  version: number;
  changed: SheetCell[];
  styles: CellStyle[];
  inverse: CellOp[];
  rows: number;
  cols: number;
  /** More than 20,000 cells changed: `changed` is empty and the client re-opens the tab. */
  reload: boolean;
}

export interface ReadCellsResponse {
  cells: SheetCell[];
}
