// The wire shapes of the sheet-tab endpoints are the generated ones (`openapi.json`, R5 S2 B1/B6); nothing is copied by hand.
export type {
  ApplyOpsRequest,
  CellRange,
  CellStyle,
  ReadCellsRequest,
  ReadCellsResponse,
  SheetCell,
  SheetSnapshot,
  StylePatch as CellStylePatch,
} from "@/api/generated/model";
import type { ApplyOpsResponse as AnyReply, CellOp as AnyOp } from "@/api/generated/model";

/** The ops that read a table before they write. They go alone, once, and are never queued, kept or sent again: see `SheetOps.once`. */
export type ExtractOp = Extract<AnyOp, { op: "extract" | "extract_update" | "explode" }>;
/** An edit the queue sends, keeps when unanswered, undoes and redoes. */
export type CellOp = Exclude<AnyOp, ExtractOp>;
/** What undoes a change is always ordinary edits, also after an extract. */
export type ApplyOpsResponse = Omit<AnyReply, "inverse"> & { inverse: CellOp[] };
export type { BorderSide, Borders, BordersPatch, BorderPreset, BorderStyle, MergeMode, TabMerges, VAlign, Wrap } from "@/api/generated/model";
