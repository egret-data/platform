import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { SheetViz, WorkbookDoc } from "@/api/generated/model";
import type { LeaseGate } from "../../collab/gate";
import type { ObjectRefusal } from "../../grid/sheet/sheetOpsErrors";
import type { SheetOps } from "../../grid/sheet/useSheetOps";
import { askObjects, objectUpdate } from "../objectEdit";
import type { PivotObject } from "./pivotParts";

/** Changes made in the editor within this time of each other are one save, one calculation and one undo step. */
export const REST_MS = 400;
const FALLBACK = "The pivot was not changed.";

export interface PivotEditsOptions {
  docNow: () => WorkbookDoc;
  ops: () => SheetOps | null;
  gate: LeaseGate;
}

export interface PivotEdits {
  /** The pivot with what its editor changed and the document does not hold yet. */
  shown: (pivot: PivotObject) => PivotObject;
  /** A change made in the editor: seen at once, sent when the person rests. */
  edit: (id: string, viz: SheetViz) => void;
  /** Any other change (a look): sent at once, after what waits. */
  change: (id: string, fn: (pivot: PivotObject) => PivotObject) => Promise<ObjectRefusal | null>;
  /** Sends what waits now; false when it was refused. */
  flush: () => Promise<boolean>;
  /** Something is not saved yet, as of the last render and as of now. */
  waiting: boolean;
  pending: () => boolean;
  /** Why the last change of the editor was taken back. */
  problem: { id: string; text: string } | null;
}

interface Draft {
  id: string;
  viz: SheetViz;
  /** The sheet it was made on: the change goes there, also when that sheet is left before it is sent. */
  sender: SheetOps | null;
}

export function usePivotEdits(options: PivotEditsOptions): PivotEdits {
  const now = useRef(options);
  useEffect(() => {
    now.current = options;
  });
  const [draft, setDraft] = useState<Draft | null>(null);
  const [problem, setProblem] = useState<PivotEdits["problem"]>(null);
  const unsent = useRef<Draft | null>(null);
  const sending = useRef<Promise<boolean> | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  const flush = useCallback((): Promise<boolean> => {
    clearTimeout(timer.current);
    const mine = unsent.current;
    if (mine === null) return sending.current ?? Promise.resolve(true);
    unsent.current = null;
    const { gate, docNow } = now.current;
    const wanted = JSON.stringify(mine.viz);
    const sent = askObjects({ ops: mine.sender, gate }, () => objectUpdate(docNow(), "pivot", mine.id, p => (JSON.stringify(p.viz) === wanted ? p : { ...p, viz: mine.viz })), { fallback: FALLBACK }).then(refusal => {
      if (sending.current === sent) sending.current = null;
      if (refusal !== null) setProblem({ id: mine.id, text: refusal.text });
      setDraft(d => (d === mine ? null : d));
      return refusal === null;
    });
    sending.current = sent;
    return sent;
  }, []);

  const edit = useCallback(
    (id: string, viz: SheetViz) => {
      if (unsent.current !== null && unsent.current.id !== id) void flush();
      const next = { id, viz, sender: now.current.ops() };
      unsent.current = next;
      setDraft(next);
      setProblem(null);
      clearTimeout(timer.current);
      timer.current = setTimeout(() => void flush(), REST_MS);
    },
    [flush],
  );

  const change = useCallback<PivotEdits["change"]>(
    (id, fn) => {
      void flush();
      const { gate, docNow, ops } = now.current;
      return askObjects({ ops: ops(), gate }, () => objectUpdate(docNow(), "pivot", id, fn), { fallback: FALLBACK });
    },
    [flush],
  );

  const shown = useCallback((pivot: PivotObject) => (draft?.id === pivot.id ? { ...pivot, viz: draft.viz } : pivot), [draft]);
  const pending = useCallback(() => unsent.current !== null || sending.current !== null, []);
  const waiting = draft !== null;
  return useMemo(() => ({ shown, edit, change, flush, waiting, pending, problem }), [shown, edit, change, flush, waiting, pending, problem]);
}
