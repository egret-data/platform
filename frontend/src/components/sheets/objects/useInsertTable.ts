import { useCallback, useEffect, useRef } from "react";
import type { TabSource, WorkbookDoc } from "@/api/generated/model";
import type { LeaseGate } from "../collab/gate";
import { objectRefusal, type ObjectRefusal } from "../grid/sheet/sheetOpsErrors";
import type { CellOp } from "../grid/sheet/types";
import type { SheetOps } from "../grid/sheet/useSheetOps";
import { buildInsert, type InsertPlace } from "./insertTable";

/** How long a sheet that was just added may take to be saved and opened. */
const OPEN_WAIT_MS = 15_000;
const FAILED = "The table was not added.";
export const SHEET_NOT_READY_TEXT = "The sheet is not saved yet, so the table was not added. Try again in a moment.";

export interface InsertTableOptions {
  docNow: () => WorkbookDoc;
  /** The ops of the sheet on screen; null until it is open. */
  ops: () => SheetOps | null;
  gate: LeaseGate;
  /** Saves what is unsaved: a sheet added a moment ago is not on the server yet. */
  flush: () => Promise<boolean>;
  /** Where the table goes now; it may add a sheet for it. */
  place: (name: string) => InsertPlace;
  onInserted: (id: string, place: InsertPlace) => void;
}

const wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms));

/**
 * Insert > Connected table: one op per call, through the sheet's own queue, so it is one undo step. Answers null when the table is
 * there, else why not; nothing else is said or kept, the dialog holds the form. After a lost connection the same table asked for
 * again is the same write, so it is never there twice.
 */
export function useInsertTable(options: InsertTableOptions): (source: TabSource, name: string) => Promise<ObjectRefusal | null> {
  const now = useRef(options);
  useEffect(() => {
    now.current = options;
  });
  const unanswered = useRef<{ asked: string; ops: CellOp[] } | null>(null);
  return useCallback(async (source, name) => {
    const { docNow, gate, flush, place: choose, onInserted } = now.current;
    const place = choose(name);
    const refuse = (text: string): ObjectRefusal => ({ text, forbidden: null, unsure: false, stale: false });
    const openOps = () => {
      const ops = now.current.ops();
      return ops?.tab === place.host ? ops : null;
    };
    if (openOps() === null) {
      if (!(await flush())) return refuse(gate.refusal() ?? SHEET_NOT_READY_TEXT);
      const until = Date.now() + OPEN_WAIT_MS;
      while (openOps() === null && Date.now() < until) await wait(50);
    }
    const ops = openOps();
    if (ops === null) return refuse(SHEET_NOT_READY_TEXT);

    const asked = JSON.stringify([source, name, place.host, place.at]);
    let sent: CellOp[] = [];
    try {
      await ops.ask(() => {
        sent = unanswered.current?.asked === asked ? unanswered.current.ops : [buildInsert(docNow(), place, source, name)];
        return sent;
      });
    } catch (error) {
      const refusal = objectRefusal(error, { control: gate.refusal(), sql: source.type === "sql", fallback: FAILED });
      unanswered.current = refusal.unsure && sent.length > 0 ? { asked, ops: sent } : null;
      if (refusal.stale) ops.reload();
      return refusal;
    }
    unanswered.current = null;
    const op = sent[0];
    if (op?.op === "object_insert") onInserted(op.object.id, place);
    return null;
  }, []);
}
