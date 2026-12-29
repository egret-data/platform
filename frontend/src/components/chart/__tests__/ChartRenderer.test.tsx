// src/components/chart/__tests__/ChartRenderer.test.tsx
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, fireEvent, within } from "@testing-library/react";
import { useState } from "react";
import { ChartRenderer } from "../ChartRenderer";
import { drillFilters } from "../drill";
import type { ChartParams, PieConfig, VizType } from "@/api/charts";

// Captures the `option` prop each render passes to EChartsRenderer, so tests can assert on
// what actually reaches the renderer — the exact seam where four settings (maxCategories,
// compactValues, seriesOrder, hiddenSeries) were once silently dropped by a hand-maintained
// field whitelist in ChartRenderer.
let mockLastOption: unknown;
// Configurable so a test can simulate a click landing on a specific ring/series; defaults match
// what every pre-existing test here expects.
type MockClick = {
  name?: string;
  seriesName?: string;
  value?: unknown;
  /** Root-to-node path, as a sunburst click carries it — entry 0 is ECharts' virtual root. */
  treePathInfo?: { name?: string }[];
  /** The datum the element was built from. The pie's drill reads its `key`. */
  data?: unknown;
  /** Which series the clicked element belongs to. The cartesian drill reads `__raw` through it. */
  seriesIndex?: number;
  /** The datum's index within its series. The box plot's drill reads the category from it. */
  dataIndex?: number;
  /** Which kind of element was clicked — the sankey's node vs edge. */
  dataType?: string;
  x: number;
  y: number;
};
let mockClickPayload: MockClick = { name: "EU", seriesName: "rev", value: 10, x: 3, y: 4 };
/** The hover the mocked chart reports when a test "points at" it. */
let mockHoverPayload: { name?: string; value?: unknown; treePathInfo?: { name?: string }[] } | null = null;
/** The `overlay` prop each render passes — the merge-mode partial option the pie's centre readout
 * rides on, and the seam a hover has to land on WITHOUT disturbing `option`. */
let mockLastOverlay: unknown;
/** The `highlightDataIndex` prop each render passes — the legend's half of the two-way hover. */
let mockLastHighlight: number | undefined;

vi.mock("@/components/chart/echarts/EChartsRenderer", () => ({
  EChartsRenderer: ({ option, overlay, highlightDataIndex, onPointClick, onPointHover }: {
    option: unknown;
    overlay?: unknown;
    highlightDataIndex?: number;
    onPointClick?: (p: MockClick) => void;
    onPointHover?: (p: unknown) => void;
  }) => {
    mockLastOption = option;
    mockLastOverlay = overlay;
    mockLastHighlight = highlightDataIndex;
    return (
      <>
        <button data-testid="echarts" onClick={() => onPointClick?.(mockClickPayload)} />
        <button data-testid="echarts-hover" onClick={() => onPointHover?.(mockHoverPayload)} />
      </>
    );
  },
}));

const params = (p: Partial<ChartParams> = {}): ChartParams => ({
  spec: { metrics: [], dimensions: [], columns: [], filters: [], orderby: [], row_limit: 1000, rollup_groups: [] },
  ...p,
});

