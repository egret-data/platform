import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Routes, Route } from "react-router-dom";
import DashboardView from "../DashboardView";

/**
 * KI-389: when a chart's dataset is Blocked for the caller, `GET /charts` and `GET /charts/{id}`
 * return the chart with `params: {}` (redacted, no `spec`). A dashboard holding such a card must
 * still render, and the card's own data endpoint answers 403 — the card shows that error instead
 * of the dashboard crashing on `chart.params.spec`.
 */

const redactedChart = {
  id: "ch1", dataset_id: "ds1", name: "Sales", viz_type: "table", description: "",
  params: {}, created_by: null, updated_at: "", folder_id: null,
};

vi.mock("@/api/charts", async (orig) => ({
  ...(await orig<typeof import("@/api/charts")>()),
  useCharts: () => ({ data: [redactedChart] }),
  useChart: () => ({ data: undefined }),
}));

const dashboard = {
  id: "d1", name: "Redacted board", description: "", created_by: null, updated_at: "",
  parameters: [{ id: "pr", name: "Region", slug: "region", type: "category", operator: "is" }],
  tabs: [], width: "full",
  cards: [{
    id: "c1", chart_id: "ch1", card_type: "chart", grid_col: 0, grid_row: 0, size_x: 6, size_y: 4,
    options: { paramMappings: { pr: "region" } }, tab_id: null,
  }],
};

vi.mock("@/api/dashboards", async (orig) => {
  const m = await (orig as () => Promise<Record<string, unknown>>)();
  return {
    ...m,
    useDashboard: () => ({ data: dashboard, isLoading: false }),
    useDashboardMutations: () => ({
      update: { mutateAsync: vi.fn(), isPending: false },
      revert: { mutateAsync: vi.fn(), isPending: false },
      restore: { mutateAsync: vi.fn(), isPending: false },
      addBookmark: { mutateAsync: vi.fn(), isPending: false },
      removeBookmark: { mutateAsync: vi.fn(), isPending: false },
      setCertification: { mutateAsync: vi.fn(), isPending: false },
    }),
    useDashboardRevisions: () => ({ data: [], isLoading: false }),
    useDashboards: () => ({ data: [] }),
  };
});

vi.mock("@/api/datasets", async (orig) => ({
  ...(await orig<typeof import("@/api/datasets")>()),
  useDatasetsColumns: () => new Map(),
  useDatasetDetails: () => new Map(),
  useDataset: () => ({ data: undefined }),
}));
vi.mock("@/api/useColumnValues", () => ({
  useColumnValues: () => ({ values: [], isLoading: false, error: null }),
}));

const { cardData } = vi.hoisted(() => ({ cardData: vi.fn() }));
vi.mock("@/api/useSavedChartData", () => ({
  useDashboardCardData: (...a: unknown[]) => cardData(...(a as [])),
}));
vi.mock("@/api/useChartData", () => ({
  useChartData: () => ({ columns: [], rows: [], isLoading: false, error: null }),
}));
vi.mock("@/components/chart/ChartRenderer", () => ({
  ChartRenderer: ({ onValueClick }: { onValueClick?: (ctx: unknown, x: number, y: number) => void }) => (
    <button data-testid="chart" onClick={() => onValueClick?.({ dims: [{ col: "region", value: "EU" }] }, 1, 2)} />
  ),
}));

function renderView(path = "/explore/eng/dashboards/d1") {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={[path]}>
        <Routes><Route path="/explore/:workspace/dashboards/:id" element={<DashboardView />} /></Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  cardData.mockReset();
  cardData.mockReturnValue({ columns: [{ name: "rev", type: "double" }], rows: [[5]], isLoading: false, error: null });
});

describe("DashboardView with redacted chart params (KI-389)", () => {
  it("renders under a mapped filter and shows the card's forbidden error", () => {
    cardData.mockReturnValue({ columns: [], rows: [], isLoading: false, error: "Error: Forbidden" });
    const url = `/explore/eng/dashboards/d1?region=${encodeURIComponent(JSON.stringify(["EU"]))}`;
    expect(() => renderView(url)).not.toThrow();

    expect(screen.getByRole("heading", { name: "Redacted board" })).toBeInTheDocument();
    expect(screen.getByText("Sales")).toBeInTheDocument();
    expect(screen.getByText("Error: Forbidden")).toBeInTheDocument();
    expect(cardData).toHaveBeenCalledWith(
      "eng", "d1", "c1", 0, true,
      [{ col: "region", op: "in", value: ["EU"] }],
      {},
    );
  });

  it("opens the card settings panel without throwing", () => {
    renderView();
    fireEvent.click(screen.getByRole("button", { name: "Edit" }));
    fireEvent.click(screen.getAllByTestId("dashcard-body")[0]);

    expect(screen.getByText("Sales settings")).toBeInTheDocument();
    expect(screen.getByLabelText("show title")).toBeInTheDocument();
  });

  it("shows no mappable fields when a filter is selected", () => {
    renderView();
    fireEvent.click(screen.getByRole("button", { name: "Edit" }));
    fireEvent.click(screen.getByRole("button", { name: "Region" }));

    expect(screen.getByText("This card doesn't have any fields that can be mapped to this filter.")).toBeInTheDocument();
  });

  it("opens the visualization panel without throwing", async () => {
    renderView();
    fireEvent.click(screen.getByRole("button", { name: "Edit" }));
    fireEvent.click(screen.getByRole("button", { name: "card visualization" }));

    expect(await screen.findByRole("button", { name: "reset visualization" })).toBeInTheDocument();
  });

  it("opens the drill menu on a chart value click without throwing", () => {
    renderView();
    fireEvent.click(screen.getByTestId("chart"));

    expect(screen.getByTestId("drill-menu")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "See these records" })).toBeInTheDocument();
  });
});
