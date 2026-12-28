import { describe, expect, it } from "vitest";
import type { ColumnType, SheetColumnMeta, SheetTab } from "@/api/generated/model";
import { keepFields } from "../keepFields";
import { chartEditorFields, emptyVizParams, hasNoFields, SHEET_CHART_TYPES } from "../vizTabs";

const TAB: SheetTab = { key: "t", name: "T", kind: "data" };
const fields = (columns: Record<string, ColumnType>, titles: Record<string, string> = {}) =>
  chartEditorFields({ kind: "tab", sourceTab: TAB, columns: Object.entries(columns).map(([id, type]): SheetColumnMeta => ({ id, title: titles[id] ?? id, type, key: false, masked: false, calc: false, formula: null, error: null })) });
const PARAMS = {
  version: 2,
  spec: { dimensions: ["day", "region"], metrics: ["sum:amount", "count:*"], columns: [], filters: [], orderby: [["sum:amount", false]], temporal_units: { day: "month" }, rollup_groups: [], row_limit: 10000 },
  settings: { "cartesian.xAxis": "day", "cartesian.series": "region", "cartesian.yMetrics": ["sum:amount", "count:*"], "chart.title": "Sales" },
} as never;
const OLD = fields({ day: "d", region: "s", amount: "n" }, { region: "Region", amount: "Amount" });

describe("a chart on another source", () => {
  it("that has every field stays as it is", () => {
    const kept = keepFields(PARAMS, OLD, fields({ amount: "n", day: "d", region: "s", more: "b" }));
    expect(kept).toEqual({ params: PARAMS, lost: [] });
    expect(kept.params).toBe(PARAMS);
  });

  it("loses what is not there everywhere it is used, and names it as the person knew it", () => {
    const { params, lost } = keepFields(PARAMS, OLD, fields({ day: "d", amount: "n" }));
    expect(lost).toEqual(["Region"]);
    expect(params).toMatchObject({ spec: { dimensions: ["day"], metrics: ["sum:amount", "count:*"], temporal_units: { day: "month" } }, settings: { "cartesian.xAxis": "day", "chart.title": "Sales" } });
    expect(params).not.toHaveProperty(["settings", "cartesian.series"]);
  });

  it("loses a sum of what is text there, and the order by it, but counts its rows still", () => {
    const { params, lost } = keepFields(PARAMS, OLD, fields({ day: "d", region: "s", amount: "s" }));
    expect(lost).toEqual(["Sum of Amount"]);
    expect(params).toMatchObject({ spec: { metrics: ["count:*"], orderby: [] }, settings: { "cartesian.yMetrics": ["count:*"] } });
  });

  it("also a field that only the look of the chart uses; other words stay", () => {
    const params = { version: 2, spec: { dimensions: ["day"], metrics: [], columns: [] }, settings: { "scatter.size": "amount", "chart.title": "Sales" } } as never;
    const kept = keepFields(params, OLD, fields({ day: "d" }));
    expect(kept.lost).toEqual(["Amount"]);
    expect((kept.params as unknown as { settings: object }).settings).toEqual({ "chart.title": "Sales" });
  });

  it("without knowing the old source it still finds what the spec names", () => {
    expect(keepFields(PARAMS, null, fields({ day: "d", amount: "n" })).lost).toEqual(["region"]);
  });
});

describe("a chart without fields", () => {
  it.each(SHEET_CHART_TYPES)("%s starts as one", type => expect(hasNoFields(emptyVizParams(type))).toBe(true));
  it("is one no more with its first field", () => {
    expect(hasNoFields({ version: 2, spec: { dimensions: ["day"], metrics: [], row_limit: 10 }, settings: {} } as never)).toBe(false);
    expect(hasNoFields({ version: 2, spec: { dimensions: [], metrics: ["count:*"] }, settings: {} } as never)).toBe(false);
  });
});
