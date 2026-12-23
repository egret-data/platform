import { CompactSelection, type GridSelection } from "@glide-grid";
import { describe, expect, it, vi } from "vitest";
import type { ViewColumn } from "../../../doc/docOps";
import type { Cell, CellSource } from "../../source/CellSource";
import { COPY_MAX_CELLS, CopyPayloadTooLarge, copyPayload, loadCopyGrid, peekCopyGrid, planCopy } from "../copySelection";
import { MAX_CLIPBOARD_BYTES } from "../tsv";

const range = (x: number, y: number, width: number, height: number): GridSelection => ({
  current: { cell: [x, y], range: { x, y, width, height }, rangeStack: [] },
  columns: CompactSelection.empty(),
  rows: CompactSelection.empty(),
});

function views(n: number): ViewColumn[] {
  return Array.from({ length: n }, (_, index) => ({
    id: `c${index}`,
    title: `c${index}`,
    label: null,
    hidden: false,
    width: 100,
    widthStored: true,
    format: undefined,
    type: "s",
    masked: false, calc: false, formula: null, error: null,
    // Visible column i shows source column n-1-i, so the mapping is exercised.
    index: n - 1 - index,
  }));
}

/** A source whose rows below `loaded` are cached; `ensure` loads more. */
function fakeSource(total: number, columns: number, loaded = total) {
  let upTo = loaded;
  const ensure = vi.fn(async (offset: number, limit: number) => {
    upTo = Math.max(upTo, Math.min(total, offset + limit));
  });
  const source: CellSource = {
    columns: Array.from({ length: columns }, (_, i) => ({ id: `c${i}`, title: `c${i}`, width: 100 })),
    rowCount: () => total,
    peek: (row: number, col: number): Cell | undefined => (row < upTo ? { t: "s", v: `r${row}c${col}` } : undefined),
    ensure,
    subscribe: () => () => {},
  };
  return { source, ensure };
}

describe("planCopy", () => {
  it("counts a cell range without reading it", () => {
    expect(planCopy(range(1, 0, 2, 1_000_000), 5, 1_000_000)?.cells).toBe(2_000_000);
  });

  it("counts selected rows across every column and selected columns down every row", () => {
    const rows: GridSelection = { columns: CompactSelection.empty(), rows: CompactSelection.fromSingleSelection([10, 20]) };
    expect(planCopy(rows, 5, 1_000)?.cells).toBe(50);
    const cols: GridSelection = { columns: CompactSelection.fromSingleSelection([0, 2]), rows: CompactSelection.empty() };
    expect(planCopy(cols, 5, 1_000_000)?.cells).toBe(2_000_000);
  });

  it("clips a range to the data and has nothing to copy without a selection", () => {
    expect(planCopy(range(3, 990, 4, 50), 5, 1_000)?.cells).toBe(2 * 10);
    expect(planCopy({ columns: CompactSelection.empty(), rows: CompactSelection.empty() }, 5, 1_000)).toBeNull();
  });
});

describe("copy grid", () => {
  it("reads cached cells in visible order through each column's source index", () => {
    const { source } = fakeSource(100, 3);
    const grid = peekCopyGrid(planCopy(range(0, 5, 2, 2), 3, 100)!, source, views(3));
    expect(grid?.cells.map(row => row.map(c => c.display))).toEqual([
      ["r5c2", "r5c1"],
      ["r6c2", "r6c1"],
    ]);
  });

  it("peek gives up when a row is not cached; load fetches it in windows", async () => {
    const { source, ensure } = fakeSource(5_000, 2, 100);
    const plan = planCopy(range(0, 0, 1, 1_200), 2, 5_000)!;
    expect(peekCopyGrid(plan, source, views(2))).toBeNull();
    const grid = await loadCopyGrid(plan, source, views(2));
    expect(grid.cells).toHaveLength(1_200);
    expect(grid.cells[1_199]![0]!.display).toBe("r1199c1");
    expect(ensure.mock.calls.every(([, limit]) => limit <= 500)).toBe(true);
  });

  it("writes TSV and Excel HTML, and refuses a grid over the cap", () => {
    const { source } = fakeSource(10, 1);
    const grid = peekCopyGrid(planCopy(range(0, 0, 1, 2), 1, 10)!, source, views(1))!;
    const payload = copyPayload(grid);
    expect(payload.text).toBe("r0c0\r\nr1c0");
    expect(payload.html).toContain("<td");
    expect(() => copyPayload(grid, 1)).toThrow(/over 1/);
  });

  it("refuses a payload over the byte cap with its UTF-8 size, and takes one at the cap", () => {
    const grid = { cells: [[{ value: { t: "s" as const, v: "ééé" }, display: "ééé" }]] };
    const payload = copyPayload(grid);
    const htmlBytes = new TextEncoder().encode(payload.html).length;
    expect(() => copyPayload(grid, COPY_MAX_CELLS, htmlBytes)).not.toThrow();
    let caught: unknown;
    try {
      copyPayload(grid, COPY_MAX_CELLS, htmlBytes - 1);
    } catch (error) {
      caught = error;
    }
    expect(caught).toBeInstanceOf(CopyPayloadTooLarge);
    expect((caught as CopyPayloadTooLarge).bytes).toBe(htmlBytes);
    expect((caught as CopyPayloadTooLarge).max).toBe(htmlBytes - 1);
    // Bytes, not UTF-16 units: "é" is two bytes, so a cap at the string length refuses it.
    expect(htmlBytes).toBeGreaterThan(payload.html.length);
    expect(() => copyPayload(grid, COPY_MAX_CELLS, payload.html.length)).toThrow(CopyPayloadTooLarge);
  });

  it("the byte cap defaults to 10 MB", () => {
    expect(MAX_CLIPBOARD_BYTES).toBe(10_000_000);
    const big = { cells: [[{ value: { t: "s" as const, v: "x".repeat(MAX_CLIPBOARD_BYTES) }, display: "x".repeat(MAX_CLIPBOARD_BYTES) }]] };
    expect(() => copyPayload(big)).toThrow(CopyPayloadTooLarge);
  });

  it("the cap follows the spec's copy_max_cells default", () => {
    expect(COPY_MAX_CELLS).toBe(100_000);
  });
});
