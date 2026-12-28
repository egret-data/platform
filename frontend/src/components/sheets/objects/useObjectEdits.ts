import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { SheetObject, WorkbookDoc } from "@/api/generated/model";
import type { LeaseGate } from "../collab/gate";
import { findObject } from "../doc/objects";
import type { ObjectRefusal } from "../grid/sheet/sheetOpsErrors";
import type { SheetOps } from "../grid/sheet/useSheetOps";
import { askObjects, objectUpdate } from "./objectEdit";

/** Changes made in the editor within this time of each other are one save, one calculation and one undo step. */
export const REST_MS = 400;

/** A pivot or a chart: what has an editor in the side panel. */
export type VizObject = Extract<SheetObject, { type: "pivot" | "chart" }>;
/** What an editor changes of one. */
export type VizPatch = Partial<Pick<VizObject, "name" | "viz">>;

export interface ObjectEditsOptions {
  docNow: () => WorkbookDoc;
  ops: () => SheetOps | null;
  gate: LeaseGate;
}

export interface ObjectEdits {
  /** The object with what its editor changed and the document does not hold yet. */
  shown: <T extends VizObject>(object: T) => T;
  /** A change made in the editor: seen at once, sent when the person rests. */
  edit: (id: string, patch: VizPatch) => void;
  /** Any other change (a look): sent at once, after what waits. */
  change: <T extends VizObject["type"]>(type: T, id: string, fn: (object: Extract<VizObject, { type: T }>) => Extract<VizObject, { type: T }>) => Promise<ObjectRefusal | null>;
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
  patch: VizPatch;
  /** The sheet it was made on: the change goes there, also when that sheet is left before it is sent. */
  sender: SheetOps | null;
}

const fallback = (type: string | undefined) => `The ${type === "chart" ? "chart" : "pivot"} was not changed.`;
const unchanged = (object: VizObject, patch: VizPatch) => (Object.keys(patch) as (keyof VizPatch)[]).every(k => JSON.stringify(object[k]) === JSON.stringify(patch[k]));

/** The changes the side panel makes to the pivots and charts of the open sheet, one object at a time. */
export function useObjectEdits(options: ObjectEditsOptions): ObjectEdits {
  const now = useRef(options);
  useEffect(() => {
    now.current = options;
  });
  const [draft, setDraft] = useState<Draft | null>(null);
  const [problem, setProblem] = useState<ObjectEdits["problem"]>(null);
  const unsent = useRef<Draft | null>(null);
  const sending = useRef<Promise<boolean> | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  const flush = useCallback((): Promise<boolean> => {
    clearTimeout(timer.current);
    const mine = unsent.current;
    if (mine === null) return sending.current ?? Promise.resolve(true);
    unsent.current = null;
    const { gate, docNow } = now.current;
    const type = findObject(docNow(), mine.id)?.object.type;
    const make = () => {
      const kind = findObject(docNow(), mine.id)?.object.type;
      return kind !== "pivot" && kind !== "chart" ? [] : objectUpdate<VizObject["type"]>(docNow(), kind, mine.id, o => (unchanged(o, mine.patch) ? o : { ...o, ...mine.patch }));
    };
    const sent = askObjects({ ops: mine.sender, gate }, make, { fallback: fallback(type) }).then(refusal => {
      if (sending.current === sent) sending.current = null;
      if (refusal !== null) setProblem({ id: mine.id, text: refusal.text });
      setDraft(d => (d === mine ? null : d));
      return refusal === null;
    });
    sending.current = sent;
    return sent;
  }, []);

  const edit = useCallback(
    (id: string, patch: VizPatch) => {
      if (unsent.current !== null && unsent.current.id !== id) void flush();
      const next = { id, patch: { ...unsent.current?.patch, ...patch }, sender: now.current.ops() };
      unsent.current = next;
      setDraft(next);
      setProblem(null);
      clearTimeout(timer.current);
      timer.current = setTimeout(() => void flush(), REST_MS);
    },
    [flush],
  );

  const change = useCallback<ObjectEdits["change"]>(
    (type, id, fn) => {
      void flush();
      const { gate, docNow, ops } = now.current;
      return askObjects({ ops: ops(), gate }, () => objectUpdate(docNow(), type, id, fn), { fallback: fallback(type) });
    },
    [flush],
  );

  const shown = useCallback(<T extends VizObject>(object: T): T => (draft?.id === object.id ? { ...object, ...draft.patch } : object), [draft]);
  const pending = useCallback(() => unsent.current !== null || sending.current !== null, []);
  const waiting = draft !== null;
  return useMemo(() => ({ shown, edit, change, flush, waiting, pending, problem }), [shown, edit, change, flush, waiting, pending, problem]);
}