describe("ChartRenderer", () => {
  beforeEach(() => {
    mockLastOption = undefined;
    mockLastOverlay = undefined;
    mockLastHighlight = undefined;
    mockHoverPayload = null;
    mockClickPayload = { name: "EU", seriesName: "rev", value: 10, x: 3, y: 4 };
  });

  it("renders a table viz with formatted cells", () => {
    render(
      <ChartRenderer
        vizType="table"
        params={params()}
        columns={[{ name: "region", type: "varchar" }, { name: "revenue", type: "double" }]}
        rows={[["EU", 1234.5]]}
      />,
    );
    expect(screen.getByText("region")).toBeInTheDocument();
    expect(screen.getByText("1,234.5")).toBeInTheDocument();
  });

  // KI-389: a chart whose dataset is Blocked for the caller arrives with `params: {}` and HTTP
  // 200 — no spec, no column names. Drawing it used to hand the table branch whatever rows came
  // back, and every other viz an empty option, which on screen is indistinguishable from "the
  // query returned nothing". The refusal has to be said, not implied.
  it("shows a blocked state for redacted params without throwing (KI-389)", () => {
    expect(() => render(
      <ChartRenderer
        vizType="table"
        params={{} as ChartParams}
        columns={[{ name: "region", type: "varchar" }]}
        rows={[["EU"]]}
      />,
    )).not.toThrow();
    expect(screen.getByText("403 — Forbidden")).toBeInTheDocument();
    expect(screen.getByText(/don.t have access to this chart.s data/i)).toBeInTheDocument();
    // Not the empty-RESULT wording, and not a table that would leak the redacted column name.
    expect(screen.queryByText("No data")).not.toBeInTheDocument();
    expect(screen.queryByText("region")).not.toBeInTheDocument();
    expect(screen.queryByText("EU")).not.toBeInTheDocument();
    expect(screen.queryByTestId("echarts")).not.toBeInTheDocument();
  });

  it("shows the same refusal for a redacted cartesian with no rows (KI-389)", () => {
    render(
      <ChartRenderer
        vizType="bar"
        params={{} as ChartParams}
        columns={[{ name: "region", type: "varchar" }]}
        rows={[]}
      />,
    );
    expect(screen.getByText("403 — Forbidden")).toBeInTheDocument();
    // "No data" is what an empty RESULT says; this chart was never allowed to ask.
    expect(screen.queryByText("No data")).not.toBeInTheDocument();
    expect(screen.queryByTestId("echarts")).not.toBeInTheDocument();
  });

  it("still fires onFinished for a redacted chart, so the print page can finish (KI-389)", () => {
    const onFinished = vi.fn();
    render(
      <ChartRenderer vizType="bar" params={{} as ChartParams} columns={[]} rows={[]} onFinished={onFinished} />,
    );
    expect(onFinished).toHaveBeenCalledTimes(1);
  });

  it("renders a big number for scalar viz", () => {
    render(
      <ChartRenderer
        vizType="scalar"
        params={params({ scalar: { metric: "revenue" } })}
        columns={[{ name: "revenue", type: "double" }]}
        rows={[[42000]]}
      />,
    );
    expect(screen.getByText((t) => t.replace(/,/g, "") === "42000")).toBeInTheDocument();
  });

  // THE SEAM, not the component. Every assertion below would still pass if `BigNumber` were
  // perfect and this branch dropped the setting on the floor — which is exactly what happened to
  // pie (decimals, sliceNames, hiddenSlices, sliceOrder) and to cartesian before it, because the
  // component tests called the builder directly and never crossed this line. The scalar branch
  // spreads its config; these tests are what would notice if someone un-spread it.
  describe("scalar settings reach the chart through ChartRenderer", () => {
    const cols = [{ name: "revenue", type: "double" }];

    it("forwards conditional-colour segments", () => {
      render(
        <ChartRenderer
          vizType="scalar"
          params={params({
            scalar: {
              metric: "revenue",
              segments: [{ min: 0, max: 100, color: "#e75454", label: "Low" }],
            },
          })}
          columns={cols}
          rows={[[42]]}
        />,
      );
      expect(screen.getByText("42")).toHaveStyle({ color: "#e75454" });
      expect(screen.getByText("Low")).toBeInTheDocument();
    });

    it("forwards label and sublabel", () => {
      render(
        <ChartRenderer
          vizType="scalar"
          params={params({ scalar: { metric: "revenue", label: "Revenue", sublabel: "this quarter" } })}
          columns={cols}
          rows={[[42]]}
        />,
      );
      expect(screen.getByText("Revenue")).toBeInTheDocument();
      expect(screen.getByText("this quarter")).toBeInTheDocument();
    });

    it("forwards the drill handler", () => {
      const onValueClick = vi.fn();
      render(
        <ChartRenderer
          vizType="scalar"
          params={params({ scalar: { metric: "revenue" } })}
          columns={cols}
          rows={[[42]]}
          onValueClick={onValueClick}
        />,
      );
      fireEvent.click(screen.getByRole("button"));
      expect(onValueClick).toHaveBeenCalledWith({ dims: [] }, expect.any(Number), expect.any(Number));
    });
  });

  it("dispatches cartesian viz to the ECharts renderer", () => {
    render(
      <ChartRenderer
        vizType="bar"
        params={params({ cartesian: { xAxis: "region", yMetrics: ["revenue"] } })}
        columns={[{ name: "region", type: "varchar" }, { name: "revenue", type: "double" }]}
        rows={[["EU", 10], ["US", 20]]}
      />,
    );
    expect(screen.getByTestId("echarts")).toBeInTheDocument();
  });

  it("shows an empty state for cartesian with no rows", () => {
    render(
      <ChartRenderer
        vizType="bar"
        params={params({ cartesian: { xAxis: "region", yMetrics: ["revenue"] } })}
        columns={[{ name: "region", type: "varchar" }, { name: "revenue", type: "double" }]}
        rows={[]}
      />,
    );
    expect(screen.getByText("No data")).toBeInTheDocument();
  });

  it("shows an empty state for gauge with no rows", () => {
    render(
      <ChartRenderer
        vizType="gauge"
        params={params({ gauge: { metric: "revenue" } })}
        columns={[{ name: "revenue", type: "double" }]}
        rows={[]}
      />,
    );
    expect(screen.getByText("No data")).toBeInTheDocument();
  });

  it("dispatches gauge with rows to ECharts renderer", () => {
    render(
      <ChartRenderer
        vizType="gauge"
        params={params({ gauge: { metric: "revenue" } })}
        columns={[{ name: "revenue", type: "double" }]}
        rows={[[75]]}
      />,
    );
    expect(screen.getByTestId("echarts")).toBeInTheDocument();
  });

  it("renders progress viz with a value", () => {
    render(
      <ChartRenderer
        vizType="progress"
        params={params({ progress: { metric: "revenue", goal: 100 } })}
        columns={[{ name: "revenue", type: "double" }]}
        rows={[[60]]}
      />,
    );
    // ProgressChart renders data-progress-value with the formatted metric
    const valueEl = document.querySelector("[data-progress-value]");
    expect(valueEl).not.toBeNull();
    expect(valueEl!.textContent).toBe("60");
  });

  it("renders a saved pivot's pivot.showValuesAs as percents of the grand total", () => {
    render(
      <ChartRenderer
        vizType="pivot_table"
        params={{
          version: 2,
          spec: { metrics: ["revenue"], dimensions: ["region"], columns: [], filters: [], orderby: [], row_limit: 1000, rollup_groups: [["region"]] },
          settings: { "pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": ["revenue"], "pivot.showValuesAs": { revenue: "pct_total" } },
        }}
        columns={[
          { name: "region", type: "varchar" },
          { name: "revenue", type: "double" },
          { name: "__grp_0", type: "bigint" },
        ]}
        rows={[["EU", 1000, 0], ["US", 3000, 0], [null, 4000, 1]]}
      />,
    );
    expect(screen.getByText("25.0%")).toBeInTheDocument();
    expect(screen.getByText("75.0%")).toBeInTheDocument();
    expect(screen.getByText("100.0%")).toBeInTheDocument();
  });

  it("renders pivot_table without throwing and shows dimension header", () => {
    render(
      <ChartRenderer
        vizType="pivot_table"
        params={params({
          rows: ["region"],
          cols: [],
          metrics: ["revenue"],
          showRowTotals: false,
          showColTotals: false,
        })}
        // A ROLLUP result, carrying the `__grp_0` marker the backend emits per dimension. This
        // fixture used to omit it, and the test still passed: without markers the pivot renders
        // its header and NO body at all, and the assertion only looked at the header. It asserts
        // a placed value now, so the fixture has to be a result the engine can actually lay out.
        columns={[
          { name: "region", type: "varchar" },
          { name: "revenue", type: "double" },
          { name: "__grp_0", type: "bigint" },
        ]}
        rows={[["EU", 1000, 0], ["US", 2000, 0]]}
      />,
    );
    // PivotTable renders rowDim names as column headers
    expect(screen.getByText("region")).toBeInTheDocument();
    expect(screen.getByText("EU")).toBeInTheDocument();
    expect(screen.getByText("2,000")).toBeInTheDocument();
  });

  it("calls onValueClick with the xAxis dim when a cartesian point is clicked", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="bar"
        params={params({ cartesian: { xAxis: "region", yMetrics: ["rev"] } })}
        columns={[{ name: "region", type: "varchar" }, { name: "rev", type: "double" }]}
        rows={[["EU", 10]]}
        onValueClick={onValueClick}
      />,
    );
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "region", value: "EU" }] }, 3, 4);
  });

  /**
   * The drill on the axis PR 03 gave a numeric scatter. A value axis has no categories of its own,
   * so ECharts named a clicked point `""` and the drill filtered `price = ''` — matching nothing and
   * looking like a chart with no rows behind it. PR 03 patched that by reading `data[0]`, which is
   * the coordinate; #387 replaced the patch by making `applyXScale` emit ECharts item objects that
   * CARRY the raw category as their `name`, so there is a name to read again on every scale.
   *
   * The payload here is the real one, pinned in `echarts/__tests__/scatterValueX.echarts.test.ts`:
   * the category string beside a `{value, name}` item.
   *
   * `"15.69"` rather than `15.69` — a STRING — because that is what an ECharts `name` is, and it is
   * exactly what the ordinal path a few tests below already sends for the same column. The backend
   * validates a filter value against the column's generic type and parses a numeric one out of a
   * string (`chartquery.rs`, `sql_literal`), so both spellings emit the same unquoted SQL literal.
   */
  it("drills a value-axis point on the category its item object still carries", () => {
    const onValueClick = vi.fn();
    mockClickPayload = { name: "15.69", seriesName: "rating", value: [15.69, 3], data: { value: [15.69, 3], name: "15.69" }, x: 3, y: 4 };
    render(
      <ChartRenderer
        vizType="scatter"
        params={params({ cartesian: { xAxis: "price", yMetrics: ["rating"] } })}
        columns={[{ name: "price", type: "double" }, { name: "rating", type: "double" }]}
        rows={[[15.69, 3]]}
        onValueClick={onValueClick}
      />,
    );
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "price", value: "15.69" }] }, 3, 4);
  });

  /**
   * A TIMESERIES X, which is the defect #387 named.
   *
   * WHAT THIS TEST USED TO RECORD: `"leaves a timeseries x-axis drill exactly as broken as it was,
   * rather than filtering on an epoch"` — it asserted `{col: "d", value: ""}`, the empty filter, and
   * said so in its name. `applyXScale` coordinated each point by `Date.parse`'s epoch milliseconds,
   * a number the column has never held, so `data[0]` was not a value any filter could use; reading
   * it would have swapped one filter that matches nothing for another that matches nothing AND
   * looks like a real answer. There was nothing in the datum to recover the bucket value from.
   *
   * WHAT IT ASSERTS NOW: the datum carries the raw date, because `applyXScale` emits
   * `{value: [epochMs, y], name: "2026-03-01"}`. The coordinate stays the epoch — that is what the
   * time axis positions by — and the FILTER value is the string the row held.
   *
   * AND IT DRILLS TO A RANGE, NOT AN INSTANT. The x column is bucketed by month here, so the dim
   * carries its `unit` exactly as the ordinal path's does, and `drillFilters` turns that one dim
   * into the half-open pair `>= 2026-03-01` / `< 2026-04-01`. Filtering `= 2026-03-01` would answer
   * for one day of the month the point covers — the silent under-count `drillFilters` exists to
   * prevent. The pair is asserted below, through the same function the app calls.
   */
  it("drills a timeseries x-axis on the date the row held, carrying its bucket unit", () => {
    const onValueClick = vi.fn();
    mockClickPayload = {
      name: "2026-03-01", seriesName: "rev",
      value: [Date.parse("2026-03-01"), 30],
      data: { value: [Date.parse("2026-03-01"), 30], name: "2026-03-01" },
      x: 3, y: 4,
    };
    render(
      <ChartRenderer
        vizType="line"
        params={params({
          spec: {
            metrics: [], dimensions: [], columns: [], filters: [], orderby: [], row_limit: 1000,
            rollup_groups: [], temporal_units: { d: "month" },
          },
          cartesian: { xAxis: "d", yMetrics: ["rev"], xScale: "timeseries" },
        })}
        columns={[{ name: "d", type: "date" }, { name: "rev", type: "double" }]}
        // Three buckets, and the click lands on the middle one: a single-row fixture would pass
        // for any datum shape at all, since there would be only one value to find.
        rows={[["2026-02-01", 10], ["2026-03-01", 30], ["2026-04-01", 20]]}
        onValueClick={onValueClick}
      />,
    );
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenCalledWith(
      { dims: [{ col: "d", value: "2026-03-01", unit: "month" }] }, 3, 4,
    );
    // The half-open range the ordinal path already produces from the same dim shape — asserted
    // here, and not only in `drill.test.ts`, because the point of the fix is the whole path.
    expect(drillFilters(onValueClick.mock.calls[0][0])).toEqual([
      { col: "d", op: "ge", value: "2026-03-01" },
      { col: "d", op: "lt", value: "2026-04-01" },
    ]);
  });

  /** …and the category axis is untouched by that arm: a varchar-x scatter still names its point,
   *  and `p.data` is a bare number there, so nothing about the click looks like a coordinate. */
  it("still drills a category-axis scatter on the clicked category", () => {
    const onValueClick = vi.fn();
    mockClickPayload = { name: "Doohickey", seriesName: "rating", value: 3, data: 3, x: 3, y: 4 };
    render(
      <ChartRenderer
        vizType="scatter"
        params={params({ cartesian: { xAxis: "category", yMetrics: ["rating"] } })}
        columns={[{ name: "category", type: "varchar" }, { name: "rating", type: "double" }]}
        rows={[["Doohickey", 3]]}
        onValueClick={onValueClick}
      />,
    );
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "category", value: "Doohickey" }] }, 3, 4);
  });

  // A pie click reports the slice's display NAME, which on a nested chart names only the innermost
  // ring. The drill reads the datum's aggregation key instead — the whole root-to-here path in raw
  // values — so an outer slice filters by its ancestors too. `␟` is options/pie.ts' KEY_SEP.
  it("drills a nested pie slice on its whole ancestor path, not just its own ring", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="pie"
        params={params({ pie: { dimensions: ["region", "category", "channel"], metric: "rev" } })}
        columns={[
          { name: "region", type: "varchar" }, { name: "category", type: "varchar" },
          { name: "channel", type: "varchar" }, { name: "rev", type: "double" },
        ]}
        rows={[["EU", "Widgets", "Direct", 10]]}
        onValueClick={onValueClick}
      />,
    );

    mockClickPayload = { name: "EU", value: 40, data: { key: "EU" }, x: 1, y: 2 };
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenLastCalledWith({ dims: [{ col: "region", value: "EU" }] }, 1, 2);

    // Ring 1 — "Widgets" under "EU" must NOT drill to every region's Widgets.
    mockClickPayload = { name: "Widgets", value: 10, data: { key: "EU␟Widgets" }, x: 5, y: 6 };
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenLastCalledWith(
      { dims: [{ col: "region", value: "EU" }, { col: "category", value: "Widgets" }] }, 5, 6,
    );

    // Ring 2.
    mockClickPayload = { name: "Direct", value: 10, data: { key: "EU␟Widgets␟Direct" }, x: 7, y: 8 };
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenLastCalledWith({
      dims: [
        { col: "region", value: "EU" },
        { col: "category", value: "Widgets" },
        { col: "channel", value: "Direct" },
      ],
    }, 7, 8);
  });

  // "Other" is a bucket the chart invented, not a value in the column. Drilling it sent
  // `region = 'Other'`, which matches no row — an empty dialog reported as the slice's contents.
  it("refuses to drill an Other bucket rather than filtering by a value that does not exist", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="pie"
        params={params({ pie: { dimensions: ["region"], metric: "rev" } })}
        columns={[{ name: "region", type: "varchar" }, { name: "rev", type: "double" }]}
        rows={[["EU", 10]]}
        onValueClick={onValueClick}
      />,
    );
    mockClickPayload = { name: "Other", value: 1, data: { key: "\u0000__other__\u0000" }, x: 1, y: 2 };
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).not.toHaveBeenCalled();

    // …and a datum with no key at all (nothing else in the app sends one) is inert, not a throw.
    mockClickPayload = { name: "EU", value: 40, x: 9, y: 10 };
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).not.toHaveBeenCalled();
  });

  // Fourth chart family with this defect: a slice standing for a whole month drilled to the single
  // day its label happens to name.
  it("attaches the temporal unit so a bucketed slice drills to its period", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="pie"
        params={params({
          pie: { dimensions: ["order_date"], metric: "rev" },
          spec: {
            metrics: ["rev"], dimensions: ["order_date"], columns: [], filters: [], orderby: [],
            row_limit: 1000, rollup_groups: [], temporal_units: { order_date: "month" },
          },
        })}
        columns={[{ name: "order_date", type: "date" }, { name: "rev", type: "double" }]}
        rows={[["2026-01-01", 10]]}
        onValueClick={onValueClick}
      />,
    );
    mockClickPayload = { name: "2026-01-01", value: 10, data: { key: "2026-01-01" }, x: 1, y: 2 };
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenLastCalledWith(
      { dims: [{ col: "order_date", value: "2026-01-01", unit: "month" }] }, 1, 2,
    );
  });

  it("wires onCellDrill on a table card when onValueClick is set", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="table"
        params={params({ spec: { metrics: ["rev"], dimensions: ["region"], columns: [], filters: [], orderby: [], row_limit: 1000, rollup_groups: [] } })}
        columns={[{ name: "region", type: "varchar" }, { name: "rev", type: "double" }]}
        rows={[["EU", 10]]}
        onValueClick={onValueClick}
      />,
    );
    // a dimension cell is now clickable (cursor-pointer); clicking it fires onValueClick
    const cell = screen.getByText("EU").closest("td")!;
    expect(cell.className).toContain("cursor-pointer");
    fireEvent.click(cell);
    expect(onValueClick).toHaveBeenCalled();
  });

  // These two pin the ChartRenderer -> buildCartesianOption seam itself: every field on
  // CartesianConfig must reach the option, not just the ones someone remembered to list.
  //
  // Cartesian's `option` prop is a FUNCTION of the measured container size, as pie's already was,
  // so both read it by CALLING it with a size — see `pieOption` below, which does the same.
  const cartesianOption = <T,>(): T =>
    (mockLastOption as (s: { width: number; height: number }) => T)({ width: 640, height: 400 });

  it("forwards cartesian.maxCategories through to the built option", () => {
    render(
      <ChartRenderer
        vizType="bar"
        params={params({ cartesian: { xAxis: "region", yMetrics: ["revenue"], maxCategories: 3 } })}
        columns={[{ name: "region", type: "varchar" }, { name: "revenue", type: "double" }]}
        rows={[["a", 10], ["b", 8], ["c", 6], ["d", 4], ["e", 2]]}
      />,
    );
    const data = cartesianOption<{ xAxis: { data: string[] } }>().xAxis.data;
    expect(data[data.length - 1]).toBe("Other");
  });

  it("forwards cartesian.hiddenSeries through to the built option", () => {
    render(
      <ChartRenderer
        vizType="bar"
        params={params({
          cartesian: { xAxis: "region", series: "cat", yMetrics: ["revenue"], hiddenSeries: ["B"] },
        })}
        columns={[
          { name: "region", type: "varchar" },
          { name: "cat", type: "varchar" },
          { name: "revenue", type: "double" },
        ]}
        rows={[["a", "A", 10], ["a", "B", 5], ["b", "A", 20], ["b", "B", 15]]}
      />,
    );
    const names = cartesianOption<{ series: { name?: string }[] }>().series.map((s) => s.name);
    expect(names).not.toContain("B");
    expect(names).toContain("A");
  });

  // The pie branch has the same seam, and had the same defect: a hand-listed field whitelist in
  // ChartRenderer meant decimals/sliceNames/hiddenSlices/sliceOrder never reached buildPieOption,
  // so slice rename, hide, reorder and percent precision were unreachable from the app entirely.
  // pie.test.ts missed it because it calls buildPieOption directly, bypassing this exact line.
  // One test per field, so dropping any single one of them fails on its own.
  describe("-> buildPieOption seam", () => {
    const pieCols = [{ name: "d", type: "varchar" }, { name: "m", type: "double" }];
    const pieRows = [["A", 10], ["B", 30], ["C", 5]];
    // Each DATUM carries the label formatter that actually renders; the series-level label has
    // none (it could never run — a datum's own always wins), so reading the built label text means
    // reading it per slice.
    type BuiltPie = {
      series: { data: { name: string; label: { formatter: () => string } }[] }[];
    };
    const pieOption = (pie: Partial<PieConfig>): BuiltPie => {
      render(
        <ChartRenderer
          vizType="pie"
          params={params({ pie: { dimensions: ["d"], metric: "m", ...pie } })}
          columns={pieCols}
          rows={pieRows}
        />,
      );
      // Pie's `option` prop is a function of the measured container size, so it is read by CALLING
      // it — the same way `cartesianOption` above reads the cartesian family's.
      return (mockLastOption as (s: { width: number; height: number }) => BuiltPie)({ width: 400, height: 400 });
    };

    it("forwards pie.sliceNames to the built option", () => {
      const data = pieOption({ sliceNames: { A: "Alpha" } }).series[0].data;
      expect(data.map((d) => d.name)).toContain("Alpha");
    });

    it("forwards pie.hiddenSlices to the built option", () => {
      const data = pieOption({ hiddenSlices: ["B"] }).series[0].data;
      expect(data.map((d) => d.name)).not.toContain("B");
    });

    it("forwards pie.sliceOrder to the built option", () => {
      // Natural (value-desc) order is B, A, C — sliceOrder must pull A to the front.
      const data = pieOption({ sliceOrder: ["A"] }).series[0].data;
      expect(data.map((d) => d.name)[0]).toBe("A");
    });

    it("forwards pie.decimals to the built option", () => {
      // A is 10 of this fixture's 45, i.e. 22.22...% — so an explicit precision renders visibly
      // differently from the unset one, which the pie now computes from the data itself (at two
      // significant digits on a slice label, this chart's shares want no decimals at all).
      const labelOfA = (pie: Partial<PieConfig>) =>
        pieOption(pie).series[0].data.find((d) => d.name === "A")!.label.formatter();
      expect(labelOfA({ percentVisibility: "inside", showLabels: false })).toBe("22%");
      expect(labelOfA({ percentVisibility: "inside", showLabels: false, decimals: 3 })).toBe("22.222%");
    });
  });

  // A pie whose every value is zero has ROWS — so the `rows.length === 0` guard every viz shares
  // does not fire — but nothing it can draw: the zero/negative filter empties ring 0, and what
  // reached the canvas was an empty sunburst, i.e. a blank rectangle with no message on it. The
  // aria description said "No data." all along, so the chart disagreed with its own text
  // alternative.
  describe("a pie with nothing to draw", () => {
    const pieCols = [{ name: "d", type: "varchar" }, { name: "m", type: "double" }];
    const renderPie = (rows: unknown[][]) =>
      render(
        <ChartRenderer
          vizType="pie"
          params={params({ pie: { dimensions: ["d"], metric: "m" } })}
          columns={pieCols}
          rows={rows}
        />,
      );

    it("says so instead of drawing an empty canvas", () => {
      renderPie([["A", 0], ["B", 0], ["C", 0]]);
      expect(screen.getByText("No values to chart")).toBeInTheDocument();
      expect(screen.queryByTestId("echarts")).not.toBeInTheDocument();
    });

    it("says the same for values it cannot chart at all", () => {
      renderPie([["A", null], ["B", "n/a"]]);
      expect(screen.getByText("No values to chart")).toBeInTheDocument();
    });

    it("still draws a pie that has one slice left", () => {
      renderPie([["A", 0], ["B", 7]]);
      expect(screen.queryByText("No values to chart")).not.toBeInTheDocument();
      expect(screen.getByTestId("echarts")).toBeInTheDocument();
    });

    // "No data" is what an empty RESULT says, and this result is not empty — the rows came back,
    // they just have nothing a pie can show a share of.
    it("does not claim the query returned nothing", () => {
      renderPie([["A", 0]]);
      expect(screen.queryByText("No data")).not.toBeInTheDocument();
    });
  });

  // `PieBreakdown` shipped built and unit-tested but mounted NOWHERE — the same shape as the four
  // pie settings that were implemented, panelled and unreachable because ChartRenderer never
  // forwarded them. A component's own tests can never catch that; only a test at this seam can.
  describe("a nested pie's structured alternative reaches the page", () => {
    const cols = [
      { name: "r", type: "varchar" }, { name: "p", type: "varchar" }, { name: "m", type: "double" },
    ];
    const rows = [["US", "Widget", 30], ["US", "Gadget", 10], ["EU", "Widget", 60]];

    const renderPie = (dimensions: string[]) =>
      render(
        <ChartRenderer
          vizType="pie"
          params={params({ pie: { dimensions, metric: "m" } })}
          columns={cols}
          rows={rows}
        />,
      );

    it("mounts the table for a multi-ring pie", () => {
      renderPie(["r", "p"]);
      expect(screen.getByRole("table")).toBeInTheDocument();
    });

    it("carries every slice, outer rings included", () => {
      renderPie(["r", "p"]);
      const table = screen.getByRole("table");
      // Ring 0 and ring 1 both present — the ring-1 names are exactly what ariaDescription omits.
      ["US", "EU", "Widget", "Gadget"].forEach((name) =>
        expect(within(table).getAllByText(name).length).toBeGreaterThan(0));
    });

    it("stays out of the way of a single-ring pie, which aria already reads in full", () => {
      renderPie(["r"]);
      expect(screen.queryByRole("table")).not.toBeInTheDocument();
    });
  });

  // The pie's legend is React markup beside the canvas now, not an ECharts `legend` component
  // inside it — so ChartRenderer is where the two halves are put together, and this is the seam
  // that decides which layout they are put together in.
  describe("-> PieLegend seam", () => {
    const pieCols = [{ name: "d", type: "varchar" }, { name: "m", type: "double" }];
    const pieRows = [["A", 10], ["B", 30]];
    const renderPie = (pie: Partial<PieConfig> = {}) =>
      render(
        <ChartRenderer
          vizType="pie"
          params={params({ pie: { dimensions: ["d"], metric: "m", ...pie } })}
          columns={pieCols}
          rows={pieRows}
        />,
      );
    /** Makes every element measure as this size, which is what the placement decision reads. */
    const measuringAs = (width: number, height: number) =>
      vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(
        () => ({ width, height, top: 0, left: 0, right: width, bottom: height, x: 0, y: 0, toJSON() {} }) as DOMRect,
      );

    afterEach(() => vi.restoreAllMocks());

    it("renders the ring-0 slices as markup, with no legend left in the option", () => {
      renderPie();
      expect(screen.getByRole("button", { name: /^B/ })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: /^A/ })).toBeInTheDocument();
      const built = (mockLastOption as (s: { width: number; height: number }) => object)({ width: 400, height: 400 });
      expect(built).not.toHaveProperty("legend");
    });

    it("draws no legend at all when the chart turns it off", () => {
      const { container } = renderPie({ showLegend: false });
      expect(container.querySelector("[data-pie-legend]")).toBeNull();
    });

    // The real measured host from the Metabase comparison, and one shaped the opposite way.
    it("puts the legend beside a wide, short host and below a narrow, tall one", () => {
      measuringAs(830, 661);
      const { container: wide } = renderPie();
      expect(wide.querySelector("[data-pie-legend]")).toHaveAttribute("data-pie-legend", "side");

      vi.restoreAllMocks();
      measuringAs(360, 720);
      const { container: narrow } = renderPie();
      expect(narrow.querySelector("[data-pie-legend]")).toHaveAttribute("data-pie-legend", "bottom");
    });

    it("tells the option builder which layout it is in, so the circle fills the right box", () => {
      measuringAs(830, 661);
      renderPie();
      const built = (mockLastOption as (s: { width: number; height: number }) => {
        series: { radius: number[] }[];
      })({ width: 640, height: 661 });
      // The side layout's 0.85 of min(640, 661) = a 544px circle, i.e. r = 272 — where the bottom
      // layout's 0.70 would only have drawn 448.
      expect(built.series[0].radius[1]).toBeCloseTo(272, 6);
    });

    // The ECharts legend this replaces toggled its slice off on click; that has to keep working.
    it("drops a slice from the option when its legend entry is clicked, and puts it back", () => {
      renderPie();
      const built = () =>
        (mockLastOption as (s: { width: number; height: number }) => {
          series: { data: { name: string }[] }[];
        })({ width: 400, height: 400 }).series[0].data.map((d) => d.name);
      expect(built()).toEqual(["B", "A"]);

      fireEvent.click(screen.getByRole("button", { name: /^B/ }));
      expect(built()).toEqual(["A"]);
      expect(screen.getByRole("button", { name: /^B/ })).toHaveAttribute("aria-pressed", "false");

      fireEvent.click(screen.getByRole("button", { name: /^B/ }));
      expect(built()).toEqual(["B", "A"]);
    });
  });

  // Metabase's hole says what you are pointing at; egret's said "Total" and nothing else. The
  // interesting half of this is WHERE the hover lands: not on `option`, whose rebuild runs a
  // per-slice measureText pass over every ring and whose re-application would tear the sunburst
  // down mid-hover, but on a merge-mode `graphic` overlay that touches only the hole's own group.
  describe("-> the hole reads out the slice under the pointer", () => {
    const cols2 = [
      { name: "d", type: "varchar" }, { name: "c", type: "varchar" }, { name: "m", type: "double" },
    ];
    const rows2 = [["A", "x", 10], ["B", "y", 30]];
    const renderPie = () =>
      render(
        <ChartRenderer
          vizType="pie"
          params={params({ pie: { dimensions: ["d", "c"], metric: "m" } })}
          columns={cols2}
          rows={rows2}
        />,
      );
    const holeText = () =>
      (mockLastOverlay as (s: { width: number; height: number }) => {
        graphic: { children: { style: { text: string } }[] }[];
      })({ width: 400, height: 400 }).graphic[0].children.map((g) => g.style.text);
    const hover = (payload: typeof mockHoverPayload) => {
      mockHoverPayload = payload;
      fireEvent.click(screen.getByTestId("echarts-hover"));
    };

    it("shows the chart total until something is pointed at", () => {
      renderPie();
      expect(holeText()).toEqual(["40", "Total"]);
    });

    it("swaps to the pointed-at slice, and back again when the pointer leaves", () => {
      renderPie();
      hover({ name: "B", value: 30, treePathInfo: [{ name: "" }, { name: "B" }] });
      expect(holeText()).toEqual(["30", "B"]);

      hover({ name: "y", value: 30, treePathInfo: [{ name: "" }, { name: "B" }, { name: "y" }] });
      expect(holeText()).toEqual(["30", "y"]);

      hover(null);
      expect(holeText()).toEqual(["40", "Total"]);
    });

    // THE POINT OF THE OVERLAY. A hover that changed `option` would re-run the fit pass and, worse,
    // make EChartsRenderer re-apply the whole thing with notMerge — throwing away the emphasis
    // state the hover itself just produced.
    it("leaves the expensive option untouched while the pointer moves", () => {
      renderPie();
      const before = mockLastOption;
      hover({ name: "B", value: 30, treePathInfo: [{ name: "" }, { name: "B" }] });
      expect(mockLastOption).toBe(before);
      hover(null);
      expect(mockLastOption).toBe(before);
    });

    // A pie with no hole has nothing to read out into; hovering must not conjure text into the
    // middle of a solid disc.
    it("sends no overlay at all for a pie with no hole", () => {
      render(
        <ChartRenderer
          vizType="pie"
          params={params({ pie: { dimensions: ["d"], metric: "m" } })}
          columns={cols2}
          rows={rows2}
        />,
      );
      expect(mockLastOverlay).toBeUndefined();
    });
  });

  // Metabase's legend and chart follow each other: hovering a slice greys every legend entry but
  // its ring-0 ancestor's, and hovering a legend entry highlights that slice AND swaps the hole.
  // egret's legend is React markup, so one direction is component state; the other is a
  // `dispatchAction`, which is why the entries carry a datum index at all.
  describe("-> the legend and the chart follow each other's hover", () => {
    const cols2 = [
      { name: "d", type: "varchar" }, { name: "c", type: "varchar" }, { name: "m", type: "double" },
    ];
    const rows2 = [["A", "x", 10], ["B", "y", 30]];
    const renderPie = () =>
      render(
        <ChartRenderer
          vizType="pie"
          params={params({ pie: { dimensions: ["d", "c"], metric: "m" } })}
          columns={cols2}
          rows={rows2}
        />,
      );
    const holeText = () =>
      (mockLastOverlay as (s: { width: number; height: number }) => {
        graphic: { children: { style: { text: string } }[] }[];
      })({ width: 400, height: 400 }).graphic[0].children.map((g) => g.style.text);
    const faded = () =>
      Array.from(document.querySelectorAll("[data-pie-legend] button"))
        .filter((b) => b.hasAttribute("data-pie-legend-faded"))
        .map((b) => b.querySelector("[title]")?.textContent);

    it("greys every legend entry but the hovered slice's ring-0 ancestor", () => {
      renderPie();
      expect(faded()).toEqual([]);
      // An OUTER-ring slice: the entry that stays lit is its ancestor's, not its own — the outer
      // ring has no legend entry at all.
      mockHoverPayload = { name: "y", value: 30, treePathInfo: [{ name: "" }, { name: "B" }, { name: "y" }] };
      fireEvent.click(screen.getByTestId("echarts-hover"));
      expect(faded()).toEqual(["A"]);

      mockHoverPayload = null;
      fireEvent.click(screen.getByTestId("echarts-hover"));
      expect(faded()).toEqual([]);
    });

    it("highlights the slice and reads it out when a legend entry is hovered", () => {
      renderPie();
      fireEvent.mouseEnter(screen.getByRole("button", { name: /^A/ }));
      // "A" is the second ring-0 slice (B, 30 sorts first and takes its own child with it), so its
      // datum is index 3 in the sunburst's flattened tree: root, B, y, A.
      expect(mockLastHighlight).toBe(3);
      expect(holeText()).toEqual(["10", "A"]);
      expect(faded()).toEqual(["B"]);

      fireEvent.mouseLeave(screen.getByRole("button", { name: /^A/ }));
      expect(mockLastHighlight).toBeUndefined();
      expect(holeText()).toEqual(["40", "Total"]);
    });

    // ECharts already runs its own emphasis/blur for whatever the pointer is on inside the canvas;
    // dispatching a second one would fight it. Only the legend direction dispatches.
    it("dispatches no highlight for a hover that came from the chart", () => {
      renderPie();
      mockHoverPayload = { name: "B", value: 30, treePathInfo: [{ name: "" }, { name: "B" }] };
      fireEvent.click(screen.getByTestId("echarts-hover"));
      expect(mockLastHighlight).toBeUndefined();
    });

    // The hole says a value that appears nowhere else in the legend, so it must not be reachable
    // by pointer alone.
    it("does the same for a keyboard focus", () => {
      renderPie();
      fireEvent.focus(screen.getByRole("button", { name: /^A/ }));
      expect(mockLastHighlight).toBe(3);
      expect(holeText()).toEqual(["10", "A"]);
    });

    // A toggled-off entry's slice is not in the tree, so there is no datum to highlight — and the
    // survivors' indexes shift, which is why the legend is built with the same toggle list.
    it("asks for no highlight on a toggled-off entry, and re-indexes the rest", () => {
      renderPie();
      fireEvent.click(screen.getByRole("button", { name: /^B/ })); // toggle B off
      fireEvent.mouseEnter(screen.getByRole("button", { name: /^B/ }));
      expect(mockLastHighlight).toBeUndefined();

      fireEvent.mouseLeave(screen.getByRole("button", { name: /^B/ }));
      fireEvent.mouseEnter(screen.getByRole("button", { name: /^A/ }));
      expect(mockLastHighlight).toBe(1); // A is now the first slice in the tree
    });
  });

  // Pie's `option` is a FUNCTION, and EChartsRenderer re-applies the whole option — for pie, a
  // per-slice canvas measureText pass over every ring — whenever that function's identity
  // changes. It must therefore survive a parent render that changed nothing, and must NOT
  // survive one that changed the config or the data (a stale memo would silently keep drawing
  // the previous chart).
  describe("pie option identity", () => {
    const cols = [{ name: "d", type: "varchar" }, { name: "m", type: "double" }];

    /** Re-renders ChartRenderer on a state change of its own parent, exactly as the studio and a
     * dashboard card do, holding the chart's props fixed unless a test varies them. */
    function Harness({ pie, rows }: { pie: Partial<PieConfig>; rows: unknown[][] }) {
      const [, bump] = useState(0);
      return (
        <>
          <button data-testid="bump" onClick={() => bump((n) => n + 1)} />
          <ChartRenderer
            vizType="pie"
            params={params({ pie: { dimensions: ["d"], metric: "m", ...pie } })}
            columns={cols}
            rows={rows}
          />
        </>
      );
    }

    it("keeps the same option across a parent render that changed nothing", () => {
      const rows = [["A", 10], ["B", 30]];
      render(<Harness pie={{}} rows={rows} />);
      const first = mockLastOption;
      // Cleared FIRST, so this cannot pass by the parent's render never reaching the chart at all —
      // the one way "the identity survived" is true and means nothing. It was: deleting the click
      // below left this test green until the clear was added.
      mockLastOption = undefined;
      fireEvent.click(screen.getByTestId("bump"));
      // Same identity => EChartsRenderer's [option] effect doesn't fire => no rebuild.
      expect(mockLastOption).toBe(first);
    });

    it("rebuilds the option when the config changes", () => {
      const rows = [["A", 10], ["B", 30]];
      const { rerender } = render(<Harness pie={{}} rows={rows} />);
      const first = mockLastOption;
      rerender(<Harness pie={{ sliceNames: { A: "Alpha" } }} rows={rows} />);
      expect(mockLastOption).not.toBe(first);
      const built = (mockLastOption as (s: { width: number; height: number }) => {
        series: { data: { name: string }[] }[];
      })({ width: 400, height: 400 });
      expect(built.series[0].data.map((d) => d.name)).toContain("Alpha");
    });

    it("rebuilds the option when the data changes", () => {
      const { rerender } = render(<Harness pie={{}} rows={[["A", 10], ["B", 30]]} />);
      const first = mockLastOption;
      rerender(<Harness pie={{}} rows={[["A", 10], ["B", 30], ["C", 5]]} />);
      expect(mockLastOption).not.toBe(first);
      const built = (mockLastOption as (s: { width: number; height: number }) => {
        series: { data: { name: string }[] }[];
      })({ width: 400, height: 400 });
      expect(built.series[0].data.map((d) => d.name)).toContain("C");
    });
  });

  /**
   * THE SAME BOUNDARY, for the five branches that grew one alongside pie's: `CartesianChart`,
   * `GaugeChart`, `WaterfallChart`, `BoxplotChart` and `SankeyChart`. Table-driven because the
   * argument is identical for each and only the fixture differs — pie stays written out above,
   * since its config arrives by a different route (the whole `params`, not a prebuilt `cfg` prop)
   * and its assertions read slices.
   *
   * Identity is the whole assertion because identity is the whole mechanism: `EChartsRenderer`'s
   * `[option]` effect re-applies the ENTIRE option whenever the function's identity changes, so an
   * inline arrow means a rebuild plus a full `setOption` on every render of whatever renders the
   * chart — a hover, a filter chip, a sibling's state change. And a boundary that stops working is
   * INVISIBLE: the chart still draws the right thing, just at several times the cost, so nothing
   * short of these tests would report it. That is why they exist at all.
   *
   * ALL THREE DIRECTIONS ARE LOAD-BEARING, and direction 1 alone is worth nothing: a memo keyed on
   * a constant holds one identity forever, so it sails through "parent changed nothing" while being
   * completely wrong. Directions 2 and 3 are what say the key is made of something real. That is not
   * a hypothetical — the dependency these boundaries ship with is the SECOND one tried. `[cfg]`
   * memoised nothing at all, because `ChartRenderer` rebuilds every one of these configs from
   * scratch on each render, which is exactly why `Harness` below rebuilds `params` on each of its
   * own: a harness that hoisted `params` out would let `[cfg]` pass and pin the wrong thing.
   *
   * Not covered here, on purpose: `EChartsRenderer` applies the option a SECOND time on mount (its
   * mount effect, then that same `[option]` effect's first run on the same commit — byte-identical,
   * pre-existing, and paid by every function-valued viz). Left alone because the fix reorders shared
   * effects for all viz types and needs its own change and test; Task 5 of the plan doc carries the
   * mechanism. It is mount-only, so it is orthogonal to the per-render cost these tests pin.
   */
  describe("option identity, for the branches that grew a boundary alongside pie's", () => {
    type Built = {
      xAxis?: { data: string[] };
      series: {
        data?: unknown;
        max?: number;
        nodeAlign?: string;
        links?: { source: string; target: string; value: number }[];
      }[];
    };
    /** Reads a captured option the only way a size-function option CAN be read — by calling it.
     *
     * The cast is deliberately UNGUARDED. A branch that reverted to handing over a plain option
     * object would still satisfy every identity assertion below (a memoised object holds its
     * identity exactly as a memoised arrow does), and every content assertion would then read the
     * object's own fields and quietly agree. Calling it instead means that branch dies here, with
     * `o is not a function` — verified by mutation, not assumed. That is a side effect of how this
     * helper reads the option, not a guard designed for the purpose; `SIZE_FUNCTION_VIZ` below is
     * the one that states the shape on purpose. */
    const built = (o: unknown): Built =>
      (o as (s: { width: number; height: number }) => Built)({ width: 640, height: 400 });

    /** One boundary's fixture: a base chart, a viz-setting edit, and a changed row — each of the
     * latter two paired with what it must be VISIBLE as in the rebuilt option. Identity alone would
     * pass for a memo that mints a fresh arrow while still closing over the old inputs, which is a
     * stale chart with a healthy-looking test. */
    type Boundary = {
      what: string;
      vizType: VizType;
      columns: { name: string; type: string }[];
      rows: unknown[][];
      /** Both a different identity and different content from `rows` — direction 3 varies only it. */
      changedRows: unknown[][];
      base: Partial<ChartParams>;
      edited: Partial<ChartParams>;
      expectEdited: (o: Built) => void;
      expectChangedRows: (o: Built) => void;
    };

    const BOUNDARIES: Boundary[] = [
      {
        what: "CartesianChart",
        vizType: "bar",
        columns: [{ name: "region", type: "varchar" }, { name: "revenue", type: "double" }],
        rows: [["a", 10], ["b", 8], ["c", 6]],
        changedRows: [["a", 10], ["b", 8], ["c", 6], ["d", 4]],
        base: { cartesian: { xAxis: "region", yMetrics: ["revenue"] } },
        edited: { cartesian: { xAxis: "region", yMetrics: ["revenue"], maxCategories: 2 } },
        // The fold keeps the largest `maxCategories - 1` and invents "Other" for the rest, so the
        // edit is unmistakable in the categories the builder settled on.
        expectEdited: (o) => expect(o.xAxis!.data).toEqual(["a", "Other"]),
        expectChangedRows: (o) => expect(o.xAxis!.data).toContain("d"),
      },
      {
        what: "GaugeChart",
        vizType: "gauge",
        columns: [{ name: "m", type: "double" }],
        rows: [[100]],
        changedRows: [[500]],
        base: { gauge: { metric: "m" } },
        edited: { gauge: { metric: "m", segments: [{ min: 0, max: 5000, color: "#111111" }] } },
        // Segments ARE the gauge's scale. Unset, it derives one from the value itself (100 -> 200),
        // so a stale option reports 200 where the edited one reports 5000.
        expectEdited: (o) => expect(o.series[0].max).toBe(5000),
        expectChangedRows: (o) => expect(o.series[0].data).toEqual([{ value: 500 }]),
      },
      {
        what: "WaterfallChart",
        vizType: "waterfall",
        columns: [{ name: "step", type: "varchar" }, { name: "delta", type: "double" }],
        rows: [["Q1", 10], ["Q2", -4]],
        changedRows: [["Q1", 10], ["Q2", -4], ["Q3", 7]],
        base: { waterfall: { xAxis: "step", metric: "delta" } },
        edited: { waterfall: { xAxis: "step", metric: "delta", showTotal: false } },
        // The Total is a category the BUILDER invents by summing the steps, so turning it off is
        // visible in the axis itself — a stale option still carries it.
        expectEdited: (o) => expect(o.xAxis!.data).toEqual(["Q1", "Q2"]),
        expectChangedRows: (o) => expect(o.xAxis!.data).toContain("Q3"),
      },
      {
        what: "BoxplotChart",
        vizType: "boxplot",
        columns: [{ name: "grp", type: "varchar" }, { name: "v", type: "double" }],
        // Group B carries an outlier ON PURPOSE: the two whisker types agree on any group without
        // one, so a tidier fixture would make the edit invisible and the assertion below vacuous.
        rows: [["A", 1], ["A", 3], ["B", 5], ["B", 5], ["B", 5], ["B", 5], ["B", 100]],
        changedRows: [["A", 1], ["A", 3], ["B", 5], ["B", 5], ["B", 5], ["B", 5], ["B", 100], ["C", 2]],
        base: { boxplot: { category: "grp", value: "v" } },
        edited: { boxplot: { category: "grp", value: "v", whiskers: "min-max" as const } },
        // Whisker type IS the box's five numbers. Tukey excludes B's 100 and pulls the upper
        // whisker back to the quartile ([5, 5, 5, 5, 5]); min/max reaches the extreme.
        expectEdited: (o) => expect((o.series[0].data as number[][])[1]).toEqual([5, 5, 5, 5, 100]),
        expectChangedRows: (o) => expect(o.xAxis!.data).toContain("C"),
      },
      {
        what: "SankeyChart",
        vizType: "sankey",
        columns: [
          { name: "s", type: "varchar" }, { name: "t", type: "varchar" }, { name: "v", type: "double" },
        ],
        rows: [["A", "B", 3]],
        changedRows: [["A", "B", 3], ["B", "C", 2]],
        base: { sankey: { source: "s", target: "t", metric: "v" } },
        edited: { sankey: { source: "s", target: "t", metric: "v", nodeAlign: "right" } },
        expectEdited: (o) => expect(o.series[0].nodeAlign).toBe("right"),
        expectChangedRows: (o) => expect(o.series[0].links).toHaveLength(2),
      },
    ];

    /** Re-renders `ChartRenderer` on a state change of its own parent, as the studio and a dashboard
     * card do. `params` is rebuilt on EVERY render deliberately — that is what every real call site
     * does (ChartExplore's `previewParams()` spreads a fresh object, the dashboard's
     * `applyVizOverride()` returns a new one), and it is the condition under which an identity
     * dependency on the config memoises nothing while looking like it does. `columns` and `rows`
     * come in by prop, so they stay identity-stable unless a test varies them — as the query cache
     * keeps them in production. */
    function Harness({ b, cfg, rows }: { b: Boundary; cfg: "base" | "edited"; rows: unknown[][] }) {
      const [, bump] = useState(0);
      return (
        <>
          <button data-testid="bump" onClick={() => bump((n) => n + 1)} />
          <ChartRenderer
            vizType={b.vizType}
            params={params(cfg === "base" ? b.base : b.edited)}
            columns={b.columns}
            rows={rows}
          />
        </>
      );
    }

    BOUNDARIES.forEach((b) => {
      describe(b.what, () => {
        it("keeps the same option across a parent render that changed nothing", () => {
          render(<Harness b={b} cfg="base" rows={b.rows} />);
          const first = mockLastOption;
          // Cleared FIRST, so the assertion below cannot pass by the parent's render never reaching
          // the chart at all — the one way "the identity survived" is true and means nothing. It
          // has to arrive again, and be the same one.
          mockLastOption = undefined;
          fireEvent.click(screen.getByTestId("bump"));
          // Same identity => EChartsRenderer's [option] effect doesn't fire => no rebuild, no
          // re-apply. This is the assertion an inlined arrow, or a dep list back on `[cfg]`, fails.
          expect(mockLastOption).toBe(first);
        });

        it("rebuilds the option when a viz setting changes", () => {
          const { rerender } = render(<Harness b={b} cfg="base" rows={b.rows} />);
          const first = mockLastOption;
          rerender(<Harness b={b} cfg="edited" rows={b.rows} />);
          expect(mockLastOption).not.toBe(first);
          b.expectEdited(built(mockLastOption));
        });

        it("rebuilds the option when the rows change", () => {
          const { rerender } = render(<Harness b={b} cfg="base" rows={b.rows} />);
          const first = mockLastOption;
          rerender(<Harness b={b} cfg="base" rows={b.changedRows} />);
          expect(mockLastOption).not.toBe(first);
          b.expectChangedRows(built(mockLastOption));
        });
      });
    });
  });

  /**
   * THE ARGUMENT ITSELF — a different question from the memo identity above, and from the
   * field-forwarding seam below. Does the measured size `EChartsRenderer` hands back actually REACH
   * the builder?
   *
   * NOTHING COVERED THIS ON ANY CHART until this block, on either side of it. Dropping the fourth
   * argument at a call site — `() => (_size: EChartsSize) => buildXOption(columns, rows, cfg)` —
   * left the entire suite green, on cartesian as well as on the two branches that had just gained
   * it, while the chart rendered with `interval: "auto"` and ECharts silently dropping the labels
   * that collided. That is the exact defect this PR exists to remove, invisible at the one seam
   * between the component that can measure and the builder that needs the number.
   *
   * Why neither neighbour catches it. The identity block above DOES call the option with a size,
   * but every assertion it makes is about content the size does not touch (categories, whisker
   * numbers, gauge scale), so an option ignoring its argument answers identically. The seam block
   * below reads a fixed 640x400 and asserts config fields, for the same reason. And
   * `echarts/__tests__/*XLabels.test.ts` call the builders DIRECTLY, passing the size themselves —
   * which is precisely what makes them blind to a caller that does not.
   *
   * ONE RENDER, TWO SIZES, on purpose. The captured option is a function and `EChartsRenderer`
   * calls it afresh on every resize, so calling it twice here is what that component does rather
   * than a test-only trick. The PAIR is what makes this an assertion about the size passed IN: a
   * builder that ignored its argument and measured against some constant of its own would satisfy
   * either width on its own.
   */
  describe("the measured size reaches the builder", () => {
    /** Both widths, and why they land either side of the decision, are worked out in
     *  `echarts/__tests__/boxWaterfallXLabels.test.ts`: with every label 0px wide under jsdom the
     *  axis hides iff `plotWidth < 6n`, so 46 categories need 276px and a 320px card estimates
     *  `320 − 8 − 16 − 26` = 270. At 1200px the same categories get 25px each and are drawn. */
    const CROWDED = 46;
    const NARROW = { width: 320, height: 260 };
    const WIDE = { width: 1200, height: 500 };
    const showAt = (o: unknown, size: { width: number; height: number }) =>
      (o as (s: { width: number; height: number }) => { xAxis: { axisLabel: { show?: boolean } } })(size)
        .xAxis.axisLabel.show;

    const SIZED: { what: string; vizType: VizType; columns: { name: string; type: string }[]; rows: unknown[][]; params: Partial<ChartParams> }[] = [
      {
        what: "CartesianChart",
        vizType: "bar",
        columns: [{ name: "region", type: "varchar" }, { name: "revenue", type: "double" }],
        rows: Array.from({ length: CROWDED }, (_, i) => [`Category ${i}`, i + 1]),
        params: { cartesian: { xAxis: "region", yMetrics: ["revenue"] } },
      },
      {
        what: "WaterfallChart",
        vizType: "waterfall",
        columns: [{ name: "step", type: "varchar" }, { name: "delta", type: "double" }],
        // ONE FEWER ROW: `showTotal` defaults on, so the builder appends a "Total" of its own and
        // the axis carries CROWDED categories from CROWDED - 1 rows.
        rows: Array.from({ length: CROWDED - 1 }, (_, i) => [`Category ${i}`, i + 1]),
        params: { waterfall: { xAxis: "step", metric: "delta" } },
      },
      {
        what: "BoxplotChart",
        vizType: "boxplot",
        columns: [{ name: "grp", type: "varchar" }, { name: "v", type: "double" }],
        rows: Array.from({ length: CROWDED }, (_, i) => [`Category ${i}`, i + 1]),
        params: { boxplot: { category: "grp", value: "v" } },
      },
    ];

    SIZED.forEach((s) => {
      it(`${s.what} hands the size it was given to its builder`, () => {
        render(
          <ChartRenderer vizType={s.vizType} params={params(s.params)} columns={s.columns} rows={s.rows} />,
        );
        // Narrow enough that the fit hides the axis — reachable ONLY through the size argument,
        // since without one the builder leaves `show` alone and the axis draws.
        expect(showAt(mockLastOption, NARROW)).toBe(false);
        // …and the same option function, at the same render, draws them when there is room. This is
        // the half that says the decision follows the size rather than being baked in.
        expect(showAt(mockLastOption, WIDE)).toBe(true);
      });
    });
  });

  /**
   * THE SAME SEAM, one field over: the x column's TEMPORAL UNIT reaching the builder.
   *
   * The block above exists because nothing tested that `ChartRenderer` passed the measured size
   * down, on any of three charts, and only a mutation found it. `xAxisUnit` is the same shape of
   * fact — a value only this component can look up (`params.spec.temporal_units`), handed to a
   * builder that cannot derive it — and it went missing on the waterfall branch for exactly as
   * long as nothing asked: `WaterfallBuildConfig` had no such field, so a month-bucketed waterfall
   * drew "2026-01-01" for a step covering January, and once the axis became all-or-nothing it drew
   * nothing at all on a narrow card.
   *
   * Read through the AXIS FORMATTER rather than by inspecting the config, because the formatter is
   * what a viewer sees: this fails both when the branch stops passing the unit and when the builder
   * stops using it. Not through the size, deliberately — naming a period needs no measurement, and
   * a test that needed both would be two claims wearing one assertion.
   *
   * Cartesian's branch has carried this line since the axis was first named, and is covered here
   * too — the pair is what says the seam is a rule rather than one branch that happens to be right.
   */
  describe("the x column's temporal unit reaches the builder", () => {
    const BUCKETED: { what: string; vizType: VizType; columns: { name: string; type: string }[]; params: Partial<ChartParams> }[] = [
      {
        what: "WaterfallChart",
        vizType: "waterfall",
        columns: [{ name: "order_date", type: "date" }, { name: "delta", type: "double" }],
        params: { waterfall: { xAxis: "order_date", metric: "delta" } },
      },
      {
        what: "CartesianChart",
        vizType: "bar",
        columns: [{ name: "order_date", type: "date" }, { name: "rev", type: "double" }],
        params: { cartesian: { xAxis: "order_date", yMetrics: ["rev"] } },
      },
    ];

    /** The x axis of a built option, whichever of the two shapes the builder returns it in. */
    const xLabelOf = (o: unknown, v: string) => {
      const built = (o as (s: { width: number; height: number }) => {
        xAxis: { axisLabel: { formatter?: (v: string) => string } }
          | { axisLabel: { formatter?: (v: string) => string } }[];
      })({ width: 640, height: 400 });
      const axis = Array.isArray(built.xAxis) ? built.xAxis[0] : built.xAxis;
      return axis.axisLabel.formatter?.(v);
    };

    BUCKETED.forEach((b) => {
      it(`${b.what} hands the bucketing unit to its builder`, () => {
        const spec = (temporal_units?: Record<string, string>): Partial<ChartParams> => ({
          ...b.params,
          spec: {
            metrics: [], dimensions: ["order_date"], columns: [], filters: [], orderby: [],
            row_limit: 1000, rollup_groups: [], ...(temporal_units ? { temporal_units } : {}),
          },
        });
        render(
          <ChartRenderer vizType={b.vizType} params={params(spec({ order_date: "month" }))}
            columns={b.columns} rows={[["2026-01-01", 10]]} />,
        );
        expect(xLabelOf(mockLastOption, "2026-01-01")).toBe("January 2026");

        // …and the NEGATIVE from the same seam: with no unit in the spec the same column, the same
        // viz and the same value stay raw. Without this half, a builder that named a period from
        // the column's TYPE — inventing a granularity the query never asked for — would pass.
        render(
          <ChartRenderer vizType={b.vizType} params={params(spec())}
            columns={b.columns} rows={[["2026-01-01", 10]]} />,
        );
        expect(xLabelOf(mockLastOption, "2026-01-01")).toBe("2026-01-01");
      });
    });
  });

  /**
   * THE SAME SEAM, for the five viz types that hand-listed their fields at this line long after
   * cartesian and pie stopped: gauge, funnel, waterfall, boxplot and sankey.
   *
   * The lists happened to match their config interfaces, so nothing was broken — but that is
   * exactly the state cartesian and pie were both in until a field was added to one side and not
   * the other, at which cost four pie settings (decimals, sliceNames, hiddenSlices, sliceOrder)
   * shipped implemented, panel-exposed and unreachable. These tests exist so the NEXT added field
   * cannot repeat it.
   *
   * They deliberately run through `ChartRenderer` rather than calling the builders, because the
   * builders were never the broken part: `pie.test.ts` calls `buildPieOption` directly and passed
   * throughout, since a direct call bypasses the one line that dropped the fields. The assertion
   * per viz covers EVERY field of its config plus the two the shell contributes, so dropping any
   * single one of them fails on its own:
   *   - `columnSettings` shows up as the `$` prefix (a bare value has none);
   *   - `metricTypes` shows up as the MISSING thousands separator — "varchar" sends the value down
   *     formatValue's string path, where the default "double" would have grouped it.
   */
  describe("-> the remaining option builders' seam", () => {
    /** A metric formatted through both shell settings at once: `$1234.5`, where `$` proves
     * columnSettings arrived and the absent comma proves metricTypes did. */
    const FORMATTED = "$1234.5";
    const settings = { m: { prefix: "$" } };
    const types = { m: "varchar" };

    type Built = {
      series: {
        min?: number; max?: number;
        axisLine?: { lineStyle: { color: [number, string][] } };
        detail?: { formatter: (v: number) => string };
        label?: { formatter: (p: { name: string; value: unknown }) => string };
        data?: unknown;
        links?: { source: string; target: string; value: number }[];
      }[];
      xAxis?: { data: string[] };
      yAxis?: { axisLabel: { formatter: (v: number) => string } };
      tooltip?: { formatter: (p: { dataType?: string; name?: string; value?: unknown }) => string };
    };

    /** The viz types this seam covers, spelled once so the set below and `optionOf` cannot disagree
     * about them — and so a typo in either is a compile error rather than a runtime shape error. */
    type SeamViz = "gauge" | "funnel" | "waterfall" | "boxplot" | "sankey";

    /** The viz types whose `option` prop is a FUNCTION of the measured container size rather than
     * an already-built object — read by CALLING it with a size, the same way `cartesianOption` and
     * `pieOption` above read theirs.
     *
     * LISTED, deliberately, rather than sniffed with `typeof`. A sniff would be self-healing
     * against the exact regression this guards: `buildGaugeOption` ignores its size argument today,
     * so a branch reverting to a plain option object produces a byte-identical option and every
     * content assertion below still passes. The waterfall, the box plot and the sankey DO read
     * theirs now — the first two only for the x-axis label decision (`interval`, `rotate`, `show`,
     * `grid.bottom`), the sankey only for its node-label gutter (`series[0].right`) — none of which
     * any assertion in this block reads either, so the same self-healing would apply to them.
     *
     * The identity block above also dies on such a branch — `built()` calls the captured option
     * with the cast unguarded, so it throws `o is not a function` — but that is a side effect of
     * how it reads the option rather than a guard, and it covers only the vizzes that have a memo
     * boundary. This list is the one place that states the shape ON PURPOSE, and the only cover for
     * a viz that gains a size-function option without gaining an identity test.
     * (Measured, both halves: pointing `GaugeChart` at a plain memoised object fails three tests —
     * this one, and the gauge's two content directions above.) */
    const SIZE_FUNCTION_VIZ = new Set<SeamViz>(["gauge", "sankey", "waterfall", "boxplot"]);

    /** Renders a viz and hands back the option that actually reached EChartsRenderer. */
    const optionOf = (vizType: SeamViz, p: Partial<ChartParams>, columns: { name: string; type: string }[], rows: unknown[][]): Built => {
      render(
        <ChartRenderer
          vizType={vizType}
          params={params({ columnSettings: settings, ...p })}
          columns={columns}
          rows={rows}
          metricTypes={types}
        />,
      );
      return SIZE_FUNCTION_VIZ.has(vizType)
        ? (mockLastOption as (s: { width: number; height: number }) => Built)({ width: 640, height: 400 })
        : (mockLastOption as Built);
    };

    it("forwards every GaugeConfig field, and both shell settings, to the built option", () => {
      // A leading decoy column, so reading the metric by NAME is what produces 1234.5 — dropping
      // `metric` leaves buildGaugeOption with no column at all and a value of 0.
      const o = optionOf(
        "gauge",
        { gauge: { metric: "m", segments: [{ min: 0, max: 1000, color: "#111111" }, { min: 1000, max: 5000, color: "#222222" }] } },
        [{ name: "decoy", type: "double" }, { name: "m", type: "double" }],
        [[999, 1234.5]],
      );
      expect(o.series[0].data).toEqual([{ value: 1234.5 }]);           // metric
      expect([o.series[0].min, o.series[0].max]).toEqual([0, 5000]);    // segments (scale)
      expect(o.series[0].axisLine!.lineStyle.color)                     // segments (zones)
        .toEqual([[0.2, "#111111"], [1, "#222222"]]);
      expect(o.series[0].detail!.formatter(1234.5)).toBe(FORMATTED);    // columnSettings + metricTypes
    });

    // The funnel left ECharts entirely (see FunnelChart.tsx), so this one reads the DOM instead of
    // an option — the seam it guards is the same: every config field, and both shell settings,
    // reaching the renderer.
    it("forwards every FunnelConfig field, and both shell settings, to the funnel", () => {
      render(
        <ChartRenderer
          vizType="funnel"
          params={params({
            columnSettings: settings,
            funnel: { dimension: "d", metric: "m", stepOrder: ["B", "A"], hiddenSteps: ["C"] },
          })}
          columns={[{ name: "d", type: "varchar" }, { name: "decoy", type: "double" }, { name: "m", type: "double" }]}
          rows={[["A", 999, 1234.5], ["B", 999, 10], ["C", 999, 7]]}
          metricTypes={types}
        />,
      );
      // dimension + metric + columnSettings + metricTypes, all at once
      expect(screen.getByText(FORMATTED)).toBeInTheDocument();
      // hiddenSteps
      expect(screen.queryByText("C")).toBeNull();
      // stepOrder — B before A, so B is the first step and the one that names the metric
      const shares = screen.getAllByText(/%$/).map((e) => e.textContent);
      expect(shares).toEqual(["12345.00 %"]);
    });

    it("forwards every WaterfallConfig field, and both shell settings, to the built option", () => {
      const o = optionOf(
        "waterfall",
        { waterfall: { xAxis: "x", metric: "m", showTotal: true } },
        [{ name: "x", type: "varchar" }, { name: "decoy", type: "double" }, { name: "m", type: "double" }],
        [["Q1", 999, 1000], ["Q2", 999, 234.5]],
      );
      // xAxis + metric produce the two steps; showTotal appends the third bar.
      expect(o.xAxis!.data).toEqual(["Q1", "Q2", "Total"]);
      expect(o.yAxis!.axisLabel.formatter(1234.5)).toBe(FORMATTED);
    });

    // Metabase's waterfall renders through its CartesianChart, so a step drills like a bar.
    // egret's branch passed NO click handler, so clicking a waterfall did nothing at all — a seam
    // omission no chart-level test can see, the same shape as the pie's in the studio preview.
    it("drills a waterfall step by its own category", () => {
      const onValueClick = vi.fn();
      mockClickPayload = { name: "Q2", seriesName: "m", value: 5, x: 7, y: 8 };
      render(
        <ChartRenderer
          vizType="waterfall"
          params={params({ waterfall: { xAxis: "x", metric: "m" } })}
          columns={[{ name: "x", type: "varchar" }, { name: "m", type: "double" }]}
          rows={[["Q1", 10], ["Q2", 5]]}
          onValueClick={onValueClick}
        />,
      );
      fireEvent.click(screen.getAllByTestId("echarts")[0]);
      expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "x", value: "Q2" }] }, 7, 8);
    });

    // The Total is a bar the CHART invented by summing the steps. No row holds it, so filtering
    // `= 'Total'` drills to nothing — or to a real category of that name, which is worse because it
    // looks like an answer.
    it("refuses to drill the Total bar", () => {
      const onValueClick = vi.fn();
      mockClickPayload = { name: "Total", seriesName: "m", value: 15, x: 7, y: 8 };
      render(
        <ChartRenderer
          vizType="waterfall"
          params={params({ waterfall: { xAxis: "x", metric: "m" } })}
          columns={[{ name: "x", type: "varchar" }, { name: "m", type: "double" }]}
          rows={[["Q1", 10], ["Q2", 5]]}
          onValueClick={onValueClick}
        />,
      );
      fireEvent.click(screen.getAllByTestId("echarts")[0]);
      expect(onValueClick).not.toHaveBeenCalled();
    });

    // Metabase's box plot drills; egret's branch passed no click handler at all. A `boxplot`
    // element reports no usable `name`, so the category has to come from its `dataIndex` — which
    // is why `EChartsPointClick` had to start carrying one.
    it("drills a box by its own category, from the datum index", () => {
      const onValueClick = vi.fn();
      mockClickPayload = { name: "", seriesName: "", value: [1, 2, 3, 4, 5], dataIndex: 1, x: 7, y: 8 };
      render(
        <ChartRenderer
          vizType="boxplot"
          params={params({ boxplot: { category: "c", value: "m" } })}
          columns={[{ name: "c", type: "varchar" }, { name: "m", type: "double" }]}
          rows={[["A", 1], ["A", 3], ["B", 5], ["B", 9]]}
          onValueClick={onValueClick}
        />,
      );
      fireEvent.click(screen.getAllByTestId("echarts")[0]);
      expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "c", value: "B" }] }, 7, 8);
    });

    // An outlier point carries `[categoryIndex, value]` instead of a datum index; it drills to the
    // same category the box it sits above does.
    it("drills an outlier point to the category it belongs to", () => {
      const onValueClick = vi.fn();
      mockClickPayload = { name: "", seriesName: "", value: 99, data: [0, 99], x: 1, y: 2 };
      render(
        <ChartRenderer
          vizType="boxplot"
          params={params({ boxplot: { category: "c", value: "m" } })}
          columns={[{ name: "c", type: "varchar" }, { name: "m", type: "double" }]}
          rows={[["A", 1], ["A", 3], ["B", 5], ["B", 9]]}
          onValueClick={onValueClick}
        />,
      );
      fireEvent.click(screen.getAllByTestId("echarts")[0]);
      expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "c", value: "A" }] }, 1, 2);
    });

    // Metabase's sankey drills from both kinds of element. An EDGE names both of its ends, so it
    // filters on both columns at once.
    it("drills a sankey edge on both of the columns it joins", () => {
      const onValueClick = vi.fn();
      mockClickPayload = { name: "A > B", dataType: "edge", data: { source: "A", target: "B", value: 3 }, x: 5, y: 6 };
      render(
        <ChartRenderer
          vizType="sankey"
          params={params({ sankey: { source: "s", target: "t", metric: "v" } })}
          columns={[{ name: "s", type: "varchar" }, { name: "t", type: "varchar" }, { name: "v", type: "double" }]}
          rows={[["A", "B", 3], ["B", "C", 2]]}
          onValueClick={onValueClick}
        />,
      );
      fireEvent.click(screen.getAllByTestId("echarts")[0]);
      expect(onValueClick).toHaveBeenCalledWith(
        { dims: [{ col: "s", value: "A" }, { col: "t", value: "B" }] }, 5, 6);
    });

    // A node that anything flows INTO is a value of the target column; one that only emits is a
    // value of the source column. The two columns can hold different vocabularies, so picking the
    // wrong one drills to nothing.
    it("drills a sankey node on the column its side of the flow belongs to", () => {
      const cols = [{ name: "s", type: "varchar" }, { name: "t", type: "varchar" }, { name: "v", type: "double" }];
      const rows = [["A", "B", 3], ["B", "C", 2]];
      const drillFor = (name: string) => {
        const onValueClick = vi.fn();
        mockClickPayload = { name, dataType: "node", x: 5, y: 6 };
        render(
          <ChartRenderer
            vizType="sankey"
            params={params({ sankey: { source: "s", target: "t", metric: "v" } })}
            columns={cols} rows={rows} onValueClick={onValueClick}
          />,
        );
        fireEvent.click(screen.getAllByTestId("echarts").slice(-1)[0]);
        return onValueClick.mock.calls[0]?.[0];
      };
      expect(drillFor("A")).toEqual({ dims: [{ col: "s", value: "A" }] });  // only emits
      expect(drillFor("C")).toEqual({ dims: [{ col: "t", value: "C" }] });  // only receives
      expect(drillFor("B")).toEqual({ dims: [{ col: "t", value: "B" }] });  // both — target wins
    });

    it("forwards every BoxplotConfig field, and both shell settings, to the built option", () => {
      const o = optionOf(
        "boxplot",
        { boxplot: { category: "c", value: "m" } },
        [{ name: "c", type: "varchar" }, { name: "decoy", type: "double" }, { name: "m", type: "double" }],
        [["A", 999, 1], ["A", 999, 3], ["B", 999, 5]],
      );
      expect(o.xAxis!.data).toEqual(["A", "B"]);            // category
      expect(o.series[0].data).toEqual([[1, 1.5, 2, 2.5, 3], [5, 5, 5, 5, 5]]); // value
      expect(o.yAxis!.axisLabel.formatter(1234.5)).toBe(FORMATTED);
    });

    it("forwards every SankeyConfig field, and both shell settings, to the built option", () => {
      const o = optionOf(
        "sankey",
        { sankey: { source: "s", target: "t", metric: "m" } },
        [
          { name: "s", type: "varchar" }, { name: "t", type: "varchar" },
          { name: "decoy", type: "double" }, { name: "m", type: "double" },
        ],
        [["A", "B", 999, 1234.5]],
      );
      expect(o.series[0].links).toEqual([{ source: "A", target: "B", value: 1234.5 }]); // source + target + metric
      expect(o.tooltip!.formatter({ dataType: "edge", name: "A > B", value: 1234.5 })).toBe(`A > B: ${FORMATTED}`);
    });
  });
});

