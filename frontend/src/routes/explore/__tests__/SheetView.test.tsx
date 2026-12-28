import { menuItem, openColumnsPanel } from "./shellMenu";
import { act, createEvent, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { dataTabSchema, dataTabServer } from "@/components/sheets/grid/__tests__/dataTabServer";
import { type FakeSheetsServer, TAB, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { NOTHING_ORDERABLE_TEXT, TOO_LARGE_TEXT, UNAVAILABLE_TEXT, WINDOW_LIMIT_TEXT, WORKBOOK_TOO_LARGE_TEXT } from "@/components/sheets/sheetErrors";
import { SHEET_HEADER_HEIGHT, SHEET_ROW_HEIGHT } from "@/components/sheets/grid/theme/sheetTheme";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

let server: FakeSheetsServer;
/** This suite runs again over the migrated document (SheetView.schema2.test.tsx). What a filled sheet does otherwise is in FillTablePane.test.tsx. */
const FILLED = dataTabSchema() === 2;

/** The signed-in user the screen sees; the fake workbook is created by "u1". */
function renderScreen(userId = "u1") {
  server.installFetch(vi.stubGlobal);
  return render(
    <AuthContext.Provider value={{ me: { user_id: userId, email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <ThemeProvider defaultTheme="light">
        <TooltipProvider>
          <MemoryRouter initialEntries={[`/explore/${WS}/sheets/${WORKBOOK}`]}>
            <Routes>
              <Route path="/explore/:workspace/sheets" element={<p>the list</p>} />
              <Route path="/explore/:workspace/sheets/:id" element={<SheetView />} />
              <Route path="/explore/:workspace/settings/requests" element={<p>access requests page</p>} />
            </Routes>
          </MemoryRouter>
        </TooltipProvider>
      </ThemeProvider>
    </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

const user = () => userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
const lastPut = () => server.puts[server.puts.length - 1]!;
const tabDoc = (doc: { tabs?: { key: string }[] }) => doc.tabs!.find(t => t.key === TAB) as import("@/api/generated/model").SheetTab;

/** Advance past the autosave debounce and let the PUT settle. */
const pastDebounce = () => act(async () => { await vi.advanceTimersByTimeAsync(1600); });

/** Opens a Radix select by its accessible name and picks an option by its text. */
async function pick(u: ReturnType<typeof user>, name: string, option: string) {
  await u.click(screen.getByRole("combobox", { name }));
  await u.click(await screen.findByRole("option", { name: option }));
}

async function openColumnOptions(u: ReturnType<typeof user>, column: string) {
  await openColumnsPanel(u);
  const options = await screen.findByRole("button", { name: `Options for ${column}` });
  if (options.getAttribute("aria-expanded") !== "true") await u.click(options);
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly cb: ResizeObserverCallback) {}
      observe(target: Element) {
        this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
      }
      unobserve() {}
      disconnect() {}
    },
  );
  HTMLElement.prototype.getBoundingClientRect = () =>
    ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  server = dataTabServer();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("workbook screen: autosave", () => {
  it("saves 1.5 s after the last change and says Saved", async () => {
    const u = user();
    renderScreen();
    const name = await screen.findByRole("textbox", { name: "Workbook name" });
    expect(screen.getByRole("status")).toHaveTextContent("Saved");

    await u.clear(name);
    await u.type(name, "Revenue 2027");
    expect(server.puts).toHaveLength(0);

    await act(async () => { await vi.advanceTimersByTimeAsync(1400); });
    expect(server.puts).toHaveLength(0);
    expect(screen.getByRole("status")).toHaveTextContent(/Saving|Not saved|Unsaved/i);

    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(lastPut().name).toBe("Revenue 2027");
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Saved"));
  });

  it("keeps changes made during a save and sends them next, still with If-Match", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await openColumnOptions(u, "status");
    await u.click(screen.getByRole("button", { name: "Hide column" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(1));
    await openColumnOptions(u, "paid");
    await u.click(screen.getByRole("button", { name: "Hide column" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(2));
    expect(server.puts.map(p => p.ifMatch)).toEqual(['"3"', '"4"']);
  });

  it.skipIf(FILLED)("on 409 shows Reload, stops saving, and keeps the local edit as an Unsaved copy", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    server.putOverride = () => ({ status: 409, body: { error: "The workbook changed", code: "version_conflict" } });
    await openColumnOptions(u, "status");
    await u.click(screen.getByRole("button", { name: "Hide column" }));
    await pastDebounce();

    const status = await screen.findByRole("status");
    await waitFor(() => expect(status).toHaveTextContent(/changed elsewhere|conflict/i));
    const reload = within(status).getByRole("button", { name: "Reload" });
    const puts = server.puts.length;
    await pastDebounce();
    expect(server.puts).toHaveLength(puts); // no retry loop

    server.putOverride = null;
    await u.click(reload);
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Saved"));
    await menuItem(u, "File", "Version history");
    expect(await screen.findByText("Unsaved copy")).toBeInTheDocument();
  });

  it.skipIf(FILLED)("413 payload_too_large says the workbook is too large to save and does not retry", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    server.putOverride = () => ({ status: 413, body: { error: "too big", code: "payload_too_large" } });
    await openColumnOptions(u, "status");
    await u.click(screen.getByRole("button", { name: "Hide column" }));
    await pastDebounce();
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent(/^This workbook is too large to save\./));
    expect(screen.getByRole("status")).toHaveTextContent(WORKBOOK_TOO_LARGE_TEXT);
    expect(screen.getByRole("status")).not.toHaveTextContent(/offline|reconnecting/i);
    const puts = server.puts.length;
    await act(async () => { await vi.advanceTimersByTimeAsync(20_000); });
    expect(server.puts).toHaveLength(puts);
  });

  it.skipIf(FILLED)("retries after a network error and says Not saved: reconnecting", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    server.putOverride = () => ({ status: 503, body: { error: "down", code: "unavailable" } });
    await openColumnOptions(u, "status");
    await u.click(screen.getByRole("button", { name: "Hide column" }));
    await pastDebounce();
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Not saved: reconnecting"));
    server.putOverride = null;
    await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Saved"));
  });
});

describe("workbook screen: columns, sort and filter", () => {
  it("hide, label and width land in the saved doc", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await openColumnOptions(u, "status");
    await u.click(screen.getByRole("button", { name: "Hide column" }));
    await openColumnOptions(u, "paid");
    const label = screen.getByRole("textbox", { name: "Label" });
    await u.clear(label);
    await u.type(label, "Paid?");
    await u.click(screen.getByRole("button", { name: "Apply label" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(FILLED ? 2 : 1));
    const cols = tabDoc(lastPut().doc).columns!;
    expect(cols.find(c => c.id === "status")?.hidden).toBe(true);
    expect(cols.find(c => c.id === "paid")?.label).toBe("Paid?");
  });

  it("freeze and format are saved on the tab", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await openColumnOptions(u, "status");
    await u.click(screen.getByRole("button", { name: "Freeze up to here" }));
    await openColumnOptions(u, "order_id");
    await pick(u, "Format", "Percent (12.3%)");
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(FILLED ? 2 : 1));
    const tab = tabDoc(lastPut().doc);
    expect(tab.frozen?.columns).toBe(2);
    expect(tab.columns?.find(c => c.id === "order_id")?.format).toBeDefined();
  });

  it("sort is saved at once, then the grid opens a new session over the saved doc", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(server.opens).toBe(1));
    await openColumnOptions(u, "order_id");
    await u.click(screen.getByRole("button", { name: "Sort descending" }));
    // No 1.5 s wait: the server reads the sort from the saved doc. 100 ms is far under the debounce.
    await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    expect(server.puts).toHaveLength(1);
    expect(tabDoc(lastPut().doc).sort).toEqual([{ column: "order_id", dir: "desc" }]);
    await waitFor(() => expect(server.opens).toBe(2));
    expect(server.sessionDocs.get("s2")!.tabs![0]!.sort).toEqual([{ column: "order_id", dir: "desc" }]);
    // The session was opened after the save, never before it.
    expect(server.sessionDocs.get("s1")!.tabs![0]!.sort ?? []).toEqual([]);
  });

  it("returning to a sorted tab opens a session over its saved sort again", async () => {
    server.workbook.doc.tabs!.push({
      key: "t2",
      name: "Customers",
      kind: "data",
      source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "customers" },
    });
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(server.opens).toBe(1));
    await openColumnOptions(u, "order_id");
    await u.click(screen.getByRole("button", { name: "Sort descending" }));
    await waitFor(() => expect(server.opens).toBe(2));
    await u.click(screen.getByRole("tab", { name: "Customers" }));
    await waitFor(() => expect(server.opens).toBe(3));
    await u.click(screen.getByRole("tab", { name: "Orders" }));
    await waitFor(() => expect(server.opens).toBe(4));
    expect(server.openedTabs).toEqual([TAB, TAB, "t2", TAB]);
    // The re-open carries the sort: the session the grid reads from is over a doc that sorts Orders descending.
    const reopened = server.sessions[3]!;
    expect(server.sessionDocs.get(reopened)!.tabs!.find(t => t.key === TAB)!.sort).toEqual([{ column: "order_id", dir: "desc" }]);
    // And the grid asks that session for its rows, not the first one.
    await waitFor(() => expect(server.windows.at(-1)?.session).toBe(reopened));
  });

  it("switching tabs and back while the sort save is in flight still ends on a session over the sort", async () => {
    server.workbook.doc.tabs!.push({
      key: "t2",
      name: "Customers",
      kind: "data",
      source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "customers" },
    });
    let release: () => void = () => {};
    const held = new Promise<void>(resolve => {
      release = resolve;
    });
    server.delay = async method => {
      if (method === "PUT" && server.puts.length === 1) await held;
    };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(server.opens).toBe(1));
    await openColumnOptions(u, "order_id");
    await u.click(screen.getByRole("button", { name: "Sort descending" }));
    await waitFor(() => expect(server.puts).toHaveLength(1));
    await u.click(screen.getByRole("tab", { name: "Customers" }));
    await u.click(screen.getByRole("tab", { name: "Orders" }));
    await act(async () => { release(); await vi.advanceTimersByTimeAsync(2000); });
    await waitFor(() => expect(server.windows.length).toBeGreaterThan(0));
    const last = server.windows.at(-1)!.session!;
    expect(server.sessionTabs.get(last)).toBe(TAB);
    expect(server.sessionDocs.get(last)!.tabs!.find(t => t.key === TAB)!.sort).toEqual([{ column: "order_id", dir: "desc" }]);
  });

  it("filter is saved with a chip and reopens the session; removing it saves again", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await openColumnOptions(u, "status");
    await pick(u, "Filter operator", "is");
    await u.type(screen.getByRole("textbox", { name: "Filter value" }), "status-1");
    await u.click(screen.getByRole("button", { name: "Apply filter" }));
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(tabDoc(lastPut().doc).filters).toEqual([{ column: "status", op: "eq", values: ["status-1"] }]);
    await waitFor(() => expect(server.opens).toBe(2));
    await u.click(screen.getByRole("button", { name: "Remove filter on status" }));
    await waitFor(() => expect(server.puts).toHaveLength(2));
    expect(tabDoc(lastPut().doc).filters ?? []).toEqual([]);
    await waitFor(() => expect(server.opens).toBe(3));
  });
});

