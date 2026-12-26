import { describe, expect, it } from "vitest";
import { contrastRatio, gridOf, type PaintGrid } from "../grid/sheet/cellPaint";
import type { CellStyle } from "../grid/sheet/types";
import { bandFill } from "./banding";
import { layerStyle, withFormats } from "./condPaint";
import type { Banding } from "./condTypes";

const plain: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };
const band: Banding = { id: "b1", range: { r0: 2, c0: 1, r1: 7, c1: 3 }, header: "#111111", first: "#aaaaaa", second: "#bbbbbb" };

describe("alternating colours", () => {
  it("count from the first row after the header, which has its own colour", () => {
    expect([2, 3, 4, 5].map(r => bandFill([band], r, 1))).toEqual(["#111111", "#aaaaaa", "#bbbbbb", "#aaaaaa"]);
  });
  it("without a header they count from the first row of the range, not of the sheet", () => {
    expect([2, 3, 4].map(r => bandFill([{ ...band, header: null }], r, 1))).toEqual(["#aaaaaa", "#bbbbbb", "#aaaaaa"]);
    expect(bandFill([{ ...band, header: null, range: { ...band.range, r0: 3 } }], 3, 1)).toBe("#aaaaaa");
  });
  it("end at the edges of the range", () => {
    for (const [r, c] of [[1, 1], [8, 1], [3, 0], [3, 4]] as const) expect(bandFill([band], r, c)).toBeUndefined();
    expect(bandFill([band], 7, 3)).toBe("#aaaaaa");
  });
});

describe("paint order: alternating colour, own format, rules", () => {
  it("the own fill lies over the alternating one, a rule's over both", () => {
    expect(layerStyle(plain, "#aaaaaa", undefined).fill).toBe("#aaaaaa");
    expect(layerStyle({ ...plain, fill: "#00ff00" }, "#aaaaaa", undefined).fill).toBe("#00ff00");
    expect(layerStyle({ ...plain, fill: "#00ff00" }, "#aaaaaa", { fill: "#ff0000" }).fill).toBe("#ff0000");
  });
  it("a rule changes only what it sets, and can take bold away", () => {
    const own = { ...plain, b: true, i: true, color: "#123456", fill: "#00ff00", num_fmt: "0.00" };
    expect(layerStyle(own, undefined, { b: false, strike: true })).toEqual({ ...own, b: false, strike: true });
    expect(layerStyle(own, undefined, { color: null, fill: null, u: null })).toEqual(own);
  });
  it("a cell with no layer keeps the very same style", () => {
    expect(layerStyle(plain, undefined, undefined)).toBe(plain);
  });
  it.each([["light", "#0f1729"], ["dark", "#f5f5f5"]])("text without a colour of its own reads at 4.5:1 or better on any fill, %s theme", (_name, themeText) => {
    const steps = ["00", "33", "66", "99", "cc", "ff"];
    for (const r of steps) for (const g of steps) for (const b of steps) {
      const fill = `#${r}${g}${b}`;
      for (const style of [layerStyle(plain, undefined, { fill }, themeText), layerStyle(plain, fill, undefined, themeText)]) expect(contrastRatio(style.color!, fill), fill).toBeGreaterThanOrEqual(4.5);
    }
  });
  it("a colour the person or the rule chose is left alone", () => {
    expect(layerStyle({ ...plain, color: "#ff0000" }, undefined, { fill: "#fe0000" }).color).toBe("#ff0000");
    expect(layerStyle({ ...plain, color: "#ff0000" }, undefined, { fill: "#fe0000", color: "#ffffff" }).color).toBe("#ffffff");
  });
});

describe("withFormats", () => {
  const merge = { r0: 1, c0: 1, r1: 2, c1: 2 };
  let rows = 10;
  const grid: PaintGrid = gridOf({ rowCount: () => rows, colCount: () => 5, style: () => plain, display: () => "x", peek: () => ({ t: "s" }), size: () => 20, mergeAt: (r, c) => (r >= 1 && r <= 2 && c >= 1 && c <= 2 ? merge : undefined) });
  it("a merged area takes its top-left cell's colour, whichever cell is asked", () => {
    const g = withFormats(grid, { band: () => undefined, cond: (r, c) => (r === 1 && c === 1 ? { fill: "#ff0000" } : r === 2 && c === 2 ? { fill: "#0000ff" } : undefined) });
    expect([g.style(1, 1).fill, g.style(2, 2).fill, g.style(1, 2).fill]).toEqual(["#ff0000", "#ff0000", "#ff0000"]);
    expect(g.style(0, 0)).toBe(plain);
  });
  it("everything else is the grid's own, also after it grew", () => {
    const g = withFormats(grid, { band: () => undefined, cond: () => undefined });
    expect(g.rows).toBe(10);
    rows = 11;
    expect([g.rows, g.display(0, 0), g.width(0)]).toEqual([11, "x", 20]);
  });
});
