import { render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, test, vi } from "vitest";

const T = new Date(Date.now() - 60_000).toISOString();
// Each query hook reads this: `data` set + `isError` true is a failed background refetch
// that still holds the rows it fetched earlier.
const { state, result } = vi.hoisted(() => {
  const state: { data?: unknown[]; isError: boolean; isLoading: boolean } = { isError: false, isLoading: false };
  return { state, result: () => ({ ...state }) };
});

vi.mock("@/api/sqllab", () => ({
  useHistory: result,
  useClearHistory: () => ({ mutateAsync: vi.fn(), isPending: false }),
  useSnippets: result,
  useCreateSnippet: () => ({ mutateAsync: vi.fn() }),
  useUpdateSnippet: () => ({ mutateAsync: vi.fn() }),
  useDeleteSnippet: () => ({ mutateAsync: vi.fn() }),
  useSavedQueries: result,
  useUpdateSavedQuery: () => ({ mutateAsync: vi.fn() }),
  useDeleteSavedQuery: () => ({ mutate: vi.fn() }),
}));
vi.mock("@/api/folders", () => ({
  useFolders: () => ({ data: [] }),
  useSetFolder: () => ({ mutateAsync: vi.fn() }),
  useFolderMutations: () => ({ create: { mutateAsync: vi.fn() }, rename: { mutateAsync: vi.fn() }, remove: { mutateAsync: vi.fn() } }),
}));
vi.mock("@/api/generated/shares/shares", () => ({
  getSharesGrantListQueryKey: () => ["grants"],
  useSharesGrantList: () => ({ data: { data: [] }, isLoading: false, isError: false, error: null }),
  useSharesGrantPut: () => ({ mutate: vi.fn(), isPending: false }),
  useSharesGrantDelete: () => ({ mutate: vi.fn(), isPending: false }),
}));
vi.mock("@/api/policies", () => ({ listPrincipals: vi.fn(() => Promise.resolve([])) }));

import { HistoryTab } from "@/components/sqllab/HistoryTab";
import { SnippetsTab } from "@/components/sqllab/SnippetsTab";
import { SavedTab } from "@/components/sqllab/SavedTab";

const databases = [{ id: "db1", name: "trino-local", engine: "trino" }];
const tabs = [
  { name: "HistoryTab", row: "SELECT 42", rows: [{ id: "h1", database_id: "db1", status: "finished", sql: "SELECT 42", row_count: 1, submitted_at: T }],
    ui: () => <HistoryTab ws="eng" databases={databases} onLoad={vi.fn()} onRun={vi.fn()} /> },
  { name: "SnippetsTab", row: "my-snippet", rows: [{ id: "s1", name: "my-snippet", body: "SELECT 1", description: "", updated_at: T }],
    ui: () => <SnippetsTab ws="eng" currentSql="" onInsert={vi.fn()} /> },
  { name: "SavedTab", row: "My saved query", rows: [{ id: "q1", database_id: "db1", name: "My saved query", sql: "SELECT 1", description: "", created_by: null, folder_id: null, updated_at: T }],
    ui: () => <SavedTab ws="eng" databases={databases} onOpen={vi.fn()} /> },
];

beforeEach(() => { state.data = undefined; state.isError = false; state.isLoading = false; });

describe.each(tabs)("$name when a request fails", ({ row, rows, ui }) => {
  const mount = () => render(<QueryClientProvider client={new QueryClient()}>{ui()}</QueryClientProvider>);

  test("a failed refetch keeps the rows already loaded", () => {
    state.data = rows; state.isError = true;
    mount();
    expect(screen.getByText(row)).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("a load that never succeeded shows the error state", () => {
    state.isError = true;
    mount();
    expect(screen.getByRole("alert")).toHaveTextContent(/Couldn’t load/);
  });
});