describe("workbook screen: keyboard and focus", () => {
  const frame = () => document.querySelector('[data-name="sheet-grid"]') as HTMLElement;
  const gridCanvas = () => document.querySelector('[data-testid="data-grid-canvas"]') as HTMLElement;

  async function openMenuByKeyboard() {
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(gridCanvas()).not.toBeNull());
    fireEvent.keyDown(gridCanvas(), { key: "F10", keyCode: 121, shiftKey: true });
    return screen.findByRole("menu", { name: "Column order_id" });
  }

  it("Shift+F10 on the grid opens the column menu, and Esc returns focus to the grid", async () => {
    const u = user();
    renderScreen();
    await openMenuByKeyboard();
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("menu", { name: "Column order_id" })).toBeNull());
    await waitFor(() => expect(frame().contains(document.activeElement)).toBe(true));
    expect(document.activeElement).not.toBe(document.body);
  });

  it("a menu pick that opens the Rename dialog returns focus to the grid when the dialog closes", async () => {
    const u = user();
    renderScreen();
    const menu = await openMenuByKeyboard();
    await u.click(within(menu).getByRole("menuitem", { name: "Rename…" }));
    await screen.findByRole("dialog");
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await waitFor(() => expect(frame().contains(document.activeElement)).toBe(true));
  });

  it("sorting from the column menu by keyboard leaves focus inside the grid once the new session renders", async () => {
    const u = user();
    renderScreen();
    const menu = await openMenuByKeyboard();
    await waitFor(() => expect(server.opens).toBe(1));
    await u.keyboard("{ArrowDown}");
    await u.click(within(menu).getByRole("menuitem", { name: /Sort Z → A/ }));
    await waitFor(() => expect(server.opens).toBe(2));
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    await waitFor(() => expect(gridCanvas()).not.toBeNull());
    await waitFor(() => expect(frame().contains(document.activeElement)).toBe(true));
    expect(document.activeElement).not.toBe(document.body);
  });

  /** Makes every session open after the first take `ms` (fake) milliseconds. */
  function slowReopen(ms: number) {
    server.delay = async (method, path) => {
      if (method === "POST" && path.includes("/open")) await new Promise<void>(resolve => setTimeout(resolve, ms));
    };
  }

  async function sortZaByKeyboard(u: ReturnType<typeof user>, slowMs = 0) {
    const menu = await openMenuByKeyboard();
    await waitFor(() => expect(server.opens).toBe(1));
    if (slowMs > 0) slowReopen(slowMs);
    await u.keyboard("{ArrowDown}");
    await u.click(within(menu).getByRole("menuitem", { name: /Sort Z → A/ }));
  }

  it("Esc closes the menu, then a click on another tab keeps focus on the tab", async () => {
    server.workbook.doc.tabs!.push({
      key: "t2",
      name: "Customers",
      kind: "data",
      source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "customers" },
    });
    const u = user();
    renderScreen();
    await openMenuByKeyboard();
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("menu", { name: "Column order_id" })).toBeNull());
    const customers = screen.getByRole("tab", { name: "Customers" });
    await u.click(customers);
    await waitFor(() => expect(server.opens).toBe(2));
    await act(async () => { await vi.advanceTimersByTimeAsync(1500); });
    await waitFor(() => expect(gridCanvas()).not.toBeNull());
    await act(async () => { await vi.advanceTimersByTimeAsync(1500); });
    expect(frame().contains(document.activeElement)).toBe(false);
    expect(document.activeElement).toBe(customers);
  });

  it("a keyboard sort does not pull focus back to the grid after the user clicked the workbook name and typed", async () => {
    const u = user();
    renderScreen();
    await sortZaByKeyboard(u, 1500);
    const name = screen.getByRole("textbox", { name: "Workbook name" });
    await u.click(name);
    await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
    await waitFor(() => expect(gridCanvas()).not.toBeNull());
    await act(async () => { await vi.advanceTimersByTimeAsync(500); });
    expect(document.activeElement).toBe(name);
    await u.keyboard("x");
    expect((name as HTMLInputElement).value).toMatch(/x$/);
  });

  it("a keyboard sort whose session takes 7 s to open still ends with focus in the grid", async () => {
    const u = user();
    renderScreen();
    await sortZaByKeyboard(u, 7000);
    await act(async () => { await vi.advanceTimersByTimeAsync(7500); });
    await waitFor(() => expect(gridCanvas()).not.toBeNull());
    await waitFor(() => expect(frame().contains(document.activeElement)).toBe(true));
  });

  it("the refocus retry stops once focus landed in the grid", async () => {
    const u = user();
    renderScreen();
    await sortZaByKeyboard(u);
    await waitFor(() => expect(server.opens).toBe(2));
    await waitFor(() => expect(frame().contains(document.activeElement)).toBe(true));
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    const focus = vi.spyOn(HTMLElement.prototype, "focus");
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(focus).not.toHaveBeenCalled();
    focus.mockRestore();
  });

  it("the refocus retry is cleared when the screen unmounts", async () => {
    const u = user();
    const view = renderScreen();
    const focus = vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(() => {});
    const made = vi.spyOn(globalThis, "setInterval");
    const cleared = vi.spyOn(globalThis, "clearInterval");
    await sortZaByKeyboard(u);
    await waitFor(() => expect(server.opens).toBe(2));
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    // Focus never lands (the spy swallows it), so the retry is still running.
    const retries = made.mock.calls.flatMap((call, i) => (call[1] === 50 ? [made.mock.results[i]!.value] : []));
    expect(retries.length).toBeGreaterThan(0);
    const before = focus.mock.calls.length;
    await act(async () => { await vi.advanceTimersByTimeAsync(200); });
    expect(focus.mock.calls.length).toBeGreaterThan(before);
    view.unmount();
    for (const id of retries) expect(cleared).toHaveBeenCalledWith(id);
  });

  it("a keyboard sort from a menu opened while focus sat on another control does not pull focus into the grid", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(gridCanvas()).not.toBeNull());
    await waitFor(() => expect(server.opens).toBe(1));
    const name = screen.getByRole("textbox", { name: "Workbook name" });
    name.focus();
    fireEvent.keyDown(gridCanvas(), { key: "F10", keyCode: 121, shiftKey: true });
    const menu = await screen.findByRole("menu", { name: "Column order_id" });
    await u.click(within(menu).getByRole("menuitem", { name: /Sort Z → A/ }));
    await waitFor(() => expect(server.opens).toBe(2));
    await act(async () => { await vi.advanceTimersByTimeAsync(1500); });
    await waitFor(() => expect(gridCanvas()).not.toBeNull());
    await act(async () => { await vi.advanceTimersByTimeAsync(500); });
    expect(frame().contains(document.activeElement)).toBe(false);
  });

  it("Esc in the Filter dialog returns focus to the grid", async () => {
    const u = user();
    renderScreen();
    const menu = await openMenuByKeyboard();
    await u.click(within(menu).getByRole("menuitem", { name: /Filter…/ }));
    await screen.findByRole("dialog");
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await waitFor(() => expect(frame().contains(document.activeElement)).toBe(true));
  });

  describe("what is typed for a column while the tab is read anew", () => {
    /** Sorts by order_id and stops the save of it on its way; `save` lets it through, `answer` then the open it leads to. */
    async function sortHeld(u: ReturnType<typeof user>) {
      const held: { save?: () => void; open?: () => void } = {};
      await waitFor(() => expect(gridCanvas()).not.toBeNull());
      await waitFor(() => expect(server.opens).toBe(1));
      server.delay = (method, path) => {
        if (/\/open$/.test(path)) return new Promise<void>(resolve => (held.open = resolve));
        if (method === "PUT" || path.endsWith("/cells")) return new Promise<void>(resolve => (held.save = resolve));
        return null;
      };
      await sortZaByKeyboard(u);
      await waitFor(() => expect(held.save).toBeDefined());
      return {
        save: async () => {
          await act(async () => held.save!());
          await waitFor(() => expect(held.open).toBeDefined());
        },
        /** Lets the open through that ends without a grid. */
        refuse: () => act(async () => held.open!()),
        answer: async () => {
          server.delay = null;
          await act(async () => held.open!());
          await waitFor(() => expect(gridCanvas()).not.toBeNull());
          await act(async () => { await vi.advanceTimersByTimeAsync(500); });
        },
      };
    }

    it("a filter in the dialog stays, and is applied", async () => {
      const u = user();
      renderScreen();
      const sort = await sortHeld(u);
      await u.click(within(await openMenuByKeyboard()).getByRole("menuitem", { name: /Filter…/ }));
      await u.type(await screen.findByRole("textbox", { name: "Filter value" }), "99");
      const field = screen.getByRole("textbox", { name: "Filter value" });
      await sort.save();
      expect(field).toBeInTheDocument();
      await sort.answer();
      expect(field).toBeInTheDocument();
      expect(field).toHaveFocus();
      await u.type(field, "0{Enter}");
      await waitFor(() => expect(tabDoc(lastPut().doc).filters).toEqual([{ column: "order_id", op: "eq", values: ["990"] }]));
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    });

    it("a filter in the side panel stays", async () => {
      const u = user();
      renderScreen();
      const sort = await sortHeld(u);
      await openColumnOptions(u, "status");
      const field = screen.getByRole("textbox", { name: "Filter value" });
      await u.type(field, "paid");
      await sort.save();
      expect(field).toBeInTheDocument();
      await sort.answer();
      expect(field).toBeInTheDocument();
      expect(field).toHaveValue("paid");
    });

    it("the columns go when the person may no longer read the source", async () => {
      const u = user();
      server.onOpen = n => (n === 2 ? { status: 403, body: { error: "no", code: "source_forbidden", object: "sales.orders" } } : null);
      renderScreen();
      const sort = await sortHeld(u);
      await openColumnOptions(u, "status");
      await sort.save();
      expect(screen.getByRole("button", { name: "Options for status" })).toBeInTheDocument();
      await sort.refuse();
      await waitFor(() => expect(screen.queryByRole("button", { name: "Options for status" })).toBeNull());
    });

    it("another tab that is still opening does not show the columns of the one before", async () => {
      const u = user();
      const doc = server.workbook.doc;
      server.workbook = { ...server.workbook, doc: { ...doc, tabs: [...doc.tabs!, { ...tabDoc(doc), key: "t8", name: "Refunds" }] } };
      renderScreen();
      await waitFor(() => expect(gridCanvas()).not.toBeNull());
      await openColumnOptions(u, "status");
      server.delay = (_m, path) => (/\/open$/.test(path) ? new Promise<void>(() => {}) : null);
      await u.click(screen.getByRole("tab", { name: "Refunds" }));
      await waitFor(() => expect(screen.getByRole("tab", { name: "Refunds" })).toHaveAttribute("aria-selected", "true"));
      await openColumnsPanel(u);
      expect(screen.queryByRole("button", { name: "Options for status" })).toBeNull();
    });

    it("a sort that is refused meanwhile is said above the grid, not in place of the dialog", async () => {
      const u = user();
      server.onOpen = n => (n === 2 ? { status: 400, body: { error: "cannot order", code: "invalid_input", details: { field: "sort[0].column" } } } : null);
      renderScreen();
      const sort = await sortHeld(u);
      await u.click(within(await openMenuByKeyboard()).getByRole("menuitem", { name: /Filter…/ }));
      const field = await screen.findByRole("textbox", { name: "Filter value" });
      await u.type(field, "99");
      await sort.save();
      await sort.answer();
      expect(field).toBeInTheDocument();
      expect(field).toHaveValue("99");
      expect(screen.getByText(/can't be sorted/)).toBeInTheDocument();
    });

    it("a sort refused meanwhile leaves a filter being typed in the side panel with its text and focus", async () => {
      const u = user();
      server.onOpen = n => (n === 2 ? { status: 400, body: { error: "cannot order", code: "invalid_input", details: { field: "sort[0].column" } } } : null);
      renderScreen();
      const sort = await sortHeld(u);
      await openColumnOptions(u, "status");
      const field = screen.getByRole("textbox", { name: "Filter value" });
      await u.type(field, "paid");
      await sort.save();
      await sort.answer();
      expect(field).toBeInTheDocument();
      expect(field).toHaveValue("paid");
      expect(field).toHaveFocus();
      expect(screen.queryByRole("menu")).toBeNull();
      expect(screen.getByText(/can't be sorted/)).toBeInTheDocument();
    });
  });

  it("the first ArrowDown in the column menu moves focus to the first item", async () => {
    const u = user();
    renderScreen();
    const menu = await openMenuByKeyboard();
    await u.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(within(menu).getAllByRole("menuitem")[0]);
  });
});

describe("workbook screen: undo and redo", () => {
  it("steps back and forward over column, name and filter changes", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    const undo = screen.getByRole("button", { name: "Undo" });
    const redo = screen.getByRole("button", { name: "Redo" });
    expect(undo).toHaveAttribute("aria-disabled", "true");
    expect(redo).toHaveAttribute("aria-disabled", "true");

    await openColumnOptions(u, "status");
    await u.click(screen.getByRole("button", { name: "Hide column" }));
    await openColumnOptions(u, "status");
    await pick(u, "Filter operator", "is");
    await u.type(screen.getByRole("textbox", { name: "Filter value" }), "x");
    await u.click(screen.getByRole("button", { name: "Apply filter" }));
    expect(screen.getByRole("button", { name: "Remove filter on status" })).toBeInTheDocument();

    await u.click(undo); // the filter goes first
    expect(screen.queryByRole("button", { name: "Remove filter on status" })).toBeNull();
    await pastDebounce();
    await waitFor(() => expect(tabDoc(lastPut().doc).filters ?? []).toEqual([]));
    expect(tabDoc(lastPut().doc).columns?.find(c => c.id === "status")?.hidden).toBe(true);

    await u.click(undo); // then the hide
    await pastDebounce();
    await waitFor(() => expect(tabDoc(lastPut().doc).columns?.find(c => c.id === "status")?.hidden ?? false).toBe(false));
    expect(undo).toHaveAttribute("aria-disabled", "true");

    await u.click(redo);
    await u.click(redo);
    await pastDebounce();
    await waitFor(() => expect(tabDoc(lastPut().doc).filters).toHaveLength(1));
    expect(redo).toHaveAttribute("aria-disabled", "true");
  });
});

describe("workbook screen: layout (G1 T2)", () => {
  it("the tab strip and the status bar sit after the grid area, in one bottom bar", async () => {
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    const grid = await screen.findByTestId("workbook-grid");
    const tabs = screen.getByRole("tablist", { name: "Workbook tabs" });
    const status = document.querySelector('[data-name="sheet-status-bar"]')!;
    expect(grid.compareDocumentPosition(tabs) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(grid.compareDocumentPosition(status) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(tabs.closest('[data-name="bottom-bar"]')).toBe(status.closest('[data-name="bottom-bar"]'));
  });

  it("Data as of appears exactly once in the page, at the right end of the status bar", async () => {
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(screen.getAllByText(/Data as of/)).toHaveLength(1));
    const stamp = screen.getByText(/Data as of/);
    expect(stamp.closest('[data-name="sheet-status-bar"]')).not.toBeNull();
    expect(screen.getByRole("tablist", { name: "Workbook tabs" }).parentElement).not.toContainElement(stamp);
  });

  it("a sheet tab has no Data as of stamp: its cells are not a snapshot of a source", async () => {
    const doc = server.workbook.doc;
    server.workbook = { ...server.workbook, doc: { ...doc, tabs: [...doc.tabs!, { key: "t9", name: "Plan", kind: "sheet", content: "c-plan" }] } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(screen.getAllByText(/Data as of/)).toHaveLength(1));
    await u.click(screen.getByRole("tab", { name: "Plan" }));
    await waitFor(() => expect(screen.getByRole("tab", { name: "Plan" })).toHaveAttribute("aria-selected", "true"));
    expect(screen.queryByText(/Data as of/)).toBeNull();
    expect(document.querySelector('[data-name="sheet-status-bar"]')).not.toBeNull();
  });
});

describe("workbook screen: export (S4 F3)", () => {
  const exportPosts = () => server.requests.filter(r => r.method === "POST" && r.path.endsWith("/export"));

  it("File → Export tab as CSV posts the open session, and the downloads line stays when you switch tabs", async () => {
    h.perms = new Set(["sheet:read", "sheet:write", "sheet:export"]);
    const doc = server.workbook.doc;
    server.workbook = { ...server.workbook, doc: { ...doc, tabs: [...doc.tabs!, { key: "t9", name: "Plan", kind: "sheet", content: "c-plan" }] } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(server.sessions.length).toBeGreaterThan(0));
    await menuItem(u, "File", "Export tab as CSV");
    await waitFor(() => expect(exportPosts()).toHaveLength(1));
    expect(exportPosts()[0]!.path).toContain(`/tabs/${TAB}/export`);
    expect(exportPosts()[0]!.body).toEqual({ format: "csv", scope: "tab", selection: null, session: server.sessions[server.sessions.length - 1] });
    const downloads = await screen.findByRole("region", { name: "Downloads" });
    await waitFor(() => expect(downloads).toHaveTextContent("Exporting Orders.csv"));
    await u.click(screen.getByRole("tab", { name: "Plan" }));
    await waitFor(() => expect(screen.getByRole("tab", { name: "Plan" })).toHaveAttribute("aria-selected", "true"));
    expect(screen.getByRole("region", { name: "Downloads" })).toHaveTextContent("Exporting Orders.csv");
  });

  it("without sheet:export the File menu has no Export items and the tab menu has no Download", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    await screen.findByRole("menuitem", { name: "Version history" });
    expect(screen.queryByRole("menuitem", { name: /^Export/ })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: /^Download/ })).toBeNull();
    expect(exportPosts()).toHaveLength(0);
  });
});

