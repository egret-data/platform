import { describe, expect, it } from "vitest";
import { dataEdge, type EdgeGrid } from "./dataEdge";
import { MergeIndex } from "./merges";
import type { CellRange } from "./types";

/** A grid from a picture: one string per row, `x` a filled cell and `.` an empty one. */
function grid(rows: string[], merges: CellRange[] = [], size?: { rows: number; cols: number }): EdgeGrid {
  const filled = new Set<string>();
  rows.forEach((line, r) => [...line].forEach((ch, c) => ch === "x" && filled.add(`${r}:${c}`)));
  let lastRow = -1;
  let lastCol = -1;
  for (const k of filled) {
    const [r, c] = k.split(":").map(Number) as [number, number];
    lastRow = Math.max(lastRow, r);
    lastCol = Math.max(lastCol, c);
  }
  return {
    filled: (r, c) => filled.has(`${r}:${c}`),
    merges: new MergeIndex(merges),
    rows: size?.rows ?? rows.length,
    cols: size?.cols ?? rows[0]!.length,
    last: { row: lastRow, col: lastCol },
  };
}

const down = { dRow: 1, dCol: 0 } as const;
const up = { dRow: -1, dCol: 0 } as const;
const right = { dRow: 0, dCol: 1 } as const;
const left = { dRow: 0, dCol: -1 } as const;

describe("dataEdge: Ctrl/Cmd+arrow goes to the edge of the data, as in Google Sheets", () => {
  // Column A: rows 0-2 filled, 3-4 empty, 5-6 filled, then empty to row 9.
  const col = grid(["x", "x", "x", ".", ".", "x", "x", ".", ".", "."]);

  it("inside a block, stops at the block's last filled cell", () => {
    expect(dataEdge(col, { row: 0, col: 0 }, down)).toEqual({ row: 2, col: 0 });
  });

  it("from the last cell of a block, jumps over the empty cells to the next block's first cell", () => {
    expect(dataEdge(col, { row: 2, col: 0 }, down)).toEqual({ row: 5, col: 0 });
  });

  it("from an empty cell, stops at the next filled cell", () => {
    expect(dataEdge(col, { row: 3, col: 0 }, down)).toEqual({ row: 5, col: 0 });
  });

  it("past the last filled cell, goes to the sheet's edge", () => {
    expect(dataEdge(col, { row: 6, col: 0 }, down)).toEqual({ row: 9, col: 0 });
    expect(dataEdge(col, { row: 8, col: 0 }, down)).toEqual({ row: 9, col: 0 });
  });

  it("upwards, the same rules: block end, next block, sheet top", () => {
    expect(dataEdge(col, { row: 6, col: 0 }, up)).toEqual({ row: 5, col: 0 });
    expect(dataEdge(col, { row: 5, col: 0 }, up)).toEqual({ row: 2, col: 0 });
    expect(dataEdge(col, { row: 9, col: 0 }, up)).toEqual({ row: 6, col: 0 });
    expect(dataEdge(col, { row: 2, col: 0 }, up)).toEqual({ row: 0, col: 0 });
  });

  it("at the sheet's edge, stays", () => {
    expect(dataEdge(col, { row: 9, col: 0 }, down)).toEqual({ row: 9, col: 0 });
    expect(dataEdge(col, { row: 0, col: 0 }, up)).toEqual({ row: 0, col: 0 });
  });

  it("on an empty sheet, goes straight to the edge", () => {
    const empty = grid(["....."]);
    expect(dataEdge(empty, { row: 0, col: 1 }, right)).toEqual({ row: 0, col: 4 });
    expect(dataEdge(empty, { row: 0, col: 3 }, left)).toEqual({ row: 0, col: 0 });
  });

  it("across a row, left and right", () => {
    const row = grid(["xx..x.."]);
    expect(dataEdge(row, { row: 0, col: 0 }, right)).toEqual({ row: 0, col: 1 });
    expect(dataEdge(row, { row: 0, col: 1 }, right)).toEqual({ row: 0, col: 4 });
    expect(dataEdge(row, { row: 0, col: 4 }, right)).toEqual({ row: 0, col: 6 });
    expect(dataEdge(row, { row: 0, col: 6 }, left)).toEqual({ row: 0, col: 4 });
    expect(dataEdge(row, { row: 0, col: 4 }, left)).toEqual({ row: 0, col: 1 });
  });

  it("a merge counts as one cell, filled when its top-left is: the jump lands on its top-left", () => {
    // Rows 0-1 filled, rows 2-4 one merge holding a value at its top-left, row 5 empty, row 6 filled.
    const g = grid(["x", "x", "x", ".", ".", ".", "x"], [{ r0: 2, c0: 0, r1: 4, c1: 0 }]);
    expect(dataEdge(g, { row: 0, col: 0 }, down)).toEqual({ row: 2, col: 0 });
    // From the merge, the step leaves from its far edge: row 5 is empty, so the next block is row 6.
    expect(dataEdge(g, { row: 2, col: 0 }, down)).toEqual({ row: 6, col: 0 });
    expect(dataEdge(g, { row: 6, col: 0 }, up)).toEqual({ row: 2, col: 0 });
  });

  it("an empty merge is skipped like one empty cell", () => {
    const g = grid(["x", ".", ".", "x"], [{ r0: 1, c0: 0, r1: 2, c1: 0 }]);
    expect(dataEdge(g, { row: 0, col: 0 }, down)).toEqual({ row: 3, col: 0 });
  });

  it("a hidden cell of a merge lands on the merge's top-left", () => {
    // A wide banner B1:D1 with a value; from F1 leftwards the first filled cell is the banner.
    const g = grid([".x....."], [{ r0: 0, c0: 1, r1: 0, c1: 3 }]);
    expect(dataEdge(g, { row: 0, col: 5 }, left)).toEqual({ row: 0, col: 1 });
  });

  it("far below the data, does not walk every empty row on the way up", () => {
    let asked = 0;
    const g: EdgeGrid = {
      filled: (r, c) => {
        asked += 1;
        return r === 3 && c === 0;
      },
      merges: new MergeIndex([]),
      rows: 1_000_000,
      cols: 26,
      last: { row: 3, col: 0 },
    };
    expect(dataEdge(g, { row: 999_999, col: 0 }, up)).toEqual({ row: 3, col: 0 });
    expect(dataEdge(g, { row: 10, col: 0 }, down)).toEqual({ row: 999_999, col: 0 });
    expect(asked).toBeLessThan(50);
  });
});
