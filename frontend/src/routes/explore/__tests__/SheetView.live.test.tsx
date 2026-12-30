import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { dataTabServer } from "@/components/sheets/grid/__tests__/dataTabServer";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import SheetView from "../SheetView";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

let server: FakeSheetsServer;
let liveInstalled: Live | null = null;

/** The signed-in user the screen sees; the fake workbook is created by "u1". */
function renderScreen(userId = "u1", client: QueryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })) {
  if (liveInstalled === null) server.installFetch(vi.stubGlobal);
  return render(
    <AuthContext.Provider value={{ me: { user_id: userId, email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
    <QueryClientProvider client={client}>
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


const PLAN = "t9";
const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const grid = () => document.querySelector("[data-name='workbook-grid-area'] canvas[data-testid='data-grid-canvas']");

interface Live {
  /** `open`: a stream that stays up and takes pushed events; or the status the stream route answers with. */
  stream: "open" | 404 | 501 | 429;
  streams: number;
  edits: number;
  /** Every `cells/read` body, in order, and what it answers. */
  reads: unknown[];
  readAnswer: () => unknown[];
  /** Every `pivots/run` body, in order. */
  runs: unknown[];
  push: (event: string, data: unknown) => void;
}

/** The fake server plus the live routes it does not know: `GET …/stream`, `GET …/edit` and `POST …/cells/read`. */
function install(stream: Live["stream"]): Live {
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
  let controller: ReadableStreamDefaultController<Uint8Array> | null = null;
  const enc = new TextEncoder();
  const live: Live = {
    stream,
    streams: 0,
    edits: 0,
    reads: [],
    readAnswer: () => [],
    runs: [],
    push: (event, data) => controller?.enqueue(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`)),
  };
  const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const url = String(input);
    const path = url.split("?")[0]!;
    if (path === `${WB_URL}/stream`) {
      live.streams += 1;
      if (live.stream !== "open") return json(live.stream, { error: "no", code: "not_built" });
      return new Response(new ReadableStream<Uint8Array>({ start: c => { controller = c; } }), { status: 200, headers: { "content-type": "text/event-stream" } });
    }
    if (path === `${WB_URL}/edit`) {
      live.edits += 1;
      return json(live.stream === "open" ? 200 : (live.stream as number), editState());
    }
    if (path.endsWith("/cells/read") && init?.method === "POST") {
      live.reads.push(JSON.parse(String(init.body)));
      return json(200, { cells: live.readAnswer() });
    }
    if (path.endsWith("/pivots/run") && init?.method === "POST") {
      live.runs.push(JSON.parse(String(init.body)));
      return json(200, { sheet: { rows: 100, cols: 26, cells: [], styles: [], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] }, objects: [] });
    }
    return base(input, init);
  });
  liveInstalled = live;
  return live;
}

function withPlanTab(active = true) {
  const doc = server.workbook.doc;
  server.workbook = { ...server.workbook, doc: { ...doc, ...(active ? { active_tab: PLAN } : {}), tabs: [...doc.tabs!, { key: PLAN, name: "Plan", kind: "sheet", content: "c-plan" }] } };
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
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("workbook screen: live view (S5 F1)", () => {
  it.each([501, 404] as const)("a stream that answers %i leaves the live view off: no message, one request, no retry, no polling", async status => {
    withPlanTab();
    const live = install(status);
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await wait(5000);
    expect(live.streams).toBe(1);
    await wait(10 * 60 * 1000);
    expect(live.streams).toBe(1);
    expect(live.edits).toBe(0);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("a scheduled refresh reads the active sheet tab again quietly, keeps an open editor, and opens no other tab", async () => {
    withPlanTab();
    const live = install("open");
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(grid()).not.toBeNull());
    await waitFor(() => expect(live.streams).toBe(1));
    live.push("hello", editState({ rev: server.rev, refresh_point_at: null }));
    await wait(100);
    const canvas = await waitFor(() => {
      const el = grid();
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });
    fireEvent.keyDown(canvas, { key: "d", keyCode: 68 });
    const box = (await screen.findByRole("textbox", {
      name: "Formula",
    })) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "draft" } });
    const before = server.openedTabs.length;
    server.dataAsOf = "2026-12-28T02:00:00Z";
    live.push("refresh", { refresh_point_at: "2026-12-28T02:00:00Z" });
    await wait(500);
    expect(server.openedTabs.slice(before)).toEqual([PLAN]);
    const after = screen.queryByRole("textbox", {
      name: "Formula",
    }) as HTMLTextAreaElement | null;
    expect(after).not.toBeNull();
    expect(after!.value).toBe("draft");
  });

  it("a rev event on a sheet tab reads the rows on screen again, once, through this reader's own route", async () => {
    withPlanTab();
    const live = install("open");
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(live.streams).toBe(1));
    await waitFor(() => expect(grid()).not.toBeNull());
    await wait(100);
    live.push("hello", editState({ rev: server.rev }));
    await wait(100);
    const before = live.reads.length;
    live.push("rev", { rev: server.rev + 1, version: 3, layout_rev: 2, doc_rev: 4, refresh_min_ms: 1000 });
    await wait(200);
    expect(live.reads.length).toBe(before + 1);
    // The same rev again is a state already asked for.
    live.push("rev", { rev: server.rev + 1, version: 3, layout_rev: 2, doc_rev: 4, refresh_min_ms: 1000 });
    await wait(5000);
    expect(live.reads.length).toBe(before + 1);
  });

  it.each([
    ["on the open sheet", true, 1],
    ["on another sheet, which a formula here may read", false, 1],
    ["nowhere in the workbook", null, 0],
  ] as const)("a rev event with a pivot %s: calculated again with this reader's own session, once", async (_name, onPlan, times) => {
    withPlanTab();
    const pivot = { type: "pivot" as const, id: "p1", name: "Pivot 1", anchor: { r: 1, c: 1 }, viz: { source: { tab: "o1" }, viz_type: "pivot_table", params: {}, filters: [] } as never };
    const doc = server.workbook.doc;
    const other = { key: "s8", name: "Other", kind: "sheet" as const, content: "c-other", ...(onPlan === false ? { objects: [pivot] } : {}) };
    server.workbook = { ...server.workbook, doc: { ...doc, tabs: [...doc.tabs!.map(t => (t.key === PLAN && onPlan === true ? { ...t, objects: [pivot] } : t)), other] } };
    const live = install("open");
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(live.streams).toBe(1));
    await waitFor(() => expect(grid()).not.toBeNull());
    await wait(100);
    live.push("hello", editState({ rev: server.rev }));
    await wait(100);
    expect(live.runs).toEqual([]);
    live.push("rev", { rev: server.rev + 1, version: 3, layout_rev: 2, doc_rev: 4, refresh_min_ms: 1000 });
    await wait(1000);
    expect(live.runs).toEqual(Array.from({ length: times }, () => ({ session: server.sessions.at(-1), pivots: [] })));
  });

  it("another editor deleted the open tab: the reader moves to the next tab and is told, without a PUT", async () => {
    withPlanTab();
    const live = install("open");
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(live.streams).toBe(1));
    await waitFor(() => expect(grid()).not.toBeNull());
    live.push("hello", editState({ rev: server.rev }));
    await wait(100);
    // The server's workbook loses the open tab, and the layout moves on.
    const doc = server.workbook.doc;
    server.rev += 1;
    server.workbook = { ...server.workbook, doc: { ...doc, tabs: doc.tabs!.filter(t => t.key !== PLAN) } };
    live.push("rev", { rev: server.rev, version: 3, layout_rev: 3, doc_rev: 5, refresh_min_ms: 1000 });
    await wait(500);
    const notice = await screen.findByText(/The tab "Plan" was deleted by another editor/);
    expect(notice).toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: "Plan" })).toBeNull();
    expect(server.puts).toHaveLength(0);
  });

  it.each([
    ["revoked", "You no longer have access to this workbook."],
    ["trashed", "This workbook was moved to Trash."],
  ] as const)("%s shows the full message and drops the grid with its cells", async (event, text) => {
    withPlanTab();
    const live = install("open");
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(grid()).not.toBeNull());
    await waitFor(() => expect(live.streams).toBe(1));
    live.push(event, {});
    expect(await screen.findByText(text)).toBeInTheDocument();
    expect(grid()).toBeNull();
    expect(screen.queryByRole("textbox", { name: "Workbook name" })).toBeNull();
    const streams = live.streams;
    await wait(10 * 60 * 1000);
    expect(live.streams).toBe(streams);
    expect(live.edits).toBe(0);
  });
});

describe("workbook screen: live view fixes (S5 F1 review)", () => {
  it("a re-open caused by another editor's layout change keeps a cell draft the reader is typing", async () => {
    withPlanTab();
    const live = install("open");
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(live.streams).toBe(1));
    const canvas = await waitFor(() => {
      const el = grid();
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });
    live.push("hello", editState({ rev: server.rev }));
    await wait(100);
    // The reader starts typing in a cell: the editor holds "draft" and nothing is committed.
    fireEvent.keyDown(canvas, { key: "d", keyCode: 68 });
    const box = (await screen.findByRole("textbox", { name: "Formula" })) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "draft" } });
    expect(box.value).toBe("draft");
    // Another editor changed the layout: this asks for a re-open of the workbook.
    server.rev += 1;
    live.push("rev", { rev: server.rev, version: 3, layout_rev: 9, doc_rev: 9, refresh_min_ms: 1000 });
    await wait(5000);
    const after = screen.queryByRole("textbox", { name: "Formula" }) as HTMLTextAreaElement | null;
    expect(after).not.toBeNull();
    expect(after!.value).toBe("draft");
  });

  it("revoked removes every cached query of that workbook, and the screen does not read it again", async () => {
    withPlanTab();
    const live = install("open");
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    renderScreen("u1", client);
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(live.streams).toBe(1));
    // Something else of this workbook in the cache (the dashboards list, a viz session, the workspace settings).
    client.setQueryData([`/api/v1/ws/${WS}/sheets/${WORKBOOK}/dashboards`], { items: [] });
    client.setQueryData(["sheetsVizSource", WS, WORKBOOK, "p1"], { session: "s" });
    client.setQueryData(["sheetsRunViz", WS, WORKBOOK, "p1", "s", null], { rows: [] });
    client.setQueryData(["sheetsWorkbookDashboards", WS, WORKBOOK], { items: [] });
    client.setQueryData([`/api/ws/${WS}/objects/sheet/${WORKBOOK}/grants`], { data: [] });
    client.setQueryData(["sheetsVizSource", WS, "other-wb", "p1"], { session: "keep" });
    expect(client.getQueryCache().findAll().length).toBeGreaterThan(4);
    const fetched: string[] = [];
    const reads = () => fetched.filter(u => u === WB_URL).length;
    const inner = globalThis.fetch;
    vi.stubGlobal("fetch", (input: string, init?: RequestInit) => {
      fetched.push(String(input).split("?")[0]!);
      return (inner as unknown as (i: string, n?: RequestInit) => Promise<Response>)(input, init);
    });
    live.push("revoked", {});
    expect(await screen.findByText("You no longer have access to this workbook.")).toBeInTheDocument();
    const keys = client.getQueryCache().findAll().map(q => JSON.stringify(q.queryKey));
    expect(keys.filter(k => k.includes(WORKBOOK))).toEqual([]);
    expect(keys.some(k => k.includes("other-wb"))).toBe(true);
    await wait(60_000);
    expect(reads()).toBe(0);
    expect(screen.getByText("You no longer have access to this workbook.")).toBeInTheDocument();
    expect(screen.queryByText("Revenue 2026")).toBeNull();
  });
});
