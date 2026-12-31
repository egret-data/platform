import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";
import { saveCoeditUnsent } from "@/components/sheets/collab/unsentStore";
import { COEDIT_SENTENCES } from "@/components/sheets/coedit/overlay";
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
let failCells = 0;
let override: ((path: string) => Promise<Response> | Response | undefined) | null = null;
let sheetCells: { r: number; c: number; i: string | null; v: { t: string; v?: string }; f: null; s: number }[] = [];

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
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const url = String(input);
    const path = url.split("?")[0]!;
    const method = (init?.method ?? "GET").toUpperCase();
    if (path === `${WB_URL}/stream`) {
      return new Response(new ReadableStream<Uint8Array>({ start: c => { streamController = c; } }), { status: 200, headers: { "content-type": "text/event-stream" } });
    }
    if (path === `${WB_URL}/presence` && method === "POST") return new Response(null, { status: 204 });
    if (path === `${WB_URL}/edit` || path.startsWith(`${WB_URL}/edit/`)) return json(200, { ...editState({ rev: server.rev }), mode: "coedit" });
    if (path.endsWith("/cells/read") && method === "POST") {
      const read = JSON.parse(String(init?.body)) as { range?: { r0: number; c0: number; r1: number; c1: number } };
      const tab = path.match(/\/tabs\/([^/]+)\/cells\/read$/)?.[1] ?? "";
      const range = read.range ?? { r0: 0, c0: 0, r1: 999, c1: 999 };
      const cells = tab === "s1" ? sheetCells.filter(cell => cell.r >= range.r0 && cell.r <= range.r1 && cell.c >= range.c0 && cell.c <= range.c1) : [];
      return json(200, { cells });
    }
    if (/\/tabs\/[^/]+\/cells$/.test(path) && method === "POST") {
      const body = JSON.parse(String(init?.body)) as { ops: Record<string, unknown>[]; base_rev?: number; client?: string; undo?: boolean };
      cellsPosts.push({ path, body, headers: new Headers(init?.headers) });
      if (override !== null) { const o = override(path); if (o !== undefined) return o; }
      const tab = path.match(/\/tabs\/([^/]+)\/cells$/)?.[1] ?? "";
      if (tab === "s1" && failCells > 0) {
        failCells -= 1;
        return json(503, { error: "unavailable", code: "unavailable" });
      }
      const op = body.ops[0];
      if (op?.op === "tab_rename") {
        const doc = server.workbook.doc;
        const old = doc.tabs!.find(t => t.key === op.key)?.name ?? "";
        server.rev += 1;
        server.workbook = { ...server.workbook, doc: { ...doc, tabs: doc.tabs!.map(t => (t.key === op.key ? { ...t, name: String(op.name) } : t)) } };
        return json(200, { rev: server.rev, version: server.workbook.version, changed: [], styles: [], inverse: [{ op: "tab_rename", key: op.key, name: old }], rows: 0, cols: 0, reload: true });
      }
      const changed: typeof sheetCells = [];
      for (const item of body.ops) {
        if (item.op !== "set") continue;
        const r = Number(item.r);
        const c = Number(item.c);
        const input = String(item.input ?? "");
        sheetCells = sheetCells.filter(cell => !(cell.r === r && cell.c === c));
        const cell = input === "" ? { r, c, i: null, v: { t: "null" }, f: null, s: 0 } : { r, c, i: input, v: { t: "s", v: input }, f: null, s: 0 };
        if (input !== "") sheetCells.push(cell);
        changed.push(cell);
      }
      if (changed.length > 0) {
        server.rev += 1;
        return json(200, { rev: server.rev, version: server.workbook.version, changed, styles: [], inverse: [], rows: 20, cols: 10, reload: false });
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
  failCells = 0;
  sheetCells = [];
  streamController = null;
  override = null;
  sessionStorage.clear();
  localStorage.clear();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const bar = () => screen.findByRole("textbox", { name: "Formula bar" });
const leaveWarns = () => { const e = new Event("beforeunload", { cancelable: true }); window.dispatchEvent(e); return e.defaultPrevented; };
const dump = () => Object.fromEntries(Array.from({ length: sessionStorage.length }, (_, i) => [sessionStorage.key(i)!, sessionStorage.getItem(sessionStorage.key(i)!)!]));
async function type(text: string) {
  const user = userEvent.setup({ advanceTimers: ms => vi.advanceTimersByTime(ms) });
  const b = await bar();
  await user.clear(b);
  await user.type(b, `${text}{Enter}`);
}

describe("unsent co-edit writes (T16 fix)", () => {
  it("after a reload restores and sends unsent writes of every stored sheet, warning while they wait (S2.2)", async () => {
    const writeId = "11111111-1111-4111-8111-111111111111";
    saveCoeditUnsent("u1", WORKBOOK, "s2", { writes: [{ ops: [{ op: "set", r: 0, c: 0, input: "typed on budget" }], baseRev: 1, writeId }] });
    let release: (() => void) | null = null;
    let held = false;
    override = path => {
      if (!path.includes("/tabs/s2/")) return undefined;
      if (held) return undefined;
      held = true;
      return new Promise<Response>(resolve => {
        release = () => resolve(json(200, { rev: ++server.rev, version: server.workbook.version, changed: [], styles: [], inverse: [], rows: 20, cols: 10, reload: false }));
      });
    };
    await openCoedit();
    await waitFor(() => expect(cellsPosts.some(post => post.path.includes("/tabs/s2/"))).toBe(true));
    const post = cellsPosts.find(p => p.path.includes("/tabs/s2/"))!;
    expect(post.headers.get("X-Egret-Sheet-Write")).toBe(writeId);
    expect(JSON.stringify(post.body.ops)).toContain("typed on budget");
    expect(leaveWarns()).toBe(true);
    act(() => release!());
    await wait(2000);
    expect(leaveWarns()).toBe(false);
    expect(Object.keys(dump())).not.toContain(`egret:sheets:unsent:u1:${WORKBOOK}:coedit:s2`);
  });

  it("lists a refused restored write of a sheet that is not open at workbook level (S2.2, S3)", async () => {
    saveCoeditUnsent("u1", WORKBOOK, "s2", { writes: [{ ops: [{ op: "set", r: 0, c: 0, input: "typed on budget" }], baseRev: 1, writeId: "11111111-1111-4111-8111-111111111111" }] });
    override = path => (path.includes("/tabs/s2/") ? json(409, { error: "no", code: "op_rejected", details: { index: 0, reason: "changed_by_other", by: { id: "u2", name: "Lan" } } }) : undefined);
    await openCoedit();
    const list = await screen.findByLabelText("Unsaved changes");
    expect(list).toHaveTextContent("typed on budget");
    expect(leaveWarns()).toBe(true);
  });

  it("warns at workbook level when a background sheet's copy is only in this tab", async () => {
    saveCoeditUnsent("u1", WORKBOOK, "s2", { writes: [{ ops: [{ op: "set", r: 0, c: 0, input: "typed on budget" }], baseRev: 1, writeId: "11111111-1111-4111-8111-111111111111" }] });
    override = path => (path.includes("/tabs/s2/") ? json(503, { error: "unavailable", code: "unavailable" }) : undefined);
    const original = Storage.prototype.setItem;
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (key.includes(":coedit:s2")) throw new DOMException("full", "QuotaExceededError");
      return original.call(this, key, value);
    });
    try {
      await openCoedit();
      await waitFor(() => {
        const banner = document.querySelector('[data-name="coedit-workbook-banner"]');
        expect(banner?.textContent).toContain("Budget: Some of your changes are only in this tab");
      });
      expect(document.querySelector('[data-name="coedit-workbook-banner"]')?.textContent).toContain("not kept if this page reloads or closes");
    } finally {
      setItem.mockRestore();
    }
  });

  it("lists the text to copy when the open sheet's write is refused as version_too_old (T7S3)", async () => {
    override = path => (path.includes("/tabs/s1/") ? json(409, { error: "This version is too old", code: "version_too_old", details: { current_rev: server.rev } }) : undefined);
    await openCoedit();
    await type("typed before the log moved");
    await waitFor(() => expect(document.querySelector('[data-name="coedit-banner"] [role="alert"]')?.textContent).toContain(COEDIT_SENTENCES.versionTooOld));
    const list = await screen.findByLabelText("Unsaved changes");
    expect(list).toHaveTextContent("A1: typed before the log moved");
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    fireEvent.click(within(list).getByRole("button", { name: "Copy all" }));
    await wait(0);
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining("typed before the log moved"));
  });

  it("lists the text to copy when a sheet that is not open is refused as version_too_old (T7S3)", async () => {
    saveCoeditUnsent("u1", WORKBOOK, "s2", { writes: [{ ops: [{ op: "set", r: 0, c: 0, input: "typed on budget" }], baseRev: 1, writeId: "11111111-1111-4111-8111-111111111111" }] });
    override = path => (path.includes("/tabs/s2/") ? json(409, { error: "This version is too old", code: "version_too_old", details: { current_rev: server.rev } }) : undefined);
    await openCoedit();
    await waitFor(() => {
      const banner = document.querySelector('[data-name="coedit-workbook-banner"]');
      expect(banner?.querySelector('[role="alert"]')?.textContent).toContain(COEDIT_SENTENCES.versionTooOld);
    });
    const list = await screen.findByLabelText("Unsaved changes");
    expect(list).toHaveTextContent("Budget!A1: typed on budget");
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    fireEvent.click(within(list).getByRole("button", { name: "Copy all" }));
    await wait(0);
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining("typed on budget"));
  });

  it("gives a queued write its id, and a duplicated tab or a reopened screen sends the same ids; a disposed screen sends nothing more (S2.1)", async () => {
    let release: (() => void) | null = null;
    override = () => new Promise<Response>(resolve => {
      if (release === null) release = () => resolve(json(200, { rev: ++server.rev, version: server.workbook.version, changed: [], styles: [], inverse: [], rows: 20, cols: 10, reload: false }));
    });
    await openCoedit();
    await type("first");
    await type("second");
    await wait(100);
    const key = `egret:sheets:unsent:u1:${WORKBOOK}:coedit:s1`;
    const stored = JSON.parse(sessionStorage.getItem(key)!) as { writes: { writeId: string | null }[] };
    expect(stored.writes).toHaveLength(2);
    expect(stored.writes.every(w => typeof w.writeId === "string" && w.writeId !== "")).toBe(true);
    const ids = stored.writes.map(w => w.writeId!);
    const snapshot = dump();
    const serverNow = server;
    cleanup();
    override = null;
    server = serverNow;
    const before = cellsPosts.length;
    act(() => release!());
    await wait(1500);
    expect(cellsPosts.length).toBe(before);
    // A duplicated tab opens with a copy of the same stored queue.
    sessionStorage.clear();
    for (const [k, v] of Object.entries(snapshot)) sessionStorage.setItem(k, v);
    const mark = cellsPosts.length;
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    push("hello", { ...editState({ rev: server.rev, doc_rev: 0, layout_rev: 0, refresh_min_ms: 0 }), mode: "coedit" });
    await wait(2000);
    const after = cellsPosts.slice(mark);
    expect(after.map(post => post.headers.get("X-Egret-Sheet-Write"))).toEqual(ids);
    expect(after.map(post => JSON.stringify(post.body.ops.map(op => op.input)))).toEqual([JSON.stringify(["first"]), JSON.stringify(["second"])]);
  });

  it("lists kept text of a background sheet deleted by somebody else, can copy and dismiss it, and the warning goes with it (S2.3)", async () => {
    let gone = false;
    override = path => (path.includes("/tabs/s1/") ? json(gone ? 404 : 503, { error: gone ? "No such tab" : "unavailable", code: gone ? "not_found" : "unavailable" }) : undefined);
    await openCoedit();
    await type("precious");
    await waitFor(() => expect(cellsPosts.length).toBeGreaterThan(0));
    fireEvent.click(screen.getByRole("tab", { name: /Budget/ }));
    await wait(200);
    gone = true;
    const doc = server.workbook.doc;
    server.rev += 1;
    server.workbook = { ...server.workbook, doc: { ...doc, active_tab: "s2", tabs: doc.tabs!.filter(t => t.key !== "s1") } };
    act(() => { push("edits", { rev: server.rev, author: { id: "u2", name: "Lan" }, client: "c-lan", steps: [{ step: "doc" }], refresh_min_ms: 0 }); });
    await wait(40000);
    const list = await screen.findByLabelText("Unsaved changes");
    expect(list).toHaveTextContent("precious");
    expect(list).toHaveTextContent("Plan!A1: precious");
    expect(leaveWarns()).toBe(true);
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    fireEvent.click(within(list).getByRole("button", { name: "Copy all" }));
    await wait(0);
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining("precious"));
    fireEvent.click(within(list).getByRole("button", { name: "Discard" }));
    await wait(10);
    expect(screen.queryByLabelText("Unsaved changes")).toBeNull();
    expect(leaveWarns()).toBe(false);
  });

  it("lists a refused write of a sheet that is not open on the open sheet (S3)", async () => {
    let refuse = false;
    override = path => (path.includes("/tabs/s1/") ? (refuse ? json(409, { error: "no", code: "op_rejected", details: { index: 0, reason: "changed_by_other", by: { id: "u2", name: "Lan" } } }) : json(503, { error: "unavailable", code: "unavailable" })) : undefined);
    await openCoedit();
    await type("precious");
    await waitFor(() => expect(cellsPosts.length).toBeGreaterThan(0));
    fireEvent.click(screen.getByRole("tab", { name: /Budget/ }));
    refuse = true;
    await wait(8000);
    const list = await screen.findByLabelText("Unsaved changes");
    expect(list).toHaveTextContent("precious");
    expect(list).toHaveTextContent("Plan!A1: precious");
    expect(leaveWarns()).toBe(true);
  });

  it("shows the offline sentence of a write of a sheet that is not open at workbook level (S3)", async () => {
    override = path => (path.includes("/tabs/s1/") ? json(503, { error: "unavailable", code: "unavailable" }) : undefined);
    await openCoedit();
    await type("precious");
    await waitFor(() => expect(cellsPosts.length).toBeGreaterThan(0));
    fireEvent.click(screen.getByRole("tab", { name: /Budget/ }));
    await wait(6000);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(COEDIT_SENTENCES.offline);
    expect(leaveWarns()).toBe(true);
  });

  it("read access revoked while a write is on its way writes nothing more to storage (S2.4)", async () => {
    let fail: (() => void) | null = null;
    override = () => new Promise<Response>(resolve => { fail = () => resolve(json(404, { error: "Not found", code: "not_found" })); });
    await openCoedit();
    await type("salary 9000");
    await waitFor(() => expect(cellsPosts.length).toBe(1));
    expect(sessionStorage.length).toBeGreaterThan(0);
    // What storage holds when the sentence reaches the page: a mutation observer runs before React's later effects.
    let keptWithSentence: number | null = null;
    const observer = new MutationObserver(() => {
      if (keptWithSentence === null && document.querySelector("[data-name='workbook-closed']") !== null) keptWithSentence = sessionStorage.length;
    });
    observer.observe(document.body, { childList: true, subtree: true });
    act(() => push("revoked", {}));
    await screen.findByText("You no longer have access to this workbook.");
    observer.disconnect();
    expect(keptWithSentence).toBe(0);
    act(() => fail!());
    await wait(1000);
    expect(sessionStorage.length).toBe(0);
  });
});