describe("workbook screen: import (S4 F4)", () => {
  const csv = () => new File(["Tên,Số\nAn,1\n"], "khách.csv", { type: "text/csv" });
  const uploads = () => server.requests.filter(r => r.method === "POST" && r.path.endsWith("/imports"));
  const imported = (doc: { tabs?: { kind?: string; content?: string | null }[] }) => (doc.tabs ?? []).filter(t => t.kind === "sheet" && t.content === "c-imported");

  it("File → Import file…: preview, Import → the new sheet tab is added, selected and saved; one Undo removes it", async () => {
    const click = vi.spyOn(HTMLInputElement.prototype, "click");
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await menuItem(u, "File", "Import file…");
    expect(click).toHaveBeenCalled();
    click.mockRestore();
    await u.upload(screen.getByLabelText("Import file"), csv());
    const dialog = await screen.findByRole("dialog", { name: "Import khách.csv" });
    expect(within(dialog).getByRole("combobox", { name: "Type of column Số" })).toHaveTextContent("Number");
    await u.click(within(dialog).getByRole("button", { name: "Import" }));
    await waitFor(() => expect(screen.getByRole("tab", { name: "khách" })).toHaveAttribute("aria-selected", "true"));
    expect(server.importCommits).toEqual([expect.objectContaining({ tab_name: "khách", header: true })]);
    await waitFor(() => expect(imported(lastPut().doc)).toHaveLength(1));
    // The server's tab key was taken (t1 is Orders): the tab gets a free one.
    expect(imported(lastPut().doc)[0]).toMatchObject({ name: "khách" });
    expect((lastPut().doc.tabs ?? []).map(t => t.key)).toEqual(["t1", "t2"]);
    expect(screen.queryByRole("dialog")).toBeNull();

    await u.click(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(screen.queryByRole("tab", { name: "khách" })).toBeNull());
    await pastDebounce();
    await waitFor(() => expect(imported(lastPut().doc)).toHaveLength(0));
  });

  it("what only the final answer says stays on screen, beside the new tab, until it is dismissed", async () => {
    server.importWarnings = [{ code: "rules_dropped", message: "1 conditional formatting rule was left out: custom formulas.", column: null, count: 1 }];
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.upload(screen.getByLabelText("Import file"), csv());
    await u.click(within(await screen.findByRole("dialog", { name: "Import khách.csv" })).getByRole("button", { name: "Import" }));
    const said = await screen.findByRole("region", { name: "Imports" });
    expect(said).toHaveTextContent("1 conditional formatting rule was left out: custom formulas.");
    await waitFor(() => expect(imported(lastPut().doc)).toHaveLength(1));
    expect(screen.getByRole("region", { name: "Imports" })).toBeInTheDocument();
    await u.click(within(said).getByRole("button", { name: "Dismiss khách.csv" }));
    expect(screen.queryByRole("region", { name: "Imports" })).toBeNull();
  });

  it("a version conflict on the save after Import reloads the workbook and adds the tab once more", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await pastDebounce();
    await u.upload(screen.getByLabelText("Import file"), csv());
    const dialog = await screen.findByRole("dialog", { name: "Import khách.csv" });
    let conflicts = 0;
    server.putOverride = () => (conflicts++ === 0 ? { status: 409, body: { error: "The workbook changed", code: "version_conflict" } } : null);
    await u.click(within(dialog).getByRole("button", { name: "Import" }));
    await waitFor(() => expect(imported(server.workbook.doc)).toHaveLength(1));
    expect(server.puts.filter(p => imported(p.doc).length === 1)).toHaveLength(2);
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Saved"));
    expect(screen.getByRole("tab", { name: "khách" })).toHaveAttribute("aria-selected", "true");
  });

  it("a file dropped on the grid area opens the import preview", async () => {
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    const area = document.querySelector('[data-name="workbook-grid-area"]')!;
    fireEvent.drop(area, { dataTransfer: { files: [csv()], types: ["Files"] } });
    expect(await screen.findByRole("dialog", { name: "Import khách.csv" })).toBeInTheDocument();
    expect(uploads()).toHaveLength(1);
  });

  it("a 415 on upload shows the server's sentence", async () => {
    server.importUploadReply = { status: 415, body: { error: "Save the file as .xlsx or .csv and try again.", code: "import_format" } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.upload(screen.getByLabelText("Import file"), csv());
    const dialog = await screen.findByRole("dialog", { name: "Import khách.csv" });
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Save the file as .xlsx or .csv and try again.");
  });

  it("a viewer cannot import: the menu item is read-only and a drop does nothing", async () => {
    h.perms = new Set(["sheet:read"]);
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    expect(await screen.findByRole("menuitem", { name: "Import file…" })).toHaveAttribute("aria-disabled", "true");
    await u.keyboard("{Escape}");
    fireEvent.drop(document.querySelector('[data-name="workbook-grid-area"]')!, { dataTransfer: { files: [csv()], types: ["Files"] } });
    await pastDebounce();
    expect(uploads()).toHaveLength(0);
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});

describe("workbook screen: import, QA findings (S4 F4)", () => {
  const csv = (name = "khách.csv", body: BlobPart = "Tên,Số\nAn,1\n") => new File([body], name, { type: "text/csv" });
  const uploads = () => server.requests.filter(r => r.method === "POST" && r.path.endsWith("/imports"));
  const imported = (doc: { tabs?: { kind?: string; content?: string | null }[] }) => (doc.tabs ?? []).filter(t => t.kind === "sheet" && t.content === "c-imported");
  const area = () => document.querySelector('[data-name="workbook-grid-area"]')!;
  const conflict = { status: 409, body: { error: "The workbook changed", code: "version_conflict" } };
  const files = (...list: File[]) => ({ dataTransfer: { files: list, types: ["Files"], dropEffect: "none" } });

  async function importVia(u: ReturnType<typeof user>, file = csv()) {
    await u.upload(screen.getByLabelText("Import file"), file);
    const dialog = await screen.findByRole("dialog", { name: `Import ${file.name}` });
    await u.click(within(dialog).getByRole("button", { name: "Import" }));
  }

  it("a second version conflict after Import does not retry again: one reload, one retry", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await pastDebounce();
    server.putOverride = () => conflict;
    await importVia(u);
    await waitFor(() => expect(server.puts.filter(p => imported(p.doc).length === 1)).toHaveLength(2));
    await pastDebounce();
    await pastDebounce();
    expect(server.puts.filter(p => imported(p.doc).length === 1)).toHaveLength(2);
  });

  it("the retry after a conflict renames the tab when the reloaded workbook already has its name", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await pastDebounce();
    let first = true;
    server.putOverride = () => {
      if (!first) return null;
      first = false;
      const doc = server.workbook.doc;
      server.workbook = { ...server.workbook, version: server.workbook.version + 1, doc: { ...doc, tabs: [...doc.tabs!, { key: "t7", name: "khách", kind: "sheet", content: "c-other" }] } };
      return conflict;
    };
    await importVia(u);
    await waitFor(() => expect(imported(server.workbook.doc)).toHaveLength(1));
    expect(imported(server.workbook.doc)[0]).toMatchObject({ name: "khách (2)" });
    expect(server.workbook.doc.tabs!.find(t => t.key === "t7")).toMatchObject({ name: "khách", content: "c-other" });
  });

  it("the same file imported twice: a conflict on the second save still retries and keeps both tabs", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await pastDebounce();
    await importVia(u);
    await waitFor(() => expect(imported(server.workbook.doc)).toHaveLength(1));
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Saved"));
    let first = true;
    server.putOverride = () => {
      if (!first) return null;
      first = false;
      return conflict;
    };
    await importVia(u);
    await waitFor(() => expect(imported(server.workbook.doc)).toHaveLength(2));
    expect(imported(server.workbook.doc).map(t => (t as { name?: string }).name)).toEqual(["khách", "khách (2)"]);
  });

  it("at the tab limit File → Import file… is off and a dropped file is not uploaded", async () => {
    server.settingsOverride = { status: 200, body: { max_tabs: 1, window_max_rows: 500, copy_max_cells: 100000 } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(server.requests.some(r => r.path.endsWith("/sheets/settings"))).toBe(true));
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    expect(await screen.findByRole("menuitem", { name: "Import file…" })).toHaveAttribute("aria-disabled", "true");
    await u.keyboard("{Escape}");
    fireEvent.drop(area(), files(csv()));
    expect(await screen.findByRole("alert")).toHaveTextContent("This workbook already has the most tabs allowed (1).");
    await pastDebounce();
    expect(uploads()).toHaveLength(0);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("dragging a file over the grid area: a writer may drop it (copy), a viewer may not (none); the browser never takes it", async () => {
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    const over = createEvent.dragOver(area(), files(csv()));
    fireEvent(area(), over);
    expect(over.defaultPrevented).toBe(true);
    expect((over as DragEvent).dataTransfer!.dropEffect).toBe("copy");
  });

  it("a viewer's dragover and drop are held from the browser and the file is ignored", async () => {
    h.perms = new Set(["sheet:read"]);
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    const over = createEvent.dragOver(area(), files(csv()));
    fireEvent(area(), over);
    expect(over.defaultPrevented).toBe(true);
    expect((over as DragEvent).dataTransfer!.dropEffect).toBe("none");
    expect(fireEvent.drop(area(), files(csv()))).toBe(false);
    await pastDebounce();
    expect(uploads()).toHaveLength(0);
  });

  it("a file dropped while the import dialog is open is held from the browser and not uploaded", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.upload(screen.getByLabelText("Import file"), csv());
    const dialog = await screen.findByRole("dialog", { name: "Import khách.csv" });
    const over = createEvent.dragOver(dialog, files(csv("other.csv")));
    fireEvent(dialog, over);
    expect(over.defaultPrevented).toBe(true);
    expect(fireEvent.drop(dialog, files(csv("other.csv")))).toBe(false);
    expect(fireEvent.drop(area(), files(csv("other.csv")))).toBe(false);
    await pastDebounce();
    expect(uploads()).toHaveLength(1);
    expect(screen.getByRole("dialog", { name: "Import khách.csv" })).toBeInTheDocument();
  });

  it("a dropped .xls or a file over import_max_mb shows the server's sentence and is not uploaded", async () => {
    server.settingsOverride = { status: 200, body: { max_tabs: 20, window_max_rows: 500, copy_max_cells: 100000, import_max_mb: 2 } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(server.requests.some(r => r.path.endsWith("/sheets/settings"))).toBe(true));
    fireEvent.drop(area(), files(new File(["x"], "sales.xls")));
    const dialog = await screen.findByRole("dialog", { name: "Import sales.xls" });
    expect(within(dialog).getByRole("alert")).toHaveTextContent("Save the file as .xlsx or .csv and try again.");
    await u.click(within(dialog).getByRole("button", { name: "Close" }));
    fireEvent.drop(area(), files(csv("big.csv", new Uint8Array(3 * 1024 * 1024))));
    expect(await screen.findByRole("alert")).toHaveTextContent("This file is 3 MB; the limit is 2 MB.");
    expect(uploads()).toHaveLength(0);
  });
});

