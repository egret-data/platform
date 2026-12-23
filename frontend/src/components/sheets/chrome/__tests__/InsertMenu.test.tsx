import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { CellRange } from "@/api/generated/model";
import { InsertMenu, insertChoices } from "../InsertMenu";

const tabs = [
  { key: "t1", name: "Sales", kind: "data" },
  { key: "p1", name: "Revenue by region", kind: "pivot" },
  { key: "s1", name: "Plan", kind: "sheet" },
  { key: "c1", name: "Revenue chart", kind: "chart" },
];
const RANGE: CellRange = { r0: 0, c0: 0, r1: 12, c1: 3 };

function setup(over: Partial<React.ComponentProps<typeof InsertMenu>> = {}) {
  const props = { tabs, activeKey: "t1", range: null, writable: true, maxTabs: 20, ...over, onInsertPivot: vi.fn(), onInsertChart: vi.fn() };
  render(<InsertMenu {...props} />);
  return { ...props, u: userEvent.setup() };
}

describe("insertChoices", () => {
  it("on a data tab: a pivot and a chart from it", () => {
    expect(insertChoices(tabs, "t1", null, 20)).toEqual({
      pivot: { why: null, sourceKey: "t1" },
      chart: { why: null, source: { tab: "t1" } },
    });
  });

  it("on a pivot: a chart from the pivot, no pivot", () => {
    const c = insertChoices(tabs, "p1", null, 20);
    expect(c.chart).toEqual({ why: null, source: { pivot: "p1" } });
    expect(c.pivot.why).toBe("Open a data tab to make a pivot from it.");
  });

  it("on a sheet tab: a chart from the selected range with headers, or why not", () => {
    expect(insertChoices(tabs, "s1", RANGE, 20).chart).toEqual({ why: null, source: { range: { tab: "s1", range: RANGE, headers: true } } });
    expect(insertChoices(tabs, "s1", null, 20).chart).toEqual({ why: "Select cells on this sheet to chart them.", source: null });
    expect(insertChoices(tabs, "s1", { r0: 0, c0: 0, r1: 0, c1: 0 }, 20).chart.why).toBe("Select at least two cells on this sheet to chart them.");
  });

  it("refuses a range of more than 10,000 cells, naming the count", () => {
    const big = { r0: 0, c0: 0, r1: 10_000, c1: 0 };
    expect(insertChoices(tabs, "s1", big, 20).chart).toEqual({ why: "A chart can read at most 10,000 cells; this selection has 10,001.", source: null });
    expect(insertChoices(tabs, "s1", { r0: 0, c0: 0, r1: 9_999, c1: 0 }, 20).chart.why).toBeNull();
  });

  it("on a chart tab: nothing to chart from", () => {
    expect(insertChoices(tabs, "c1", null, 20).chart.why).toBe("Open a data tab, a pivot or a sheet to make a chart from it.");
  });

  it("at the tab limit: both off, saying so", () => {
    const c = insertChoices(tabs, "t1", null, 4);
    expect(c.pivot.why).toBe("This workbook already has the most tabs allowed (4).");
    expect(c.chart.why).toBe("This workbook already has the most tabs allowed (4).");
  });
});

describe("InsertMenu", () => {
  it("Insert → Pivot table on a data tab calls back with the tab", async () => {
    const { u, onInsertPivot } = setup();
    await u.click(screen.getByRole("button", { name: "Insert" }));
    await u.click(await screen.findByRole("menuitem", { name: "Pivot table" }));
    expect(onInsertPivot).toHaveBeenCalledWith("t1");
  });

  it("Insert → Chart on a sheet tab sends the selected range", async () => {
    const { u, onInsertChart } = setup({ activeKey: "s1", range: RANGE });
    await u.click(screen.getByRole("button", { name: "Insert" }));
    await u.click(await screen.findByRole("menuitem", { name: "Chart" }));
    expect(onInsertChart).toHaveBeenCalledWith({ range: { tab: "s1", range: RANGE, headers: true } });
  });

  it("a choice that is off says why and does nothing", async () => {
    const { u, onInsertPivot } = setup({ activeKey: "s1" });
    await u.click(screen.getByRole("button", { name: "Insert" }));
    const pivot = await screen.findByRole("menuitem", { name: "Pivot table" });
    expect(pivot).toHaveAttribute("aria-disabled", "true");
    expect(pivot).toHaveAccessibleDescription("Open a data tab to make a pivot from it.");
    await u.click(pivot);
    expect(onInsertPivot).not.toHaveBeenCalled();
  });

  it("is not offered on a workbook the user can only read", () => {
    setup({ writable: false });
    expect(screen.queryByRole("button", { name: "Insert" })).toBeNull();
  });
});
