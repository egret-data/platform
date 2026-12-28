import type { CellRange } from "@/api/generated/model";
import type { CellOp } from "../../grid/sheet/types";
import { intersects, within, type PivotPlace } from "./pivotPlaces";
import { tabOf } from "../../grid/sheet/opTab";

/** Said in the formula bar of a pivot's cell, and when something typed, pasted, filled or cleared would change one. */
export const PIVOT_READ_ONLY = "Pivot table (read-only)";

/** The cells an op would write on its sheet, or take away from it. */
export function writes(op: CellOp, tab: string): CellRange[] {
  switch (op.op) {
    case "set":
      return [{ r0: op.r, c0: op.c, r1: op.r, c1: op.c }];
    case "set_range":
      return op.inputs.length === 0 ? [] : [{ r0: op.r, c0: op.c, r1: op.r + op.inputs.length - 1, c1: op.c + Math.max(1, ...op.inputs.map(row => row.length)) - 1 }];
    case "set_all":
    case "merge":
      return [op.range];
    case "copy":
      return op.mode === "formats" ? [] : [op.dst];
    case "fill":
      return [op.src, op.dst];
    case "move": {
      const { r0, c0, r1, c1 } = op.src.range;
      const dst = { r0: op.dst.r, c0: op.dst.c, r1: op.dst.r + r1 - r0, c1: op.dst.c + c1 - c0 };
      return (op.src.tab ?? tab) === tab ? [op.src.range, dst] : [dst];
    }
    default:
      return [];
  }
}

/** The server refuses an edit that reaches into a pivot (409): the grid says so without asking, and nothing is left unsaved. */
export function editsPivot(ops: readonly CellOp[], pivots: readonly PivotPlace[], tab: string): boolean {
  if (pivots.length === 0) return false;
  return ops.some(op => {
    if ((tabOf(op) ?? tab) !== tab) return false;
    // Clearing takes typed cells only, so over more than a pivot it is a normal edit; inside one there is nothing to take. What
    // blocks a pivot may sit under its anchor, so that one is cleared.
    if (op.op === "clear") return pivots.some(p => (p.held || p.view.state === "ok") && within(op.range, p.range));
    const ranges = writes(op, tab);
    return pivots.some(p => ranges.some(r => intersects(r, p.range)));
  });
}
