import type { CellRange } from "./types";

export interface Pos {
  row: number;
  col: number;
}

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

/** The cell that stands for the given one: a merge's top-left for any cell of it, else the cell itself. */
export function ownerOf(index: MergeIndex, row: number, col: number): Pos {
  const m = index.at(row, col);
  return m === undefined ? { row, col } : { row: m.r0, col: m.c0 };
}

/** The range grown until it cuts no merge in two: a selection holds a merged area whole or not at all. */
export function expandSelection(index: MergeIndex, range: CellRange): CellRange {
  if (index.list.length === 0) return range;
  let { r0, c0, r1, c1 } = range;
  for (let grown = true; grown; ) {
    grown = false;
    for (const m of index.list) {
      if (m.r1 < r0 || m.r0 > r1 || m.c1 < c0 || m.c0 > c1) continue;
      if (m.r0 < r0 || m.c0 < c0 || m.r1 > r1 || m.c1 > c1) {
        r0 = Math.min(r0, m.r0);
        c0 = Math.min(c0, m.c0);
        r1 = Math.max(r1, m.r1);
        c1 = Math.max(c1, m.c1);
        grown = true;
      }
    }
  }
  return { r0, c0, r1, c1 };
}

/**
 * One arrow-key step from the active cell. A merge is left from its far edge in the direction of travel, and stepping
 * onto any cell of a merge selects the whole merge (its anchor stands for it), as Excel does. At the sheet's edge the cell stays.
 */
export function step(index: MergeIndex, from: Pos, dRow: number, dCol: number, bounds: { rows: number; cols: number }): Pos {
  const own = index.at(from.row, from.col);
  let row = own === undefined ? from.row : dRow > 0 ? own.r1 : own.r0;
  let col = own === undefined ? from.col : dCol > 0 ? own.c1 : own.c0;
  row += dRow;
  col += dCol;
  if (row < 0 || col < 0 || row >= bounds.rows || col >= bounds.cols) return from;
  return ownerOf(index, row, col);
}

const SCAN_LIMIT = 50_000;

/**
 * Whether merging `range` in `mode` would drop a value: some cell other than the kept one (the top-left of the whole
 * range, of each row, or of each column) has an input. A range too large to scan, or one with a row that is not loaded
 * (a truncated snapshot: its cells are unknown, not empty), counts as yes, so the person is asked.
 */
export function mergeDropsValue(range: CellRange, mode: "all" | "horizontal" | "vertical", input: (row: number, col: number) => string, loaded: (row: number) => boolean): boolean {
  if ((range.r1 - range.r0 + 1) * (range.c1 - range.c0 + 1) > SCAN_LIMIT) return true;
  for (let r = range.r0; r <= range.r1; r++) {
    if (!loaded(r)) return true;
    for (let c = range.c0; c <= range.c1; c++) {
      const kept = mode === "all" ? r === range.r0 && c === range.c0 : mode === "horizontal" ? c === range.c0 : r === range.r0;
      if (!kept && input(r, c) !== "") return true;
    }
  }
  return false;
}
