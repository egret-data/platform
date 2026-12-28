import { describe, expect, it } from "vitest";
import type { SheetObject } from "@/api/generated/model";
import { makeAxis } from "../../geometry";
import { chartLabel, chartsInOrder, revealBy, stepChart } from "../chartKeys";
import type { ChartObjectDoc } from "../chartOps";

const cols = makeAxis(26, 120, new Map([[2, 0], [5, 60]]));
const rows = makeAxis(100, 21, new Map());
const at = (r: number, c: number, w = 360, h = 200) => ({ anchor: { r, c }, px: { w, h } });
const chart = (id: string, r: number, c: number, more: Partial<ChartObjectDoc> = {}) => ({ type: "chart", id, name: id, anchor: { r, c }, px: { w: 360, h: 200 }, viz: { source: { tab: "o1" }, viz_type: "bar", params: {}, filters: [] }, ...more }) as unknown as ChartObjectDoc;

describe("one press of an arrow", () => {
  it("moves by one cell, over a hidden column, and not off the sheet", () => {
    expect(stepChart("ArrowRight", false, at(1, 1), rows, cols, 1)).toEqual(at(1, 3));
    expect(stepChart("ArrowLeft", false, at(1, 3), rows, cols, 1)).toEqual(at(1, 1));
    expect(stepChart("ArrowDown", false, at(1, 1), rows, cols, 1)).toEqual(at(2, 1));
    expect(stepChart("ArrowUp", false, at(0, 1), rows, cols, 1)).toBeNull();
    expect(stepChart("ArrowLeft", false, at(0, 0), rows, cols, 1)).toBeNull();
    expect(stepChart("ArrowDown", false, at(99, 0), rows, cols, 1)).toBeNull();
  });

  it("sizes to the next line of the sheet, and back to the one before", () => {
    // From x 120; lines at 240, 360 (after the hidden one), 480, 540, 660.
    expect(stepChart("ArrowRight", true, at(1, 1, 360), rows, cols, 1)).toEqual(at(1, 1, 420));
    expect(stepChart("ArrowLeft", true, at(1, 1, 360), rows, cols, 1)).toEqual(at(1, 1, 240));
    expect(stepChart("ArrowDown", true, at(1, 1, 360, 200), rows, cols, 1)).toEqual(at(1, 1, 360, 210));
    expect(stepChart("ArrowUp", true, at(1, 1, 360, 210), rows, cols, 1)).toEqual(at(1, 1, 360, 189));
  });

  it("stops at the smallest and the largest size", () => {
    expect(stepChart("ArrowLeft", true, at(1, 1, 130), rows, cols, 1)).toEqual(at(1, 1, 120));
    expect(stepChart("ArrowLeft", true, at(1, 1, 120), rows, cols, 1)).toBeNull();
    expect(stepChart("ArrowRight", true, at(1, 1, 4000), rows, cols, 1)).toBeNull();
    // Past the last column there is no line left: it still grows, by the last column's width.
    expect(stepChart("ArrowRight", true, at(1, 25, 200), rows, cols, 1)).toEqual(at(1, 25, 320));
  });

  it.each([0.5, 0.75, 1.5, 2])("at zoom %s ten steps out and ten back end at the same size, and none is lost to rounding", zoom => {
    const c = makeAxis(40, Math.round(120 * zoom), new Map());
    const r = makeAxis(100, Math.round(21 * zoom), new Map());
    let place = stepChart("ArrowRight", true, at(1, 1, 355, 200), r, c, zoom)!;
    const first = place;
    for (let i = 0; i < 10; i++) {
      const next = stepChart("ArrowRight", true, place, r, c, zoom)!;
      expect(next.px.w - place.px.w).toBeGreaterThan(100);
      place = next;
    }
    for (let i = 0; i < 10; i++) place = stepChart("ArrowLeft", true, place, r, c, zoom)!;
    expect(place).toEqual(first);
  });
});

describe("the order of Tab and what a chart is called", () => {
  const table = { type: "table", id: "o1", name: "Orders", anchor: { r: 0, c: 0 } } as unknown as SheetObject;
  const list = [chart("low", 9, 0), table, chart("right", 2, 5), chart("left", 2, 1), chart("own", 0, 0, { fill_sheet: true })];

  it("the charts as they are read: by row, then by column, whatever lies on top", () => {
    expect(chartsInOrder(list).map(c => c.id)).toEqual(["left", "right", "low"]);
  });

  it("name, type, cell and place among the charts", () => {
    expect(chartLabel(chart("right", 2, 5, { name: "Revenue by month" }), list)).toBe("Revenue by month, bar chart, at F3, 2 of 3");
    expect(chartLabel(chart("x", 0, 0, { viz: { viz_type: "scalar" } as never, fill_sheet: true }), list)).toBe("x, big number chart, fills this sheet");
    expect(chartLabel(chart("x", 19, 6, { viz: { viz_type: "new_kind" } as never }), [])).toBe("x, chart, at G20");
  });
});

describe("how far the sheet scrolls to show a chart", () => {
  const view = { lo: 100, hi: 500 };
  it("not at all when it is seen, just enough when it is not", () => {
    expect(revealBy({ lo: 120, hi: 400 }, view, false)).toBe(0);
    expect(revealBy({ lo: 40, hi: 340 }, view, false)).toBe(-60);
    expect(revealBy({ lo: 300, hi: 560 }, view, false)).toBe(60);
  });
  it("one larger than the view shows its start, or the end that is being sized", () => {
    expect(revealBy({ lo: 200, hi: 900 }, view, false)).toBe(100);
    expect(revealBy({ lo: 200, hi: 900 }, view, true)).toBe(400);
  });
});
