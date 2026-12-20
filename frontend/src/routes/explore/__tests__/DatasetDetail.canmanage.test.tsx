import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Routes, Route } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

const perms = vi.hoisted(() => ({ list: undefined as string[] | undefined }));
vi.mock("@/api/hooks", () => ({
  useMyWorkspaces: () => ({
    data: [{
      id: "w1", slug: "eng", name: "Eng", features: ["datasets", "charts"],
      ...(perms.list ? { permissions: perms.list } : {}),
    }],
  }),
}));
vi.mock("@/auth/useAuth", () => ({ useAuth: () => ({ me: { platform_roles: [], permissions: [] } }) }));

const col = (column_name: string, is_calculated = false) => ({
  column_name, data_type: "varchar", type_generic: "string", is_temporal: false, ordinal: 0,
  expression: is_calculated ? "a + 1" : null, verbose_name: "", description: "", is_calculated,
  groupby: true, filterable: true, format: "", semantic_type: "",
});
const metric = {
  id: "m1", metric_name: "total_revenue", expression: "SUM(amount)", data_type: "double",
  type_generic: "numeric", verbose_name: "", description: "", ordinal: 0, format: "",
  certified: false, certified_by: "", certification_details: "",
};
const detail = {
  id: "ds1", name: "Orders", description: "", database_id: "db1", kind: "virtual", catalog: null,
  schema: null, table: null, sql: "SELECT 1", updated_at: "2026-10-21T00:00:00Z",
  columns: [col("region"), col("double_region", true)], metrics: [metric],
  certified: false, certified_by: "", certification_details: "", deleted_at: null,
};

vi.mock("@/api/datasets", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/datasets")>()),
  useDataset: () => ({ data: detail, isLoading: false, isError: false }),
  useRefreshDataset: () => ({ mutateAsync: vi.fn(), isPending: false }),
  useUpdateDataset: () => ({ mutateAsync: vi.fn(), isPending: false }),
  useSetDatasetCertification: () => ({ mutateAsync: vi.fn(), isPending: false }),
  useDatasetUsage: () => ({ data: { charts: [], dashboards: [] }, isLoading: false, isError: false }),
  useDatasetMutations: () => Object.fromEntries(
    ["addColumn", "updateColumn", "deleteColumn", "addMetric", "updateMetric", "deleteMetric"]
      .map((k) => [k, { mutateAsync: vi.fn(), isPending: false }]),
  ),
}));

import DatasetDetail from "../DatasetDetail";

const VIEWER = ["dataset:read", "chart:read"];
const EDITOR = ["dataset:read", "chart:read", "dataset:manage", "chart:manage", "query:run"];

beforeEach(() => {
  vi.clearAllMocks();
  perms.list = VIEWER;
});

function renderAt(tab?: string) {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/eng/datasets/ds1${tab ? `?tab=${tab}` : ""}`]}>
          <Routes><Route path="/explore/:workspace/datasets/:id" element={<DatasetDetail />} /></Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("KI-381: Dataset detail controls follow dataset:manage / chart:manage", () => {
  it("withholds Create chart, Edit, Refresh columns, Delete and columns edits from a Viewer", () => {
    renderAt();
    expect(screen.getByRole("heading", { level: 1, name: "Orders" })).toBeInTheDocument();
    for (const title of ["Edit", "Refresh columns", "Delete"]) {
      expect(screen.queryByRole("button", { name: title })).toBeNull();
    }
    expect(screen.queryByRole("link", { name: /Create chart/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /\+ Calculated column/ })).toBeNull();
    expect(screen.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Delete" })).toBeNull();
    expect(screen.getByText(/Read-only — you need the dataset:manage permission to change columns/)).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Dimension region" })).toBeDisabled();
    const formats = screen.getAllByRole("button", { name: "Format" });
    expect(formats.length).toBeGreaterThan(0);
    for (const f of formats) expect(f).toBeDisabled();
  });

  it("withholds metric edits from a Viewer", () => {
    renderAt("metrics");
    expect(screen.getByText("total_revenue")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /\+ Metric/ })).toBeNull();
    expect(screen.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Delete" })).toBeNull();
    expect(screen.getByText(/Read-only — you need the dataset:manage permission to change metrics/)).toBeInTheDocument();
  });

  it("offers Create chart, Edit, Refresh columns, Delete and computing controls to an Editor", async () => {
    const user = userEvent.setup();
    perms.list = EDITOR;
    renderAt();
    expect(screen.getByRole("link", { name: /Create chart/ })).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Edit" }).length).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: "Refresh columns" })).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Delete" }).length).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: /\+ Calculated column/ })).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Dimension region" })).not.toBeDisabled();
    expect(screen.queryByText(/Read-only/)).toBeNull();
    await user.click(screen.getByRole("tab", { name: /Metrics/ }));
    expect(screen.getByRole("button", { name: /\+ Metric/ })).toBeInTheDocument();
  });

  it("withholds Create a chart in Usage from a Viewer", () => {
    renderAt("usage");
    expect(screen.getByText("No charts use this dataset yet.")).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Create a chart" })).toBeNull();
  });

  it("offers Create a chart in Usage to an Editor", () => {
    perms.list = EDITOR;
    renderAt("usage");
    expect(screen.getByRole("link", { name: "Create a chart" })).toBeInTheDocument();
  });

  it("does not open edit mode from ?edit=1 for a Viewer", () => {
    render(
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <TooltipProvider>
          <MemoryRouter initialEntries={["/explore/eng/datasets/ds1?edit=1"]}>
            <Routes><Route path="/explore/:workspace/datasets/:id" element={<DatasetDetail />} /></Routes>
          </MemoryRouter>
        </TooltipProvider>
      </QueryClientProvider>,
    );
    expect(screen.queryByLabelText("Name")).toBeNull();
    expect(screen.getByRole("heading", { level: 1, name: "Orders" })).toBeInTheDocument();
  });
});
