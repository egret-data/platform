import type { CellRange } from "./types";

const BLOCK = 64;
/** A merge taller than this many blocks is kept apart, so one tall merge does not fill the index. */
const MAX_BLOCKS = 64;

/** The merged areas of one sheet tab, found by cell in about constant time (a block of rows holds the merges that touch it). */
export class MergeIndex {
  readonly list: readonly CellRange[];
  private readonly blocks = new Map<number, CellRange[]>();
  private readonly tall: CellRange[] = [];

  constructor(merges: readonly CellRange[]) {
    this.list = merges;
    for (const m of merges) {
      const first = Math.floor(m.r0 / BLOCK);
      const last = Math.floor(m.r1 / BLOCK);
      if (last - first >= MAX_BLOCKS) {
        this.tall.push(m);
        continue;
      }
      for (let b = first; b <= last; b++) {
        const bucket = this.blocks.get(b);
        if (bucket === undefined) this.blocks.set(b, [m]);
        else bucket.push(m);
      }
    }
  }

  /** The merged area that holds the cell (its top-left or any hidden cell), if any. */
  at(row: number, col: number): CellRange | undefined {
    if (this.list.length === 0) return undefined;
    const hit = (m: CellRange) => row >= m.r0 && row <= m.r1 && col >= m.c0 && col <= m.c1;
    return this.blocks.get(Math.floor(row / BLOCK))?.find(hit) ?? this.tall.find(hit);
  }
}
