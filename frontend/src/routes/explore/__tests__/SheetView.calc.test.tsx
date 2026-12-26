import { openColumnsPanel } from "./shellMenu";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetColumnMeta } from "@/api/generated/model";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { dataTabSchema, dataTabServer } from "@/components/sheets/grid/__tests__/dataTabServer";
import { baseDoc, type FakeSheetsServer, TAB, WORKBOOK, WS, COLUMNS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

let server: FakeSheetsServer;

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
const pastDebounce = () => act(async () => { await vi.advanceTimersByTimeAsync(1600); });

const BAD: SheetColumnMeta = { id: "c_bad", title: "Bad", type: "n", key: false, masked: false, calc: true, formula: "=[@Nope]", error: { code: "#REF!", message: "This formula refers to a column that does not exist: Nope." } };

/** The data tab starts with these calculated columns, whatever the schema of the workbook. */
function holdFormulas(calculated: { id: string; name: string; formula: string }[]) {
  const doc = baseDoc();
  server.workbook = { ...server.workbook, doc: { ...doc, tabs: [{ ...doc.tabs![0]!, calculated }] } };
}

/** Sheets is off for formula help: functions and check answer 503, as the contract says. */
function stub503() {
  const real = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    if (/\/sheets\/functions$/.test(String(input)) || /\/formula\/check$/.test(String(input))) {
      return new Response(JSON.stringify({ error: "Not built yet", code: "sheets_disabled" }), { status: 503, headers: { "content-type": "application/json" } });
    }
    return real(input, init);
  });
}

