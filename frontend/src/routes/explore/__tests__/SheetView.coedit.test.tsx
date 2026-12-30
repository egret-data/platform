import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
let cellGate: (() => Promise<void>) | null = null;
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
    if (path.endsWith("/cells/read") && method === "POST") {
      const read = JSON.parse(String(init?.body)) as { range?: { r0: number; c0: number; r1: number; c1: number } };
      const tab = path.match(/\/tabs\/([^/]+)\/cells\/read$/)?.[1] ?? "";
      const range = read.range ?? { r0: 0, c0: 0, r1: 999, c1: 999 };
      const cells = tab === "s1" ? sheetCells.filter(cell => cell.r >= range.r0 && cell.r <= range.r1 && cell.c >= range.c0 && cell.c <= range.c1) : [];
      return json(200, { cells });
    }
    if (/\/tabs\/[^/]+\/cells$/.test(path) && method === "POST") {
      await cellGate?.();
      const body = JSON.parse(String(init?.body)) as { ops: Record<string, unknown>[]; base_rev?: number; client?: string; undo?: boolean };
      cellsPosts.push({ path, body, headers: new Headers(init?.headers) });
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
  cellGate = null;
  sheetCells = [];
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

  it("a cut that moves my unanswered cell to another sheet shows the text there at once", async () => {
    await openCoedit();
    let release = () => {};
    let entered = false;
    cellGate = () =>
      new Promise<void>((resolve) => {
        entered = true;
        release = resolve;
      });
    const canvas = await waitFor(() => {
      const el = grid();
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });
    fireEvent.keyDown(canvas, { key: "m", keyCode: 77 });
    const editor = (await screen.findByRole("textbox", {
      name: "Formula",
    })) as HTMLTextAreaElement;
    fireEvent.change(editor, { target: { value: "moved" } });
    fireEvent.keyDown(editor, { key: "Enter", keyCode: 13 });
    await waitFor(() => expect(entered).toBe(true));
    await wait(100);
    const rev = server.rev + 1;
    server.rev = rev;
    act(() => {
      push("edits", {
        rev,
        author: { id: "u2", name: "Lan" },
        client: "c-lan",
        steps: [
          {
            step: "moved",
            from: "s1",
            src: { r0: 0, c0: 0, r1: 0, c1: 0 },
            to: "s2",
            dst: { r: 0, c: 0 },
          },
        ],
        refresh_min_ms: 0,
      });
    });
    await wait(100);
    fireEvent.click(screen.getByRole("tab", { name: /Budget/ }));
    await wait(600);
    const bar = (await screen.findByRole("textbox", {
      name: "Formula bar",
    })) as HTMLTextAreaElement;
    expect(bar.value).toBe("moved");
    release();
    await wait(100);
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

  it("a write that met 503 survives switching sheets, is sent once when the network is back, and is shown (S2)", async () => {
    await openCoedit();
    const leaveWarns = () => {
      const event = new Event("beforeunload", { cancelable: true });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    };
    await waitFor(() => expect(grid()).not.toBeNull());
    failCells = 1;
    const user = userEvent.setup({ advanceTimers: ms => vi.advanceTimersByTime(ms) });
    const bar = await screen.findByRole("textbox", { name: "Formula bar" });
    await user.type(bar, "typed{Enter}");
    await waitFor(() => expect(cellsPosts).toHaveLength(1));
    expect(cellsPosts[0]!.path).toContain("/tabs/s1/cells");
    await waitFor(() => expect(leaveWarns()).toBe(true));
    // The other sheet, while the write is still unsent: the queue and the warning stay.
    fireEvent.click(screen.getByRole("tab", { name: /Budget/ }));
    await waitFor(() => expect(screen.getByRole("tab", { name: /Budget/ })).toHaveAttribute("aria-selected", "true"));
    await wait(200);
    expect(leaveWarns()).toBe(true);
    // Back on the sheet: the typed text is shown on the new session too.
    fireEvent.click(screen.getByRole("tab", { name: /Plan/ }));
    await waitFor(() => expect(screen.getByRole("tab", { name: /Plan/ })).toHaveAttribute("aria-selected", "true"));
    await waitFor(() => expect((screen.getByRole("textbox", { name: "Formula bar" }) as HTMLTextAreaElement).value).toBe("typed"), { timeout: 3000 });
    expect(leaveWarns()).toBe(true);
    // The network is back: one write (same id), shown from the server, warning gone.
    failCells = 0;
    await wait(1200);
    await waitFor(() => expect(cellsPosts.filter(c => c.path.includes("/tabs/s1/cells")).length).toBeGreaterThanOrEqual(2), { timeout: 3000 });
    const writes = cellsPosts.filter(c => c.path.includes("/tabs/s1/cells"));
    expect(new Set(writes.map(c => c.headers.get("X-Egret-Sheet-Write"))).size).toBe(1);
    await waitFor(() => expect(leaveWarns()).toBe(false), { timeout: 3000 });
    await waitFor(() => expect((screen.getByRole("textbox", { name: "Formula bar" }) as HTMLTextAreaElement).value).toBe("typed"), { timeout: 3000 });
    expect(sheetCells.filter(c => c.i === "typed")).toHaveLength(1);
  });

  it("write access lost while people type: read-only, its sentence and unsent listed (T16)", async () => {
    await openCoedit();
    await waitFor(() => expect(grid()).not.toBeNull());
    failCells = 1;
    const user = userEvent.setup({ advanceTimers: ms => vi.advanceTimersByTime(ms) });
    const bar = await screen.findByRole("textbox", { name: "Formula bar" });
    await user.type(bar, "typed{Enter}");
    await waitFor(() => expect(cellsPosts).toHaveLength(1));
    act(() => push("state", { ...editState({ rev: server.rev }), mode: "coedit", can: { edit: false, take_over: false, comment: true } }));
    await wait(50);
    await waitFor(() => expect(document.querySelector("[data-name='coedit-banner'] [role='alert']")?.textContent).toContain("You can no longer edit this workbook. Your last changes are kept for you to copy."));
    const kept = await screen.findByLabelText("Unsaved changes");
    expect(kept).toHaveTextContent("A1: typed");
    expect(screen.queryByRole("textbox", { name: "Formula bar" })).toBeNull();
  });

  it("a draft handed to the formula bar and saved, then rows moved: text typed in the bar is about the new sheet and goes out (#1364)", async () => {
    await openCoedit();
    const canvas = await waitFor(() => {
      const el = grid();
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });
    fireEvent.keyDown(canvas, { key: "f", keyCode: 70 });
    const editor = (await screen.findByRole("textbox", { name: "Formula" })) as HTMLTextAreaElement;
    fireEvent.change(editor, { target: { value: "four" } });
    const bar = () => screen.getByRole("textbox", { name: "Formula bar" }) as HTMLTextAreaElement;
    act(() => bar().focus());
    await wait(50);
    expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
    expect(bar().value).toBe("four");
    // Choose another cell: the draft in the bar is saved to the cell it came from.
    const box = screen.getByRole("textbox", { name: "Name box" }) as HTMLInputElement;
    fireEvent.focus(box);
    fireEvent.change(box, { target: { value: "D8" } });
    fireEvent.keyDown(box, { key: "Enter" });
    await waitFor(() => expect(cellsPosts).toHaveLength(1));
    expect(cellsPosts[0]!.body.ops).toEqual([{ op: "set", r: 0, c: 0, input: "four" }]);
    await waitFor(() => expect(box.value).toBe("D8"));
    // Someone else inserts a row above: the rows on screen move under the bar.
    const rev = server.rev + 1;
    server.rev = rev;
    act(() => {
      push("edits", {
        rev,
        author: { id: "u2", name: "Lan" },
        client: "c-lan",
        steps: [{ step: "lines", tab: "s1", axis: "rows", at: 0, count: 1, insert: true }],
        refresh_min_ms: 0,
      });
    });
    await wait(100);
    fireEvent.change(bar(), { target: { value: "later" } });
    fireEvent.keyDown(bar(), { key: "Enter", keyCode: 13 });
    await waitFor(() => expect(cellsPosts).toHaveLength(2));
    expect(cellsPosts[1]!.body.ops).toEqual([{ op: "set", r: 7, c: 3, input: "later" }]);
    expect(screen.queryByLabelText("Unsaved changes")).toBeNull();
  });

  it("read access lost: no cell, kept text or person stays in the browser (T16)", async () => {
    await openCoedit();
    saveCoeditUnsent("u1", WORKBOOK, "s1", { writes: [], kept: { ops: [{ op: "set", r: 0, c: 0, input: "kept text" }], why: null } });
    push("presence", { client: "c-lan", user: { id: "u2", name: "Lan" }, color: 1, tab: "s1", sel: null, object: null, editing: false, left: false });
    await wait(10);
    expect(document.querySelector("[data-name='presence-layer']")).not.toBeNull();
    expect(sessionStorage.length).toBeGreaterThan(0);
    act(() => push("revoked", {}));
    expect(await screen.findByText("You no longer have access to this workbook.")).toBeInTheDocument();
    await waitFor(() => expect(sessionStorage.length).toBe(0));
    await waitFor(() => expect(document.querySelector("[data-name='presence-layer']")).toBeNull());
    expect(grid()).toBeNull();
    expect(screen.queryByText(/kept text/)).toBeNull();
    expect(document.body.textContent).not.toContain("Lan");
  });
});
