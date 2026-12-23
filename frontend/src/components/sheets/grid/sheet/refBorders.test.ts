import { describe, expect, it } from "vitest";
import { colorRefs, REF_PALETTE } from "../../formula/refColors";
import { refRegions } from "./refBorders";

const regions = (formula: string, over: Partial<Parameters<typeof refRegions>[1]> = {}) =>
  refRegions(colorRefs(formula), { tab: "Sheet 1", dark: false, rows: 1000, cols: 26, ...over });

describe("refBorders: coloured borders for the references of the formula being edited", () => {
  it("a cell becomes a 1×1 region in the ref's palette colour", () => {
    expect(regions("=A1+B2")).toEqual([
      { color: REF_PALETTE[0]!.light, range: { x: 0, y: 0, width: 1, height: 1 }, style: "solid-outline" },
      { color: REF_PALETTE[1]!.light, range: { x: 1, y: 1, width: 1, height: 1 }, style: "solid-outline" },
    ]);
  });

  it("uses the dark palette on the dark grid", () => {
    expect(regions("=A1", { dark: true })[0]!.color).toBe(REF_PALETTE[0]!.dark);
  });

  it("ranges are normalised and ignore $", () => {
    expect(regions("=SUM($C$3:B2)")[0]!.range).toEqual({ x: 1, y: 1, width: 2, height: 2 });
  });

  it("a whole column or row spans the grid", () => {
    expect(regions("=SUM(B:C)")[0]!.range).toEqual({ x: 1, y: 0, width: 2, height: 1000 });
    expect(regions("=SUM(2:3)")[0]!.range).toEqual({ x: 0, y: 1, width: 26, height: 2 });
  });

  it("the same target twice shares one colour and one region", () => {
    const r = regions("=A1+A1");
    expect(r).toHaveLength(1);
  });

  it("refs to another sheet or to a data tab are not drawn here, refs to this tab by name are", () => {
    expect(regions("=Inputs!B2+Sales[Revenue]")).toEqual([]);
    expect(regions("='Sheet 1'!B2")[0]!.range).toEqual({ x: 1, y: 1, width: 1, height: 1 });
  });

  it("drops refs outside the grid instead of drawing off-canvas", () => {
    expect(regions("=ZZ9999", { cols: 26, rows: 100 })).toEqual([]);
  });
});
