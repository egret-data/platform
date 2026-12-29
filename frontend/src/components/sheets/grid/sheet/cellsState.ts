import type { SheetOps } from "./useSheetOps";

/** Why the workbook may not say "Saved" yet: text left a cell editor and the server has not confirmed it. */
export type CellsState = "offline" | "saving" | "dirty" | null;

/** The open sheet tab's answer. */
export function cellsStateOf(ops: Pick<SheetOps, "pending" | "problem" | "kept">): CellsState {
  if (ops.problem?.code === "offline") return "offline";
  if (ops.pending > 0) return "saving";
  return (ops.problem?.unsent.length ?? 0) > 0 || ops.kept !== null ? "dirty" : null;
}

/**
 * The header's status: "saved" only when the document and every cell write are confirmed. `others` is what co-editing
 * holds for every sheet tab, the ones not on screen too.
 */
export function headerStatus<S extends string>(document: S, open: CellsState, others: { unsent?: boolean; offline?: boolean }): S | Exclude<CellsState, null> {
  if (document !== "saved") return document;
  if (open === "offline" || others.offline === true) return "offline";
  return open ?? (others.unsent === true ? "dirty" : "saved") as S | "dirty";
}