describe("cartesian drill — the breakout series", () => {
  const COLS = [
    { name: "region", type: "varchar" },
    { name: "category", type: "varchar" },
    { name: "rev", type: "double" },
  ];
  const ROWS = [["EU", "Widgets", 10], ["EU", "Gadgets", 4], ["US", "Widgets", 7]];

  // `p.seriesName` is the LEGEND's text. Renaming a series therefore made its clicks filter by a
  // string no row holds, and the drill quietly returned nothing.
  it("filters by the series' raw value, not the label the legend shows", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="bar"
        params={params({ cartesian: { xAxis: "region", yMetrics: ["rev"], series: "category", seriesLabels: { Widgets: "Widgets (renamed)" } } })}
        columns={COLS}
        rows={ROWS}
        onValueClick={onValueClick}
      />,
    );
    // `seriesIndex: 1` because the bands are drawn in ascending order of their RAW value now
    // (`sortBands`), so Gadgets is series 0 and Widgets is series 1 — the rows arrive Widgets-first
    // and no longer decide. The index is the whole point of the assertion: the drill reads
    // `__raw` off the series AT THAT INDEX, so pointing it at the renamed band is what makes a
    // regression to `p.seriesName` fail here.
    mockClickPayload = { name: "EU", seriesName: "Widgets (renamed)", seriesIndex: 1, value: 10, x: 1, y: 2 };
    fireEvent.click(screen.getByTestId("echarts"));
    const { dims } = onValueClick.mock.calls[0][0];
    expect(dims).toContainEqual({ col: "category", value: "Widgets" });
  });

  it("attaches the breakout dimension's temporal unit so it drills to a period", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="bar"
        params={params({
          cartesian: { xAxis: "region", yMetrics: ["rev"], series: "order_date" },
          spec: {
            metrics: ["rev"], dimensions: ["region", "order_date"], columns: [], filters: [],
            orderby: [], row_limit: 1000, rollup_groups: [],
            temporal_units: { order_date: "month" },
          },
        })}
        columns={[{ name: "region", type: "varchar" }, { name: "order_date", type: "date" }, { name: "rev", type: "double" }]}
        rows={[["EU", "2026-01-01", 10]]}
        onValueClick={onValueClick}
      />,
    );
    mockClickPayload = { name: "EU", seriesName: "2026-01-01", seriesIndex: 0, value: 10, x: 1, y: 2 };
    fireEvent.click(screen.getByTestId("echarts"));
    const { dims } = onValueClick.mock.calls[0][0];
    expect(dims).toContainEqual({ col: "order_date", value: "2026-01-01", unit: "month" });
  });
});

