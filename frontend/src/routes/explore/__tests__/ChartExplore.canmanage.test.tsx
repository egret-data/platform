import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen } from "@testing-library/react";
import { MemoryRouter, Routes, Route } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import type { QuerySpec } from "@/api/charts";
import ChartExplore from "../ChartExplore";

const perms = vi.hoisted(() => ({ list: undefined as string[] | undefined }));
vi.mock("@/api/hooks", () => ({
  useMyWorkspaces: () => ({
    data: [{
      id: "w1", slug: "eng", name: "Eng", features: ["charts", "datasets"],
      ...(perms.list ? { permissions: perms.list } : {}),
    }],
  }),
}));

const CHART = {
  id: "c-bar", dataset_id: "d1", name: "Bar v2", description: "A saved bar chart", viz_type: "bar",
  params: {
    version: 2,
    spec: {
      metrics: ["total_revenue"], dimensions: ["region"], columns: [], filters: [], orderby: [],
      row_limit: 1000, rollup_groups: [],
    },
    settings: { "cartesian.xAxis": "region", "cartesian.yMetrics": ["total_revenue"] },
  },
  created_by: null, updated_at: "2026-07-01T00:00:00Z", folder_id: null,
};

vi.mock("@/api/charts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/charts")>()),
  useChart: (_ws: string, id: string | null) => ({ data: id ? CHART : null, isLoading: false }),
  useChartMutations: () => ({
    create: { mutateAsync: vi.fn(), isPending: false },
    update: { mutateAsync: vi.fn(), isPending: false },
  }),
  useBuildChartData: () => ({ data: undefined, isLoading: false, error: null }),
}));
vi.mock("@/api/useSpecData", () => ({
  useSpecData: (_ws: string, _ds: string | null, _spec: QuerySpec | null) => ({
    columns: [{ name: "region", type: "varchar" }, { name: "total_revenue", type: "double" }],
    rows: [["North", 12]],
    isLoading: false, error: null, hasResult: true,
  }),
}));
vi.mock("@/api/datasets", () => ({
  useDatasets: () => ({ data: [{ id: "d1", name: "Demo Sales" }], isLoading: false }),
  useDataset: () => ({
    data: {
      id: "d1", name: "Demo Sales",
      columns: [
        { column_name: "region", data_type: "varchar", is_temporal: false, groupby: true, semantic_type: "category" },
        { column_name: "total_revenue", data_type: "double", is_temporal: false },
      ],
      metrics: [{ metric_name: "total_revenue", data_type: "double" }],
    },
    isLoading: false,
  }),
}));

const VIEWER = ["dataset:read", "chart:read"];
const EDITOR = ["dataset:read", "chart:read", "chart:manage", "dataset:manage", "query:run"];

beforeEach(() => {
  vi.clearAllMocks();
  perms.list = VIEWER;
});

function renderSaved() {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <TooltipProvider>
        <MemoryRouter initialEntries={["/explore/eng/charts/c-bar"]}>
          <Routes><Route path="/explore/:workspace/charts/:id" element={<ChartExplore />} /></Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

function renderNew() {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <TooltipProvider>
        <MemoryRouter initialEntries={["/explore/eng/charts/new?type=bar"]}>
          <Routes>
            <Route path="/explore/:workspace/charts/new" element={<ChartExplore />} />
            <Route path="/explore/:workspace/charts" element={<div>Charts list</div>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("KI-381: the chart editor follows chart:manage", () => {
  it("opens read-only for a Viewer: no builder, no Update, preview and Export stay", async () => {
    renderSaved();
    expect(await screen.findByRole("heading", { level: 1, name: "Bar v2" })).toBeInTheDocument();
    expect(screen.getByText(/Read-only — you need the chart:manage permission to edit this chart/)).toBeInTheDocument();
    expect(screen.queryByDisplayValue("Bar v2")).toBeNull();
    expect(screen.queryByRole("button", { name: "Update" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Change" })).toBeNull();
    expect(screen.queryByRole("switch", { name: "Auto-run" })).toBeNull();
    expect(screen.queryByText("Dataset")).toBeNull();
    expect(screen.getByRole("button", { name: "Run" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Export chart" })).toBeInTheDocument();
  });

  it("redirects /charts/new to the list for a Viewer", async () => {
    renderNew();
    expect(await screen.findByText("Charts list")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Choose a visualization" })).toBeNull();
  });

  it("offers the full editor to an Editor", async () => {
    perms.list = EDITOR;
    renderSaved();
    expect(await screen.findByDisplayValue("Bar v2")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Update" })).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Auto-run" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Change" })).toBeInTheDocument();
    expect(screen.getByText("Dataset")).toBeInTheDocument();
    expect(screen.queryByText(/Read-only/)).toBeNull();
  });

  it("keeps the full editor when the server sends no permissions field", async () => {
    perms.list = undefined;
    renderSaved();
    expect(await screen.findByDisplayValue("Bar v2")).toBeInTheDocument();
  });
});