describe("workbook screen: Download needs sheet:export (S4 F3)", () => {
  it("a writer without sheet:export gets a tab menu with no Download items", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
    const menu = await screen.findByRole("menu", { name: "Tab Orders" });
    expect(within(menu).getByRole("menuitem", { name: "Rename" })).toBeInTheDocument();
    expect(within(menu).queryByRole("menuitem", { name: /Download/ })).toBeNull();
  });

  it("a viewer without sheet:export gets no tab menu; with it, the Download items", async () => {
    h.perms = new Set(["sheet:read"]);
    const u = user();
    const view = renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
    await pastDebounce();
    expect(screen.queryByRole("menu", { name: "Tab Orders" })).toBeNull();
    view.unmount();

    h.perms = new Set(["sheet:read", "sheet:export"]);
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
    expect(await screen.findByRole("menuitem", { name: "Download as CSV" })).toBeInTheDocument();
  });
});

describe("workbook screen: version history", () => {
  it("lists versions, previews one without changing the workbook, and restores it", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await menuItem(u, "File", "Version history");
    const panel = await screen.findByRole("complementary", { name: "Version history" });
    expect(await within(panel).findByText(/Grace Hopper/)).toBeInTheDocument();
    expect(within(panel).getAllByRole("listitem")).toHaveLength(3);

    await u.click(within(panel).getByRole("button", { name: "Preview version 2" }));
    expect(await within(panel).findByText(/1 column hidden/i)).toBeInTheDocument();
    expect(server.puts).toHaveLength(0);

    await u.click(within(panel).getByRole("button", { name: "Restore version 2" }));
    await waitFor(() => expect(server.workbook.version).toBe(4));
    expect(server.versions[0]!.label).toBe("Restored from v2");
    // The screen now shows the restored doc: status is hidden.
    await openColumnOptions(u, "status");
    expect(screen.getByRole("button", { name: "Show column" })).toBeInTheDocument();
  });
});

