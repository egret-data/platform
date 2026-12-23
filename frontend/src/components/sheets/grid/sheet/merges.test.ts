import { describe, expect, it } from "vitest";
import { expandSelection, MergeIndex, ownerOf, step } from "./merges";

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
  it("right from A3 over B2:D4 lands on E3", () => {
    expect(step(index, { row: 2, col: 0 }, 0, 1, bounds)).toEqual({ row: 2, col: 4 });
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
