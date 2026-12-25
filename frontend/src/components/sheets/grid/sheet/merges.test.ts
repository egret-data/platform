import { describe, expect, it } from "vitest";
import { expandSelection, MergeIndex, mergeDropsValue, ownerOf, step } from "./merges";

// B2:D4 (rows 1-3, cols 1-3)
const index = new MergeIndex([{ r0: 1, c0: 1, r1: 3, c1: 3 }]);
const none = new MergeIndex([]);

describe("ownerOf", () => {
  it("maps a hidden cell to the merge's top-left and leaves other cells alone", () => {
    expect(ownerOf(index, 2, 2)).toEqual({ row: 1, col: 1 });
    expect(ownerOf(index, 1, 1)).toEqual({ row: 1, col: 1 });
    expect(ownerOf(index, 0, 0)).toEqual({ row: 0, col: 0 });
    expect(ownerOf(none, 5, 5)).toEqual({ row: 5, col: 5 });
  });
});

describe("expandSelection", () => {
  it("grows a drag from A1 to C3 that touches B2:D4 to A1:D4", () => {
    expect(expandSelection(index, { r0: 0, c0: 0, r1: 2, c1: 2 })).toEqual({ r0: 0, c0: 0, r1: 3, c1: 3 });
  });
  it("selects the whole merge from any cell of it", () => {
    expect(expandSelection(index, { r0: 2, c0: 2, r1: 2, c1: 2 })).toEqual({ r0: 1, c0: 1, r1: 3, c1: 3 });
  });
  it("keeps growing when the new edge touches another merge", () => {
    const two = new MergeIndex([{ r0: 1, c0: 1, r1: 3, c1: 3 }, { r0: 3, c0: 3, r1: 5, c1: 4 }]);
    expect(expandSelection(two, { r0: 1, c0: 1, r1: 1, c1: 1 })).toEqual({ r0: 1, c0: 1, r1: 5, c1: 4 });
  });
  it("leaves a range clear of merges as it is", () => {
    expect(expandSelection(index, { r0: 6, c0: 0, r1: 7, c1: 2 })).toEqual({ r0: 6, c0: 0, r1: 7, c1: 2 });
  });
});

describe("step", () => {
  const bounds = { rows: 100, cols: 26 };
  it("right from A3 into B2:D4 selects the merge (its anchor B2), not E3", () => {
    expect(step(index, { row: 2, col: 0 }, 0, 1, bounds)).toEqual({ row: 1, col: 1 });
  });
  it("any arrow that enters a covered cell lands on the anchor, whatever row or column it came from", () => {
    // From below (C6 and D6 are not in the anchor's column), from the right, from above and from the left.
    expect(step(index, { row: 4, col: 2 }, -1, 0, bounds)).toEqual({ row: 1, col: 1 });
    expect(step(index, { row: 4, col: 3 }, -1, 0, bounds)).toEqual({ row: 1, col: 1 });
    expect(step(index, { row: 2, col: 4 }, 0, -1, bounds)).toEqual({ row: 1, col: 1 });
    expect(step(index, { row: 0, col: 3 }, 1, 0, bounds)).toEqual({ row: 1, col: 1 });
    expect(step(index, { row: 3, col: 0 }, 0, 1, bounds)).toEqual({ row: 1, col: 1 });
  });
  it("a banner A1:F1 is reached from B2 and D2 upwards", () => {
    const banner = new MergeIndex([{ r0: 0, c0: 0, r1: 0, c1: 5 }]);
    expect(step(banner, { row: 1, col: 1 }, -1, 0, bounds)).toEqual({ row: 0, col: 0 });
    expect(step(banner, { row: 1, col: 3 }, -1, 0, bounds)).toEqual({ row: 0, col: 0 });
    expect(step(banner, { row: 1, col: 5 }, -1, 0, bounds)).toEqual({ row: 0, col: 0 });
  });
  it("from one merge the next arrow lands on the neighbouring merge's anchor", () => {
    const two = new MergeIndex([{ r0: 1, c0: 1, r1: 2, c1: 2 }, { r0: 1, c0: 3, r1: 2, c1: 4 }]);
    expect(step(two, { row: 1, col: 1 }, 0, 1, bounds)).toEqual({ row: 1, col: 3 });
  });
  it("right from the anchor B2 starts past the merge's far edge", () => {
    expect(step(index, { row: 1, col: 1 }, 0, 1, bounds)).toEqual({ row: 1, col: 4 });
  });
  it("down from B1 lands on the anchor when the column enters the merge at its top row", () => {
    expect(step(index, { row: 0, col: 1 }, 1, 0, bounds)).toEqual({ row: 1, col: 1 });
  });
  it("down from the anchor leaves the merge", () => {
    expect(step(index, { row: 1, col: 1 }, 1, 0, bounds)).toEqual({ row: 4, col: 1 });
  });
  it("up and left from the anchor step out of the near edge", () => {
    expect(step(index, { row: 1, col: 1 }, -1, 0, bounds)).toEqual({ row: 0, col: 1 });
    expect(step(index, { row: 1, col: 1 }, 0, -1, bounds)).toEqual({ row: 1, col: 0 });
  });
  it("stays put at the edge of the sheet", () => {
    expect(step(none, { row: 0, col: 0 }, -1, 0, bounds)).toEqual({ row: 0, col: 0 });
    expect(step(none, { row: 99, col: 25 }, 0, 1, bounds)).toEqual({ row: 99, col: 25 });
  });
});

