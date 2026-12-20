import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, describe, expect, test, vi } from "vitest";

vi.mock("@/components/sqllab/SqlEditor", () => ({ SqlEditor: () => <div /> }));
vi.mock("@/components/sqllab/HistoryTab", () => ({ HistoryTab: () => <div /> }));
vi.mock("@/components/sqllab/SavedTab", () => ({ SavedTab: () => <div /> }));
// The Explorer, reduced to the one thing under test: a click inserts a name.
vi.mock("@/components/sqllab/DataPanel", () => ({
  DataPanel: ({ onInsert }: { onInsert: (n: string) => void }) => (
    <button onClick={() => onInsert("tpch.tiny.nation")}>insert nation</button>
  ),
}));
vi.mock("@/components/sqllab/SnippetsTab", () => ({ SnippetsTab: () => <div /> }));
const dbState = vi.hoisted(() => ({
  list: [{ id: "db1", name: "DB", engine: "trino" }] as { id: string; name: string; engine: string }[],
}));
vi.mock("@/api/sqllab", async (importOriginal) => ({
  ...(await importOriginal<object>()),
  useDatabases: () => ({ data: dbState.list }),
  useSubmitQuery: () => ({ mutateAsync: vi.fn() }),
  useCancelQuery: () => ({ mutate: vi.fn() }),
  useQueryStatus: () => ({ data: undefined }),
  useResults: () => ({ data: undefined }),
  useSaveQuery: () => ({ mutateAsync: vi.fn() }),
  useSavedQueries: () => ({ data: [] }),
  useUpdateSavedQuery: () => ({ mutateAsync: vi.fn(), isPending: false }),
  csvUrl: () => "",
}));
vi.mock("@/api/datasets", () => ({ useCreateDataset: () => ({ mutateAsync: vi.fn(), isPending: false }) }));

import { SqlTab } from "@/components/sqllab/SqlTab";

/** width-aware matchMedia: `(max-width: Npx)` matches when the viewport is <= N. */
function stubWidth(width: number) {
  vi.stubGlobal("matchMedia", (q: string) => {
    const m = /max-width:\s*(\d+)px/.exec(q);
    return {
      matches: m ? width <= Number(m[1]) : false, media: q, onchange: null,
      addEventListener: vi.fn(), removeEventListener: vi.fn(), addListener: vi.fn(), removeListener: vi.fn(), dispatchEvent: vi.fn(),
    };
  });
}

function mount(patch = vi.fn(), tab: Partial<{ dbId: string | null }> = {}) {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <SqlTab ws="eng" tab={{ id: "t1", title: "Q", sql: "SELECT", dbId: "db1", limit: 1000, ...tab }} patch={patch} onOpenSaved={vi.fn()} />
      </MemoryRouter>
    </QueryClientProvider>,
  );
  return patch;
}

afterEach(() => {
  vi.unstubAllGlobals();
  dbState.list = [{ id: "db1", name: "DB", engine: "trino" }];
});

describe("SqlTab on a narrow viewport (< 768px)", () => {
  test("the explorer is behind a Data button, not beside the editor", async () => {
    stubWidth(390);
    mount();
    expect(screen.queryByText("insert nation")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: /^data$/i }));
    const dialog = await screen.findByRole("dialog", { name: "Data" });
    expect(within(dialog).getByText("insert nation")).toBeInTheDocument();
  });

  test("inserting a name closes the sheet and patches the SQL", async () => {
    stubWidth(390);
    const patch = mount();
    await userEvent.click(screen.getByRole("button", { name: /^data$/i }));
    await userEvent.click(await screen.findByText("insert nation"));
    expect(patch).toHaveBeenCalledWith({ sql: "SELECT tpch.tiny.nation" });
    expect(screen.queryByRole("dialog", { name: "Data" })).toBeNull();
  });

  test("Esc closes the sheet", async () => {
    stubWidth(390);
    mount();
    await userEvent.click(screen.getByRole("button", { name: /^data$/i }));
    await screen.findByRole("dialog", { name: "Data" });
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Data" })).toBeNull();
  });

  // KI-442: at 390px DataPanel lives in a closed sheet, so its auto-select effect never ran.
  test("auto-selects the only connection without opening the Data drawer (KI-442)", async () => {
    stubWidth(390);
    const patch = mount(vi.fn(), { dbId: null });
    expect(screen.queryByText("insert nation")).toBeNull();
    await vi.waitFor(() => expect(patch).toHaveBeenCalledWith({ dbId: "db1" }));
  });

  test("does not auto-select when there is more than one connection", async () => {
    dbState.list = [
      { id: "db1", name: "DB", engine: "trino" },
      { id: "db2", name: "DB2", engine: "starrocks" },
    ];
    stubWidth(390);
    const patch = mount(vi.fn(), { dbId: null });
    await new Promise((r) => setTimeout(r, 20));
    expect(patch).not.toHaveBeenCalled();
  });

  test("from md up the explorer stays a panel and there is no Data button", () => {
    stubWidth(1280);
    mount();
    expect(screen.getByText("insert nation")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^data$/i })).toBeNull();
  });

  test("'Hide explorer' is not offered in More actions (the explorer is a sheet there)", async () => {
    stubWidth(390);
    mount();
    screen.getByRole("button", { name: /more actions/i }).focus();
    await userEvent.keyboard("{Enter}");
    expect(await screen.findByText("Keyboard shortcuts")).toBeInTheDocument();
    expect(screen.queryByText(/hide explorer|show explorer/i)).toBeNull();
  });

  test("from md up More actions still offers 'Hide explorer'", async () => {
    stubWidth(1280);
    mount();
    screen.getByRole("button", { name: /more actions/i }).focus();
    await userEvent.keyboard("{Enter}");
    expect(await screen.findByText("Hide explorer")).toBeInTheDocument();
  });

  // The palette is opened with the real ⌘/Ctrl+K shortcut, as a user would.
  test("the command palette does not offer 'Hide explorer' at 390px", async () => {
    stubWidth(390);
    mount();
    await userEvent.keyboard("{Control>}k{/Control}");
    expect(await screen.findByText("Go to Results")).toBeInTheDocument();
    expect(screen.queryByText(/hide explorer|show explorer/i)).toBeNull();
  });

  test("the command palette still offers 'Hide explorer' at 1280px", async () => {
    stubWidth(1280);
    mount();
    await userEvent.keyboard("{Control>}k{/Control}");
    expect(await screen.findByText("Go to Results")).toBeInTheDocument();
    expect(screen.getByText("Hide explorer")).toBeInTheDocument();
  });
});
