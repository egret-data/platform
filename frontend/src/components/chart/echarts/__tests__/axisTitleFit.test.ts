import { describe, it, expect, vi } from "vitest";
import { buildCartesianOption } from "../options/cartesian";
import { buildBoxplotOption } from "../options/boxplot";
import { buildWaterfallOption } from "../options/waterfall";

/**
 * Deterministic text measurement for the option builders: 7px per UTF-16 code unit, whatever the
 * font. Measuring units (not code points) is what makes a split surrogate pair — a 1-unit lone
 * half versus a 2-unit complete emoji — visible to the truncation test. The production measurer
 * reads a real canvas and returns 0 under jsdom (by design — "size claims belong in a browser"), so
 * without this seam nothing truncates in this suite.
 */
const { measureTextStub } = vi.hoisted(() => ({
  measureTextStub: (text: string) => ({ width: text.length * 7, height: 13 }),
}));

vi.mock("@/components/chart/measure-text", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/components/chart/measure-text")>();
  return { ...actual, measureText: measureTextStub };
});

const LONG_NAME = "a_very_long_column_name_without_spaces_that_will_overflow_every_table_header_and_card_edge".padEnd(102, "x");
const UNICODE_NAME = "Tổng doanh thu đơn hàng tiếng việt có dấu và biểu tượng 🚀 rất dài cho trục";
const SMALL = { width: 360, height: 240 };

type AxisLike = { name?: string };
type TooltipLike = { formatter: (p: unknown) => string };
type Built = { xAxis: AxisLike | AxisLike[]; yAxis: AxisLike | AxisLike[]; tooltip: TooltipLike };

const firstAxis = (a: AxisLike | AxisLike[]) => (Array.isArray(a) ? a[0] : a);
const tip = (o: Built, params: unknown) => o.tooltip.formatter(params);

const cols = (xName: string, yName: string) => [
  { name: xName, type: "varchar" },
  { name: yName, type: "double" },
];
const rows = [["Widget", 10], ["Gadget", 25]];

const barParams = { axisValueLabel: "Widget", name: "Widget", seriesName: "total_revenue", value: 10, marker: "" };

