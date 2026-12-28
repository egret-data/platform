import { useCallback, useEffect, useRef } from "react";
import type { WorkbookDoc } from "@/api/generated/model";
import type { LeaseGate } from "../collab/gate";
import { objectRefusal } from "../grid/sheet/sheetOpsErrors";
import type { CellOp } from "../grid/sheet/types";
import type { SheetOps } from "../grid/sheet/useSheetOps";
import type { InsertOp } from "./insertTable";
import { SHEET_NOT_READY_TEXT } from "./useInsertTable";

export interface InsertObjectOptions {
  docNow: () => WorkbookDoc;
  ops: () => SheetOps | null;
  gate: LeaseGate;
}

/**
 * Puts a pivot or a chart on the open sheet: one op, one undo step. After a lost connection the same one asked for again (`asked`
 * names it) is the same write, so it is never there twice.
 */
export function useInsertObject(noun: "pivot" | "chart", options: InsertObjectOptions): (host: string, asked: string, build: (doc: WorkbookDoc) => InsertOp) => Promise<{ id: string } | { refusal: string }> {
  const now = useRef(options);
  useEffect(() => {
    now.current = options;
  });
  const unanswered = useRef<{ asked: string; ops: CellOp[] } | null>(null);
  return useCallback(
    async (host, asked, build) => {
      const { docNow, gate } = now.current;
      const ops = now.current.ops();
      if (ops?.tab !== host) return { refusal: SHEET_NOT_READY_TEXT.replace("table", noun) };
      let sent: CellOp[] = [];
      try {
        await ops.ask(() => {
          sent = unanswered.current?.asked === asked ? unanswered.current.ops : [build(docNow())];
          return sent;
        });
      } catch (error) {
        const refusal = objectRefusal(error, { control: gate.refusal(), fallback: `The ${noun} was not added.` });
        unanswered.current = refusal.unsure && sent.length > 0 ? { asked, ops: sent } : null;
        if (refusal.stale) ops.reload();
        return { refusal: refusal.text };
      }
      unanswered.current = null;
      const op = sent[0];
      return { id: op?.op === "object_insert" ? op.object.id : "" };
    },
    [noun],
  );
}
