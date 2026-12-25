import { describe, expect, it } from "vitest";
import { boxOf, makeAxis } from "../geometry";

describe("makeAxis", () => {
  it("default sizes", () => {
    const rows = makeAxis(100_000, 21, new Map());
    expect([0, 1, 10, 99_999, 100_000].map(rows.offset)).toEqual([0, 21, 210, 2_099_979, 2_100_000]);
    expect([0, 20.9, 21, 2_099_979].map(rows.indexAt)).toEqual([0, 0, 1, 99_999]);
  });
  it("overrides before and inside a range move every later line", () => {
    const rows = makeAxis(100_000, 21, new Map([[50, 0], [3, 100], [5, 30]]));
    expect(rows.offset(3)).toBe(63);
    expect(rows.offset(4)).toBe(163);
    expect(rows.offset(6)).toBe(163 + 21 + 30);
    expect(rows.offset(99_999)).toBe(99_999 * 21 + 79 + 9 - 21);
  });
  it("indexAt(offset(i)) is i for every line that is not hidden, and any pixel inside a line is that line", () => {
    const sizes = new Map([[0, 5], [2, 200], [7, 0], [8, 0], [40, 1]]);
    const axis = makeAxis(60, 21, sizes);
    for (let i = 0; i < 60; i++) {
      const size = sizes.get(i) ?? 21;
      if (size === 0) continue;
      expect(axis.indexAt(axis.offset(i))).toBe(i);
      expect(axis.indexAt(axis.offset(i + 1) - 0.5)).toBe(i);
    }
  });
  it("stays inside the sheet: before the first line, past the last, sizes for lines that are not there", () => {
    const axis = makeAxis(10, 20, new Map([[12, 500], [-1, 9]]));
    expect(axis.offset(-3)).toBe(0);
    expect(axis.offset(99)).toBe(200);
    expect(axis.indexAt(-50)).toBe(0);
    expect(axis.indexAt(10_000)).toBe(9);
    expect(makeAxis(0, 20, new Map()).indexAt(5)).toBe(0);
  });
});

describe("boxOf", () => {
  const rows = makeAxis(100_000, 21, new Map([[1, 50], [4, 40]]));
  const cols = makeAxis(702, 120, new Map([[0, 60]]));
  it("from the first cell's corner to the last cell's far edge", () => {
    expect(boxOf({ r0: 2, c0: 1, r1: 5, c1: 2 }, rows, cols)).toEqual({ x: 60, y: 71, w: 240, h: 21 + 21 + 40 + 21 });
  });
  it("a range past the sheet's end stops at the end", () => {
    const box = boxOf({ r0: 99_999, c0: 701, r1: 100_010, c1: 800 }, rows, cols);
    expect([box.w, box.h]).toEqual([120, 21]);
  });
});
