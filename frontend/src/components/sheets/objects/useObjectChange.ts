import { useCallback, useState } from "react";
import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import type { LeaseGate } from "../collab/gate";
import { leaseCode } from "../collab/leaseErrors";
import { EARLIER_CHANGE_TEXT, EarlierChange, isUnanswered } from "../extract/extractErrors";
import { isMovedOn } from "../grid/sheet/readRetry";
import { LayoutMoved, sheetOpsErrorText } from "../grid/sheet/sheetOpsErrors";
import type { CellOp } from "../grid/sheet/types";
import type { SheetOps } from "../grid/sheet/useSheetOps";

/** What the sentences call the object. */
export type ObjectNoun = "table" | "chart";

/** Why a change of a table or a chart was refused, in the server's words where it has some. */
export function objectChangeText(error: unknown, control: string | null, noun: ObjectNoun = "table"): string {
  if (error instanceof EarlierChange) return EARLIER_CHANGE_TEXT;
  if (error instanceof LayoutMoved) return "Rows or columns moved while this was waiting, so nothing was changed. Try again.";
  if (leaseCode(error) !== null) return control ?? errorText(error, `The ${noun} was not changed.`);
  if (isUnanswered(error)) return `No answer came back, so the ${noun} may already have changed. Look at the sheet before you try again.`;
  if (isMovedOn(error)) return "The workbook was changed by someone else, so nothing was changed. Press Reload above the sheet, then try again.";
  const reason = (error as ApiError).body as { details?: { reason?: unknown } | null } | undefined;
  const said = reason?.details?.reason;
  // One change was asked for, so "Change 1" would only puzzle.
  if (error instanceof ApiError && (error.code === "invalid_op" || error.code === "object_overlap") && typeof said === "string") return /[.!?]$/.test(said) ? said : `${said}.`;
  return sheetOpsErrorText(error, `The ${noun} was not changed.`);
}

/** Sends a change of an object once. A refusal is a sentence for whoever asked: null when the change is made. */
export function useObjectChange(send: SheetOps["change"], gate: LeaseGate | undefined): { change: (ops: CellOp[], noun?: ObjectNoun) => Promise<string | null>; refusal: string | null; drop: (ops: CellOp[], noun?: ObjectNoun) => Promise<void>; dismiss: () => void } {
  const [refusal, setRefusal] = useState<string | null>(null);
  const change = useCallback(
    async (ops: CellOp[], noun?: ObjectNoun) => {
      try {
        await send(ops);
        return null;
      } catch (error) {
        return objectChangeText(error, gate?.refusal() ?? null, noun);
      }
    },
    [send, gate],
  );
  // A drop has no dialog to say it in: the sheet says it.
  const drop = useCallback(
    async (ops: CellOp[], noun?: ObjectNoun) => {
      setRefusal(null);
      setRefusal(await change(ops, noun));
    },
    [change],
  );
  return { change, refusal, drop, dismiss: useCallback(() => setRefusal(null), []) };
}