describe("expandSelection order and size", () => {
  it("grows the same whatever order the merges are listed in", () => {
    const a = { r0: 1, c0: 1, r1: 3, c1: 3 };
    const b = { r0: 3, c0: 3, r1: 5, c1: 4 };
    const c = { r0: 5, c0: 4, r1: 7, c1: 6 };
    const want = { r0: 1, c0: 1, r1: 7, c1: 6 };
    expect(expandSelection(new MergeIndex([a, b, c]), { r0: 1, c0: 1, r1: 1, c1: 1 })).toEqual(want);
    expect(expandSelection(new MergeIndex([c, b, a]), { r0: 1, c0: 1, r1: 1, c1: 1 })).toEqual(want);
    expect(expandSelection(new MergeIndex([b, c, a]), { r0: 1, c0: 1, r1: 1, c1: 1 })).toEqual(want);
  });
});

describe("MergeIndex with a tall merge", () => {
  // 64 rows per block: a merge that spans 64 blocks or more is kept in the tall list.
  const justShort = { r0: 0, c0: 0, r1: 63 * 64 + 63, c1: 1 };
  const justTall = { r0: 0, c0: 3, r1: 64 * 64, c1: 4 };
  const huge = { r0: 10, c0: 6, r1: 900_000, c1: 7 };
  const idx = new MergeIndex([justShort, justTall, huge, { r0: 5, c0: 9, r1: 6, c1: 9 }]);
  it("finds a cell of a merge on either side of the 64-block limit", () => {
    expect(idx.at(4095, 1)).toBe(justShort);
    expect(idx.at(4096, 1)).toBeUndefined();
    expect(idx.at(4096, 3)).toBe(justTall);
    expect(idx.at(4097, 3)).toBeUndefined();
  });
  it("finds the middle and the ends of a merge taller than the limit, and nothing around it", () => {
    expect(idx.at(10, 6)).toBe(huge);
    expect(idx.at(450_000, 7)).toBe(huge);
    expect(idx.at(900_000, 6)).toBe(huge);
    expect(idx.at(900_001, 6)).toBeUndefined();
    expect(idx.at(9, 6)).toBeUndefined();
    expect(idx.at(450_000, 8)).toBeUndefined();
  });
  it("keeps a merge of 64 blocks or more out of the per-block buckets, so one tall merge does not fill the index", () => {
    const buckets = (m: typeof justShort) => (new MergeIndex([m]) as unknown as { blocks: Map<number, unknown> }).blocks.size;
    expect(buckets(justShort)).toBe(64);
    expect(buckets(justTall)).toBe(0);
    expect(buckets(huge)).toBe(0);
  });
  it("still finds the small merges beside it", () => {
    expect(idx.at(6, 9)).toEqual({ r0: 5, c0: 9, r1: 6, c1: 9 });
  });
});

describe("mergeDropsValue", () => {
  const range = { r0: 0, c0: 0, r1: 1, c1: 1 };
  const loaded = () => true;
  const inputs = (m: Record<string, string>) => (r: number, c: number) => m[`${r}:${c}`] ?? "";
  it("all keeps only the top-left of the range", () => {
    expect(mergeDropsValue(range, "all", inputs({ "0:0": "keep" }), loaded)).toBe(false);
    expect(mergeDropsValue(range, "all", inputs({ "0:1": "x" }), loaded)).toBe(true);
    expect(mergeDropsValue(range, "all", inputs({ "1:0": "x" }), loaded)).toBe(true);
  });
  it("horizontal keeps the left cell of each row, so a value in the right column is dropped", () => {
    expect(mergeDropsValue(range, "horizontal", inputs({ "0:0": "a", "1:0": "b" }), loaded)).toBe(false);
    expect(mergeDropsValue(range, "horizontal", inputs({ "1:0": "b" }), loaded)).toBe(false);
    expect(mergeDropsValue(range, "horizontal", inputs({ "1:1": "x" }), loaded)).toBe(true);
    expect(mergeDropsValue(range, "horizontal", inputs({ "0:1": "x" }), loaded)).toBe(true);
  });
  it("vertical keeps the top cell of each column, so a value in the lower row is dropped", () => {
    expect(mergeDropsValue(range, "vertical", inputs({ "0:0": "a", "0:1": "b" }), loaded)).toBe(false);
    expect(mergeDropsValue(range, "vertical", inputs({ "1:0": "x" }), loaded)).toBe(true);
    expect(mergeDropsValue(range, "vertical", inputs({ "1:1": "x" }), loaded)).toBe(true);
    expect(mergeDropsValue(range, "vertical", inputs({ "0:1": "b" }), loaded)).toBe(false);
  });
  it("asks when a row of the range is not loaded, even though nothing known is in it", () => {
    const loadedTo = (row: number) => row < 1;
    expect(mergeDropsValue(range, "all", inputs({}), loadedTo)).toBe(true);
    expect(mergeDropsValue(range, "horizontal", inputs({}), loadedTo)).toBe(true);
    expect(mergeDropsValue(range, "vertical", inputs({}), loadedTo)).toBe(true);
    expect(mergeDropsValue({ r0: 0, c0: 0, r1: 0, c1: 1 }, "all", inputs({}), loadedTo)).toBe(false);
  });
  it("a range over the scan limit always asks", () => {
    expect(mergeDropsValue({ r0: 0, c0: 0, r1: 1_000_000, c1: 3 }, "all", inputs({}), loaded)).toBe(true);
  });
});
