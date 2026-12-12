import { render, screen } from "@testing-library/react";
import { expect, test, vi } from "vitest";

const state = vi.hoisted(() => ({ q: { data: undefined as unknown, isLoading: false, isError: false } }));
vi.mock("@/api/sqllab", () => ({
  useHistory: () => state.q,
  useClearHistory: () => ({ mutateAsync: vi.fn(), isPending: false }),
  useSnippets: () => state.q,
  useCreateSnippet: () => ({ mutateAsync: vi.fn() }),
  useUpdateSnippet: () => ({ mutateAsync: vi.fn() }),
  useDeleteSnippet: () => ({ mutateAsync: vi.fn() }),
}));

import { HistoryTab } from "@/components/sqllab/HistoryTab";
import { SnippetsTab } from "@/components/sqllab/SnippetsTab";

test("history says loading, not 'No queries run yet', while it loads", () => {
  state.q = { data: undefined, isLoading: true, isError: false };
  render(<HistoryTab ws="eng" databases={[]} onLoad={vi.fn()} onRun={vi.fn()} />);
  expect(screen.getByRole("status", { name: "Loading query history" })).toBeInTheDocument();
  expect(screen.queryByText("No queries run yet.")).toBeNull();
});

test("history says it could not load when the request fails", () => {
  state.q = { data: undefined, isLoading: false, isError: true };
  render(<HistoryTab ws="eng" databases={[]} onLoad={vi.fn()} onRun={vi.fn()} />);
  expect(screen.getByRole("alert")).toHaveTextContent("Couldn’t load query history");
  expect(screen.queryByText("No queries run yet.")).toBeNull();
});

test("snippets says it could not load, and row actions reveal on keyboard focus", () => {
  state.q = { data: undefined, isLoading: false, isError: true };
  const { unmount } = render(<SnippetsTab ws="eng" currentSql="" onInsert={vi.fn()} />);
  expect(screen.getByRole("alert")).toHaveTextContent("Couldn’t load snippets");
  expect(screen.queryByText("No snippets yet.")).toBeNull();
  unmount();
  state.q = { data: [{ id: "s1", name: "a", body: "SELECT 1", description: "", updated_at: "" }], isLoading: false, isError: false };
  render(<SnippetsTab ws="eng" currentSql="" onInsert={vi.fn()} />);
  expect(screen.getByRole("button", { name: "Edit a" }).parentElement!.className).toContain("focus-within:opacity-100");
});
