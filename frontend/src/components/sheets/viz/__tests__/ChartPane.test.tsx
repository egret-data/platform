import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { SheetColumnMeta, SheetTab, SheetViz, VizRunResponse } from "@/api/generated/model";
import { ChartPane } from "../ChartPane";
import { SHEET_CHART_TYPES, emptyVizParams } from "../vizTabs";

const h = vi.hoisted(() => ({
  open: vi.fn(),
  run: vi.fn(),
}));
vi.mock("@/api/generated/sheets/sheets", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/sheets/sheets")>()),
  sheetsOpenTab: (...args: unknown[]) => h.open(...args),
  sheetsRunViz: (...args: unknown[]) => h.run(...args),
}));
// The real renderer needs a canvas; the stub shows what it was handed.
vi.mock("@/components/chart/ChartRenderer", () => ({
  ChartRenderer: ({ vizType, rows, params }: { vizType: string; rows: unknown[][]; params: { settings?: { column_settings?: unknown } } }) => (
    <div data-testid="chart" data-rows={JSON.stringify(rows)} data-titles={JSON.stringify(params.settings?.column_settings ?? null)}>{`${vizType}:${rows.length}`}</div>
  ),
}));
// The real panel is Explore's; the stub lists the fields it was given and patches the config like a control does.
vi.mock("@/components/chart/StudioPanel", async (orig) => ({
  ...(await orig<typeof import("@/components/chart/StudioPanel")>()),
  StudioPanel: ({ columns, metrics, tab, onConfigChange }: { columns: { column_name: string }[]; metrics: { metric_name: string }[]; tab: string; onConfigChange: (p: object) => void }) =>
    tab !== "data" ? null : (
      <div data-testid="fields">
        <span data-testid="columns">{columns.map(c => c.column_name).join(",")}</span>
        <span data-testid="metrics">{metrics.map(m => m.metric_name).join(",")}</span>
        <button type="button" onClick={() => onConfigChange({ xAxis: "region", yMetrics: ["sum:revenue"] })}>stub: pick fields</button>
      </div>
    ),
}));

function col(over: Partial<SheetColumnMeta> & Pick<SheetColumnMeta, "id" | "type">): SheetColumnMeta {
  return { title: over.id, key: false, masked: false, calc: false, formula: null, error: null, ...over };
}
const COLUMNS = [col({ id: "region", title: "Region", type: "s" }), col({ id: "revenue", title: "Revenue", type: "n" }), col({ id: "day", type: "d" })];
const cells = (rows: unknown[][]) => rows as unknown as VizRunResponse["rows"];
const RESULT: VizRunResponse = {
  columns: [{ name: "region", type: "varchar" }, { name: "sum:revenue", type: "double" }],
  rows: cells([["EMEA", "10"], ["APAC", "7"]]),
  truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-23T00:00:00Z",
};

const data: SheetTab = { key: "t1", name: "Sales", kind: "data" } as SheetTab;
const sheet: SheetTab = { key: "s1", name: "Plan", kind: "sheet" };
const pivot: SheetTab = {
  key: "p1", name: "Revenue by region", kind: "pivot",
  viz: { source: { tab: "t1" }, viz_type: "pivot_table", filters: [],
    params: { version: 2, spec: {}, settings: { "pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": ["sum:revenue"] } } },
} as SheetTab;
function chart(over: Partial<SheetViz> = {}): SheetTab {
  return { key: "c1", name: "Revenue chart", kind: "chart", viz: { source: { tab: "t1" }, viz_type: "bar", params: emptyVizParams("bar"), filters: [], ...over } } as SheetTab;
}

