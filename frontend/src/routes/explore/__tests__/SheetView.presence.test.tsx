import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { dataTabServer } from "@/components/sheets/grid/__tests__/dataTabServer";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>(), menuRenders: 0 }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));
vi.mock("@/components/sheets/shell/MenuBar", () => ({
  MenuBar: () => {
    h.menuRenders += 1;
    return <div data-name="menu-bar-mock" />;
  },
}));

let server: FakeSheetsServer;
let liveInstalled: unknown = null;

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const grid = () => document.querySelector("[data-name='workbook-grid-area'] canvas[data-testid='data-grid-canvas']");

function renderScreen() {
  if (liveInstalled === null) server.installFetch(vi.stubGlobal);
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

interface Presence {
  posts: Record<string, unknown>[];
  streams: number;
  push: (event: string, data: unknown) => void;
}

/** The fake server plus a stream that stays open and records every `POST …/presence`. */
function installCoeditStream(): Presence {
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
  let controller: ReadableStreamDefaultController<Uint8Array> | null = null;
  const enc = new TextEncoder();
  const presence: Presence = {
    posts: [],
    streams: 0,
    push: (event, data) => controller?.enqueue(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`)),
  };
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const url = String(input);
    const path = url.split("?")[0]!;
    const method = (init?.method ?? "GET").toUpperCase();
    if (path === `${WB_URL}/stream`) {
      presence.streams += 1;
      return new Response(new ReadableStream<Uint8Array>({ start: c => { controller = c; } }), { status: 200, headers: { "content-type": "text/event-stream" } });
    }
    if (path === `${WB_URL}/presence` && method === "POST") {
      presence.posts.push(JSON.parse(String(init?.body)) as Record<string, unknown>);
      return new Response(null, { status: 204 });
    }
    if (path.endsWith("/cells/read") && method === "POST") return json(200, { cells: [] });
    if (path === `${WB_URL}/edit`) return json(200, { ...editState({ rev: server.rev }), mode: "coedit" });
    return base(input, init);
  });
  liveInstalled = presence;
  return presence;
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
  server = dataTabServer();
  liveInstalled = null;
  h.menuRenders = 0;
  sessionStorage.clear();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("workbook screen: presence with co-editing off", () => {
  it("opening and ending a cell edit does not re-render SheetView", async () => {
    server = new FakeSheetsServer();
    server.workbook = {
      ...server.workbook,
      doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet" }] },
    };
    server.sheetSnapshot = { rows: 20, cols: 10, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] };
    server.installFetch(vi.stubGlobal);
    const base = globalThis.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
    vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
      const path = String(input).split("?")[0]!;
      // The live view and the lease routes are not built: editing runs with no lease, as on a server before S5 F2.
      if (path === `${WB_URL}/stream` || path === `${WB_URL}/edit` || path.startsWith(`${WB_URL}/edit/`)) {
        return json(501, { error: "not built", code: "not_implemented" });
      }
      return base(input, init);
    });
    liveInstalled = {};
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(grid()).not.toBeNull());
    await wait(1000);
    const canvas = grid() as HTMLElement;
    // The first edit asks the lease routes (answered 501 here) once; let that settle before measuring an edit.
    fireEvent.keyDown(canvas, { key: "d", keyCode: 68 });
    const warm = (await screen.findByRole("textbox", { name: "Formula" })) as HTMLTextAreaElement;
    fireEvent.keyDown(warm, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull());
    await wait(1000);
    const before = h.menuRenders;
    fireEvent.keyDown(canvas, { key: "d", keyCode: 68 });
    const box = (await screen.findByRole("textbox", { name: "Formula" })) as HTMLTextAreaElement;
    await wait(200);
    expect(h.menuRenders).toBe(before);
    fireEvent.keyDown(box, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull());
    await wait(200);
    expect(h.menuRenders).toBe(before);
  });
});

describe("workbook screen: presence after a sheet switch", () => {
  it("never pairs the new tab with the old tab's selection", async () => {
    server = new FakeSheetsServer();
    server.workbook = {
      ...server.workbook,
      doc: {
        schema: 2,
        active_tab: "s1",
        tabs: [
          { key: "s1", name: "Plan", kind: "sheet" },
          { key: "s2", name: "Budget", kind: "sheet" },
        ],
      },
    };
    server.sheetSnapshot = { rows: 20, cols: 10, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] };
    const presence = installCoeditStream();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(presence.streams).toBe(1));
    await waitFor(() => expect(grid()).not.toBeNull());
    await wait(100);
    presence.push("hello", { ...editState({ rev: server.rev }), mode: "coedit" });
    await wait(200);
    await waitFor(() => expect(presence.posts.some(p => p.tab === "s1" && p.sel !== null)).toBe(true));

    // Select B2 on the first sheet so the old selection is visibly different from the next sheet's A1.
    const nameBox = screen.getByRole("textbox", { name: "Name box" });
    fireEvent.focus(nameBox);
    fireEvent.change(nameBox, { target: { value: "B2" } });
    fireEvent.keyDown(nameBox, { key: "Enter" });
    await waitFor(() => expect(presence.posts.some(p => p.tab === "s1" && p.sel !== null && (p.sel as { r0: number }).r0 === 1)).toBe(true));
    await wait(300);
    const mark = presence.posts.length;

    fireEvent.click(screen.getByRole("tab", { name: /Budget/ }));
    await waitFor(() => expect(screen.getByRole("tab", { name: /Budget/ })).toHaveAttribute("aria-selected", "true"));
    await wait(500);
    const after = presence.posts.slice(mark);
    expect(after.some(p => p.tab === "s2" && p.sel !== null && (p.sel as { r0: number }).r0 === 1)).toBe(false);
    expect(after.some(p => p.tab === "s2" && p.sel !== null && (p.sel as { r0: number }).r0 === 0)).toBe(true);
  });
});
