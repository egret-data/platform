// Co-editing T13: what the browser shows on top of the server's cells — my unanswered edits —
// and the sentences of the contract.
import type { OpRejected, Person, WireStep } from "@/api/generated/model";
import { tabOf } from "../grid/sheet/opTab";
import type { CellOp } from "../grid/sheet/types";
import { MODE_OFF_KEPT_TEXT, MODE_OFF_TEXT } from "./modeText";
import { remap } from "./positions";

/** One cell whose text I typed and the server has not answered yet. `tab` only when a cut moved it to another sheet. */
export interface OverlayCell {
  r: number;
  c: number;
  input: string;
  tab?: string;
}

/** The sentences of the plan's Global Constraints and the contract's error table. */
export const COEDIT_SENTENCES = {
  versionTooOld: "This change is based on an old state of the workbook. Reload and enter it again.",
  coeditFull: "20 people are editing. You can read along; editing opens when someone stops.",
  coeditActive: "This workbook is edited together. Reload the page to continue.",
  coeditOff: "Editing together is off. Reload the page to continue.",
  modeOff: MODE_OFF_TEXT,
  modeOffKept: MODE_OFF_KEPT_TEXT,
  offline: "Offline. Your changes will be sent when you reconnect.",
  lostAccess: "You can no longer edit this workbook. Your last changes are kept for you to copy.",
  opRejected: (who: string) => `${who} changed this at the same time. Your change was not made.`,
  deletedRows: (who: string, n: number) => `${who} deleted those rows, so ${n} of your changes had no place.`,
  mergedCells: (who: string, n: number) => `${who} merged those cells, so ${n} of your changes had no place.`,
  keptByOther: (n: number, who: string) => `${n} ${n === 1 ? "cell was" : "cells were"} kept because ${who} changed them.`,
  changedCell: (who: string, cell: string) => `${who} changed ${cell}`,
} as const;

/** The display name the sentences use; `Someone` when the server did not name the other person. */
export function whoName(person?: Pick<Person, "name"> | null): string {
  const name = person?.name?.trim() ?? "";
  return name === "" ? "Someone" : name;
}

/** The most cells one typed op shows at once (as `useSheetOps` does for a large `set_all`). */
export const OVERLAY_MAX_CELLS = 10_000;

/** The cells of one op that show typed text before the server answers. */
export function cellsOfOp(op: CellOp, tab: string): OverlayCell[] {
  const named = tabOf(op);
  if (named != null && named !== tab) return [];
  if (op.op === "set") return [{ r: op.r, c: op.c, input: op.input }];
  if (op.op === "set_range") return op.inputs.flatMap((row, i) => row.map((input, j) => ({ r: op.r + i, c: op.c + j, input })));
  if (op.op === "set_all") {
    const { r0, c0, r1, c1 } = op.range;
    if ((Math.abs(r1 - r0) + 1) * (Math.abs(c1 - c0) + 1) > OVERLAY_MAX_CELLS) return [];
    const out: OverlayCell[] = [];
    for (let r = Math.min(r0, r1); r <= Math.max(r0, r1); r++) for (let c = Math.min(c0, c1); c <= Math.max(c0, c1); c++) out.push({ r, c, input: op.input });
    return out;
  }
  return [];
}

/** Every cell of `ops` on `tab` that shows typed text. */
export function cellsOfOps(ops: readonly CellOp[], tab: string): OverlayCell[] {
  return ops.flatMap(op => cellsOfOp(op, tab));
}

/** Cells after `steps`; those deleted are left out, and one inside a cut block follows it to the new tab. */
export function remapCells<T extends { r: number; c: number; tab?: string }>(cells: readonly T[], tab: string, steps: readonly WireStep[]): T[] {
  const out: T[] = [];
  for (const cell of cells) {
    const at = remap({ tab: cell.tab ?? tab, r: cell.r, c: cell.c }, steps);
    if (at === null) continue;
    if (at.tab === tab) {
      const { tab: _tab, ...rest } = cell;
      out.push({ ...(rest as T), r: at.r, c: at.c });
    } else out.push({ ...cell, tab: at.tab, r: at.r, c: at.c });
  }
  return out;
}

/** What the server left out of a write, in the contract's sentences (one per reason and person). */
export function droppedText(dropped: readonly { cells: number; reason: string; by?: Pick<Person, "name"> | null }[] | undefined): string | null {
  if (dropped === undefined || dropped.length === 0) return null;
  const groups = new Map<string, { reason: string; who: string; n: number }>();
  for (const drop of dropped) {
    const who = whoName(drop.by);
    const key = `${drop.reason}\u0000${who}`;
    const at = groups.get(key);
    if (at === undefined) groups.set(key, { reason: drop.reason, who, n: drop.cells });
    else at.n += drop.cells;
  }
  const said: string[] = [];
  for (const { reason, who, n } of groups.values()) {
    if (reason === "deleted") said.push(COEDIT_SENTENCES.deletedRows(who, n));
    else if (reason === "merged") said.push(COEDIT_SENTENCES.mergedCells(who, n));
    else if (reason === "changed_by_other") said.push(COEDIT_SENTENCES.keptByOther(n, who));
  }
  return said.length === 0 ? null : said.join(" ");
}

/** The sentence of 409 `op_rejected`, with the name the server sent when it sent one. */
export function opRejectedText(details?: Partial<OpRejected> | null): string {
  return COEDIT_SENTENCES.opRejected(whoName(details?.by));
}
