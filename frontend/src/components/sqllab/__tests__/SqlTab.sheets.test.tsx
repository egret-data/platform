import { useState } from "react";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, expect, test, vi } from "vitest";

const h = vi.hoisted(() => ({ status: "finished" as string, write: true, submitted: [] as string[] }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspaceFeatures: () => ["sheets"],
  useWorkspacePermission: () => (p: string | undefined) => p === undefined || (p === "sheet:write" ? h.write : true),
}));

// The editor stands in as a textarea plus a button that selects its first line, as a mouse
// selection in Monaco would report through onSelectionChange.
vi.mock("@/components/sqllab/SqlEditor", () => ({
  SqlEditor: ({ value, onChange, onSelectionChange }: { value: string; onChange: (v: string) => void; onSelectionChange?: (s: string) => void }) => (
    <>
      <textarea data-testid="sql" value={value} onChange={(e) => onChange(e.target.value)} />
      <button type="button" onClick={() => onSelectionChange?.(value.split("\n")[0])}>Select first line</button>
    </>
  ),
}));

vi.mock("@/api/sqllab", () => ({
  useDatabases: () => ({ data: [] }),
  useSubmitQuery: () => ({ mutateAsync: async (b: { sql: string }) => { h.submitted.push(b.sql); return { id: `q${h.submitted.length}` }; } }),
  useCancelQuery: () => ({ mutate: vi.fn() }),
  // No status before a query exists, as the real hook (it is disabled without an id).
  useQueryStatus: (_ws: string, id: string | null) => ({ data: id ? { status: h.status } : undefined }),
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
import type { SqlTabState } from "@/hooks/useTabs";

beforeEach(() => { h.status = "finished"; h.write = true; h.submitted = []; vi.unstubAllGlobals(); });

/** Holds the tab like SqlLabTabs does, so typing in the editor really changes `tab.sql`. */
function Harness({ initial }: { initial: SqlTabState }) {
  const [tab, setTab] = useState(initial);
  return <SqlTab ws="eng" tab={tab} patch={(p) => setTab((t) => ({ ...t, ...p }))} onOpenSaved={vi.fn()} />;
}

function renderSqlTab(sql = "select 1") {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const tab = { id: "t1", title: "Q1", sql, dbId: "db1", limit: 1000 };
  return render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/eng/sql-lab"]}>
        <Routes>
          <Route path="/explore/:workspace/sql-lab" element={<Harness initial={tab} />} />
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
  await userEvent.click(screen.getByRole("button", { name: "Run" }));
  await userEvent.click(await screen.findByRole("button", { name: "Open in Sheets" }));
  expect(await screen.findByText("workbook screen")).toBeInTheDocument();
  const [url, init] = fetchMock.mock.calls.find((c) => c[1]?.method === "POST")!;
  expect(String(url)).toContain("/v1/ws/eng/sheets");
  expect(JSON.parse(String(init?.body)).doc.tabs[0].source).toEqual({ type: "sql", database_id: "db1", sql: "select 1" });
});

function stubCreate() {
  const fetchMock = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) => new Response(JSON.stringify({ id: "new1" }), { status: 200, headers: { "content-type": "application/json" } }));
  vi.stubGlobal("fetch", fetchMock);
  return () => JSON.parse(String(fetchMock.mock.calls.find((c) => c[1]?.method === "POST")![1]?.body)).doc.tabs[0].source;
}

test("Open in Sheets uses the SQL that was run, not an unrun edit in the editor", async () => {
  const source = stubCreate();
  renderSqlTab("select 1 as a");
  await userEvent.click(screen.getByRole("button", { name: "Run" }));
  expect(h.submitted).toEqual(["select 1 as a"]);
  // In jsdom every panel has zero size, so a pointer click lands on the panel separator, not the
  // editor: type into the focused editor without the click.
  const editor = screen.getByTestId("sql");
  await userEvent.clear(editor);
  await userEvent.type(editor, "select 2 as b", { skipClick: true });
  expect(editor).toHaveValue("select 2 as b");
  await userEvent.click(screen.getByRole("button", { name: "Open in Sheets" }));
  expect(await screen.findByText("workbook screen")).toBeInTheDocument();
  expect(source()).toEqual({ type: "sql", database_id: "db1", sql: "select 1 as a" });
});

test("Open in Sheets after Run selection uses the selected statement that ran", async () => {
  const source = stubCreate();
  renderSqlTab("select 1 as a;\nselect 2 as b;");
  await userEvent.click(screen.getByRole("button", { name: "Select first line" }));
  await userEvent.click(screen.getByRole("button", { name: "Run selection" }));
  expect(h.submitted).toEqual(["select 1 as a;"]);
  await userEvent.click(screen.getByRole("button", { name: "Open in Sheets" }));
  await screen.findByText("workbook screen");
  expect(source()).toEqual({ type: "sql", database_id: "db1", sql: "select 1 as a;" });
});

test("has no Open in Sheets when the statement that ran has {{param}} placeholders", async () => {
  renderSqlTab("select * from t where id = {{ id }}");
  await userEvent.click(screen.getByRole("button", { name: "Run" }));
  expect(h.submitted).toEqual(["select * from t where id = {{ id }}"]);
  expect(screen.queryByRole("button", { name: "Open in Sheets" })).toBeNull();
});

test("offers Open in Sheets for the parameter-free statement that ran, even if the editor now has a {{param}}", async () => {
  renderSqlTab("select 1");
  await userEvent.click(screen.getByRole("button", { name: "Run" }));
  await userEvent.clear(screen.getByTestId("sql"));
  await userEvent.type(screen.getByTestId("sql"), "select 1 where x = {{{{x}}", { skipClick: true });
  expect(screen.getByTestId("sql")).toHaveValue("select 1 where x = {{x}}");
  expect(screen.getByRole("button", { name: "Open in Sheets" })).toBeInTheDocument();
});

test("has no Open in Sheets before anything has been run in this tab", () => {
  renderSqlTab();
  expect(screen.queryByRole("button", { name: "Open in Sheets" })).toBeNull();
});

test("has no Open in Sheets before the query has finished", async () => {
  h.status = "running";
  renderSqlTab();
  await userEvent.click(screen.getByRole("button", { name: "Run" }));
  expect(h.submitted).toEqual(["select 1"]);
  expect(screen.queryByRole("button", { name: "Open in Sheets" })).toBeNull();
});

test("has no Open in Sheets without sheet:write", async () => {
  h.write = false;
  renderSqlTab();
  await userEvent.click(screen.getByRole("button", { name: "Run" }));
  expect(h.submitted).toEqual(["select 1"]);
  expect(screen.queryByRole("button", { name: "Open in Sheets" })).toBeNull();
});

test("has no Open in Sheets for an empty statement", async () => {
  renderSqlTab("   ");
  await userEvent.click(screen.getByRole("button", { name: "Run" }));
  expect(screen.queryByRole("button", { name: "Open in Sheets" })).toBeNull();
});