describe("cartesian drill — the folded Other bar", () => {
  const COLS = [{ name: "region", type: "varchar" }, { name: "rev", type: "double" }];
  const ROWS = [["EU", 100], ["US", 80], ["APAC", 5], ["LATAM", 3]];

  // `maxCategories` sums the tail into a bar the chart invented. `= 'Other'` matches no row —
  // and when a real category of that name exists, foldTail merges into it, so the filter can
  // return a fraction of the bar and pass for the whole of it.
  it("refuses the bar the long-tail fold invented", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="bar"
        params={params({ cartesian: { xAxis: "region", yMetrics: ["rev"], maxCategories: 3 } })}
        columns={COLS} rows={ROWS} onValueClick={onValueClick}
      />,
    );
    mockClickPayload = { name: "Other", seriesName: "rev", seriesIndex: 0, value: 8, x: 1, y: 2 };
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).not.toHaveBeenCalled();

    // A real category still drills.
    mockClickPayload = { name: "EU", seriesName: "rev", seriesIndex: 0, value: 100, x: 1, y: 2 };
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "region", value: "EU" }] }, 1, 2);
  });

  // With no fold configured, a column whose value genuinely IS "Other" must keep drilling.
  it("still drills a real category named Other when nothing was folded", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="bar"
        params={params({ cartesian: { xAxis: "region", yMetrics: ["rev"] } })}
        columns={COLS} rows={[["Other", 12]]} onValueClick={onValueClick}
      />,
    );
    mockClickPayload = { name: "Other", seriesName: "rev", seriesIndex: 0, value: 12, x: 1, y: 2 };
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "region", value: "Other" }] }, 1, 2);
  });
});

