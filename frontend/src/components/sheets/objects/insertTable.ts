import type { Anchor, CellOp, TabSource, WorkbookDoc } from "@/api/generated/model";
import { defaultTabName, takenNames } from "../doc/docOps";
import { newObjectId } from "../doc/objects";

/** The data rows a new table shows; its columns are the source's, which only the server knows. */
export const NEW_TABLE_ROWS = 15;

export type InsertOp = Extract<CellOp, { op: "object_insert" }>;

/** Where a table goes: a cell of a sheet, or the whole of it. */
export interface InsertPlace {
  host: string;
  at: Anchor;
  fill?: boolean;
  /** The sheet's last row allowed here: a table near it starts shorter. */
  maxRows?: number;
}

/** The one op that puts a new connected table on a sheet; `auto_cols` has the server make it as wide as its source. */
export function buildInsert(doc: WorkbookDoc, { host, at, fill = false, maxRows = 100_000 }: InsertPlace, source: TabSource, name: string): InsertOp {
  // A table that is its whole sheet carries the sheet's name, as a data tab did.
  const own = fill ? doc.tabs?.find(t => t.key === host) : undefined;
  // Two rows of the footprint are the caption and the header.
  const rows = Math.max(1, Math.min(NEW_TABLE_ROWS, maxRows - at.r - 2));
  return {
    op: "object_insert",
    tab: host,
    object: { type: "table", id: newObjectId(doc), name: defaultTabName(name, takenNames(doc).filter(n => n !== own)), anchor: at, size: { rows, cols: 1 }, fill_sheet: fill, source },
    auto_cols: true,
  };
}
