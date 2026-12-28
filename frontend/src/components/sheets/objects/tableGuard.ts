import type { CellRange } from "@/api/generated/model";
import { footprintOf, type TableObject } from "../doc/objects";
import type { CellOp } from "../grid/sheet/types";
import { formatAddress } from "../shell/nameBoxParse";
import { intersects, within } from "./pivot/pivotPlaces";
import { writes } from "./pivot/pivotGuard";
import { tabOf } from "../grid/sheet/opTab";

/** The cells an op puts something in: blanks in a pasted block leave what they meet alone, so a block with a gap over a table is fine. */
function filled(op: CellOp, tab: string): CellRange[] {
  if (op.op !== "set_range") return writes(op, tab);
  return op.inputs.flatMap((row, i) => row.flatMap((input, j) => (input === "" ? [] : [{ r0: op.r + i, c0: op.c + j, r1: op.r + i, c1: op.c + j }])));
}

/** What an op changes the look of, or takes away: nobody sees it when all of it lies under a table. */
function unseen(op: CellOp): CellRange | null {
  switch (op.op) {
    case "format":
    case "clear":
    case "borders":
      return op.range;
    case "copy":
      return op.mode === "formats" ? op.dst : null;
    default:
      return null;
  }
}

/**
 * Why an edit that reaches under a connected table is not sent, or null. The server refuses input there (409 `object_overlap`), in
 * these words; a look given to cells nobody can see it would take, so only an edit that is wholly under a table is stopped.
 */
export function underTable(ops: readonly CellOp[], tables: readonly TableObject[], tab: string): string | null {
  for (const op of ops) {
    if ((tabOf(op) ?? tab) !== tab) continue;
    const ranges = filled(op, tab);
    const hidden = unseen(op);
    for (const t of tables) {
      const at = footprintOf(t);
      if (at === null || !(ranges.some(r => intersects(r, at)) || (hidden !== null && within(hidden, at)))) continue;
      return `That would overlap the table "${t.name}" (${formatAddress(at.r0, at.c0, at.r1, at.c1)}). Move the table or pick another place.`;
    }
  }
  return null;
}
