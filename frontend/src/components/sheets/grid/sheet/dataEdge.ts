import { ownerOf, type MergeIndex, type Pos } from "./merges";

/** What a Ctrl/Cmd+arrow jump reads of a sheet. */
export interface EdgeGrid {
  /** The cell holds something (an input or a shown value). For a merge, only its top-left is asked. */
  filled: (row: number, col: number) => boolean;
  merges: MergeIndex;
  rows: number;
  cols: number;
  /** The last row and column that hold anything (-1 on an empty sheet): beyond them every cell is empty. */
  last: { row: number; col: number };
}

/**
 * Where Ctrl/Cmd+arrow goes from `from`, as in Google Sheets and Excel. Inside a block of filled cells it stops at the
 * block's last cell; from the block's end or from an empty cell it goes to the next filled cell; with nothing filled
 * ahead it goes to the sheet's edge. A merge is one cell (filled when its top-left is), left from its far edge, and a
 * jump that lands on any part of it lands on its top-left.
 */
export function dataEdge(grid: EdgeGrid, from: Pos, dir: { dRow: number; dCol: number }): Pos {
  const filled = (p: Pos) => {
    const o = ownerOf(grid.merges, p.row, p.col);
    return grid.filled(o.row, o.col);
  };
  /** One step past the merge that holds `p`, or null at the sheet's edge. */
  const next = (p: Pos): Pos | null => {
    const m = grid.merges.at(p.row, p.col);
    const row = (m === undefined ? p.row : dir.dRow > 0 ? m.r1 : dir.dRow < 0 ? m.r0 : p.row) + dir.dRow;
    const col = (m === undefined ? p.col : dir.dCol > 0 ? m.c1 : dir.dCol < 0 ? m.c0 : p.col) + dir.dCol;
    return row < 0 || col < 0 || row >= grid.rows || col >= grid.cols ? null : { row, col };
  };
  const edge: Pos = {
    row: dir.dRow > 0 ? grid.rows - 1 : dir.dRow < 0 ? 0 : from.row,
    col: dir.dCol > 0 ? grid.cols - 1 : dir.dCol < 0 ? 0 : from.col,
  };
  /** Past the last filled line in the direction of travel nothing is filled: the walk would only find the edge. */
  const pastData = (p: Pos) => (dir.dRow > 0 && p.row > grid.last.row) || (dir.dCol > 0 && p.col > grid.last.col);

  const first = next(from);
  if (first === null) return ownerOf(grid.merges, from.row, from.col);

  if (filled(from) && filled(first)) {
    let at = first;
    for (let n = next(at); n !== null && filled(n); n = next(at)) at = n;
    return ownerOf(grid.merges, at.row, at.col);
  }

  let at = first;
  // Walking back towards the data from far beyond it: every cell between here and the last filled line is empty.
  if (dir.dRow < 0 && at.row > grid.last.row + 1) at = { ...at, row: grid.last.row + 1 };
  if (dir.dCol < 0 && at.col > grid.last.col + 1) at = { ...at, col: grid.last.col + 1 };
  if (at.row >= grid.rows || at.col >= grid.cols) return ownerOf(grid.merges, edge.row, edge.col);
  while (!filled(at)) {
    if (pastData(at)) return ownerOf(grid.merges, edge.row, edge.col);
    const n = next(at);
    if (n === null) return ownerOf(grid.merges, at.row, at.col);
    at = n;
  }
  return ownerOf(grid.merges, at.row, at.col);
}