describe("workbook screen: negatives", () => {
  describe("Move to Trash follows the owner-or-manage rule", () => {
    // The File menu always lists Move to trash; "has it" means the item is enabled.
    const trashButton = async () => {
      await user().click(screen.getByRole("menuitem", { name: "File" }));
      const entry = await screen.findByRole("menuitem", { name: "Move to trash" });
      return entry.getAttribute("aria-disabled") === "true" ? null : entry;
    };

    it("an editor who does not own the workbook has no Move to Trash", async () => {
      h.perms = new Set(["sheet:read", "sheet:write"]);
      renderScreen("u2");
      await screen.findByRole("textbox", { name: "Workbook name" });
      expect(await trashButton()).toBeNull();
    });

    it("the owner with sheet:write has Move to Trash", async () => {
      h.perms = new Set(["sheet:read", "sheet:write"]);
      renderScreen("u1");
      await screen.findByRole("textbox", { name: "Workbook name" });
      expect(await trashButton()).not.toBeNull();
    });

    it("a sheet:manage holder without sheet:write and without ownership has Move to Trash", async () => {
      h.perms = new Set(["sheet:read", "sheet:manage"]);
      renderScreen("u2");
      await screen.findByRole("textbox", { name: "Workbook name" });
      expect(await trashButton()).not.toBeNull();
    });

    it("a read-only viewer who is the creator has Move to Trash (backend lets the owner through)", async () => {
      h.perms = new Set(["sheet:read"]);
      renderScreen("u1");
      await screen.findByRole("textbox", { name: "Workbook name" });
      expect(await trashButton()).not.toBeNull();
    });

    it("a read-only viewer who is not the creator has no Move to Trash", async () => {
      h.perms = new Set(["sheet:read"]);
      renderScreen("u2");
      await screen.findByRole("textbox", { name: "Workbook name" });
      expect(await trashButton()).toBeNull();
    });
  });

  it("a viewer without sheet:write sees a read-only workbook and never saves", async () => {
    h.perms = new Set(["sheet:read"]);
    const u = user();
    renderScreen();
    const name = await screen.findByRole("textbox", { name: "Workbook name" });
    expect(name).toHaveAttribute("readonly");
    expect(screen.getByRole("button", { name: "Undo" })).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("status")).toHaveTextContent("View only");
    await openColumnsPanel(u);
    await u.click(await screen.findByRole("button", { name: "Options for status" }));
    expect(screen.queryByRole("button", { name: "Hide column" })).toBeNull();
    await pastDebounce();
    expect(server.puts).toHaveLength(0);
    expect(server.requests.filter(r => r.method === "PUT")).toHaveLength(0);
  });

  it("every PUT carries If-Match and the server never answers 428", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await openColumnOptions(u, "status");
    await u.click(screen.getByRole("button", { name: "Hide column" }));
    await openColumnOptions(u, "order_id");
    await u.click(screen.getByRole("button", { name: "Sort ascending" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts.length).toBeGreaterThan(0));
    for (const put of server.puts) expect(put.ifMatch).toMatch(/^"?\d+"?$/);
    expect(screen.getByRole("status")).not.toHaveTextContent(/precondition/i);
  });

  it("503 sheets_not_enabled shows the disabled message", async () => {
    server.getWorkbookOverride = { status: 503, body: { error: "off", code: "sheets_not_enabled" } };
    renderScreen();
    expect(await screen.findByText("Egret Sheets is not turned on for this workspace.")).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Workbook name" })).toBeNull();
  });

  it("403 source_forbidden on open says there is no access, links Access requests, and still lets the workbook be trashed", async () => {
    server.onOpen = () => ({ status: 403, body: { error: "no", code: "source_forbidden", object: "sales.orders" } });
    const u = user();
    renderScreen();
    const alert = await screen.findByText(/sales\.orders/);
    expect(alert).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Access requests" })).toHaveAttribute("href", `/explore/${WS}/settings/requests`);
    expect(screen.getByRole("textbox", { name: "Workbook name" })).toBeInTheDocument();
    await menuItem(u, "File", "Move to trash");
    await waitFor(() => expect(server.requests.some(r => r.method === "POST" && r.path.endsWith(`/sheets/${WORKBOOK}/trash`))).toBe(true));
  });
});

describe("workbook screen: status bar, go to row, Ctrl+Arrow", () => {
  const canvas = () => document.querySelector<HTMLCanvasElement>("canvas[data-testid='data-grid-canvas']")!;
  const hasRow = (row: number) => server.windows.some(w => w.offset <= row && w.offset + w.limit > row);

  beforeEach(() => {
    // jsdom has no element scrolling; the grid's scroller may call it on a jump.
    Element.prototype.scrollTo = (() => {}) as typeof Element.prototype.scrollTo;
  });
  afterEach(() => {
    delete (Element.prototype as { scrollTo?: unknown }).scrollTo;
  });

  async function ready(rows = "1,000") {
    renderScreen();
    await screen.findByText(`${rows} rows`);
    await waitFor(() => expect(canvas()).not.toBeNull());
  }

  it("the name box on a data tab jumps to the typed row, like Go to row", async () => {
    const u = user();
    await ready();
    const box = await screen.findByRole("textbox", { name: "Name box" });
    expect(box).toHaveValue("A1");
    await u.click(box);
    await u.keyboard("{Control>}a{/Control}B732{Enter}");
    await waitFor(() => expect(hasRow(731)).toBe(true));
    expect(box).not.toHaveAttribute("aria-invalid", "true");
  });

  it("the name box on a data tab refuses a row past the end and does not read it", async () => {
    const u = user();
    await ready();
    const box = await screen.findByRole("textbox", { name: "Name box" });
    await u.click(box);
    await u.keyboard("{Control>}a{/Control}A5000{Enter}");
    expect(box).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByRole("alert")).toHaveTextContent(/1000 rows/);
    expect(hasRow(4999)).toBe(false);
  });

  it("shows the row count under the grid", async () => {
    await ready();
    expect(screen.getByRole("button", { name: "Go to row" })).toBeInTheDocument();
  });

  it("Go to row reads the window holding that exact row", async () => {
    const u = user();
    await ready();
    await u.click(screen.getByRole("button", { name: "Go to row" }));
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "732{Enter}");

    await waitFor(() => expect(hasRow(731)).toBe(true));
    expect(screen.queryByRole("textbox", { name: "Row number" })).toBeNull();
  });

  it("Ctrl+G opens Go to row from the grid", async () => {
    await ready();
    act(() => {
      canvas().dispatchEvent(new KeyboardEvent("keydown", { key: "g", ctrlKey: true, bubbles: true }));
    });
    expect(await screen.findByRole("textbox", { name: "Row number" })).toBeInTheDocument();
  });

  it("Ctrl+Down asks /edge for the active cell's column and row, then loads the answer row", async () => {
    server.onEdge = () => ({ status: 200, body: { row: 640 } });
    const u = user();
    await ready();
    // Land on row 5 of the first column, then jump down.
    await u.click(screen.getByRole("button", { name: "Go to row" }));
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "6{Enter}");
    act(() => {
      canvas().dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", ctrlKey: true, bubbles: true }));
    });

    await waitFor(() => expect(server.edges).toHaveLength(1));
    expect(server.edges[0]).toMatchObject({ column: "order_id", from_row: 5, dir: "down", session: server.sessions[0] });
    await waitFor(() => expect(hasRow(640)).toBe(true));
  });

  it("Ctrl+Up on a source the engine cannot probe says so inline and keeps the grid", async () => {
    server.onEdge = () => ({ status: 400, body: { error: "count, summary and edge support Trino sources only", code: "unsupported_engine" } });
    const u = user();
    await ready();
    await u.click(screen.getByRole("button", { name: "Go to row" }));
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "10{Enter}");
    act(() => {
      canvas().dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", ctrlKey: true, bubbles: true }));
    });

    expect(await screen.findByText("Jumping to the edge of the data works on Trino sources only.")).toBeInTheDocument();
    expect(canvas()).not.toBeNull();
  });

  it("Ctrl+C on a million-row selection says the copy limit at once and a new selection clears it", async () => {
    server.total = 1_000_000;
    const u = user();
    await ready("1,000,000");
    await u.click(screen.getByRole("button", { name: "Go to row" }));
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "1{Enter}");
    act(() => {
      canvas().dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", ctrlKey: true, shiftKey: true, bubbles: true }));
    });
    await waitFor(() => expect(document.activeElement?.closest("[data-name='sheet-grid']")).not.toBeNull());

    const copy = new Event("copy", { bubbles: true, cancelable: true });
    Object.defineProperty(copy, "clipboardData", { value: { setData: vi.fn() } });
    act(() => {
      document.activeElement!.dispatchEvent(copy);
    });

    expect(copy.defaultPrevented).toBe(true);
    expect(await screen.findByText("This selection has 1,000,000 cells. Copy takes up to 100,000: select fewer cells.")).toBeInTheDocument();
    await u.click(screen.getByRole("button", { name: "Go to row" }));
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "2{Enter}");
    await waitFor(() => expect(screen.queryByText(/Copy takes up to/)).toBeNull());
  });

  it("Ctrl+Down re-opens an expired session once and still lands", async () => {
    server.onEdge = call => (call === 1 ? { status: 410, body: { error: "expired", code: "session_expired" } } : { status: 200, body: { row: 900 } });
    const u = user();
    await ready();
    await u.click(screen.getByRole("button", { name: "Go to row" }));
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "1{Enter}");
    act(() => {
      canvas().dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", ctrlKey: true, bubbles: true }));
    });

    await waitFor(() => expect(server.edges).toHaveLength(2));
    expect(server.opens).toBe(2);
    await waitFor(() => expect(hasRow(900)).toBe(true));
  });
});

