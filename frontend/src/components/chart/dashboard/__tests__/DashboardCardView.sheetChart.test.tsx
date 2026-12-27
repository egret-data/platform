import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { ApiError } from "@/api/client";
import type { DashboardCard } from "@/api/dashboards";
import type { ChartRunResponse } from "@/api/generated/model";
import { DashboardCardView } from "../DashboardCardView";

const cardRun = vi.fn<(...a: unknown[]) => Promise<{ data: unknown; status: number }>>();
vi.mock("@/api/generated/dashboards/dashboards", () => ({
  dashboardsDbCardRun: (...a: unknown[]) => cardRun(...a),
}));
// The Explore chart paths must never run for a sheet tile; they throw if they do.
const savedChartData = vi.fn(() => { throw new Error("useDashboardCardData called for a sheet tile"); });
vi.mock("@/api/useSavedChartData", () => ({ useDashboardCardData: () => savedChartData() }));
vi.mock("@/api/useChartData", () => ({ useChartData: () => { throw new Error("useChartData called for a sheet tile"); } }));
const renderer = vi.fn();
vi.mock("@/components/chart/ChartRenderer", () => ({
  ChartRenderer: (p: { vizType: string; params: unknown; columns: unknown; rows: unknown }) => {
    renderer(p);
    return <div data-testid="chart" data-viz={p.vizType} />;
  },
}));

const sheetCard = (over: Partial<DashboardCard> = {}): DashboardCard => ({
  id: "k9", chart_id: null, card_type: "sheet_chart", grid_col: 0, grid_row: 0, size_x: 6, size_y: 4,
  options: { workbook_id: "wb1", tab_key: "t4" }, tab_id: null, ...over,
});
const info = {
  workbook_id: "wb1", workbook_name: "Sales plan", tab_name: "Revenue chart", viz_type: "bar",
  params: { version: 2, spec: { dimensions: ["region"], metrics: ["sum:amount"] }, settings: {} },
};
const ok = (over: Partial<Record<keyof ChartRunResponse, unknown>> = {}) => ({
  status: 200,
  data: { columns: [{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }], rows: [["EU", 5], ["US", 7]], sheet_chart: info, ...over },
});

