import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, expect, test, vi } from "vitest";

const h = vi.hoisted(() => ({ status: "finished" as string, write: true }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspaceFeatures: () => ["sheets"],
  useWorkspacePermission: () => (p: string | undefined) => p === undefined || (p === "sheet:write" ? h.write : true),
}));

vi.mock("@/components/monaco/MonacoEditor", () => ({
  default: ({ value, onChange }: { value: string; onChange?: (v: string) => void }) =>
    <textarea data-testid="sql" value={value} onChange={(e) => onChange?.(e.target.value)} />,
}));

vi.mock("@/api/sqllab", () => ({
  useDatabases: () => ({ data: [] }),
  useSubmitQuery: () => ({ mutateAsync: vi.fn() }),
  useCancelQuery: () => ({ mutate: vi.fn() }),
  useQueryStatus: () => ({ data: { status: h.status } }),
  useResults: () => ({ data: undefined }),
  useSaveQuery: () => ({ mutateAsync: vi.fn() }),
  useSavedQueries: () => ({ data: [] }),
  useUpdateSavedQuery: () => ({ mutateAsync: vi.fn(), isPending: false }),
  useHistory: () => ({ data: [] }),
  useDeleteSavedQuery: () => ({ mutate: vi.fn() }),
  useCatalogs: () => ({ data: [] }),
  useSchemas: () => ({ data: [] }),
  useTables: () => ({ data: [] }),
  useColumns: () => ({ data: [] }),
  useRefreshSchema: () => ({ mutate: vi.fn() }),
  useSearchObjects: () => ({ data: [], isLoading: false, isError: false }),
  fqnOf: (h: { catalog: string; schema: string; table: string }) => (h.catalog ? `${h.catalog}.${h.schema}.${h.table}` : `${h.schema}.${h.table}`),
  csvUrl: () => "",
}));

vi.mock("@/api/datasets", () => ({
  useCreateDataset: () => ({ mutateAsync: vi.fn(), isPending: false }),
}));

import { SqlTab } from "@/components/sqllab/SqlTab";

beforeEach(() => { h.status = "finished"; h.write = true; vi.unstubAllGlobals(); });

function renderSqlTab(sql = "select 1") {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const tab = { id: "t1", title: "Q1", sql, dbId: "db1", limit: 1000 };
  return render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/eng/sql-lab"]}>
        <Routes>
          <Route path="/explore/:workspace/sql-lab" element={<SqlTab ws="eng" tab={tab} patch={vi.fn()} onOpenSaved={vi.fn()} />} />
          <Route path="/explore/:workspace/sheets/:id" element={<p>workbook screen</p>} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>
  );
}

test("offers Open in Sheets on a finished result and creates a SQL-backed workbook", async () => {
  const fetchMock = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) => new Response(JSON.stringify({ id: "new1" }), { status: 200, headers: { "content-type": "application/json" } }));
  vi.stubGlobal("fetch", fetchMock);
  renderSqlTab();
  await userEvent.click(screen.getByRole("button", { name: "Open in Sheets" }));
  expect(await screen.findByText("workbook screen")).toBeInTheDocument();
  const [url, init] = fetchMock.mock.calls.find((c) => c[1]?.method === "POST")!;
  expect(String(url)).toContain("/v1/ws/eng/sheets");
  expect(JSON.parse(String(init?.body)).doc.tabs[0].source).toEqual({ type: "sql", database_id: "db1", sql: "select 1" });
});

test("has no Open in Sheets before the query has finished", () => {
  h.status = "running";
  renderSqlTab();
  expect(screen.queryByRole("button", { name: "Open in Sheets" })).toBeNull();
});

test("has no Open in Sheets without sheet:write", () => {
  h.write = false;
  renderSqlTab();
  expect(screen.queryByRole("button", { name: "Open in Sheets" })).toBeNull();
});

test("has no Open in Sheets for an empty statement", () => {
  renderSqlTab("   ");
  expect(screen.queryByRole("button", { name: "Open in Sheets" })).toBeNull();
});