/**
 * THE OTHER HALF OF HONOURING A SORT. `sortCategories` re-orders a nominal axis client-side
 * whatever the query asked for — PR #394's second layer, which exists so a chart saved with
 * `orderby: []` still draws in a stable order. A chart whose stored spec carries a NON-EMPTY
 * `orderby` is the inverse case: the engine has already put the rows in the order its author asked
 * for, and re-sorting them here would leave a sort control that appears to do nothing while every
 * unit test passes.
 *
 * `ChartRenderer` is where the two meet, because it is the only place that can see both the stored
 * spec and the build config.
 *
 * THE FIXTURES ARE THE POINT. Both arrival orders are the ones PR #394 measured on
 * `POST /charts/{id}/data` for `MB · Bar` — seven calls in ten returned one, three the other — and
 * NEITHER is alphabetical, so a fixture already in the target order could not detect this in either
 * direction.
 */
describe("a sort the query already applied is not applied again before drawing", () => {
  const COLS = [{ name: "category", type: "varchar" }, { name: "revenue", type: "double" }];
  const ARRIVAL_A = [["Widget", 40], ["Gadget", 30], ["Doohickey", 10], ["Gizmo", 20]];
  const ARRIVAL_B = [["Gizmo", 20], ["Widget", 40], ["Gadget", 30], ["Doohickey", 10]];
  const ALPHABETICAL = ["Doohickey", "Gadget", "Gizmo", "Widget"];

  const specWith = (orderby: { field: string; desc: boolean }[]) => ({
    metrics: ["revenue"], dimensions: ["category"], columns: [], filters: [],
    orderby, row_limit: 1000, rollup_groups: [],
  });

  const barOption = (orderby: { field: string; desc: boolean }[], rows: unknown[][], kind: VizType = "bar") => {
    render(
      <ChartRenderer
        vizType={kind}
        params={params({ cartesian: { xAxis: "category", yMetrics: ["revenue"] }, spec: specWith(orderby) })}
        columns={COLS}
        rows={rows}
      />,
    );
    return (mockLastOption as (s: { width: number; height: number }) => {
      xAxis: { data?: string[] }; yAxis: { data?: string[] }; series: { data: number[] }[];
    })({ width: 640, height: 400 });
  };

  it("draws a bar chart in the order the rows arrived when the spec asked for one", () => {
    for (const rows of [ARRIVAL_A, ARRIVAL_B]) {
      const o = barOption([{ field: "revenue", desc: true }, { field: "category", desc: false }], rows);
      expect(o.xAxis.data).toEqual(rows.map((r) => r[0]));
      // The BARS follow their categories, so a preserved axis beside re-sorted values — which would
      // relabel every bar — fails here rather than passing as "the right order".
      expect(o.series[0].data).toEqual(rows.map((r) => r[1]));
    }
  });

  // PR #394's behaviour, which must not regress: an already-saved chart carries `orderby: []`, its
  // arrival order is the engine's whim, and the axis is sorted.
  it("still sorts a bar chart whose stored spec asked for nothing", () => {
    for (const rows of [ARRIVAL_A, ARRIVAL_B]) {
      const o = barOption([], rows);
      expect(o.xAxis.data).toEqual(ALPHABETICAL);
      expect(o.series[0].data).toEqual([10, 30, 20, 40]);
    }
  });

  // The row chart draws its categories down the left, so its axis is the Y one — same rule, other
  // axis, and it is one of the three charts PR #394 measured the defect on.
  it("applies the same rule to a row chart's category axis", () => {
    expect(barOption([{ field: "revenue", desc: true }], ARRIVAL_A, "row").yAxis.data)
      .toEqual(["Widget", "Gadget", "Doohickey", "Gizmo"]);
    expect(barOption([], ARRIVAL_A, "row").yAxis.data).toEqual(ALPHABETICAL);
  });

  // The box plot reaches `sortCategories` by its own route (`options/boxplot.ts` groups raw rows),
  // which is why PR #394 had to fix it separately and why it needs wiring separately too.
  it("applies the same rule to a box plot", () => {
    const BOX_COLS = [{ name: "category", type: "varchar" }, { name: "price", type: "double" }];
    const BOX_ROWS = [
      ["Widget", 40], ["Widget", 44], ["Gadget", 30], ["Gadget", 34],
      ["Doohickey", 10], ["Doohickey", 14], ["Gizmo", 20], ["Gizmo", 24],
    ];
    const boxOption = (orderby: { field: string; desc: boolean }[]) => {
      render(
        <ChartRenderer
          vizType="boxplot"
          params={params({
            boxplot: { category: "category", value: "price" },
            spec: {
              metrics: [], dimensions: [], columns: ["category", "price"], filters: [],
              orderby, row_limit: 1000, rollup_groups: [],
            },
          })}
          columns={BOX_COLS}
          rows={BOX_ROWS}
        />,
      );
      return (mockLastOption as (s: { width: number; height: number }) => { xAxis: { data: string[] } })(
        { width: 640, height: 400 },
      ).xAxis.data;
    };
    expect(boxOption([{ field: "price", desc: true }])).toEqual(["Widget", "Gadget", "Doohickey", "Gizmo"]);
    expect(boxOption([])).toEqual(ALPHABETICAL);
  });

  /**
   * The waterfall reaches `sortCategories` by its own route too (`options/waterfall.ts` orders raw
   * rows, because its running total builds in that order), so it needs wiring separately — and it
   * IS offered the sort control: its descriptor passes `shared.orderby` through untouched, so
   * `honoursOrderby` answers yes for it.
   *
   * The Total is the chart's own appended bar, not a step, so it is trimmed off before comparing.
   */
  it("applies the same rule to a waterfall, whose running total builds in that order", () => {
    const wfOption = (orderby: { field: string; desc: boolean }[], rows: unknown[][]) => {
      render(
        <ChartRenderer
          vizType="waterfall"
          params={params({ waterfall: { xAxis: "category", metric: "revenue" }, spec: specWith(orderby) })}
          columns={COLS}
          rows={rows}
        />,
      );
      return (mockLastOption as (s: { width: number; height: number }) => {
        xAxis: { data: string[] }; series: { data: { value: number }[] }[];
      })({ width: 640, height: 400 });
    };
    for (const rows of [ARRIVAL_A, ARRIVAL_B]) {
      const authored = wfOption([{ field: "revenue", desc: true }], rows);
      expect(authored.xAxis.data.slice(0, -1)).toEqual(rows.map((r) => r[0]));
      expect(authored.series[1].data.slice(0, -1).map((d) => d.value)).toEqual(rows.map((r) => r[1]));

      const unsorted = wfOption([], rows);
      expect(unsorted.xAxis.data.slice(0, -1)).toEqual(ALPHABETICAL);
      // The deltas follow their categories, so the cumulative sum is the sorted one.
      expect(unsorted.series[1].data.slice(0, -1).map((d) => d.value)).toEqual([10, 30, 20, 40]);
    }
  });
});