describe("fitAxisTitle through the option builders (KI-387)", () => {
  it("truncates a 102-char x-axis column name with an ellipsis and keeps the full name in the tooltip", () => {
    expect(LONG_NAME).toHaveLength(102);
    const o = buildCartesianOption(
      cols(LONG_NAME, "total_revenue"), rows,
      { kind: "bar", xAxis: LONG_NAME, yMetrics: ["total_revenue"] },
      SMALL,
    ) as unknown as Built;
    const x = firstAxis(o.xAxis);
    expect(x.name).not.toBe(LONG_NAME);
    expect(x.name!.endsWith("…")).toBe(true);
    expect(x.name!.length).toBeLessThan(LONG_NAME.length);
    expect(LONG_NAME.startsWith(x.name!.slice(0, -1))).toBe(true);

    const html = tip(o, [barParams]);
    expect(html).toContain(`X axis: ${LONG_NAME}`);
  });

  it("truncates a long unicode title without splitting a code point, and keeps it in the tooltip", () => {
    const o = buildCartesianOption(
      cols("orderstatus", UNICODE_NAME), rows,
      { kind: "bar", xAxis: "orderstatus", yMetrics: [UNICODE_NAME] },
      SMALL,
    ) as unknown as Built;
    const y = firstAxis(o.yAxis);
    expect(y.name).not.toBe(UNICODE_NAME);
    expect(y.name!.endsWith("…")).toBe(true);
    expect(UNICODE_NAME.startsWith(y.name!.slice(0, -1))).toBe(true);
    // No surrogate pair was cut in half.
    expect(y.name!.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, "")).not.toMatch(/[\uD800-\uDFFF]/);

    const html = tip(o, [{ ...barParams, seriesName: UNICODE_NAME }]);
    expect(html).toContain(`Y axis: ${UNICODE_NAME}`);
  });

  it("slices by code point, not UTF-16 unit, so repeated emoji truncate whole", () => {
    const emoji = "🚀".repeat(60);
    const o = buildCartesianOption(
      cols(emoji, "v"), rows,
      { kind: "bar", xAxis: emoji, yMetrics: ["v"] },
      SMALL,
    ) as unknown as Built;
    const name = firstAxis(o.xAxis).name!;
    expect(name.endsWith("…")).toBe(true);
    expect(Array.from(name).every((c) => c === "🚀" || c === "…")).toBe(true);
  });

  it("escapes a hostile full title in the tooltip note", () => {
    const hostile = `<img src=x onerror=alert(1)> ${"x".repeat(80)}`;
    const o = buildCartesianOption(
      cols(hostile, "v"), rows,
      { kind: "bar", xAxis: hostile, yMetrics: ["v"] },
      SMALL,
    ) as unknown as Built;
    const html = tip(o, [barParams]);
    expect(html).toContain("&lt;img src=x onerror=alert(1)&gt;");
    expect(html).not.toContain("<img src=x");
  });

  it("truncates box plot and waterfall axis titles too, with the full names in their tooltips", () => {
    const box = buildBoxplotOption(
      cols(LONG_NAME, UNICODE_NAME).map((c, i) => ({ ...c, type: i === 0 ? "varchar" : "double" })),
      [["A", 1], ["A", 3], ["B", 2], ["B", 9]],
      { category: LONG_NAME, value: UNICODE_NAME },
      SMALL,
    ) as unknown as Built;
    expect(firstAxis(box.xAxis).name!.endsWith("…")).toBe(true);
    expect(firstAxis(box.yAxis).name!.endsWith("…")).toBe(true);
    const boxTip = tip(box, { seriesType: "boxplot", dataIndex: 0 });
    expect(boxTip).toContain(`X axis: ${LONG_NAME}`);
    expect(boxTip).toContain(`Y axis: ${UNICODE_NAME}`);

    const wf = buildWaterfallOption(
      cols(LONG_NAME, UNICODE_NAME).map((c, i) => ({ ...c, type: i === 0 ? "varchar" : "double" })),
      [["A", 10], ["B", -4]],
      { xAxis: LONG_NAME, metric: UNICODE_NAME },
      SMALL,
    ) as unknown as Built;
    expect(firstAxis(wf.xAxis).name!.endsWith("…")).toBe(true);
    expect(firstAxis(wf.yAxis).name!.endsWith("…")).toBe(true);
    const wfTip = tip(wf, [{ seriesIndex: 1, dataIndex: 0, name: "A" }]);
    expect(wfTip).toContain(`X axis: ${LONG_NAME}`);
    expect(wfTip).toContain(`Y axis: ${UNICODE_NAME}`);
  });

  it("leaves short titles whole and adds no tooltip note", () => {
    const o = buildCartesianOption(
      cols("region", "revenue"), rows,
      { kind: "bar", xAxis: "region", yMetrics: ["revenue"] },
      SMALL,
    ) as unknown as Built;
    expect(firstAxis(o.xAxis).name).toBe("region");
    expect(firstAxis(o.yAxis).name).toBe("revenue");
    expect(tip(o, [barParams])).not.toContain("axis:");
  });

  it("declines to truncate without a measured size or with a zero size", () => {
    for (const size of [undefined, { width: 0, height: 0 }]) {
      const o = buildCartesianOption(
        cols(LONG_NAME, "v"), rows,
        { kind: "bar", xAxis: LONG_NAME, yMetrics: ["v"] },
        size,
      ) as unknown as Built;
      expect(firstAxis(o.xAxis).name).toBe(LONG_NAME);
    }
  });

  it("follows the drawn edge on a horizontal row chart: category is on Y, the value axis is on X", () => {
    const wide = { width: 480, height: 140 };
    const o = buildCartesianOption(
      cols(LONG_NAME, UNICODE_NAME), rows,
      { kind: "bar", horizontal: true, xAxis: LONG_NAME, yMetrics: [UNICODE_NAME] },
      wide,
    ) as unknown as Built;
    // Category title sits vertically on the short chart -> truncated harder than the wide bottom metric title.
    const xName = firstAxis(o.xAxis).name!;
    const yName = firstAxis(o.yAxis).name!;
    expect(xName.endsWith("…")).toBe(true);
    expect(yName.endsWith("…")).toBe(true);
    expect(Array.from(xName).length).toBeGreaterThan(Array.from(yName).length);
    const html = tip(o, [barParams]);
    expect(html).toContain(`X axis: ${UNICODE_NAME}`);
    expect(html).toContain(`Y axis: ${LONG_NAME}`);
  });
});