describe("workbook screen: window index and sort errors", () => {
  const canvas = () => document.querySelector<HTMLCanvasElement>("canvas[data-testid='data-grid-canvas']");
  const gridCanvas = () => document.querySelector('[data-testid="data-grid-canvas"]') as HTMLElement;
  const unavailable = { status: 503, body: { error: "internal error", code: "window_build_unavailable" } };
  const tooLarge = { status: 503, body: { error: "internal error", code: "window_build_too_large" } };
  const unorderable = (field: string) => ({
    status: 400,
    body: { error: `${field}: column "order_id" cannot be sorted: its type has no order`, code: "invalid_input", details: { field } },
  });
  const sessionSort = (session: string | null | undefined) => server.sessionDocs.get(session ?? "")?.tabs?.[0]?.sort ?? [];

  beforeEach(() => {
    Element.prototype.scrollTo = (() => {}) as typeof Element.prototype.scrollTo;
  });
  afterEach(() => {
    delete (Element.prototype as { scrollTo?: unknown }).scrollTo;
  });

  it("503 window_build_too_large on /window says to add a filter, never the raw 503, and offers no Retry", async () => {
    server.onWindow = () => tooLarge;
    renderScreen();
    expect(await screen.findByText(TOO_LARGE_TEXT)).toBeInTheDocument();
    expect(screen.queryByText(/internal error|503|Something went wrong/i)).toBeNull();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("a workspace window_max_rows of 100: no window asks for more than 100 rows and the viewport still fills", async () => {
    server.windowMaxRows = 100;
    renderScreen();
    expect(await screen.findByText("1,000 rows")).toBeInTheDocument();
    // The first screen plus its prefetch is more than 100 rows, so it must arrive as several clamped windows.
    await waitFor(() => expect(server.windows.length).toBeGreaterThan(1));
    expect(server.windows.map(w => w.limit).filter(limit => limit > 100)).toEqual([]);
    const visibleRows = Math.ceil((400 - SHEET_HEADER_HEIGHT) / SHEET_ROW_HEIGHT);
    const unread = Array.from({ length: visibleRows }, (_, row) => row).filter(
      row => !server.windows.some(w => w.offset <= row && w.offset + w.limit > row),
    );
    expect(unread).toEqual([]);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("a 400 on limit that a smaller read cannot cure says so with a Retry, not a blank grid", async () => {
    server.onWindow = () => ({ status: 400, body: { error: "limit must be between 1 and 10", code: "invalid_input", details: { field: "limit" } } });
    renderScreen();
    expect(await screen.findByText(WINDOW_LIMIT_TEXT)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
  });

  it("503 window_build_unavailable on /window offers Retry, which reads the rows again and clears the message", async () => {
    server.onWindow = call => (call === 1 ? unavailable : null);
    const u = user();
    renderScreen();
    expect(await screen.findByText(UNAVAILABLE_TEXT)).toBeInTheDocument();
    const windows = server.windows.length;
    await u.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(server.windows.length).toBeGreaterThan(windows));
    await waitFor(() => expect(screen.queryByText(UNAVAILABLE_TEXT)).toBeNull());
    expect(await screen.findByText("1,000 rows")).toBeInTheDocument();
  });

  it("503 window_build_too_large on /edge says to add a filter and keeps the grid", async () => {
    server.onEdge = () => tooLarge;
    const u = user();
    renderScreen();
    await screen.findByText("1,000 rows");
    await waitFor(() => expect(canvas()).not.toBeNull());
    await u.click(screen.getByRole("button", { name: "Go to row" }));
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "6{Enter}");
    act(() => {
      canvas()!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", ctrlKey: true, bubbles: true }));
    });
    expect(await screen.findByText(TOO_LARGE_TEXT)).toBeInTheDocument();
    expect(canvas()).not.toBeNull();
  });

  it("503 window_build_unavailable on /edge offers Retry, which asks /edge again and lands", async () => {
    server.onEdge = call => (call === 1 ? unavailable : { status: 200, body: { row: 700 } });
    const u = user();
    renderScreen();
    await screen.findByText("1,000 rows");
    await waitFor(() => expect(canvas()).not.toBeNull());
    await u.click(screen.getByRole("button", { name: "Go to row" }));
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "6{Enter}");
    act(() => {
      canvas()!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", ctrlKey: true, bubbles: true }));
    });
    expect(await screen.findByText(UNAVAILABLE_TEXT)).toBeInTheDocument();
    await u.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(server.edges).toHaveLength(2));
    expect(server.edges[1]).toMatchObject({ column: server.edges[0]!.column, from_row: server.edges[0]!.from_row, dir: "down" });
    await waitFor(() => expect(server.windows.some(w => w.offset <= 700 && w.offset + w.limit > 700)).toBe(true));
    expect(screen.queryByText(UNAVAILABLE_TEXT)).toBeNull();
  });

  it("sorting by an unorderable column undoes the sort, says so at the column menu, and disables Sort there", async () => {
    server.onWindow = (_call, request) => (sessionSort(request.session).length > 0 ? unorderable("sort[0].column") : null);
    const u = user();
    renderScreen();
    await screen.findByText("1,000 rows");
    await waitFor(() => expect(gridCanvas()).not.toBeNull());
    fireEvent.keyDown(gridCanvas(), { key: "F10", keyCode: 121, shiftKey: true });
    const menu = await screen.findByRole("menu", { name: "Column order_id" });
    await u.click(within(menu).getByRole("menuitem", { name: /Sort A → Z/ }));

    // The sort is saved, the server refuses it, and the screen saves the sort it had before.
    await waitFor(() => expect(server.puts.length).toBeGreaterThanOrEqual(2));
    expect(tabDoc(server.puts[0]!.doc).sort).toEqual([{ column: "order_id", dir: "asc" }]);
    expect(tabDoc(lastPut().doc).sort ?? []).toEqual([]);

    const reopened = await screen.findByRole("menu", { name: "Column order_id" });
    expect(within(reopened).getByRole("alert")).toHaveTextContent("“order_id” can't be sorted: its type has no order.");
    expect(within(reopened).getByRole("menuitem", { name: /Sort A → Z/ })).toHaveAttribute("aria-disabled", "true");
    expect(within(reopened).getByRole("menuitem", { name: /Sort Z → A/ })).toHaveAttribute("aria-disabled", "true");
    // The raw server sentence never shows.
    expect(screen.queryByText(/sort\[0\]\.column/)).toBeNull();
    // The undone sort reopens a session that reads rows again, and the refusal does not loop.
    await waitFor(() => expect(screen.getByText("1,000 rows")).toBeInTheDocument());
    const puts = server.puts.length;
    await pastDebounce();
    expect(server.puts).toHaveLength(puts);
  });

  it("a source with nothing orderable says so in plain words and never saves", async () => {
    server.onWindow = () => unorderable("sort");
    renderScreen();
    expect(await screen.findByText(NOTHING_ORDERABLE_TEXT)).toBeInTheDocument();
    await pastDebounce();
    expect(server.puts).toHaveLength(0);
    expect(screen.queryByText(/cannot be sorted: its type/)).toBeNull();
  });
});

describe("workbook screen: copy progress and build progress", () => {
  const canvas = () => document.querySelector<HTMLCanvasElement>("canvas[data-testid='data-grid-canvas']");

  beforeEach(() => {
    Element.prototype.scrollTo = (() => {}) as typeof Element.prototype.scrollTo;
  });
  afterEach(() => {
    delete (Element.prototype as { scrollTo?: unknown }).scrollTo;
  });

  it("a copy that has to load rows says Copying… until it is written, then clears", async () => {
    const writeText = vi.fn(async () => {});
    // After user-event's setup, which puts its own clipboard on navigator.
    const u = user();
    vi.stubGlobal("navigator", { ...navigator, platform: navigator.platform, userAgent: navigator.userAgent, clipboard: { writeText } });
    renderScreen();
    await screen.findByText("1,000 rows");
    await waitFor(() => expect(canvas()).not.toBeNull());
    await u.click(screen.getByRole("button", { name: "Go to row" }));
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "1{Enter}");
    act(() => {
      canvas()!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", ctrlKey: true, shiftKey: true, bubbles: true }));
    });
    await waitFor(() => expect(document.activeElement?.closest("[data-name='sheet-grid']")).not.toBeNull());
    const held: (() => void)[] = [];
    server.windowReplyDelay = () => new Promise<void>(resolve => { held.push(resolve); });

    const copy = new Event("copy", { bubbles: true, cancelable: true });
    Object.defineProperty(copy, "clipboardData", { value: { setData: vi.fn() } });
    act(() => {
      document.activeElement!.dispatchEvent(copy);
    });

    expect(await screen.findByText("Copying…")).toBeInTheDocument();
    expect(screen.getByText("Copying…").closest("[role='status']")).not.toBeNull();
    expect(writeText).not.toHaveBeenCalled();
    server.windowReplyDelay = null;
    for (const release of held) release();
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.queryByText("Copying…")).toBeNull());
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("a building window shows an indeterminate bar at 0, a determinate one once progress is reported, and no ETA", async () => {
    // Every window read polls once a second; the build reports 0, then 40 %, then the rows are ready.
    let progress: number | null = 0;
    server.onWindow = () =>
      progress === null ? null : { status: 202, body: { building: true, progress }, headers: { "retry-after": "1" } };
    renderScreen();

    const bar = await screen.findByRole("progressbar", { name: "Preparing rows" });
    expect(bar).not.toHaveAttribute("aria-valuenow");
    // Indeterminate is a sliding segment, not a 0 % (empty) fill.
    const indicator = within(bar).getByTestId("progress-indicator");
    expect(indicator).toHaveClass("progress-indeterminate");
    expect(indicator.style.transform).not.toBe("translateX(-100%)");
    expect(screen.getByText("Preparing rows…")).toBeInTheDocument();
    progress = 0.4;
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    await waitFor(() => expect(screen.getByRole("progressbar", { name: "Preparing rows" })).toHaveAttribute("aria-valuenow", "40"));
    expect(screen.getByText("Preparing rows… 40%")).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/remaining|left|ETA|\bsec|\bmin/i);
    progress = null;
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    await waitFor(() => expect(screen.queryByRole("progressbar", { name: "Preparing rows" })).toBeNull());
    expect(await screen.findByText("1,000 rows")).toBeInTheDocument();
  });
});