function setup(tab: SheetTab, over: { tabs?: SheetTab[]; writable?: boolean; persisted?: boolean } = {}) {
  const onChange = vi.fn();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const tabs = over.tabs ?? [data, pivot, sheet, tab];
  const ui = (t: SheetTab) => (
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/explore/acme/sheets/wb1"]}>
        <Routes>
          <Route path="/explore/:workspace/sheets/:id" element={<ChartPane workbookId="wb1" tab={t} tabs={tabs.map(x => (x.key === t.key ? t : x))} writable={over.writable ?? true} onChange={onChange} persisted={over.persisted} />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>
  );
  const view = render(ui(tab));
  return { onChange, u: userEvent.setup(), rerender: (t: SheetTab) => view.rerender(ui(t)) };
}

beforeEach(() => {
  h.open.mockReset();
  h.run.mockReset();
  h.open.mockImplementation(async () => ({ status: 200, data: { kind: "data", session: "sess-1", columns: COLUMNS, data_as_of: "2026-12-23T00:00:00Z", pinned: true } }));
  h.run.mockImplementation(async () => ({ status: 200, data: RESULT }));
});

describe("ChartPane", () => {
  it("opens the source data tab and draws the run result with Explore's renderer", async () => {
    setup(chart());
    expect(await screen.findByTestId("chart")).toHaveTextContent("bar:2");
    expect(h.open).toHaveBeenCalledWith("acme", "wb1", "t1", expect.anything());
    const [ws, id, tabKey, body] = h.run.mock.calls[0]!;
    expect([ws, id, tabKey]).toEqual(["acme", "wb1", "c1"]);
    expect(body).toMatchObject({ session: "sess-1", draft: { source: { tab: "t1" }, viz_type: "bar" } });
  });

  it("hands the renderer a NULL category as (blank), so its bar is drawn (bug J)", async () => {
    h.run.mockResolvedValue({ status: 200, data: { ...RESULT, rows: cells([["EMEA", "10"], [null, "29475.88"]]) } });
    setup(chart({ params: { version: 2, spec: { dimensions: ["region"], metrics: ["sum:revenue"] }, settings: {} } as unknown as SheetViz["params"] }));
    const drawn = await screen.findByTestId("chart");
    expect(JSON.parse(drawn.dataset.rows!)).toEqual([["EMEA", "10"], ["(blank)", "29475.88"]]);
  });

  it("says it is waiting for the save, not a blank pane, while the tab is not saved (a failed autosave, QA S4)", async () => {
    setup(chart({ params: { version: 2, spec: { dimensions: ["region"], metrics: ["sum:revenue"] }, settings: {} } as unknown as SheetViz["params"] }), { persisted: false });
    expect(await screen.findByText("Waiting for the workbook to save…")).toBeInTheDocument();
    expect(h.run).not.toHaveBeenCalled();
  });

  it("labels the metric on the axis and legend like the picker does, not by its raw id", async () => {
    setup(chart());
    const el = await screen.findByTestId("chart");
    const titles = JSON.parse(el.getAttribute("data-titles")!) as Record<string, { column_title?: string }>;
    expect(titles["sum:revenue"]?.column_title).toBe("Sum of Revenue");
  });

  it("keeps a title the author already set on the chart over the derived label", async () => {
    const own = { version: 2, spec: {}, settings: { column_settings: { "sum:revenue": { column_title: "Money" } } } };
    setup(chart({ params: own as unknown as SheetViz["params"] }));
    const el = await screen.findByTestId("chart");
    const titles = JSON.parse(el.getAttribute("data-titles")!) as Record<string, { column_title?: string }>;
    expect(titles["sum:revenue"]?.column_title).toBe("Money");
  });

  it("stacks the editor above the chart below 769 px and sits beside it above", async () => {
    setup(chart());
    await screen.findByTestId("chart");
    const pane = screen.getByTestId("chart-pane");
    expect(pane.className).toContain("flex-col");
    expect(pane.className).toContain("min-[769px]:flex-row");
    expect(screen.getByRole("complementary", { name: "Chart editor" }).className).toContain("min-[769px]:w-72");
  });

  it("offers Save to dashboard on a drawable chart, also to a viewer, and not when its source is gone", async () => {
    const view = setup(chart(), { writable: false });
    await screen.findByTestId("chart");
    expect(screen.getByRole("button", { name: "Save to dashboard" })).toBeInTheDocument();
    view.rerender(chart({ source: { tab: "gone" } }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The data tab this chart uses was deleted.");
    expect(screen.queryByRole("button", { name: "Save to dashboard" })).toBeNull();
  });

  it("the chart type gallery offers exactly the spec §6.1 types", async () => {
    const { u, onChange } = setup(chart());
    await u.click(screen.getByRole("button", { name: /Chart type/ }));
    const list = await screen.findByRole("listbox", { name: "Chart type" });
    expect(within(list).getAllByRole("option")).toHaveLength(SHEET_CHART_TYPES.length);
    expect(within(list).queryByText("Map")).toBeNull();
    expect(within(list).queryByText("Pivot Table")).toBeNull();
    expect(within(list).queryByText("Table")).toBeNull();
    await u.click(within(list).getByText("Line"));
    expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ viz_type: "line" }));
  });

  it("gives the editor every field of a data tab, and writes the editor's change as v2 params with no spec filters", async () => {
    const { u, onChange } = setup(chart());
    expect(await screen.findByTestId("columns")).toHaveTextContent("region,revenue,day");
    expect(screen.getByTestId("metrics")).toHaveTextContent("avg:revenue");
    await u.click(screen.getByRole("button", { name: "stub: pick fields" }));
    const viz = onChange.mock.calls.at(-1)![0] as SheetViz;
    const params = viz.params as { version: number; spec: { dimensions: string[]; metrics: string[]; filters: unknown[] } };
    expect(params.version).toBe(2);
    expect(params.spec.dimensions).toContain("region");
    expect(params.spec.metrics).toEqual(["sum:revenue"]);
    expect(params.spec.filters).toEqual([]);
  });

  it("on a pivot offers only the pivot's fields and opens the pivot's data tab", async () => {
    setup(chart({ source: { pivot: "p1" } }));
    expect(await screen.findByTestId("columns")).toHaveTextContent(/^region$/);
    expect(screen.getByTestId("metrics")).toHaveTextContent(/^sum:revenue$/);
    expect(h.open).toHaveBeenCalledWith("acme", "wb1", "t1", expect.anything());
  });

  it("says that the cells of a range were deleted and runs nothing, until another range is typed", async () => {
    const range = { r0: 0, c0: 0, r1: 4, c1: 1 };
    const { u, onChange } = setup(chart({ source: { range: { tab: "s1", range, headers: false, gone: true } } }));
    expect(await screen.findByText("The cells this chart uses were deleted. Pick another source.")).toBeInTheDocument();
    expect(h.run).not.toHaveBeenCalled();
    // The old address is empty, so typing it again is a new choice.
    const field = screen.getByLabelText("Range");
    expect(field).toHaveValue("");
    await u.type(field, "A1:B5{Enter}");
    expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ source: { range: { tab: "s1", range, headers: false } } }));
  });

  it("on a range offers the headers the first run returned", async () => {
    h.open.mockImplementation(async () => ({ status: 200, data: { kind: "sheet", session: "sheet-sess", columns: [], data_as_of: "2026-12-23T00:00:00Z", pinned: false } }));
    h.run.mockImplementation(async () => ({ status: 200, data: { ...RESULT, columns: [{ name: "Month", type: "varchar" }, { name: "Units", type: "double" }], rows: cells([]) } }));
    setup(chart({ source: { range: { tab: "s1", range: { r0: 0, c0: 0, r1: 4, c1: 1 }, headers: true } } }));
    await waitFor(() => expect(screen.getByTestId("columns")).toHaveTextContent("Month,Units"));
    expect(screen.getByTestId("metrics")).toHaveTextContent("sum:Units");
    expect(h.open).toHaveBeenCalledWith("acme", "wb1", "s1", expect.anything());
    expect(h.run.mock.calls[0]![3]).toMatchObject({ session: "sheet-sess" });
  });

  it("a field gone from the pivot shows the banner naming it, and Fix takes it out", async () => {
    h.run.mockImplementation(async () => {
      throw new ApiError(400, "This pivot uses Region, which is no longer in Sales.", "viz_field_missing", { code: "viz_field_missing", fields: ["region"] });
    });
    const params = { version: 2, spec: { metrics: ["sum:revenue"], dimensions: ["region"], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [] }, settings: { "graph.dimensions": ["region"], "graph.metrics": ["sum:revenue"] } };
    const { u, onChange } = setup(chart({ source: { pivot: "p1" }, params }));
    const banner = await screen.findByRole("alert");
    expect(banner).toHaveTextContent("This chart uses Region, which is no longer in Revenue by region.");
    await u.click(within(banner).getByRole("button", { name: "Fix" }));
    const fixed = onChange.mock.calls.at(-1)![0] as SheetViz;
    expect((fixed.params as typeof params).spec.dimensions).toEqual([]);
    expect((fixed.params as typeof params).settings["graph.dimensions"]).toEqual([]);
    expect(fixed.source).toEqual({ pivot: "p1" });
  });

  it("a source tab that was deleted says so, runs nothing, and the picker sets a new source with fresh params", async () => {
    const { u, onChange } = setup(chart({ source: { tab: "gone" } }), { tabs: [data, chart({ source: { tab: "gone" } })] });
    expect(await screen.findByRole("alert")).toHaveTextContent("The data tab this chart uses was deleted. Pick another source.");
    expect(h.open).not.toHaveBeenCalled();
    expect(h.run).not.toHaveBeenCalled();
    await u.click(screen.getByRole("combobox", { name: "Chart source" }));
    await u.click(await screen.findByRole("option", { name: "Sales" }));
    expect(onChange).toHaveBeenCalledWith({ source: { tab: "t1" }, viz_type: "bar", params: emptyVizParams("bar"), filters: [] });
  });

  it("a chart type Sheets does not offer says so and runs nothing", async () => {
    setup(chart({ viz_type: "map" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("This chart type is not available in Sheets. Pick another chart type.");
    expect(h.run).not.toHaveBeenCalled();
  });

  it("an aggregate the field type cannot take shows the server's sentence", async () => {
    h.run.mockImplementation(async () => {
      throw new ApiError(400, "Sum works on numbers; Region is text. Use Count or Count distinct.", "viz_aggregate_not_allowed", { code: "viz_aggregate_not_allowed" });
    });
    setup(chart());
    expect(await screen.findByText("Sum works on numbers; Region is text. Use Count or Count distinct.")).toBeInTheDocument();
  });

  it("shows the server's warnings above the chart, masked included", async () => {
    h.run.mockImplementation(async () => ({ status: 200, data: { ...RESULT, truncated: true, masked_fields: ["region"], warnings: [
      { code: "too_many_rows", message: "Only the first 10,000 rows are shown.", field: null, count: 10000 },
      { code: "masked", message: "Some values are masked for you", field: "region", count: null },
    ] } }));
    setup(chart());
    const bar = await screen.findByRole("status", { name: "Chart warnings" });
    expect(bar).toHaveTextContent("Only the first 10,000 rows are shown.");
    expect(bar).toHaveTextContent("Some values are masked for you");
  });

  it("says a busy engine and a refused source in plain words", async () => {
    h.run.mockImplementationOnce(async () => {
      throw new ApiError(429, "Too Many Requests", "too_many_runs", { code: "too_many_runs" });
    });
    setup(chart());
    expect(await screen.findByText("Too many charts are calculating at once. Try again in a moment.")).toBeInTheDocument();
    expect(screen.queryByText(/pivot/i)).not.toBeInTheDocument();
  });

  it("an error with no readable sentence says the chart fallback, never the pivot one", async () => {
    h.run.mockImplementationOnce(async () => {
      throw new ApiError(400, "", "something_new", {});
    });
    setup(chart());
    expect(await screen.findByText("This chart could not be calculated. Try again in a moment.")).toBeInTheDocument();
    expect(screen.queryByText(/pivot/i)).not.toBeInTheDocument();
  });

  it("422 viz_too_heavy says the fixed chart sentence, never the pivot one or the engine's text", async () => {
    h.run.mockImplementationOnce(async () => {
      throw new ApiError(422, "Query exceeded per-node memory limit of 1GB [Allocated: 1.2GB]", "viz_too_heavy", { code: "viz_too_heavy" });
    });
    setup(chart());
    expect(
      await screen.findByText("This chart needs more memory than the engine allows. Remove a count distinct or add a filter."),
    ).toBeInTheDocument();
    expect(screen.queryByText(/This pivot/)).not.toBeInTheDocument();
    expect(screen.queryByText(/per-node memory|Allocated/)).not.toBeInTheDocument();
    expect(screen.queryByTestId("chart")).not.toBeInTheDocument();
  });

  it("503 viz_timeout says the fixed chart sentence, never the pivot one or the engine's text", async () => {
    h.run.mockImplementationOnce(async () => {
      throw new ApiError(503, "Query exceeded the maximum execution time of 60.00s at io.trino.Foo(Foo.java:12)", "viz_timeout", { code: "viz_timeout" });
    });
    setup(chart());
    expect(await screen.findByText("This chart took more than 60 seconds. Add a filter or remove a field.")).toBeInTheDocument();
    expect(screen.queryByText(/This pivot/)).not.toBeInTheDocument();
    expect(screen.queryByText(/io\.trino|execution time/)).not.toBeInTheDocument();
  });

  it("a source the viewer may not read says so instead of drawing", async () => {
    h.open.mockImplementation(async () => {
      throw new ApiError(403, "You do not have access to sales.orders.", "source_forbidden", { code: "source_forbidden", object: "sales.orders" });
    });
    setup(chart());
    expect(await screen.findByText(/You do not have access to/)).toBeInTheDocument();
    expect(screen.getByText("sales.orders")).toBeInTheDocument();
    expect(h.run).not.toHaveBeenCalled();
  });

  it("keeps the old chart, dimmed, while an edit re-runs", async () => {
    const { rerender } = setup(chart());
    expect(await screen.findByTestId("chart")).toHaveTextContent("bar:2");
    let release!: (v: unknown) => void;
    h.run.mockImplementation(() => new Promise(r => { release = r; }));
    rerender(chart({ params: { ...emptyVizParams("bar"), settings: { "graph.x_axis.title_text": "x" } } }));
    await waitFor(() => expect(screen.getByTestId("chart-preview")).toHaveAttribute("data-running", "true"));
    expect(screen.getByTestId("chart")).toHaveTextContent("bar:2");
    release({ status: 200, data: { ...RESULT, rows: cells([["EMEA", "1"]]) } });
    await waitFor(() => expect(screen.getByTestId("chart")).toHaveTextContent("bar:1"));
    expect(screen.getByTestId("chart-preview")).toHaveAttribute("data-running", "false");
  });

  it("a viewer sees the chart without the editor or Fix", async () => {
    setup(chart(), { writable: false });
    expect(await screen.findByTestId("chart")).toBeInTheDocument();
    expect(screen.queryByTestId("fields")).toBeNull();
    expect(screen.queryByRole("button", { name: /Chart type/ })).toBeNull();
  });
});
