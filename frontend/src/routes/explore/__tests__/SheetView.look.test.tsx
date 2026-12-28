import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import SheetView from "../SheetView";

/** Looking at a sheet is not an edit: nothing is saved, nobody loses control, and each person has their own open sheet. */
const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
let server: FakeSheetsServer;
let starts = 0;
let push: (event: string, data: unknown) => void = () => undefined;

function install() {
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
  const enc = new TextEncoder();
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const path = String(input).split("?")[0]!;
    if (path === `${WB_URL}/stream`) {
      return new Response(new ReadableStream<Uint8Array>({ start: c => { push = (event, data) => c.enqueue(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`)); } }), { status: 200, headers: { "content-type": "text/event-stream" } });
    }
    if (path === `${WB_URL}/edit/start`) {
      starts += 1;
      return json(200, { lease_id: "lease-1", renew_every_ms: 15_000, state: editState({ status: "held", holder: { user: { id: "u1", name: "Ada" }, you: true, this_client: true }, rev: server.rev }) });
    }
    if (path.startsWith(`${WB_URL}/edit`)) return json(200, editState({ rev: server.rev }));
    return base(input, init);
  });
}

function renderScreen(query = "") {
  return render(
    <AuthContext.Provider value={{ me: { user_id: "u1", email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <ThemeProvider defaultTheme="light">
          <TooltipProvider>
            <MemoryRouter initialEntries={[`/explore/${WS}/sheets/${WORKBOOK}${query}`]}>
              <Routes>
                <Route path="/explore/:workspace/sheets/:id" element={<><SheetView /><Address /></>} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </ThemeProvider>
      </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

const Address = () => <output data-testid="address">{useLocation().search}</output>;
const user = () => userEvent.setup({ advanceTimers: ms => vi.advanceTimersByTime(ms) });
const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const tab = (name: string) => screen.findByRole("tab", { name });
const open = () => screen.getAllByRole("tab").find(t => t.getAttribute("aria-selected") === "true")?.getAttribute("aria-label");
const untouched = async () => {
  await wait(4000);
  expect(server.puts).toHaveLength(0);
  expect(starts).toBe(0);
};

beforeEach(() => {
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
  vi.useFakeTimers({ shouldAdvanceTime: true });
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) { this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver); }
    unobserve() {}
    disconnect() {}
  });
  HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  server = new FakeSheetsServer();
  starts = 0;
  const sheet = (key: string, name: string) => ({ key, name, kind: "sheet" as const, content: `c-${key}` });
  server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "a", tabs: [sheet("a", "Plan"), sheet("b", "Notes"), sheet("c", "Budget")] } };
  localStorage.clear();
  sessionStorage.clear();
  install();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("workbook screen: looking at a sheet is not an edit", () => {
  it("a click on a tab shows it, saves nothing and does not ask for control", async () => {
    const u = user();
    renderScreen();
    await u.click(await tab("Notes"));
    expect(open()).toBe("Notes");
    await untouched();
    expect(screen.queryByText("You are editing")).toBeNull();
  });

  it("nor do the keys that change the sheet, or the list of the name box", async () => {
    const u = user();
    renderScreen();
    await tab("Plan");
    await waitFor(() => expect(document.querySelector("[data-name='sheet-tab-grid'] canvas")).not.toBeNull());
    fireEvent.keyDown(document.querySelector("[data-name='sheet-tab-grid'] canvas")!, { key: "ArrowDown", altKey: true });
    await waitFor(() => expect(open()).toBe("Notes"));
    await u.click(await screen.findByRole("button", { name: "Go to tab" }));
    await u.click(await screen.findByRole("menuitem", { name: "Budget" }));
    expect(open()).toBe("Budget");
    await untouched();
  });

  it("a menu opened while the next sheet is still loading stays open when its grid is there", async () => {
    const u = user();
    renderScreen();
    await tab("Plan");
    const canvas = () => document.querySelector<HTMLElement>("[data-name='sheet-tab-grid'] canvas");
    await waitFor(() => expect(canvas()).not.toBeNull());
    let answer!: () => void;
    server.delay = (_method, path) => (path.endsWith("/tabs/b/open") ? new Promise<void>(resolve => (answer = resolve)) : null);
    fireEvent.keyDown(canvas()!, { key: "ArrowDown", altKey: true });
    await waitFor(() => expect(answer).toBeDefined());
    await u.click(screen.getByRole("button", { name: "All sheets" }));
    const menu = await screen.findByRole("menu");
    await act(async () => answer());
    await waitFor(() => expect(canvas()).not.toBeNull());
    await wait(500);
    expect(menu).toBeInTheDocument();
    // Closed again, the keys are the grid's.
    await u.keyboard("{Escape}");
    await wait(200);
    expect(canvas()).toContainElement(document.activeElement as HTMLElement);
  });

  it("the sheet looked at last is open again after a reload of the page, for this person only", async () => {
    const u = user();
    const first = renderScreen();
    await u.click(await tab("Notes"));
    await wait(100);
    first.unmount();
    renderScreen();
    await tab("Plan");
    expect(open()).toBe("Notes");
    await untouched();
    expect(server.workbook.doc.active_tab).toBe("a");
  });

  it("a remembered sheet that is gone gives way to the workbook's own", async () => {
    const u = user();
    const first = renderScreen();
    await u.click(await tab("Notes"));
    first.unmount();
    server.workbook = { ...server.workbook, doc: { ...server.workbook.doc, tabs: server.workbook.doc.tabs!.filter(t => t.key !== "b") } };
    renderScreen();
    await tab("Plan");
    expect(open()).toBe("Plan");
    expect(screen.queryByText(/was deleted by another editor/)).toBeNull();
  });

  it("someone else's save does not move the reader to the sheet they are on", async () => {
    const u = user();
    renderScreen();
    await u.click(await tab("Notes"));
    await wait(200);
    const doc = server.workbook.doc;
    server.rev += 1;
    server.workbook = { ...server.workbook, layout_rev: 2, doc_rev: 9, doc: { ...doc, active_tab: "d", tabs: [...doc.tabs!, { key: "d", name: "Theirs", kind: "sheet", content: "c-d" }] } } as typeof server.workbook;
    push("hello", editState({ rev: server.rev - 1 }));
    push("rev", { rev: server.rev, version: 4, layout_rev: 2, doc_rev: 9, refresh_min_ms: 1000 });
    await wait(3000);
    await tab("Theirs");
    expect(open()).toBe("Notes");
    await untouched();
  });

  it("a formula begun while someone else's save is being read is not lost with their sheet", async () => {
    const u = user();
    renderScreen();
    await u.click(await tab("Notes"));
    // Longer than an autosave waits, so that a click that was an edit would be saved by now.
    await wait(3000);
    let read!: () => void;
    server.delay = (method, path) => (method === "GET" && path.split("?")[0] === WB_URL ? new Promise<void>(resolve => (read = resolve)) : null);
    server.rev += 1;
    server.workbook = { ...server.workbook, doc_rev: 9, doc: { ...server.workbook.doc, active_tab: "a" } } as typeof server.workbook;
    push("hello", editState({ rev: server.rev - 1 }));
    push("rev", { rev: server.rev, version: 4, layout_rev: 1, doc_rev: 9, refresh_min_ms: 1000 });
    await waitFor(() => expect(read).toBeDefined());
    const canvas = document.querySelector<HTMLElement>("[data-name='sheet-tab-grid'] canvas")!;
    act(() => canvas.focus());
    fireEvent.keyDown(canvas, { key: "=", code: "Equal" });
    const editor = await screen.findByRole("textbox", { name: "Formula" });
    await u.type(editor, "SUM(1)");
    server.delay = null;
    await act(async () => read());
    await wait(500);
    expect(open()).toBe("Notes");
    expect(editor).toBeInTheDocument();
    expect(editor).toHaveValue("=SUM(1)");
    await u.keyboard("{Enter}");
    await waitFor(() => expect(server.sheetOps).toHaveLength(1));
    expect(server.sheetOps[0]).toMatchObject({ tab: "b", body: { ops: [{ op: "set", r: 0, c: 0, input: "=SUM(1)" }] } });
  });

  it("the open sheet deleted by someone else: the next one is shown, with the reason", async () => {
    const u = user();
    renderScreen();
    await u.click(await tab("Notes"));
    await wait(200);
    const doc = server.workbook.doc;
    server.rev += 1;
    server.workbook = { ...server.workbook, layout_rev: 2, doc_rev: 9, doc: { ...doc, tabs: doc.tabs!.filter(t => t.key !== "b") } } as typeof server.workbook;
    push("hello", editState({ rev: server.rev - 1 }));
    push("rev", { rev: server.rev, version: 4, layout_rev: 2, doc_rev: 9, refresh_min_ms: 1000 });
    expect(await screen.findByText('The tab "Notes" was deleted by another editor. Showing "Budget".')).toBeInTheDocument();
    expect(open()).toBe("Budget");
    await untouched();
  });

  it("an edit made on another sheet is saved without moving where the others start", async () => {
    const u = user();
    renderScreen();
    await u.click(await tab("Notes"));
    const name = screen.getByRole("textbox", { name: "Workbook name" });
    await u.clear(name);
    await u.type(name, "Mine");
    await wait(2500);
    await waitFor(() => expect(server.puts.at(-1)?.name).toBe("Mine"));
    expect(server.puts.at(-1)!.doc.active_tab).toBe("a");
    expect(open()).toBe("Notes");
  });

  it("Undo takes back the last change, not the look at a sheet, and an undone new sheet leads back to where it was made", async () => {
    const u = user();
    renderScreen();
    await u.click(await tab("Notes"));
    expect(screen.getByRole("button", { name: "Undo" })).toHaveAttribute("aria-disabled", "true");
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    await u.click(await screen.findByRole("menuitem", { name: "New sheet tab" }));
    await tab("Sheet1");
    expect(open()).toBe("Sheet1");
    await wait(2500);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    await waitFor(() => expect(screen.getByRole("button", { name: "Undo" })).not.toHaveAttribute("aria-disabled", "true"));
    await u.click(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(within(screen.getByRole("tablist")).queryByRole("tab", { name: "Sheet1" })).toBeNull());
    expect(open()).toBe("Notes");
  });

  it("someone who may only read looks at any sheet too", async () => {
    h.perms = new Set(["sheet:read"]);
    const u = user();
    renderScreen();
    await u.click(await tab("Budget"));
    expect(open()).toBe("Budget");
    await untouched();
  });
});

describe("workbook screen: which sheet opens first", () => {
  const remember = (key: string) => localStorage.setItem("egret.sheets.viewed-tabs", JSON.stringify([[WORKBOOK, key]]));
  const doc = (over: Partial<typeof server.workbook.doc>) => void (server.workbook = { ...server.workbook, doc: { ...server.workbook.doc, ...over } });

  it("a workbook saved before each person had a sheet of their own opens where it was saved, for everyone", async () => {
    doc({ active_tab: "c" });
    renderScreen();
    await tab("Plan");
    expect(open()).toBe("Budget");
    await untouched();
  });

  it.each([["names no sheet", ""], ["names a sheet that is gone", "zz"]])("one that %s opens on a sheet there is", async (_what, active) => {
    doc({ active_tab: active });
    renderScreen();
    await tab("Plan");
    expect(open()).toBe("Plan");
    expect(screen.queryByText(/was deleted by another editor/)).toBeNull();
    await untouched();
  });

  it("a data tab remembered from before the workbook moved to schema 2 opens the sheet it became", async () => {
    remember("t1");
    const source = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
    doc({ tabs: [...server.workbook.doc.tabs!, { key: "s1", name: "Orders", kind: "sheet", objects: [{ type: "table", id: "t1", name: "Orders", anchor: { r: 0, c: 0 }, size: { rows: 10, cols: 5 }, fill_sheet: true, source }] }] });
    renderScreen();
    await tab("Plan");
    expect(open()).toBe("Orders");
    await untouched();
  });

  it("a link that names a sheet (a dashboard's chart) opens it, not the remembered one; later the person's own choice counts", async () => {
    remember("b");
    const u = user();
    const first = renderScreen("?tab=c");
    await tab("Plan");
    expect(open()).toBe("Budget");
    // Never the other one first: every opened sheet is a line in the audit log.
    expect(server.openedTabs).toEqual(["c"]);
    await waitFor(() => expect(screen.getByTestId("address")).toHaveTextContent(/^$/));
    await untouched();
    first.unmount();
    const second = renderScreen();
    await tab("Plan");
    expect(open()).toBe("Budget");
    await u.click(await tab("Plan"));
    expect(open()).toBe("Plan");
    second.unmount();
    renderScreen("?tab=gone");
    await tab("Plan");
    expect(open()).toBe("Plan");
  });
});