describe("workbook screen: tab strip (S2 F4)", () => {
  it("+ New sheet tab saves a sheet tab with no content or source and mounts its cell grid on its own session", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(server.opens).toBe(1));
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    await u.click(await screen.findByRole("menuitem", { name: "New sheet tab" }));
    const added = screen.getByRole("tab", { name: "Sheet1" });
    expect(added).toHaveAttribute("aria-selected", "true");
    expect(added).toHaveAccessibleDescription("Sheet tab");
    // The sheet tab is opened on its own session and its cell grid mounts in the grid area.
    await waitFor(() => expect(document.querySelector("[data-name='workbook-grid-area'] canvas[data-testid='data-grid-canvas']")).not.toBeNull());
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(1));
    const doc = lastPut().doc;
    const sheet = doc.tabs!.find(t => t.name === "Sheet1")!;
    expect(sheet).toEqual({ key: expect.any(String), name: "Sheet1", kind: "sheet" });
    expect(doc.active_tab).toBe(sheet.key);
    expect(server.openedTabs[server.openedTabs.length - 1]).toBe(sheet.key);
    expect(server.opens).toBe(2); // the data tab's session and the sheet tab's own
  });

  it("one Reload clears the workbook banner and the sheet tab's banner together", async () => {
    Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    await u.click(await screen.findByRole("menuitem", { name: "New sheet tab" }));
    const bar = await screen.findByRole("textbox", { name: "Formula bar" });
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(1));
    server.strictCellRev = true;
    server.rev += 5; // someone else wrote the workbook
    fireEvent.change(bar, { target: { value: "hello" } });
    fireEvent.keyDown(bar, { key: "Enter" });
    expect(await screen.findByText(/This sheet was changed by someone else/)).toBeInTheDocument();
    expect(await screen.findByText(/This workbook changed elsewhere/)).toBeInTheDocument();
    const opens = server.opens;
    const workbookBanner = screen.getByText(/This workbook changed elsewhere/);
    await u.click(within(workbookBanner).getByRole("button", { name: "Reload" }));
    await waitFor(() => expect(screen.queryByText(/This sheet was changed by someone else/)).toBeNull());
    expect(screen.queryByText(/This workbook changed elsewhere/)).toBeNull();
    await waitFor(() => expect(server.opens).toBe(opens + 1));
  });

  it("tab keys from the grid area switch tabs, but not while typing in the formula bar", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    await u.click(await screen.findByRole("menuitem", { name: "New sheet tab" }));
    const added = screen.getByRole("tab", { name: "Sheet1" });
    await waitFor(() => expect(document.querySelector("[data-name='sheet-formula-bar']")).not.toBeNull());
    const typing = document.querySelector("[data-name='sheet-formula-bar'] [contenteditable], [data-name='sheet-formula-bar'] textarea, [data-name='sheet-formula-bar'] input") as HTMLElement;
    expect(typing).not.toBeNull();
    typing.focus();
    fireEvent.keyDown(typing, { key: "PageUp", ctrlKey: true, shiftKey: true });
    expect(added).toHaveAttribute("aria-selected", "true");
    const canvas = document.querySelector("[data-name='workbook-grid-area'] canvas[data-testid='data-grid-canvas']") as HTMLElement;
    fireEvent.keyDown(canvas, { key: "PageUp", ctrlKey: true, shiftKey: true });
    expect(added).toHaveAttribute("aria-selected", "false");
  });

  /** Serves the picker's database list, which the fake sheets server does not, then opens + New data tab. */
  async function openNewDataTab(u: ReturnType<typeof user>) {
    const inner = globalThis.fetch;
    vi.stubGlobal("fetch", async (input: string, init?: RequestInit) =>
      new URL(String(input), "http://x").pathname.endsWith("/databases")
        ? new Response(JSON.stringify([{ id: "db1", name: "Warehouse" }]), { status: 200, headers: { "content-type": "application/json" } })
        : inner(input, init),
    );
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    await u.click(await screen.findByRole("menuitem", { name: "New data tab…" }));
    return screen.findByRole("dialog", { name: "New data tab" });
  }

  it("+ New data tab opens the source picker; Add tab saves a data tab with that source", async () => {
    const u = user();
    renderScreen();
    const dialog = await openNewDataTab(u);
    await u.click(within(dialog).getByRole("tab", { name: "SQL" }));
    await pick(u, "Database", "Warehouse");
    await u.type(within(dialog).getByRole("textbox", { name: "SQL" }), "select 1");
    const name = within(dialog).getByRole("textbox", { name: "Tab name" });
    await u.clear(name);
    await u.type(name, "Q4 orders");
    await u.click(within(dialog).getByRole("button", { name: "Add tab" }));
    expect(await screen.findByRole("tab", { name: "Q4 orders" })).toHaveAttribute("aria-selected", "true");
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(FILLED ? 2 : 1));
    const tab = lastPut().doc.tabs!.find(t => t.name === "Q4 orders")!;
    expect(tab).toMatchObject({ kind: "data", source: { type: "sql", database_id: "db1", sql: "select 1" } });
  });

  it("a typed tab name spec §4.1 refuses shows the rename error and keeps Add tab off", async () => {
    const u = user();
    renderScreen();
    const dialog = await openNewDataTab(u);
    await u.click(within(dialog).getByRole("tab", { name: "SQL" }));
    await pick(u, "Database", "Warehouse");
    await u.type(within(dialog).getByRole("textbox", { name: "SQL" }), "select 1");
    const name = within(dialog).getByRole("textbox", { name: "Tab name" });
    const add = within(dialog).getByRole("button", { name: "Add tab" });
    for (const [typed, why] of [
      ["a/b", "A tab name can't contain any of these characters: [ ] : * ? / \\"],
      ["Q1:Q2", "A tab name can't contain any of these characters: [ ] : * ? / \\"],
      ["__x", "A tab name can't start with two underscores (__)."],
      ["orders", "Another tab is already called “Orders”. Choose a different name."],
    ] as const) {
      await u.clear(name);
      await u.type(name, typed);
      expect(name).toHaveAttribute("aria-invalid", "true");
      expect(name).toHaveAccessibleDescription(why);
      expect(within(dialog).getByRole("alert")).toHaveTextContent(why);
      expect(add).toBeDisabled();
    }
    await u.clear(name);
    await u.type(name, "Fine");
    expect(name).toHaveAttribute("aria-invalid", "false");
    expect(add).toBeEnabled();
  });

  it("a default tab name taken from the source is made valid and unique", async () => {
    const u = user();
    renderScreen();
    const dialog = await openNewDataTab(u);
    await pick(u, "Database", "Warehouse");
    await u.type(within(dialog).getByRole("textbox", { name: "Catalog" }), "c");
    await u.type(within(dialog).getByRole("textbox", { name: "Schema" }), "s");
    await u.type(within(dialog).getByRole("textbox", { name: "Table" }), "__orders");
    expect(within(dialog).getByRole("textbox", { name: "Tab name" })).toHaveValue("orders (2)");
    expect(within(dialog).queryByRole("alert")).toBeNull();
    await u.click(within(dialog).getByRole("button", { name: "Add tab" }));
    expect(await screen.findByRole("tab", { name: "orders (2)" })).toHaveAttribute("aria-selected", "true");
  });

  it("the workspace's max_tabs turns off adding a tab once the workbook has that many", async () => {
    server.settingsOverride = { status: 200, body: { max_tabs: 1, window_max_rows: 500, copy_max_cells: 100000 } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(server.requests.some(r => r.path.endsWith("/sheets/settings"))).toBe(true));
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    const item = await screen.findByRole("menuitem", { name: "New sheet tab" });
    await waitFor(() => expect(item).toHaveAttribute("aria-disabled", "true"));
    expect(item).toHaveAccessibleDescription("This workbook already has the most tabs allowed (1).");
  });

  it("settings that cannot be read fall back to 20 tabs", async () => {
    server.settingsOverride = { status: 500, body: { error: "boom", code: "internal" } };
    const doc = server.workbook.doc;
    const first = doc.tabs![0]!;
    server.workbook = {
      ...server.workbook,
      doc: { ...doc, tabs: [first, ...Array.from({ length: 19 }, (_, i) => ({ ...first, key: `x${i}`, name: `Extra ${i}` }))] },
    };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(server.requests.some(r => r.path.endsWith("/sheets/settings"))).toBe(true));
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    expect(await screen.findByRole("menuitem", { name: "New sheet tab" })).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("menuitem", { name: "New sheet tab" })).toHaveAccessibleDescription("This workbook already has the most tabs allowed (20).");
  });

  it("Duplicate from the tab menu saves a copy right after the tab", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Duplicate" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(lastPut().doc.tabs!.map(t => t.name)).toEqual(["Orders", "Orders (2)"]);
  });

  it("Duplicate on a sheet tab saves a new key with the source tab's content ref and leaves the source alone", async () => {
    const doc = server.workbook.doc;
    const plan: import("@/api/generated/model").SheetTab = { key: "t9", name: "Plan", kind: "sheet", content: "c-plan" };
    server.workbook = { ...server.workbook, doc: { ...doc, tabs: [...doc.tabs!, plan] } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Plan" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Duplicate" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(1));
    const tabs = lastPut().doc.tabs! as unknown as Record<string, unknown>[];
    expect(tabs.map(t => t.name)).toEqual(["Orders", "Plan", "Plan (2)"]);
    expect(tabs[1]).toEqual({ key: "t9", name: "Plan", kind: "sheet", content: "c-plan" });
    expect(tabs[2]).toEqual({ key: expect.any(String), name: "Plan (2)", kind: "sheet", content: "c-plan" });
    expect(tabs[2]!.key).not.toBe("t9");
  });

  it("Duplicate on a sheet tab says so and copies nothing when the latest content cannot be read", async () => {
    const doc = server.workbook.doc;
    const plan: import("@/api/generated/model").SheetTab = { key: "t9", name: "Plan", kind: "sheet", content: "c-old" };
    server.workbook = { ...server.workbook, doc: { ...doc, tabs: [...doc.tabs!, plan] } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    server.getWorkbookOverride = { status: 500, body: { error: "down", code: "internal" } };
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Plan" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Duplicate" }));
    expect(await screen.findByText("Plan was not copied: its latest content could not be read. Try again.")).toBeInTheDocument();
    await pastDebounce();
    expect(screen.getAllByRole("tab")).toHaveLength(2);
    expect(server.puts).toHaveLength(0);
    // A later try that reads the workbook copies it and clears the line.
    server.getWorkbookOverride = null;
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Plan" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Duplicate" }));
    await waitFor(() => expect(screen.getAllByRole("tab")).toHaveLength(3));
    expect(screen.queryByText(/was not copied/)).toBeNull();
  });

  it("undoing the delete of a sheet tab brings it back with the content ref the server holds now", async () => {
    const doc = server.workbook.doc;
    const open: import("@/api/generated/model").SheetTab = { key: "t9", name: "Plan", kind: "sheet", content: "c-plan" };
    const gone: import("@/api/generated/model").SheetTab = { key: "t8", name: "Extra", kind: "sheet", content: "c-old" };
    server.workbook = { ...server.workbook, doc: { ...doc, active_tab: "t9", tabs: [...doc.tabs!, open, gone] } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(document.querySelector("[data-name='sheet-tab-grid']")).not.toBeNull());
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Extra" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Delete" }));
    const dialog = await screen.findByRole("alertdialog");
    await u.click(within(dialog).getAllByRole("button").find(b => /delete/i.test(b.textContent ?? ""))!);
    await waitFor(() => expect(screen.queryByRole("tab", { name: "Extra" })).toBeNull());
    // Cell ops moved the tab's content on the server after the document the client holds was read.
    server.workbook = { ...server.workbook, doc: { ...server.workbook.doc, tabs: server.workbook.doc.tabs!.map(t => (t.key === "t8" ? { ...gone, content: "c-new" } : t)) } };
    await u.click(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(screen.getByRole("tab", { name: "Extra" })).toBeInTheDocument());
    await pastDebounce();
    await waitFor(() => expect(server.puts.length).toBeGreaterThan(0));
    expect((lastPut().doc.tabs as unknown as { key: string; content?: string }[]).find(t => t.key === "t8")?.content).toBe("c-new");
  });

  it("undoing the delete of a sheet tab says so and brings nothing back when the latest content cannot be read", async () => {
    const doc = server.workbook.doc;
    const open: import("@/api/generated/model").SheetTab = { key: "t9", name: "Plan", kind: "sheet", content: "c-plan" };
    const gone: import("@/api/generated/model").SheetTab = { key: "t8", name: "Extra", kind: "sheet", content: "c-old" };
    server.workbook = { ...server.workbook, doc: { ...doc, active_tab: "t9", tabs: [...doc.tabs!, open, gone] } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(document.querySelector("[data-name='sheet-tab-grid']")).not.toBeNull());
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Extra" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Delete" }));
    const dialog = await screen.findByRole("alertdialog");
    await u.click(within(dialog).getAllByRole("button").find(b => /delete/i.test(b.textContent ?? ""))!);
    await waitFor(() => expect(screen.queryByRole("tab", { name: "Extra" })).toBeNull());
    server.getWorkbookOverride = { status: 500, body: { error: "down", code: "internal" } };
    await u.click(screen.getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Extra was not restored: its latest content could not be read.")).toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: "Extra" })).toBeNull();
  });

  it("undoing the delete of a sheet tab the server has already dropped says so and does not put the old content ref back", async () => {
    const doc = server.workbook.doc;
    const open: import("@/api/generated/model").SheetTab = { key: "t9", name: "Plan", kind: "sheet", content: "c-plan" };
    const gone: import("@/api/generated/model").SheetTab = { key: "t8", name: "Extra", kind: "sheet", content: "c-old" };
    server.workbook = { ...server.workbook, doc: { ...doc, active_tab: "t9", tabs: [...doc.tabs!, open, gone] } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(document.querySelector("[data-name='sheet-tab-grid']")).not.toBeNull());
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Extra" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Delete" }));
    const dialog = await screen.findByRole("alertdialog");
    await u.click(within(dialog).getAllByRole("button").find(b => /delete/i.test(b.textContent ?? ""))!);
    await waitFor(() => expect(screen.queryByRole("tab", { name: "Extra" })).toBeNull());
    await pastDebounce();
    await waitFor(() => expect(server.puts.length).toBeGreaterThan(0));
    // The delete is saved: the server's document no longer has the tab, so there is no current ref to read.
    server.workbook = { ...server.workbook, doc: { ...server.workbook.doc, tabs: server.workbook.doc.tabs!.filter(t => t.key !== "t8") } };
    const puts = server.puts.length;
    await u.click(screen.getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Extra was not restored: the server no longer holds its content.")).toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: "Extra" })).toBeNull();
    await pastDebounce();
    expect(server.puts).toHaveLength(puts);
  });

  it("document steps made while a sheet tab is open undo and redo once each, and Undo ends disabled (no bounce through the editor's own history)", async () => {
    const doc = server.workbook.doc;
    const plan: import("@/api/generated/model").SheetTab = { key: "t9", name: "Plan", kind: "sheet", content: "c-plan" };
    server.workbook = { ...server.workbook, doc: { ...doc, active_tab: "t9", tabs: [...doc.tabs!, plan] } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(document.querySelector("[data-name='sheet-tab-grid']")).not.toBeNull());
    const names = () => screen.getAllByRole("tab").map(t => t.textContent);
    const store = new Map<string, string>();
    const dataTransfer = { setData: (k: string, v: string) => store.set(k, v), getData: (k: string) => store.get(k) ?? "", effectAllowed: "", dropEffect: "", types: ["text/x-egret-tab"] };
    // Moving a tab keeps the active tab, so the step goes on the sheet tab's undo stack.
    const move = (from: string, onto: string) => {
      const source = screen.getByRole("tab", { name: from });
      const target = screen.getByRole("tab", { name: onto });
      fireEvent.dragStart(source, { dataTransfer });
      fireEvent.dragOver(target, { dataTransfer });
      fireEvent.drop(target, { dataTransfer });
    };
    const start = names();
    move("Orders", "Plan");
    const afterOne = names();
    expect(afterOne).not.toEqual(start);
    move("Orders", "Plan");
    const afterTwo = names();
    expect(afterTwo).toEqual(start);
    const undo = screen.getByRole("button", { name: "Undo" });
    const redo = screen.getByRole("button", { name: "Redo" });
    await u.click(undo);
    expect(names()).toEqual(afterOne);
    await u.click(undo);
    expect(names()).toEqual(start);
    // Nothing is left to undo: the third press must not re-apply a change, and the button says so.
    expect(undo).toHaveAttribute("aria-disabled", "true");
    expect(names()).toEqual(start);
    expect(redo).not.toHaveAttribute("aria-disabled", "true");
    await u.click(redo);
    expect(names()).toEqual(afterOne);
    await u.click(redo);
    expect(names()).toEqual(afterTwo);
    expect(redo).toHaveAttribute("aria-disabled", "true");
  });

  it("Duplicate on a sheet tab gives the copy the content ref the server holds now, not the stale one the client has", async () => {
    const doc = server.workbook.doc;
    const plan: import("@/api/generated/model").SheetTab = { key: "t9", name: "Plan", kind: "sheet", content: "c-old" };
    server.workbook = { ...server.workbook, doc: { ...doc, tabs: [...doc.tabs!, plan] } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    // Cell ops since the document was read moved the tab's content on the server.
    server.workbook = { ...server.workbook, doc: { ...server.workbook.doc, tabs: server.workbook.doc.tabs!.map(t => (t.key === "t9" ? { ...plan, content: "c-new" } : t)) } };
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Plan" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Duplicate" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(1));
    const tabs = lastPut().doc.tabs! as unknown as Record<string, unknown>[];
    expect(tabs[2]).toEqual({ key: expect.any(String), name: "Plan (2)", kind: "sheet", content: "c-new" });
    expect(tabs[1]!.content).toBe("c-old");
  });
});

