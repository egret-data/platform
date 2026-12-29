import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

let server: FakeSheetsServer;
let cellsPosts: { path: string; body: { ops: Record<string, unknown>[]; base_rev?: number; client?: string; undo?: boolean }; headers: Headers }[] = [];
let streamController: ReadableStreamDefaultController<Uint8Array> | null = null;

const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", ...headers } });
const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const grid = () => document.querySelector("[data-name='workbook-grid-area'] canvas[data-testid='data-grid-canvas']");
const push = (event: string, data: unknown) => streamController?.enqueue(new TextEncoder().encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`));

function renderScreen() {
  return render(
    <AuthContext.Provider value={{ me: { user_id: "u1", email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <ThemeProvider defaultTheme="light">
          <TooltipProvider>
            <MemoryRouter initialEntries={[`/explore/${WS}/sheets/${WORKBOOK}`]}>
              <Routes>
                <Route path="/explore/:workspace/sheets" element={<p>the list</p>} />
                <Route path="/explore/:workspace/sheets/:id" element={<SheetView />} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </ThemeProvider>
      </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

function twoSheets() {
  return {
    schema: 2,
    active_tab: "s1",
    tabs: [
      { key: "s1", name: "Plan", kind: "sheet" as const },
      { key: "s2", name: "Budget", kind: "sheet" as const },
    ],
  };
}

/** The fake server plus a co-edit stream; sheet ops apply the few things these tests send and answer reload. */
function installCoedit() {
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
  cellsPosts = [];
  streamController = null;
  let streams = 0;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const url = String(input);
    const path = url.split("?")[0]!;
    const method = (init?.method ?? "GET").toUpperCase();
    if (path === `${WB_URL}/stream`) {
      streams += 1;
      return new Response(new ReadableStream<Uint8Array>({ start: c => { streamController = c; } }), { status: 200, headers: { "content-type": "text/event-stream" } });
    }
    if (path === `${WB_URL}/presence` && method === "POST") return new Response(null, { status: 204 });
    if (path === `${WB_URL}/edit` || path.startsWith(`${WB_URL}/edit/`)) return json(200, { ...editState({ rev: server.rev }), mode: "coedit" });
    if (path.endsWith("/cells/read") && method === "POST") return json(200, { cells: [] });
    if (/\/tabs\/[^/]+\/cells$/.test(path) && method === "POST") {
      const body = JSON.parse(String(init?.body)) as { ops: Record<string, unknown>[]; base_rev?: number; client?: string; undo?: boolean };
      cellsPosts.push({ path, body, headers: new Headers(init?.headers) });
      const op = body.ops[0];
      if (op?.op === "tab_rename") {
        const doc = server.workbook.doc;
        const old = doc.tabs!.find(t => t.key === op.key)?.name ?? "";
        server.rev += 1;
        server.workbook = { ...server.workbook, doc: { ...doc, tabs: doc.tabs!.map(t => (t.key === op.key ? { ...t, name: String(op.name) } : t)) } };
        return json(200, { rev: server.rev, version: server.workbook.version, changed: [], styles: [], inverse: [{ op: "tab_rename", key: op.key, name: old }], rows: 0, cols: 0, reload: true });
      }
      return json(200, { rev: server.rev + 1, version: server.workbook.version, changed: [], styles: [], inverse: [], rows: 0, cols: 0, reload: true });
    }
    return base(input, init);
  });
}

async function openCoedit() {
  server = new FakeSheetsServer();
  server.workbook = { ...server.workbook, doc: twoSheets() };
  server.sheetSnapshot = { rows: 20, cols: 10, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] };
  installCoedit();
  renderScreen();
  await screen.findByRole("textbox", { name: "Workbook name" });
  await waitFor(() => expect(grid()).not.toBeNull());
  push("hello", { ...editState({ rev: server.rev, doc_rev: 0, layout_rev: 0, refresh_min_ms: 0 }), mode: "coedit" });
  await wait(150);
  await waitFor(() => expect(document.querySelector("[data-name='presence-layer']")).not.toBeNull());
}

beforeEach(() => {
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
  vi.useFakeTimers({ shouldAdvanceTime: true });
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  cellsPosts = [];
  streamController = null;
  sessionStorage.clear();
  localStorage.clear();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("workbook screen edited together: sheets and documents (T14)", () => {
  it("switching sheets saves nothing (C9): no PUT and no sheet op", async () => {
    await openCoedit();
    fireEvent.click(screen.getByRole("tab", { name: /Budget/ }));
    await waitFor(() => expect(screen.getByRole("tab", { name: /Budget/ })).toHaveAttribute("aria-selected", "true"));
    await wait(600);
    expect(server.puts).toEqual([]);
    expect(cellsPosts).toEqual([]);
  });

  it("the open sheet is deleted by someone else: the next one opens, with a message", async () => {
    await openCoedit();
    const doc = server.workbook.doc;
    server.rev += 1;
    server.workbook = { ...server.workbook, doc: { ...doc, active_tab: "s2", tabs: doc.tabs!.filter(t => t.key !== "s1") } };
    act(() => {
      push("edits", {
        rev: server.rev,
        author: { id: "u2", name: "Lan" },
        client: "c-lan",
        steps: [{ step: "doc" }],
        refresh_min_ms: 0,
      });
    });
    expect(await screen.findByText(/The tab "Plan" was deleted by another editor\. Showing "Budget"\./)).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("tab", { name: /Budget/ })).toHaveAttribute("aria-selected", "true"));
    expect(server.puts).toEqual([]);
  });

  it("a workbook name still saves with PUT, not with ops", async () => {
    await openCoedit();
    const name = screen.getByRole("textbox", { name: "Workbook name" }) as HTMLInputElement;
    fireEvent.focus(name);
    fireEvent.change(name, { target: { value: "Revenue 2027" } });
    await wait(1700);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.puts[0]!.name).toBe("Revenue 2027");
    expect(cellsPosts).toEqual([]);
  });

  it("renaming a sheet sends tab_rename through the op queue, never a PUT", async () => {
    await openCoedit();
    fireEvent.doubleClick(screen.getByRole("tab", { name: "Plan" }));
    const field = await screen.findByRole("textbox", { name: "Tab name" });
    fireEvent.change(field, { target: { value: "Sales" } });
    fireEvent.keyDown(field, { key: "Enter" });
    await waitFor(() => expect(cellsPosts).toHaveLength(1));
    expect(cellsPosts[0]!.body.ops).toEqual([{ op: "tab_rename", key: "s1", name: "Sales" }]);
    expect(cellsPosts[0]!.body.base_rev).toBe(3);
    expect(cellsPosts[0]!.headers.get("X-Egret-Sheet-Write")).toMatch(/\S/);
    await waitFor(() => expect(screen.getByRole("tab", { name: /Sales/ })).toBeInTheDocument());
    await wait(600);
    expect(server.puts).toEqual([]);
  });
});
