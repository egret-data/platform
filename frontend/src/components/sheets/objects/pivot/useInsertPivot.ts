import { useCallback, useEffect, useRef } from "react";
import type { Anchor, WorkbookDoc } from "@/api/generated/model";
import type { LeaseGate } from "../../collab/gate";
import { objectRefusal } from "../../grid/sheet/sheetOpsErrors";
import type { CellOp } from "../../grid/sheet/types";
import type { SheetOps } from "../../grid/sheet/useSheetOps";
import { SHEET_NOT_READY_TEXT } from "../useInsertTable";
import { buildPivotInsert } from "./insertPivot";

export interface InsertPivotOptions {
  docNow: () => WorkbookDoc;
  ops: () => SheetOps | null;
  gate: LeaseGate;
}

/**
 * Puts a pivot at a cell of the open sheet: one op, one undo step. After a lost connection the same pivot asked for again is the same
 * write, so it is never there twice.
 */
export function useInsertPivot(options: InsertPivotOptions): (host: string, at: Anchor, source: string) => Promise<{ id: string } | { refusal: string }> {
  const now = useRef(options);
  useEffect(() => {
    now.current = options;
  });
  const unanswered = useRef<{ asked: string; ops: CellOp[] } | null>(null);
  return useCallback(async (host, at, source) => {
    const { docNow, gate } = now.current;
    const ops = now.current.ops();
    if (ops?.tab !== host) return { refusal: SHEET_NOT_READY_TEXT.replace("table", "pivot") };
    const asked = JSON.stringify([host, at, source]);
    let sent: CellOp[] = [];
    try {
      await ops.ask(() => {
        sent = unanswered.current?.asked === asked ? unanswered.current.ops : [buildPivotInsert(docNow(), host, at, source)];
        return sent;
      });
    } catch (error) {
      const refusal = objectRefusal(error, { control: gate.refusal(), fallback: "The pivot was not added." });
      unanswered.current = refusal.unsure && sent.length > 0 ? { asked, ops: sent } : null;
      if (refusal.stale) ops.reload();
      return { refusal: refusal.text };
    }
    unanswered.current = null;
    const op = sent[0];
    return { id: op?.op === "object_insert" ? op.object.id : "" };
  }, []);
}
