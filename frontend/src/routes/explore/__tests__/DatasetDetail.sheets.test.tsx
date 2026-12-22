import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Routes, Route } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

const perms = vi.hoisted(() => ({ list: undefined as string[] | undefined, sheets: true }));
vi.mock("@/api/hooks", () => ({
  useMyWorkspaces: () => ({
    data: [{
      id: "w1", slug: "eng", name: "Eng", features: ["datasets", "charts", ...(perms.sheets ? ["sheets"] : [])],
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


beforeEach(() => {
  vi.clearAllMocks();
  perms.sheets = true;
  perms.list = ["dataset:read", "sheet:read", "sheet:write"];
});

function renderAt() {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <TooltipProvider>
        <MemoryRouter initialEntries={["/explore/eng/datasets/ds1"]}>
          <Routes>
            <Route path="/explore/:workspace/datasets/:id" element={<DatasetDetail />} />
            <Route path="/explore/:workspace/sheets/:id" element={<p>workbook screen</p>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("Dataset detail – Open in Sheets", () => {
  it("shows the button to a writer when Sheets is on, and creates a dataset-backed workbook", async () => {
    const fetchMock = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) => new Response(JSON.stringify({ id: "new1", name: "Orders" }), { status: 200, headers: { "content-type": "application/json" } }));
    vi.stubGlobal("fetch", fetchMock);
    renderAt();
    await userEvent.click(screen.getByRole("button", { name: "Open in Sheets" }));
    expect(await screen.findByText("workbook screen")).toBeInTheDocument();
    const [url, init] = fetchMock.mock.calls.find((c) => c[1]?.method === "POST")!;
    expect(String(url)).toContain("/v1/ws/eng/sheets");
    expect(JSON.parse(String(init?.body)).doc.tabs[0].source).toEqual({ type: "dataset", dataset_id: "ds1" });
    vi.unstubAllGlobals();
  });

  it("withholds the button without sheet:write", () => {
    perms.list = ["dataset:read", "sheet:read"];
    renderAt();
    expect(screen.queryByRole("button", { name: "Open in Sheets" })).toBeNull();
  });

  it("withholds the button when the workspace has Sheets off", () => {
    perms.sheets = false;
    renderAt();
    expect(screen.queryByRole("button", { name: "Open in Sheets" })).toBeNull();
  });
});