/**
 * THE SAME QUESTION FOR THE BANDS, and a different answer to it — `preserveSeriesOrder`.
 *
 * The band order was arrival order, measured drawing `Doohickey / Gadget / Gizmo / Widget` on one
 * page load and `Gizmo / Widget / Gadget / Doohickey` on the next; `sortBands` sorts it. What this
 * describe pins is the WIRING, which is the half that cannot be seen from the builder: which stored
 * specs are allowed to switch that sort off.
 *
 * `preserveCategoryOrder`'s test — "the spec carries ANY sort" — is the WRONG test for the bands and
 * these fixtures are what say so. `ORDER BY revenue DESC, category ASC` is an ordinary spec, it is
 * non-empty, and it puts the bands in no order at all: the rows are grouped by revenue, so the bands
 * appear as their categories happen to introduce them. Only a spec whose FIRST clause is the
 * breakout column makes arrival order mean anything, because only then does every row of one band
 * precede every row of the next.
 *
 * THE FIXTURE IS DELIBERATELY REVERSE-ALPHABETICAL so that "sorted" and "as it arrived" are never
 * the same list, in either direction.
 */
describe("a breakout's band order, and the one sort that switches it off", () => {
  const COLS = [
    { name: "category", type: "varchar" },
    { name: "band", type: "varchar" },
    { name: "revenue", type: "double" },
  ];
  const ROWS = [
    ["Q1", "Widget", 40], ["Q1", "Gizmo", 30], ["Q1", "Gadget", 20], ["Q1", "Doohickey", 10],
  ];
  const ARRIVAL = ["Widget", "Gizmo", "Gadget", "Doohickey"];
  const SORTED = ["Doohickey", "Gadget", "Gizmo", "Widget"];

  const bandsFor = (orderby: { field: string; desc: boolean }[]) => {
    render(
      <ChartRenderer
        vizType="bar"
        params={params({
          cartesian: { xAxis: "category", yMetrics: ["revenue"], series: "band" },
          spec: {
            metrics: ["revenue"], dimensions: ["category", "band"], columns: [], filters: [],
            orderby, row_limit: 1000, rollup_groups: [],
          },
        })}
        columns={COLS}
        rows={ROWS}
      />,
    );
    return (mockLastOption as (s: { width: number; height: number }) => {
      series: { name: string }[];
    })({ width: 640, height: 400 }).series.map((s) => s.name);
  };

  it("sorts the bands of an already-saved chart, whose spec asked for nothing", () => {
    expect(bandsFor([])).toEqual(SORTED);
  });

  it("still sorts them when the spec sorts by the CATEGORY, which says nothing about the bands", () => {
    expect(bandsFor([{ field: "category", desc: false }, { field: "band", desc: false }])).toEqual(SORTED);
  });

  it("still sorts them when the breakout is only a tie-break", () => {
    expect(bandsFor([{ field: "revenue", desc: true }, { field: "band", desc: false }])).toEqual(SORTED);
  });

  it("leaves them as they arrived when the breakout column is the PRIMARY sort key", () => {
    expect(bandsFor([{ field: "band", desc: true }, { field: "category", desc: false }])).toEqual(ARRIVAL);
  });
});

