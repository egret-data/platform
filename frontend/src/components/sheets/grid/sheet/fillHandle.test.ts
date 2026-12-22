import { describe, expect, it } from "vitest";
import { fillDownKey, fillDownToData, fillFromHandle, fillRightKey } from "./fillHandle";
import type { CellRange } from "./types";

const R = (r0: number, c0: number, r1 = r0, c1 = c0): CellRange => ({ r0, c0, r1, c1 });
/** Glide's fill destination always includes the source. */
const rect = (r: CellRange) => ({ x: r.c0, y: r.r0, width: r.c1 - r.c0 + 1, height: r.r1 - r.r0 + 1 });

describe("fill handle drag", () => {
  const src = R(4, 2, 5, 3);
  it.each([
    ["down", R(4, 2, 9, 3)],
    ["up", R(1, 2, 5, 3)],
    ["right", R(4, 2, 5, 7)],
    ["left", R(4, 0, 5, 3)],
  ])("dragging %s sends fill with src and the whole destination", (_dir, dst) => {
    expect(fillFromHandle(rect(src), rect(dst), false)).toEqual({ op: "fill", src, dst, series: false });
  });

  it("Ctrl+drag asks for a series", () => {
    expect(fillFromHandle(rect(R(0, 0)), rect(R(0, 0, 4, 0)), true)).toEqual({ op: "fill", src: R(0, 0), dst: R(0, 0, 4, 0), series: true });
  });

  it("a drag that ends inside the source sends nothing", () => {
    expect(fillFromHandle(rect(src), rect(src), false)).toBeNull();
    expect(fillFromHandle(rect(src), rect(R(4, 2, 4, 3)), false)).toBeNull();
  });
});

describe("double-click on the fill handle", () => {
  // Column A holds data in rows 0..6, column D in rows 0..2; the selection is B0:B1.
  const filled = new Set(["0:0", "1:0", "2:0", "3:0", "4:0", "5:0", "6:0", "0:3", "1:3", "2:3"]);
  const source = { rowCount: () => 100, input: (r: number, c: number) => (filled.has(`${r}:${c}`) ? "x" : "") };

  it("fills down to the last row of the column on the left", () => {
    expect(fillDownToData(R(0, 1, 1, 1), source)).toEqual({ op: "fill", src: R(0, 1, 1, 1), dst: R(0, 1, 6, 1), series: false });
  });

  it("uses the column on the right when the left one is empty", () => {
    expect(fillDownToData(R(0, 2), source)).toEqual({ op: "fill", src: R(0, 2), dst: R(0, 2, 2, 2), series: false });
  });

  it("sends nothing when no neighbour has data below the selection", () => {
    expect(fillDownToData(R(10, 1), source)).toBeNull();
  });
});

describe("Ctrl+D and Ctrl+R", () => {
  it("Ctrl+D copies the top row of the selection down over it", () => {
    expect(fillDownKey(R(2, 1, 6, 3))).toEqual({ op: "fill", src: R(2, 1, 2, 3), dst: R(2, 1, 6, 3), series: false });
  });
  it("Ctrl+D on one cell copies the cell above", () => {
    expect(fillDownKey(R(5, 2))).toEqual({ op: "fill", src: R(4, 2), dst: R(4, 2, 5, 2), series: false });
    expect(fillDownKey(R(0, 2))).toBeNull();
  });
  it("Ctrl+R copies the left column of the selection right over it", () => {
    expect(fillRightKey(R(2, 1, 6, 3))).toEqual({ op: "fill", src: R(2, 1, 6, 1), dst: R(2, 1, 6, 3), series: false });
  });
  it("Ctrl+R on one cell copies the cell on the left", () => {
    expect(fillRightKey(R(5, 2))).toEqual({ op: "fill", src: R(5, 1), dst: R(5, 1, 5, 2), series: false });
    expect(fillRightKey(R(5, 0))).toBeNull();
  });
});