describe("workbook screen: Insert pivot and chart", () => {
  it("offers Pivot table and Chart only in the toolbar Insert menu; the + menu adds sheet and data tabs", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    expect(await screen.findByRole("menuitem", { name: "New sheet tab" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Pivot table" })).not.toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Chart" })).not.toBeInTheDocument();
  });

  it.skipIf(FILLED)("Insert → Pivot table on the data tab adds Pivot 1 reading it, switches to it and saves", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await menuItem(u, "Insert", "Pivot table");
    const strip = screen.getByRole("tablist");
    expect(within(strip).getByRole("tab", { name: /Pivot 1/ })).toHaveAttribute("aria-selected", "true");
    await pastDebounce();
    await waitFor(() => expect(server.puts.length).toBeGreaterThan(0));
    const pivot = lastPut().doc.tabs!.find(t => t.name === "Pivot 1")!;
    expect(pivot).toMatchObject({ kind: "pivot", viz: { source: { tab: TAB }, viz_type: "pivot_table" } });
    expect(lastPut().doc.active_tab).toBe(pivot.key);
  });

  it.skipIf(FILLED)("Insert → Pivot table shows the pivot pane (field list and zones), not the grid or a placeholder", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await menuItem(u, "Insert", "Pivot table");
    expect(await screen.findByTestId("pivot-pane")).toBeInTheDocument();
    expect(await screen.findByRole("group", { name: "Rows" })).toBeInTheDocument();
    expect(screen.queryByText(/is a pivot table\./)).toBeNull();
  });

  it.skipIf(FILLED)("Insert → Chart on the data tab adds Chart 1 and shows the chart editor instead of the grid", async () => {
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await menuItem(u, "Insert", "Chart");
    expect(within(screen.getByRole("tablist")).getByRole("tab", { name: /Chart 1/ })).toHaveAttribute("aria-selected", "true");
    expect(await screen.findByRole("combobox", { name: "Chart source" })).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: /formula/i })).toBeNull();
  });

  it("a viewer cannot use Insert: its items are disabled and say why", async () => {
    h.perms = new Set(["sheet:read"]);
    renderScreen("someone-else");
    await screen.findByText("View only: you can read this workbook but not change it.");
    const u = user();
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    expect(await screen.findByRole("menuitem", { name: "Version history" })).not.toHaveAttribute("aria-disabled", "true");
    await u.keyboard("{Escape}");
    await u.click(screen.getByRole("menuitem", { name: "Insert" }));
    for (const name of ["Pivot table", "Chart", "Sheet"]) {
      expect(await screen.findByRole("menuitem", { name })).toHaveAttribute("aria-disabled", "true");
    }
  });
});

describe("workbook screen: menu bar and toolbar (G1 T3)", () => {
  it("View → Gridlines is remembered in this browser and read back on the next visit", async () => {
    localStorage.removeItem("egret.sheets.gridlines");
    const u = user();
    const first = renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.click(screen.getByRole("menuitem", { name: "View" }));
    const on = await screen.findByRole("menuitemcheckbox", { name: "Gridlines" });
    expect(on).toHaveAttribute("aria-checked", "true");
    await u.click(on);
    expect(localStorage.getItem("egret.sheets.gridlines")).toBe("off");
    first.unmount();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.click(screen.getByRole("menuitem", { name: "View" }));
    expect(await screen.findByRole("menuitemcheckbox", { name: "Gridlines" })).toHaveAttribute("aria-checked", "false");
    localStorage.removeItem("egret.sheets.gridlines");
  });

  it("the header keeps the workbook name and save state; every former button is in a menu or the toolbar", async () => {
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    for (const name of ["Columns", "Version history", "Move to Trash", "Insert", "Refresh data"]) {
      expect(screen.queryByRole("button", { name })).toBeNull();
    }
    expect(screen.getByRole("menubar", { name: "Workbook menu" })).toBeInTheDocument();
    expect(screen.getByRole("toolbar", { name: "Formatting" })).toBeInTheDocument();
  });
});