/**
 * THE FIVE THAT DID NOTHING WHEN YOU CLICKED THEM — funnel (both modes), object, gauge, progress
 * and smartscalar.
 *
 * Every assertion below is a SEAM assertion: it renders `ChartRenderer` and asserts on the
 * `onValueClick` it is handed. That is deliberate and it is the whole reason this defect shipped
 * ten times. `FunnelChart.test.tsx`, `ObjectDetail.test.tsx`, `ProgressChart.test.tsx` and
 * `SmartScalarChart.test.tsx` between them run ~60 assertions over these five charts and not one
 * of them crosses this line, so all of them stayed green while clicking any of these five did
 * nothing at all. A builder-level or component-level test CANNOT see a missing handler on the
 * branch that renders the component.
 */
describe("funnel drill", () => {
  const COLS = [{ name: "stage", type: "varchar" }, { name: "cnt", type: "double" }];
  const ROWS = [["Visited", 100], ["Signed up", 40], ["Paid", 10]];
  const funnelParams = (funnel: Record<string, unknown>, spec?: Record<string, unknown>) =>
    params({ funnel, ...(spec ? { spec: spec as never } : {}) });

  it("drills a funnel step by its own dimension value", () => {
    const onValueClick = vi.fn();
    const { container } = render(
      <ChartRenderer
        vizType="funnel"
        params={funnelParams({ dimension: "stage", metric: "cnt" })}
        columns={COLS} rows={ROWS} onValueClick={onValueClick}
      />,
    );
    const steps = container.querySelectorAll("[data-funnel-step]");
    expect(steps).toHaveLength(3);
    fireEvent.click(steps[1], { clientX: 11, clientY: 22 });
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "stage", value: "Signed up" }] }, 11, 22);
  });

  /**
   * THREE STEPS, REORDERED, AND THE MIDDLE ONE IS THE ASSERTION. `funnel.stepOrder` is what a
   * reader drags in the settings panel, and it makes the DRAWN order differ from the ARRIVAL order.
   * With `["Paid", "Visited", "Signed up"]` the middle COLUMN holds "Visited" while the middle ROW
   * still holds "Signed up", so an implementation that indexed back into `rows` — or into the
   * unsorted step list — drills to the wrong step while looking entirely plausible.
   *
   * A TWO-STEP FIXTURE CANNOT SEE THIS: swapping two items and reading either one back gives the
   * same answer under both implementations.
   */
  it("drills the step drawn in that column, not the row that arrived in that position", () => {
    const onValueClick = vi.fn();
    const { container } = render(
      <ChartRenderer
        vizType="funnel"
        params={funnelParams({ dimension: "stage", metric: "cnt", stepOrder: ["Paid", "Visited", "Signed up"] })}
        columns={COLS} rows={ROWS} onValueClick={onValueClick}
      />,
    );
    const steps = container.querySelectorAll("[data-funnel-step]");
    fireEvent.click(steps[1], { clientX: 1, clientY: 2 });
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "stage", value: "Visited" }] }, 1, 2);
  });

  // The first step is an INFO column rather than a band, but it is still a row of the result with a
  // dimension value of its own. Metabase's is NOT clickable — `FunnelNormal.tsx:140` builds its
  // click infos from `funnelSteps.slice(1)` and hangs the handler on the band section, which the
  // first step has none of. Deliberate divergence; see the note in `FunnelChart`.
  it("drills the first step, which is drawn as an info column rather than a band", () => {
    const onValueClick = vi.fn();
    const { container } = render(
      <ChartRenderer
        vizType="funnel"
        params={funnelParams({ dimension: "stage", metric: "cnt" })}
        columns={COLS} rows={ROWS} onValueClick={onValueClick}
      />,
    );
    fireEvent.click(container.querySelectorAll("[data-funnel-step]")[0], { clientX: 3, clientY: 4 });
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "stage", value: "Visited" }] }, 3, 4);
  });

  // `funnel.type: "bar"` builds a REAL cartesian option out of the same steps, and it passed no
  // handler either — so the funnel was unclickable in both of its modes.
  it("drills a step in bar mode too", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="funnel"
        params={funnelParams({ dimension: "stage", metric: "cnt", type: "bar" })}
        columns={COLS} rows={ROWS} onValueClick={onValueClick}
      />,
    );
    mockClickPayload = { name: "Signed up", seriesName: "Signed up", value: 40, x: 7, y: 8 };
    fireEvent.click(screen.getByTestId("echarts"));
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "stage", value: "Signed up" }] }, 7, 8);
  });

  // A bucketed dimension carries its unit, so the drill filters the whole period rather than the
  // instant its label happens to name — the same half-open range every other chart sends.
  it("carries the dimension's temporal unit", () => {
    const onValueClick = vi.fn();
    const { container } = render(
      <ChartRenderer
        vizType="funnel"
        params={funnelParams({ dimension: "month", metric: "cnt" }, {
          metrics: ["cnt"], dimensions: ["month"], columns: [], filters: [], orderby: [],
          row_limit: 1000, rollup_groups: [], temporal_units: { month: "month" },
        })}
        columns={[{ name: "month", type: "date" }, { name: "cnt", type: "double" }]}
        rows={[["2026-01-01", 100], ["2026-02-01", 40]]}
        onValueClick={onValueClick}
      />,
    );
    fireEvent.click(container.querySelectorAll("[data-funnel-step]")[1], { clientX: 1, clientY: 2 });
    expect(onValueClick).toHaveBeenCalledWith(
      { dims: [{ col: "month", value: "2026-02-01", unit: "month" }] }, 1, 2);
  });

  // No handler from above means no click surface at all — a dashboard card in edit mode, where
  // `onValueClick` is deliberately withheld, must not sprout buttons.
  it("draws no click surface when the shell passes no handler", () => {
    const { container } = render(
      <ChartRenderer
        vizType="funnel"
        params={funnelParams({ dimension: "stage", metric: "cnt" })}
        columns={COLS} rows={ROWS}
      />,
    );
    expect(container.querySelectorAll("button")).toHaveLength(0);
  });
});

/**
 * OBJECT DETAIL — the one of the five whose drill is per-FIELD rather than per-chart.
 *
 * Measured against `metabase/frontend/src/metabase/visualizations/components/ObjectDetail/
 * ObjectDetailsTable.tsx:209-238` (NOT `visualizations/ObjectDetail/ObjectDetailBody.tsx`, which is
 * a pass-through): `DetailsTable` renders TWO cells per field and gives a `clicked` object to the
 * VALUE half only — `{ value: columnValue, column, settings, origin, data }`. The LABEL half gets
 * none, so `visualizationIsClickable` answers false there and clicking a field's name does nothing.
 * With `column` and `value` set and `dimensions` absent, the drill that fires is `quick-filter`,
 * i.e. `column = value`.
 */
describe("object detail drill", () => {
  const COLS = [
    { name: "id", type: "int" },
    { name: "amount", type: "double" },
    { name: "plan", type: "text" },
  ];
  const ROWS = [[1, 1234.5, "Basic"], [2, 7, "Premium"]];
  const objectParams = () => params();

  it("drills a field by its own column and value", () => {
    const onValueClick = vi.fn();
    const { container } = render(
      <ChartRenderer vizType="object" params={objectParams()} columns={COLS} rows={ROWS}
        onValueClick={onValueClick} />,
    );
    const values = container.querySelectorAll("[data-object-value]");
    expect(values).toHaveLength(3);
    fireEvent.click(values[2], { clientX: 9, clientY: 10 });
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "plan", value: "Basic" }] }, 9, 10);
  });

  /**
   * THE RAW VALUE, NOT THE ONE ON SCREEN. `amount` carries a column format, so the cell reads
   * "$1,234.50" while the row holds `1234.5`; a filter on the former matches nothing at all and
   * returns an empty drill that looks like a chart with no rows behind it. Seven bugs in this
   * codebase have come from keying on a display string.
   *
   * THREE FIELDS, FORMATTED ONE IN THE MIDDLE, on purpose: with the formatted field first or last
   * an implementation that read the DOM text of the wrong cell would still land on an unformatted
   * neighbour half the time and pass.
   */
  it("drills the raw value, not the formatted text the cell shows", () => {
    const onValueClick = vi.fn();
    const { container } = render(
      <ChartRenderer
        vizType="object"
        params={params({ columnSettings: { amount: { prefix: "$", decimals: 2 } } })}
        columns={COLS} rows={ROWS} onValueClick={onValueClick}
      />,
    );
    expect(screen.getByText("$1,234.50")).toBeInTheDocument();
    fireEvent.click(container.querySelectorAll("[data-object-value]")[1], { clientX: 1, clientY: 2 });
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "amount", value: 1234.5 }] }, 1, 2);
  });

  // The FIELD NAME is inert, as Metabase's is: its half of the row carries no click object, and a
  // drill needs a value as well as a column.
  it("does not drill the field name", () => {
    const onValueClick = vi.fn();
    const { container } = render(
      <ChartRenderer vizType="object" params={objectParams()} columns={COLS} rows={ROWS}
        onValueClick={onValueClick} />,
    );
    fireEvent.click(container.querySelectorAll("[data-object-name]")[0], { clientX: 1, clientY: 2 });
    expect(onValueClick).not.toHaveBeenCalled();
  });

  // A field with no value has nothing to filter by — `= NULL` matches no row in SQL, so the drill
  // would return an empty table and pass for an answer. The table's own cell drill skips null dims
  // for exactly this reason (`tableCellDrill`).
  it("refuses a field that has no value", () => {
    const onValueClick = vi.fn();
    const { container } = render(
      <ChartRenderer vizType="object" params={objectParams()} columns={COLS} rows={[[1, null, "Basic"]]}
        onValueClick={onValueClick} />,
    );
    fireEvent.click(container.querySelectorAll("[data-object-value]")[1], { clientX: 1, clientY: 2 });
    expect(onValueClick).not.toHaveBeenCalled();
    // …and its neighbours still drill, so this is a refusal and not a dead chart.
    fireEvent.click(container.querySelectorAll("[data-object-value]")[0], { clientX: 1, clientY: 2 });
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "id", value: 1 }] }, 1, 2);
  });

  // The view pages through records. A drill must filter by the record ON SCREEN, not by the first
  // one — the index is component state that never reaches ChartRenderer, so nothing above can
  // correct this if the component reads the wrong row.
  it("drills the record currently paged to", () => {
    const onValueClick = vi.fn();
    const { container } = render(
      <ChartRenderer vizType="object" params={objectParams()} columns={COLS} rows={ROWS}
        onValueClick={onValueClick} />,
    );
    fireEvent.click(screen.getByLabelText("next record"));
    fireEvent.click(container.querySelectorAll("[data-object-value]")[2], { clientX: 1, clientY: 2 });
    expect(onValueClick).toHaveBeenCalledWith({ dims: [{ col: "plan", value: "Premium" }] }, 1, 2);
  });
});

