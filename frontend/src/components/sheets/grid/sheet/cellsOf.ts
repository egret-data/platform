import type { CellOp } from "./types";

/** Above this a fill is not painted ahead of the server's answer. */
const OPTIMISTIC_MAX_CELLS = 10_000;

/** The cells `op` puts text into, as they can be shown before the server answers. */
export function cellsOf(op: CellOp): { r: number; c: number; input: string }[] {
  if (op.op === "set") return [{ r: op.r, c: op.c, input: op.input }];
  if (op.op === "set_range") return op.inputs.flatMap((row, i) => row.map((input, j) => ({ r: op.r + i, c: op.c + j, input })));
  if (op.op === "set_all") {
    const { r0, c0, r1, c1 } = op.range;
    if ((r1 - r0 + 1) * (c1 - c0 + 1) > OPTIMISTIC_MAX_CELLS) return [];
    const out: { r: number; c: number; input: string }[] = [];
    for (let r = r0; r <= r1; r++) for (let c = c0; c <= c1; c++) out.push({ r, c, input: op.input });
    return out;
  }
  return [];
}
