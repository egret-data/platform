import type { CellOp } from "@/api/generated/model";

/** The ops that read a table (G6) are always on the sheet of their request and name none. */
export const readsTable = (op: CellOp): boolean => op.op === "extract" || op.op === "extract_update" || op.op === "explode";

/** The sheet an op names; nothing when it is the one of its request. */
export const tabOf = (op: CellOp): string | null | undefined => ("tab" in op ? op.tab : undefined);