/**
 * THE THREE SINGLE-NUMBER CHARTS — gauge, progress, trend.
 *
 * What each click MEANS was settled by reading Metabase before any of this was written, because
 * two of the three have no dimension under the cursor and the wrong answer there is either a
 * filter on nothing or a new `DrillContext` shape smuggled in without review:
 *
 *  - **Gauge** (`GaugeArc.tsx:47-61`) builds `{ value: segment.min, column: cols[0], settings,
 *    event }` — NO `dimensions`. Downstream, `underlying_records.cljc:95-105` accepts it on the
 *    strength of the aggregation column alone and then iterates an EMPTY dimensions seq, so the
 *    drill adds no filter at all; `quick-filter`, `automatic-insights` and `column-filter` all
 *    refuse it (they need non-empty dimensions, or a nil value). **A gauge segment is not a range
 *    filter.** It is the same dimension-less "show me the records behind this number" the plain
 *    scalar already makes, which egret spells `{ dims: [] }` (`BigNumber`, wired at the `scalar`
 *    branch) and whose two consumers already handle: `DrillMenu` renders no "Filter by" entries and
 *    no separator, and `DrillRecordsDialog` titles itself "All records".
 *  - **Progress** (`Progress.tsx:72-77`) is the same object, and its handler is on the whole bar —
 *    there is no "clicked at 60% of the track" behaviour anywhere to copy.
 *  - **Trend is NOT one of the dimension-less ones, and the plan for this unit said it was.**
 *    `SmartScalar/compute.ts:311-325` ships `dimensions: [{ value: rows[latestRowIndex]
 *    [dimensionColIndex], column: cols[dimensionColIndex] }]` — a real dimension, holding the
 *    LATEST period. So a trend drills to a period like any grouped chart, and needs no new shape
 *    either. Its previous-period comparison, by contrast, is not a click target at all: nothing
 *    under `PreviousValueComparison/` carries an `onClick`.
 */
describe("gauge drill", () => {
  const COLS = [{ name: "revenue", type: "double" }];

  it("drills a gauge to the records behind the number, with no dimension to filter by", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="gauge" params={params({ gauge: { metric: "revenue" } })}
        columns={COLS} rows={[[42000]]} onValueClick={onValueClick}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Show records/ }));
    // `toStrictEqual` on the emitted context: `toHaveBeenCalledWith` and `toEqual` both skip
    // `undefined` properties, so `{ dims: [], unit: undefined }` would pass a looser check.
    expect(onValueClick).toHaveBeenCalledTimes(1);
    expect(onValueClick.mock.calls[0][0]).toStrictEqual({ dims: [] });
  });

  it("draws no click surface when the shell passes no handler", () => {
    render(
      <ChartRenderer vizType="gauge" params={params({ gauge: { metric: "revenue" } })}
        columns={COLS} rows={[[42000]]} />,
    );
    expect(screen.queryByRole("button", { name: /Show records/ })).toBeNull();
  });

  // No number, no records worth asking about — `BigNumber` gates its own click the same way
  // (`isClickable = onValueClick != null && raw != null`).
  it("draws no click surface when there is no value", () => {
    render(
      <ChartRenderer vizType="gauge" params={params({ gauge: { metric: "revenue" } })}
        columns={COLS} rows={[[null]]} onValueClick={vi.fn()} />,
    );
    expect(screen.queryByRole("button", { name: /Show records/ })).toBeNull();
  });
});

describe("progress drill", () => {
  const COLS = [{ name: "revenue", type: "double" }];

  it("drills a progress bar to the records behind the number", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer
        vizType="progress" params={params({ progress: { metric: "revenue", goal: 100 } })}
        columns={COLS} rows={[[42]]} onValueClick={onValueClick}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Show records/ }));
    expect(onValueClick).toHaveBeenCalledTimes(1);
    expect(onValueClick.mock.calls[0][0]).toStrictEqual({ dims: [] });
  });

  it("draws no click surface when the shell passes no handler", () => {
    render(
      <ChartRenderer vizType="progress" params={params({ progress: { metric: "revenue", goal: 100 } })}
        columns={COLS} rows={[[42]]} />,
    );
    expect(screen.queryByRole("button", { name: /Show records/ })).toBeNull();
  });
});

describe("smartscalar drill", () => {
  const COLS = [{ name: "month", type: "date" }, { name: "rev", type: "double" }];
  /** THREE ROWS, so "the latest" is neither "the first" nor "the only". */
  const ROWS = [["2026-01-01", 10], ["2026-02-01", 20], ["2026-03-01", 35]];
  const trendParams = (extra: Record<string, unknown> = {}) => params({
    smartscalar: { dimension: "month", metric: "rev", ...extra },
    spec: {
      metrics: ["rev"], dimensions: ["month"], columns: [], filters: [], orderby: [],
      row_limit: 1000, rollup_groups: [], temporal_units: { month: "month" },
    },
  });

  it("drills a trend to the LATEST period, with the dimension's temporal unit", () => {
    const onValueClick = vi.fn();
    render(<ChartRenderer vizType="smartscalar" params={trendParams()} columns={COLS} rows={ROWS}
      onValueClick={onValueClick} />);
    fireEvent.click(screen.getByRole("button", { name: /Show records/ }));
    expect(onValueClick.mock.calls[0][0])
      .toStrictEqual({ dims: [{ col: "month", value: "2026-03-01", unit: "month" }] });
    // …and the unit turns it into the whole month, not the first instant of it.
    expect(drillFilters(onValueClick.mock.calls[0][0])).toEqual([
      { col: "month", op: "ge", value: "2026-03-01" },
      { col: "month", op: "lt", value: "2026-04-01" },
    ]);
  });

  /**
   * THE LATEST ROW THE CHART DREW, not the last row it was handed. `SmartScalarChart` filters to
   * the rows whose metric is finite before taking the last two, so a trailing row with a null
   * metric is not the period on screen — the number above it belongs to the row before.
   */
  it("drills the row the number actually came from, past a trailing null", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer vizType="smartscalar" params={trendParams()} columns={COLS}
        rows={[...ROWS, ["2026-04-01", null]]} onValueClick={onValueClick} />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Show records/ }));
    expect(onValueClick.mock.calls[0][0])
      .toStrictEqual({ dims: [{ col: "month", value: "2026-03-01", unit: "month" }] });
  });

  /**
   * THE COMPARISON IS NOT A CLICK TARGET. Metabase wraps only its primary value
   * (`SmartScalar.tsx:125-134`); nothing in its `PreviousValueComparison/` directory carries an
   * `onClick`, so the previous period is never turned into a filter. Asserting there is exactly
   * ONE control is what makes this a real assertion — "the value drills" would pass just as well
   * with the comparison wired to the same period, which is the wrong answer wearing the right one's
   * clothes.
   */
  it("offers exactly one click target — the value, not the comparison", () => {
    render(<ChartRenderer vizType="smartscalar" params={trendParams()} columns={COLS} rows={ROWS}
      onValueClick={vi.fn()} />);
    expect(screen.getByText("▲", { exact: false })).toBeInTheDocument(); // the comparison IS drawn
    expect(screen.getAllByRole("button")).toHaveLength(1);
  });

  // Without a dimension there is no period to name, so the trend falls back to the same
  // nothing-dimensional drill the gauge and the scalar make rather than emitting a filter on a
  // column that is not there.
  it("falls back to the records-behind-the-number drill when no dimension is configured", () => {
    const onValueClick = vi.fn();
    render(
      <ChartRenderer vizType="smartscalar" params={params({ smartscalar: { metric: "rev" } })}
        columns={COLS} rows={ROWS} onValueClick={onValueClick} />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Show records/ }));
    expect(onValueClick.mock.calls[0][0]).toStrictEqual({ dims: [] });
  });

  it("draws no click surface when the shell passes no handler", () => {
    render(<ChartRenderer vizType="smartscalar" params={trendParams()} columns={COLS} rows={ROWS} />);
    expect(screen.queryByRole("button")).toBeNull();
  });

  /**
   * THE CARD'S GRID WIDTH REACHES THE TREND'S AUTO-SIZER. `SmartScalarChart` gained the scalar's
   * `findSize`/`maxFontSizeRem` sizer so its number stops overflowing a narrow card, and that sizer
   * reads `gridCols` for its ceiling — a card owning more of the grid earns a bigger number. The
   * prop existing on the component proves nothing if this branch never passes it, which is the
   * shape of defect this file's own "SPREADS its config" note is about, so the thread is pinned
   * from the SHELL rather than only from the component's own spec.
   *
   * `DashboardCardView` is what supplies `gridCols` in production (`card.size_x`); the studio
   * preview passes none, and the sizer's `NO_GRID_MAX_SIZE` covers that case.
   */
  it("passes the card's grid width down to the trend's auto-sizer", () => {
    Object.defineProperty(HTMLElement.prototype, "getBoundingClientRect", {
      configurable: true,
      value: () => ({ width: 600, height: 400, top: 0, left: 0, right: 600, bottom: 400, x: 0, y: 0, toJSON() {} }),
    });
    try {
      const { container, rerender } = render(
        <ChartRenderer vizType="smartscalar" params={trendParams()} columns={COLS} rows={ROWS} gridCols={24} />,
      );
      const size = () => container.querySelector<HTMLElement>(".tabular-nums")!.style.fontSize;
      // A full-width card reaches `MAX_SIZE_LARGE`; the same card off the grid reaches only
      // `NO_GRID_MAX_SIZE`. Two different answers, so a dropped prop cannot pass for a threaded one.
      expect(size()).toBe("7rem");
      rerender(<ChartRenderer vizType="smartscalar" params={trendParams()} columns={COLS} rows={ROWS} />);
      expect(size()).toBe("4rem");
    } finally {
      delete (HTMLElement.prototype as unknown as Record<string, unknown>).getBoundingClientRect;
    }
  });

describe("ChartRenderer box plot Row limit notice (KI-048)", () => {
  const cols = [{ name: "grp", type: "varchar" }, { name: "v", type: "double" }];
  const mk = (n: number) => Array.from({ length: n }, (_, i) => [`g${i % 3}`, i]);
  const withLimit = (row_limit: number) => {
    const p = params({ boxplot: { category: "grp", value: "v" } });
    return { ...p, spec: { ...p.spec, row_limit } } as ChartParams;
  };

  it("warns in plain words when the result is as long as the Row limit", () => {
    render(<ChartRenderer vizType="boxplot" params={withLimit(5000)} columns={cols} rows={mk(5000)} />);
    const notice = screen.getByRole("status");
    expect(notice.textContent).toMatch(/first 5,000 rows only/);
    expect(notice.textContent).toMatch(/Raise the Row limit or filter/);
    expect(screen.getByTestId("echarts")).toBeTruthy();
  });

  it("says nothing when the result is shorter than the Row limit", () => {
    render(<ChartRenderer vizType="boxplot" params={withLimit(5000)} columns={cols} rows={mk(4999)} />);
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.getByTestId("echarts")).toBeTruthy();
  });

  it("does not warn when the server aggregated the boxes, and shows dropped outliers instead", () => {
    const aggCols = [
      { name: "grp", type: "varchar" },
      { name: "__box_min", type: "double" }, { name: "__box_q1", type: "double" },
      { name: "__box_median", type: "double" }, { name: "__box_q3", type: "double" },
      { name: "__box_max", type: "double" }, { name: "__box_mean", type: "double" },
      { name: "__box_raw_min", type: "double" }, { name: "__box_raw_max", type: "double" },
      { name: "__box_outlier", type: "double" }, { name: "__box_outliers_dropped", type: "bigint" },
    ];
    const aggRows = [
      ["a", 1, 2, 3, 4, 5, 3, 1, 5, null, 0],
      ["b", 1, 2, 3, 4, 5, 3, 1, 5, null, 0],
    ];
    const { unmount } = render(<ChartRenderer vizType="boxplot" params={withLimit(2)} columns={aggCols} rows={aggRows} />);
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.getByTestId("echarts")).toBeTruthy();
    unmount();

    const capped = [aggRows[0].map((v, i) => (i === aggRows[0].length - 1 ? 3 : v))];
    render(<ChartRenderer vizType="boxplot" params={withLimit(2)} columns={aggCols} rows={capped} />);
    const notice = screen.getByRole("status");
    expect(notice.textContent).toMatch(/3 outliers not shown/);
    expect(notice.textContent).toMatch(/Raise the Row limit or filter/);
    expect(screen.getByTestId("echarts")).toBeTruthy();
  });

  it("does not warn other chart types", () => {
    render(<ChartRenderer vizType="waterfall" params={{ ...withLimit(3), waterfall: { xAxis: "grp", metric: "v" } } as ChartParams} columns={cols} rows={mk(3)} />);
    expect(screen.queryByText(/box plot/i)).toBeNull();
  });
});

});

describe("ChartRenderer — a chart over typed cells keeps the order of the rows", () => {
  const columns = [{ name: "Month", type: "varchar" }, { name: "sum:Total", type: "double" }];
  const rows = [["January", 1], ["February", 2], ["March", 3], ["April", 4]];
  const months = (vizType: VizType, settings: Record<string, unknown>, data: unknown[][] = rows, type = "varchar") => {
    mockLastOption = undefined;
    const params = { version: 2, spec: { dimensions: ["Month"], metrics: ["sum:Total"], columns: [], filters: [], orderby: [], row_limit: 100 }, settings: { "cartesian.xAxis": "Month", "cartesian.yMetrics": ["sum:Total"], "waterfall.xAxis": "Month", "waterfall.metric": "sum:Total", ...settings } };
    render(<ChartRenderer vizType={vizType} params={params as unknown as ChartParams} columns={[{ name: "Month", type }, columns[1]!]} rows={data} />);
    const made = mockLastOption as unknown;
    const option = typeof made === "function" ? (made as (size: { width: number; height: number }) => unknown)({ width: 600, height: 400 }) : made;
    const axis = (option as { xAxis: { data?: string[] } | { data?: string[] }[] }).xAxis;
    return (Array.isArray(axis) ? axis[0] : axis)?.data?.slice(0, 4);
  };

  it.each(["bar", "line", "waterfall"] as const)("%s", (vizType) => {
    expect(months(vizType, { "sheet.keep_row_order": true })).toEqual(["January", "February", "March", "April"]);
  });

  it.each(["bar", "waterfall"] as const)("%s: numbers stay where they are too", (vizType) => {
    const years = [[2026, 1], [2024, 2], [2025, 3]];
    expect(months(vizType, { "sheet.keep_row_order": true }, years, "double")?.slice(0, 3).map(String)).toEqual(["2026", "2024", "2025"]);
  });

  it("without the mark an unsorted chart is in name order, as before", () => {
    expect(months("bar", {})).toEqual(["April", "February", "January", "March"]);
  });
});
