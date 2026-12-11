import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, expect, test, vi } from "vitest";

vi.mock("@/components/sqllab/SqlEditor", () => ({ SqlEditor: () => <div /> }));
vi.mock("@/components/sqllab/HistoryTab", () => ({ HistoryTab: () => <div /> }));
vi.mock("@/components/sqllab/SavedTab", () => ({ SavedTab: () => <div /> }));
vi.mock("@/components/sqllab/DataPanel", () => ({ DataPanel: () => <div /> }));
vi.mock("@/components/sqllab/SnippetsTab", () => ({ SnippetsTab: () => <div /> }));

const updateMock = vi.fn().mockResolvedValue({});
const createMock = vi.fn().mockResolvedValue({ id: "new1" });
let owner: string | null = null;
const saved = [{ id: "q1", database_id: "db1", name: "Monthly revenue", sql: "SELECT 1", description: "rev by month", get created_by() { return owner; }, folder_id: null, updated_at: "2026-01-01T00:00:00Z" }];
vi.mock("@/api/sqllab", async (importOriginal) => ({
  ...(await importOriginal<object>()),
  useDatabases: () => ({ data: [{ id: "db1", name: "DB", engine: "trino" }] }),
  useSubmitQuery: () => ({ mutateAsync: vi.fn() }),
  useCancelQuery: () => ({ mutate: vi.fn() }),
  useQueryStatus: () => ({ data: undefined }),
  useResults: () => ({ data: undefined }),
  useSavedQueries: () => ({ data: saved }),
  useUpdateSavedQuery: () => ({ mutateAsync: updateMock, isPending: false }),
  useSaveQuery: () => ({ mutateAsync: createMock }),
  csvUrl: () => "",
}));
vi.mock("@/api/hooks", async (importOriginal) => ({ ...(await importOriginal<object>()), useMe: () => ({ data: { user_id: "me" } }) }));
vi.mock("@/api/datasets", () => ({ useCreateDataset: () => ({ mutateAsync: vi.fn(), isPending: false }) }));

import { SqlTab } from "@/components/sqllab/SqlTab";

beforeEach(() => { owner = null; updateMock.mockClear(); createMock.mockClear(); });

function renderTab(savedId?: string) {
  const patch = vi.fn();
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <SqlTab ws="eng" tab={{ id: "t1", title: "Monthly revenue", sql: "SELECT 2", dbId: "db1", limit: 1000, savedId }} patch={patch} onOpenSaved={vi.fn()} />
      </MemoryRouter>
    </QueryClientProvider>,
  );
  return patch;
}

/** KI-080: a tab opened from a saved query overwrites it with Save. */
test("Save overwrites the saved query the tab was opened from", async () => {
  renderTab("q1");
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(updateMock).not.toHaveBeenCalled(); // asks first
  fireEvent.click(await screen.findByRole("button", { name: "Overwrite" }));
  await waitFor(() => expect(updateMock).toHaveBeenCalledWith({
    id: "q1", database_id: "db1", name: "Monthly revenue", sql: "SELECT 2", description: "rev by month",
  }));
  expect(createMock).not.toHaveBeenCalled();
});

test("Save as new opens the dialog, creates a query and points the tab at it", async () => {
  const patch = renderTab("q1");
  fireEvent.click(screen.getByRole("button", { name: "Save as new" }));
  fireEvent.change(await screen.findByLabelText("Name"), { target: { value: "Copy" } });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(createMock).toHaveBeenCalledWith({ database_id: "db1", name: "Copy", sql: "SELECT 2", description: "" }));
  expect(updateMock).not.toHaveBeenCalled();
  await waitFor(() => expect(patch).toHaveBeenCalledWith({ savedId: "new1", title: "Copy" }));
});

test("a tab that is not from a saved query has one Save, which creates", () => {
  renderTab();
  expect(screen.queryByRole("button", { name: "Save as new" })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(updateMock).not.toHaveBeenCalled();
});

test("a saved query that was deleted falls back to Save as a new query", () => {
  renderTab("gone");
  expect(screen.queryByRole("button", { name: "Save as new" })).not.toBeInTheDocument();
});

test("Cancel in the overwrite box changes nothing", async () => {
  renderTab("q1");
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
  expect(updateMock).not.toHaveBeenCalled();
});

test("someone who is not the owner can overwrite too, after the confirmation: the server only checks saved_query:manage", async () => {
  owner = "someone-else";
  renderTab("q1");
  const save = screen.getByRole("button", { name: "Save" });
  expect(save).not.toBeDisabled();
  expect(save).not.toHaveAttribute("title", expect.stringContaining("owner"));
  fireEvent.click(save);
  expect(await screen.findByText(/replaced with the SQL in this editor/)).toBeInTheDocument();
  expect(updateMock).not.toHaveBeenCalled();
});

test("the owner can overwrite (after the confirmation)", async () => {
  owner = "me";
  renderTab("q1");
  expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled();
});
