import type { SheetObject, WorkbookDoc } from "@/api/generated/model";
import type { LeaseGate } from "../collab/gate";
import { findObject } from "../doc/objects";
import { objectRefusal, type ObjectRefusal } from "../grid/sheet/sheetOpsErrors";
import type { CellOp } from "../grid/sheet/types";
import type { SheetOps } from "../grid/sheet/useSheetOps";

export interface ObjectSender {
  /** The ops of the open sheet; null until it is open. They still go out after it was left. */
  ops: SheetOps | null;
  gate: LeaseGate;
}

const NOT_OPEN: ObjectRefusal = { text: "The sheet is still opening, so nothing was changed. Try again in a moment.", forbidden: null, unsure: false, stale: false };

/** Ops on objects as one request and one undo step, made when their turn comes. Null when they are applied, else why not. */
export async function askObjects({ ops, gate }: ObjectSender, make: () => CellOp[], options: { fallback: string; sql?: boolean }): Promise<ObjectRefusal | null> {
  if (ops === null) return NOT_OPEN;
  try {
    await ops.ask(make, { addressed: false });
    return null;
  } catch (error) {
    const refusal = objectRefusal(error, { control: gate.refusal(), ...options });
    if (refusal.stale) ops.reload();
    return refusal;
  }
}

/** One object changed on the newest document, so two quick changes add up; an `fn` that gives the same object back asks for nothing. */
export function objectUpdate<T extends SheetObject["type"]>(doc: WorkbookDoc, type: T, id: string, fn: (object: Extract<SheetObject, { type: T }>) => Extract<SheetObject, { type: T }>): CellOp[] {
  const found = findObject(doc, id);
  if (found?.object.type !== type) return [];
  const object = found.object as Extract<SheetObject, { type: T }>;
  const next = fn(object);
  return next === object ? [] : [{ op: "object_update", tab: found.host.key, object: next }];
}