function renderTile(card: DashboardCard = sheetCard(), extra: Record<string, unknown> = {}) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <MemoryRouter>
        <DashboardCardView ws="eng" dashboardId="d1" card={card} chart={undefined} {...extra} />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("sheet chart tile", () => {
  beforeEach(() => { cardRun.mockReset(); renderer.mockClear(); savedChartData.mockClear(); });

  it("shows a loading line while the card data runs", async () => {
    cardRun.mockReturnValue(new Promise(() => {}));
    renderTile();
    expect(await screen.findByText("Loading…")).toBeInTheDocument();
    expect(screen.queryByTestId("chart")).toBeNull();
  });

  it("draws ChartRenderer from sheet_chart viz_type and params with the run rows, not from a Chart object", async () => {
    cardRun.mockResolvedValue(ok());
    renderTile();
    const chart = await screen.findByTestId("chart");
    expect(chart.dataset.viz).toBe("bar");
    const props = renderer.mock.calls.at(-1)![0] as { params: unknown; rows: unknown; columns: unknown };
    expect(props.params).toMatchObject({ version: 2, spec: info.params.spec });
    expect(props.rows).toEqual([["EU", 5], ["US", 7]]);
    expect(props.columns).toEqual([{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }]);
    expect(savedChartData).not.toHaveBeenCalled();
  });

  it("draws a NULL category as a (blank) bar, as the sheet's own chart tab does (bug J)", async () => {
    cardRun.mockResolvedValue(ok({ rows: [["EU", 5], [null, "29475.88"]] }));
    renderTile();
    await screen.findByTestId("chart");
    expect((renderer.mock.calls.at(-1)![0] as { rows: unknown }).rows).toEqual([["EU", 5], ["(blank)", "29475.88"]]);
  });

  it("draws a viewer who cannot read the workbook (names null): neutral title, rows drawn, no Open in Sheets link, no blank label", async () => {
    cardRun.mockResolvedValue(ok({ sheet_chart: { ...info, workbook_name: null, tab_name: null } }));
    const { container } = renderTile();
    expect((await screen.findByTestId("chart")).dataset.viz).toBe("bar");
    expect((renderer.mock.calls.at(-1)![0] as { rows: unknown }).rows).toEqual([["EU", 5], ["US", 7]]);
    expect(screen.getByRole("heading", { name: "Chart from Sheets" })).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Open in Sheets" })).toBeNull();
    expect(screen.queryByText("Open in Sheets")).toBeNull();
    expect(container.querySelector("span.truncate")).toBeNull();
    expect(container.textContent).not.toMatch(/\s\/\s|·/);
  });

  it("labels metric columns by their meaning, not the raw id, and keeps the author's own title", async () => {
    const params = { ...info.params, settings: { column_settings: { "avg:unit_price": { column_title: "Price" } } } };
    cardRun.mockResolvedValue(ok({
      columns: [{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }, { name: "count:*", type: "bigint" }, { name: "avg:unit_price", type: "double" }],
      rows: [["EU", 5, 2, 1.5]],
      sheet_chart: { ...info, params },
    }));
    renderTile();
    await screen.findByTestId("chart");
    const p = renderer.mock.calls.at(-1)![0] as { params: { settings: { column_settings: Record<string, { column_title?: string }> } } };
    const cs = p.params.settings.column_settings;
    expect(cs["sum:amount"]?.column_title).toBe("Sum of amount");
    expect(cs["count:*"]?.column_title).toBe("Count of rows");
    expect(cs["avg:unit_price"]?.column_title).toBe("Price");
    expect(cs.region).toBeUndefined();
  });

  it("O3 viewer: real params and NO name keys at all draw the chart, titled Chart from Sheets, with no link and no 403 text", async () => {
    const { workbook_name: _w, tab_name: _t, ...bare } = info;
    cardRun.mockResolvedValue(ok({ sheet_chart: bare }));
    renderTile();
    expect((await screen.findByTestId("chart")).dataset.viz).toBe("bar");
    expect((renderer.mock.calls.at(-1)![0] as { params: unknown }).params).toMatchObject({ version: 2, spec: info.params.spec });
    expect(screen.getByRole("heading", { name: "Chart from Sheets" })).toBeInTheDocument();
    expect(screen.queryByText("Open in Sheets")).toBeNull();
    expect(screen.queryByText(/403|Forbidden/)).toBeNull();
  });

  it("titles the tile with the tab name and links the workbook name to Sheets", async () => {
    cardRun.mockResolvedValue(ok());
    renderTile();
    expect(await screen.findByText("Revenue chart")).toBeInTheDocument();
    expect(screen.getByText("Sales plan")).toBeInTheDocument();
    const link = screen.getByRole("link", { name: "Open in Sheets" });
    // To the chart, by the id its card has kept since before charts stood on sheets.
    expect(link).toHaveAttribute("href", "/explore/eng/sheets/wb1?object=t4");
  });

  it("a card without the chart's id still opens the workbook", async () => {
    cardRun.mockResolvedValue(ok());
    renderTile(sheetCard({ options: { workbook_id: "wb1" } }));
    expect(await screen.findByRole("link", { name: "Open in Sheets" })).toHaveAttribute("href", "/explore/eng/sheets/wb1");
  });

  it("keeps an author's title override", async () => {
    cardRun.mockResolvedValue(ok());
    renderTile(sheetCard({ options: { workbook_id: "wb1", tab_key: "t4", title: "EU revenue" } }));
    expect(await screen.findByText("EU revenue")).toBeInTheDocument();
    expect(screen.queryByText("Revenue chart")).toBeNull();
  });

  it("sends no dashboard filters or temporal overrides, even when the dashboard has some (O6)", async () => {
    cardRun.mockResolvedValue(ok());
    renderTile(sheetCard(), { paramFilters: [{ col: "region", op: "eq", value: "EU" }], paramTemporal: { created_at: "month" } });
    await screen.findByTestId("chart");
    expect(cardRun).toHaveBeenCalledWith("eng", "d1", "k9", { filters: [], temporal_units: {} }, expect.anything());
  });

  it("says in its menu that it is not linked to dashboard filters", async () => {
    cardRun.mockResolvedValue(ok());
    renderTile();
    await screen.findByTestId("chart");
    await userEvent.click(screen.getByRole("button", { name: "Card menu" }));
    expect(await screen.findByText("Not linked to dashboard filters")).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Open in Sheets" })).toBeInTheDocument();
  });

  it("410 sheet_chart_gone shows a fixed sentence, never the server's text (it names the workbook), and no chart", async () => {
    cardRun.mockRejectedValue(new ApiError(410, "This chart was removed from the workbook Sales plan", "sheet_chart_gone"));
    renderTile();
    expect(await screen.findByText("This chart's workbook or tab was deleted.")).toBeInTheDocument();
    expect(screen.queryByText(/Sales plan/)).toBeNull();
    expect(screen.queryByTestId("chart")).toBeNull();
    expect(screen.queryByText("Loading…")).toBeNull();
  });

  it("422 viz_too_heavy shows the fixed chart sentence, never the engine's text, and no chart", async () => {
    cardRun.mockRejectedValue(new ApiError(422, "Query exceeded per-node memory limit of 1GB [Allocated: 1.2GB]", "viz_too_heavy"));
    renderTile();
    expect(await screen.findByText("This chart needs more memory than the engine allows. Remove a count distinct or add a filter.")).toBeInTheDocument();
    expect(screen.queryByText(/per-node memory/)).toBeNull();
    expect(screen.queryByTestId("chart")).toBeNull();
    expect(screen.queryByText("Loading…")).toBeNull();
  });

  it("410 without a readable sentence says the same fixed sentence", async () => {
    cardRun.mockRejectedValue(new ApiError(410, "Gone", "sheet_chart_gone"));
    renderTile();
    expect(await screen.findByText("This chart's workbook or tab was deleted.")).toBeInTheDocument();
  });

  it("403 source_forbidden shows the Ask-for-access panel naming the source", async () => {
    cardRun.mockRejectedValue(new ApiError(403, "You do not have access to sales.orders. Ask for access", "source_forbidden", { object: "sales.orders" }));
    renderTile();
    expect(await screen.findByText("sales.orders")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Access requests" })).toHaveAttribute("href", "/explore/eng/settings/requests");
    expect(screen.queryByTestId("chart")).toBeNull();
  });

  it("403 on the workbook shows the access panel, not a raw error", async () => {
    cardRun.mockRejectedValue(new ApiError(403, "forbidden", "forbidden"));
    renderTile();
    expect(await screen.findByText(/You do not have access to the data behind this chart\./)).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Access requests" })).toBeInTheDocument();
    expect(screen.queryByText("forbidden")).toBeNull();
  });

  it("a 500 shows the plain server sentence, never the body", async () => {
    cardRun.mockRejectedValue(new ApiError(500, "panicked at src/run.rs:12", "internal"));
    renderTile();
    expect(await screen.findByText(/Something went wrong on the server/)).toBeInTheDocument();
    expect(screen.queryByText(/panicked/)).toBeNull();
  });

  it("a 200 without sheet_chart info says the chart cannot be drawn instead of a blank tile", async () => {
    cardRun.mockResolvedValue(ok({ sheet_chart: null }));
    renderTile();
    expect(await screen.findByText("This chart could not be drawn. Try again.")).toBeInTheDocument();
    expect(screen.queryByTestId("chart")).toBeNull();
  });

  it("an Explore chart card still uses the Explore path", () => {
    savedChartData.mockImplementationOnce(() => ({ columns: [], rows: [], isLoading: true, error: null }) as never);
    renderTile({ ...sheetCard(), card_type: "chart", chart_id: "c1", options: {} });
    expect(savedChartData).toHaveBeenCalled();
    expect(cardRun).not.toHaveBeenCalled();
  });
});