beforeEach(() => {
  // jsdom has no Element.scrollTo; the grid calls it when the selection moves to a column.
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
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

describe("workbook screen: calculated columns", () => {
  it("Columns panel → Add calculated column saves { c_*, name, formula } in calculated and order, and opens a new session", async () => {
    const u = user();
    renderScreen();
    stub503();
    await screen.findByRole("textbox", { name: "Workbook name" });
    expect(server.opens).toBe(1);
    await openColumnsPanel(u);
    await u.click(await screen.findByRole("button", { name: "Add calculated column" }));
    const dialog = await screen.findByRole("dialog", { name: "Add calculated column" });
    await u.type(within(dialog).getByRole("textbox", { name: "Column name" }), "Net");
    await u.click(within(dialog).getByRole("textbox", { name: "Formula" }));
    await u.keyboard("1+1");
    await u.click(within(dialog).getByRole("button", { name: "Add column" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(1));
    const t = tabDoc(lastPut().doc);
    expect(t.calculated).toHaveLength(1);
    expect(t.calculated![0]).toMatchObject({ name: "Net", formula: "=1+1" });
    expect(t.calculated![0]!.id).toMatch(/^c_[a-z0-9_]{1,30}$/);
    expect(t.order).toEqual([...COLUMNS.map(c => c.id), t.calculated![0]!.id]);
    await waitFor(() => expect(server.opens).toBe(2));
  });

  it("Edit formula in the column menu, opened and picked by keyboard, puts the focus in the formula box and leaves it there", async () => {
    server.columns = [{ ...BAD, id: "c_ok", title: "Half", formula: "=[@order_id]/2", error: null }, ...server.columns];
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    const canvas = await waitFor(() => {
      const el = document.querySelector<HTMLElement>("canvas[data-testid='data-grid-canvas']");
      expect(el).not.toBeNull();
      return el!;
    });
    act(() => canvas.focus());
    await u.keyboard("{ArrowDown}{Shift>}{F10}{/Shift}");
    const item = within(await screen.findByRole("menu")).getByRole("menuitem", { name: "Edit formula" });
    act(() => item.focus());
    await u.keyboard("{Enter}");
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    const box = screen.getByRole("textbox", { name: "Formula" });
    expect(box).toHaveFocus();
    expect(box).toHaveValue("=[@order_id]/2");
    // Any other pick still gives the grid its focus back.
    act(() => canvas.focus());
    await u.keyboard("{Shift>}{F10}{/Shift}");
    const other = within(await screen.findByRole("menu")).getByRole("menuitem", { name: "Freeze up to this column" });
    act(() => other.focus());
    await u.keyboard("{Enter}");
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    expect(document.querySelector('[data-name="sheet-grid"]')!.contains(document.activeElement)).toBe(true);
  });

  it("Undo takes the added column back out and Redo puts it back", async () => {
    const u = user();
    renderScreen();
    stub503();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await openColumnsPanel(u);
    await u.click(await screen.findByRole("button", { name: "Add calculated column" }));
    const dialog = await screen.findByRole("dialog", { name: "Add calculated column" });
    await u.type(within(dialog).getByRole("textbox", { name: "Column name" }), "Net");
    await u.click(within(dialog).getByRole("textbox", { name: "Formula" }));
    await u.keyboard("1+1");
    await u.click(within(dialog).getByRole("button", { name: "Add column" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(1));
    await u.click(screen.getByRole("button", { name: "Undo" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(2));
    expect(tabDoc(lastPut().doc).calculated ?? []).toEqual([]);
    expect(tabDoc(lastPut().doc).order ?? []).not.toContain(expect.stringMatching(/^c_/));
    await u.click(screen.getByRole("button", { name: "Redo" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(3));
    expect(tabDoc(lastPut().doc).calculated).toHaveLength(1);
  });

  it("lists a broken formula and Fix selects that column and focuses the formula bar", async () => {
    const u = user();
    holdFormulas([{ id: "c_bad", name: "Bad", formula: "=[@Nope]" }]);
    server.columns = [...COLUMNS, BAD];
    renderScreen();
    stub503();
    const region = await screen.findByRole("region", { name: "Broken formulas" });
    expect(region).toHaveTextContent("Bad");
    expect(region).toHaveTextContent("does not exist: Nope");
    await u.click(within(region).getByRole("button", { name: "Fix Bad" }));
    const box = await screen.findByRole("textbox", { name: "Formula" });
    expect(box).toHaveValue("=[@Nope]");
    await waitFor(() => expect(box).toHaveFocus());
  });

  // On a filled sheet a refused change is not made, so no column holds it: FillTablePane.test.tsx.
  it.skipIf(dataTabSchema() === 2)("a 400 on save names the calculated column in details.field and shows the server's sentence on that row", async () => {
    const u = user();
    holdFormulas([
      { id: "c_a", name: "Alpha", formula: "=1" },
      { id: "c_b", name: "Beta", formula: "=2" },
    ]);
    const calc = (id: string, title: string, formula: string): SheetColumnMeta => ({ id, title, type: "n", key: false, masked: false, calc: true, formula, error: null });
    server.columns = [...COLUMNS, calc("c_a", "Alpha", "=1"), calc("c_b", "Beta", "=2")];
    renderScreen();
    stub503();
    await screen.findByRole("textbox", { name: "Workbook name" });
    server.putOverride = () => ({
      status: 400,
      body: { error: "The formula calls a function that does not exist.", code: "invalid_input", details: { field: "tabs[0].calculated[1].formula" } },
    });
    await openColumnsPanel(u);
    await u.click(await screen.findByRole("button", { name: "Add calculated column" }));
    const dialog = await screen.findByRole("dialog", { name: "Add calculated column" });
    await u.type(within(dialog).getByRole("textbox", { name: "Column name" }), "Net");
    await u.click(within(dialog).getByRole("textbox", { name: "Formula" }));
    await u.keyboard("1+1");
    await u.click(within(dialog).getByRole("button", { name: "Add column" }));
    await pastDebounce();
    const region = await screen.findByRole("region", { name: "Broken formulas" });
    const rows = within(region).getAllByRole("listitem");
    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveTextContent("Beta");
    expect(rows[0]).toHaveTextContent("Not saved: The formula calls a function that does not exist.");
  });

  it("answers 501 from the formula endpoints with a plain note, and the bar still saves", async () => {
    const u = user();
    holdFormulas([{ id: "c_bad", name: "Bad", formula: "=[@Nope]" }]);
    server.columns = [...COLUMNS, BAD];
    renderScreen();
    stub503();
    await u.click(await screen.findByRole("button", { name: "Fix Bad" }));
    expect(await screen.findByText(/Formula help is not available yet/i)).toBeVisible();
    const box = screen.getByRole("textbox", { name: "Formula" });
    await u.click(box);
    await u.keyboard("{End}{Backspace}{Backspace}{Backspace}{Backspace}{Backspace}Cost]{Enter}");
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(tabDoc(lastPut().doc).calculated![0]).toEqual({ id: "c_bad", name: "Bad", formula: "=[@Cost]" });
    await u.click(screen.getByRole("button", { name: "Undo" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(2));
    expect(tabDoc(lastPut().doc).calculated![0]!.formula).toBe("=[@Nope]");
    await u.click(screen.getByRole("button", { name: "Redo" }));
    await pastDebounce();
    await waitFor(() => expect(server.puts).toHaveLength(3));
    expect(tabDoc(lastPut().doc).calculated![0]!.formula).toBe("=[@Cost]");
  });
});
