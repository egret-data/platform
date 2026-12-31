import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";
import { loadUnsent } from "@/components/sheets/collab/unsentStore";
import { COEDIT_SENTENCES } from "@/components/sheets/coedit/overlay";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

type Mode = "lease" | "coedit";
let server: FakeSheetsServer;
let mode: Mode;
let streamController: ReadableStreamDefaultController<Uint8Array> | null = null;
let editGets = 0;
let cellPosts: { tab: string; body: { ops: Record<string, unknown>[]; base_rev?: number; client?: string; session?: string | null }; headers: Headers }[] = [];
let cellHandler: ((tab: string, body: { ops: Record<string, unknown>[]; base_rev?: number }, headers: Headers) => Promise<Response> | Response | null) | null = null;
let sheetCells: { r: number; c: number; i: string | null; v: { t: string; v?: string }; f: null; s: number }[] = [];

const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", ...headers } });
const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const grid = () => document.querySelector("[data-name='workbook-grid-area'] canvas[data-testid='data-grid-canvas']");
const push = (event: string, data: unknown) => streamController?.enqueue(new TextEncoder().encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`));
const stateNow = () => ({
  ...editState({ rev: server.rev, doc_rev: 0, layout_rev: 0, refresh_min_ms: 0 }),
  ...(mode === "coedit" ? { mode: "coedit" as const } : {}),
  can: { edit: true, take_over: false, comment: true },
});
const hello = () => push("hello", stateNow());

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

function installSwitch() {
  server = new FakeSheetsServer();
  server.workbook = { ...server.workbook, doc: twoSheets() };
  server.sheetSnapshot = { rows: 20, cols: 10, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] };
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
  streamController = null;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const url = String(input);
    const path = url.split("?")[0]!;
    const method = (init?.method ?? "GET").toUpperCase();
    if (path === `${WB_URL}/stream`) {
      return new Response(new ReadableStream<Uint8Array>({ start: c => { streamController = c; } }), { status: 200, headers: { "content-type": "text/event-stream" } });
    }
    if (path === `${WB_URL}/presence` && method === "POST") return new Response(null, { status: 204 });
    if (path === `${WB_URL}/edit` && method === "GET") {
      editGets += 1;
      return json(200, stateNow());
    }
    if (path === `${WB_URL}/edit/start` && method === "POST") {
      return json(200, {
        lease_id: "lease-1",
        renew_every_ms: 60_000,
        state: { ...stateNow(), status: "held", holder: { user: { id: "u1", name: "Me" }, you: true, this_client: true } },
      });
    }
    if (path.startsWith(`${WB_URL}/edit`) && method !== "GET") return json(200, stateNow());
    if (path.startsWith(`${WB_URL}/edit`)) return json(200, stateNow());
    if (path.endsWith("/cells/read") && method === "POST") {
      const read = JSON.parse(String(init?.body)) as { range?: { r0: number; c0: number; r1: number; c1: number } };
      const tab = path.match(/\/tabs\/([^/]+)\/cells\/read$/)?.[1] ?? "";
      const range = read.range ?? { r0: 0, c0: 0, r1: 999, c1: 999 };
      const cells = tab === "s1" ? sheetCells.filter(cell => cell.r >= range.r0 && cell.r <= range.r1 && cell.c >= range.c0 && cell.c <= range.c1) : [];
      return json(200, { cells });
    }
    if (/\/tabs\/[^/]+\/cells$/.test(path) && method === "POST") {
      const body = JSON.parse(String(init?.body)) as { ops: Record<string, unknown>[]; base_rev?: number; client?: string; session?: string | null };
      const headers = new Headers(init?.headers);
      const tab = path.match(/\/tabs\/([^/]+)\/cells$/)?.[1] ?? "";
      cellPosts.push({ tab, body, headers });
      const handled = cellHandler?.(tab, body, headers);
      if (handled !== null && handled !== undefined) return await handled;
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
      server.rev += 1;
      return json(200, { rev: server.rev, version: server.workbook.version, changed, styles: [], inverse: [], rows: 20, cols: 10, reload: false });
    }
    return base(input, init);
  });
}

async function open() {
  installSwitch();
  const view = renderScreen();
  await screen.findByRole("textbox", { name: "Workbook name" });
  await waitFor(() => expect(grid()).not.toBeNull());
  await waitFor(() => expect(streamController).not.toBeNull());
  hello();
  await wait(150);
  if (mode === "coedit") await waitFor(() => expect(document.querySelector("[data-name='presence-layer']")).not.toBeNull());
  return view;
}

const dump = () => Object.fromEntries(Array.from({ length: sessionStorage.length }, (_, i) => [sessionStorage.key(i)!, sessionStorage.getItem(sessionStorage.key(i)!)!]));

async function typeCell(text: string) {
  const canvas = await waitFor(() => {
    const el = grid();
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });
  fireEvent.keyDown(canvas, { key: text[0]!, keyCode: text.charCodeAt(0) });
  const editor = (await screen.findByRole("textbox", { name: "Formula" })) as HTMLTextAreaElement;
  fireEvent.change(editor, { target: { value: text } });
  fireEvent.keyDown(editor, { key: "Enter", keyCode: 13 });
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
  mode = "coedit";
  editGets = 0;
  cellPosts = [];
  cellHandler = null;
  sheetCells = [];
  sessionStorage.clear();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("co-editing switched on or off while a sheet is open", () => {
  it("asks for the edit state again on a mode resync and moves to co-editing by itself", async () => {
    mode = "lease";
    await open();
    const before = editGets;
    mode = "coedit";
    act(() => push("resync", { reason: "mode" }));
    await waitFor(() => expect(document.querySelector("[data-name='presence-layer']")).not.toBeNull());
    expect(editGets).toBeGreaterThan(before);
    expect(screen.queryByText(COEDIT_SENTENCES.coeditOff)).toBeNull();
  });

  it("hands text that got no answer to the co-edit queue with the same write id", async () => {
    mode = "lease";
    await open();
    cellHandler = (tab, body, headers) => {
      void body;
      void headers;
      void tab;
      return null;
    };
    let first = true;
    cellHandler = () => {
      if (first) {
        first = false;
        return json(503, { error: "unavailable", code: "unavailable" });
      }
      return null;
    };
    await typeCell("waiting");
    await waitFor(() => expect(cellPosts).toHaveLength(1));
    const writeId = cellPosts[0]!.headers.get("x-egret-sheet-write");
    expect(writeId).toBeTruthy();
    await wait(50);
    mode = "coedit";
    act(() => push("resync", { reason: "mode" }));
    await waitFor(() => expect(cellPosts.length).toBeGreaterThanOrEqual(2));
    const second = cellPosts.at(-1)!;
    expect(second.headers.get("x-egret-sheet-write")).toBe(writeId);
    expect(second.body.base_rev).toEqual(expect.any(Number));
    expect(second.body.ops).toEqual([expect.objectContaining({ op: "set", input: "waiting" })]);
    await waitFor(() => expect(sheetCells.some(cell => cell.i === "waiting")).toBe(true));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Copy all" })).toBeNull());
  });

  it("lists a write that did not land with Copy all and says so when co-editing is turned off, and does not say Saved", async () => {
    mode = "coedit";
    await open();
    let fail = () => {};
    let entered = false;
    cellHandler = () =>
      new Promise<Response>((_resolve, reject) => {
        entered = true;
        fail = () => reject(new TypeError("Failed to fetch"));
      });
    await typeCell("kept");
    await waitFor(() => expect(entered).toBe(true));
    mode = "lease";
    act(() => push("resync", { reason: "mode" }));
    // The answer is not here yet: the write may have landed, so nothing is listed yet and nothing is called Saved.
    await wait(50);
    expect(screen.queryByRole("button", { name: "Copy all" })).toBeNull();
    expect(screen.queryByText("Saved")).toBeNull();
    fail();
    const msg = "Editing together was turned off. Changes that were not saved are listed below.";
    expect(await screen.findByText(msg)).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Copy all" })).toBeInTheDocument();
    expect(screen.getByText(/kept/)).toBeInTheDocument();
    expect(screen.queryByText("Saved")).toBeNull();
    expect(screen.queryByText(COEDIT_SENTENCES.coeditOff)).toBeNull();
    await typeCell("after");
    await waitFor(() => expect(cellPosts.length).toBeGreaterThanOrEqual(2));
    expect(cellPosts.at(-1)!.body.base_rev).toBeUndefined();
  });

  it("says only the first sentence when co-editing is turned off with nothing waiting", async () => {
    mode = "coedit";
    await open();
    mode = "lease";
    act(() => push("resync", { reason: "mode" }));
    expect(await screen.findByText("Editing together was turned off.")).toBeInTheDocument();
    expect(screen.queryByText(/Changes that were not saved/)).toBeNull();
  });

  it("never sends again content the one-editor queue kept after a refusal", async () => {
    mode = "lease";
    await open();
    cellHandler = () => json(409, { error: "This would overlap a table.", code: "object_overlap", details: { index: 0, object: "t1", reason: "This would overlap a table." } });
    await typeCell("refused");
    await waitFor(() => expect(cellPosts).toHaveLength(1));
    const kept = await screen.findByRole("button", { name: "Copy all" });
    expect(kept).toBeInTheDocument();
    mode = "coedit";
    act(() => push("resync", { reason: "mode" }));
    await wait(300);
    expect(cellPosts).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Copy all" })).toBeInTheDocument();
    expect(screen.getByText(/refused/)).toBeInTheDocument();
  });

  it("keeps text when a switch is learned on reconnect after the connection was offline", async () => {
    mode = "coedit";
    await open();
    cellHandler = () => Promise.reject(new TypeError("Failed to fetch"));
    await typeCell("offline text");
    await waitFor(() => expect(cellPosts).toHaveLength(1));
    await wait(50);
    mode = "lease";
    act(() => hello());
    const msg = "Editing together was turned off. Changes that were not saved are listed below.";
    expect(await screen.findByText(msg)).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Copy all" })).toBeInTheDocument();
    expect(screen.getByText(/offline text/)).toBeInTheDocument();
    expect(cellPosts).toHaveLength(1);
  });

  it("keeps text across two quick switches and ends in the newest mode", async () => {
    mode = "coedit";
    await open();
    cellHandler = () => json(503, { error: "unavailable", code: "unavailable" });
    await typeCell("twice");
    await waitFor(() => expect(cellPosts).toHaveLength(1));
    await wait(100);
    mode = "lease";
    act(() => push("resync", { reason: "mode" }));
    expect(await screen.findByText("Editing together was turned off. Changes that were not saved are listed below.")).toBeInTheDocument();
    mode = "coedit";
    act(() => push("resync", { reason: "mode" }));
    await waitFor(() => expect(document.querySelector("[data-name='presence-layer']")).not.toBeNull());
    expect(screen.getByRole("button", { name: "Copy all" })).toBeInTheDocument();
    expect(screen.getByText(/twice/)).toBeInTheDocument();
  });

  it("not Saved and still listed with Copy all when co-editing is turned on with text a one-editor sheet kept", async () => {
    mode = "lease";
    await open();
    cellHandler = () => json(409, { error: "This would overlap a table.", code: "object_overlap", details: { index: 0, object: "t1", reason: "This would overlap a table." } });
    await typeCell("refused");
    await waitFor(() => expect(cellPosts).toHaveLength(1));
    expect(await screen.findByRole("button", { name: "Copy all" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: /Budget/ }));
    await waitFor(() => expect(screen.getByRole("tab", { name: /Budget/ })).toHaveAttribute("aria-selected", "true"));
    mode = "coedit";
    act(() => push("resync", { reason: "mode" }));
    await waitFor(() => expect(document.querySelector("[data-name='presence-layer']")).not.toBeNull());
    expect(await screen.findByText("Unsaved changes")).toBeInTheDocument();
    expect(screen.queryByText("Saved")).toBeNull();
    const list = screen.getByRole("region", { name: "Unsaved changes" });
    expect(list).toHaveTextContent("Plan!A1: refused");
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    fireEvent.click(within(list).getByRole("button", { name: "Copy all" }));
    await wait(0);
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining("refused"));
  });

  it("does not say Saved while another sheet tab has text waiting in one-editor mode", async () => {
    mode = "lease";
    await open();
    let release = () => {};
    let entered = false;
    cellHandler = () =>
      new Promise<Response>(resolve => {
        entered = true;
        release = () => {
          server.rev += 1;
          resolve(json(200, { rev: server.rev, version: server.workbook.version, changed: [], styles: [], inverse: [], rows: 20, cols: 10, reload: false }));
        };
      });
    await typeCell("on plan");
    await waitFor(() => expect(entered).toBe(true));
    fireEvent.click(screen.getByRole("tab", { name: /Budget/ }));
    await waitFor(() => expect(screen.getByRole("tab", { name: /Budget/ })).toHaveAttribute("aria-selected", "true"));
    expect(await screen.findByText("Unsaved changes")).toBeInTheDocument();
    expect(screen.queryByText("Saved")).toBeNull();
    release();
    await wait(50);
    await waitFor(() => expect(screen.getByText("Saved")).toBeInTheDocument());
  });

  it("puts a write still on its way into the one-editor store before waiting, so a reload finds it", async () => {
    mode = "coedit";
    const view = await open();
    cellHandler = () => new Promise<Response>(() => undefined);
    await typeCell("hung");
    await waitFor(() => expect(cellPosts).toHaveLength(1));
    mode = "lease";
    act(() => push("resync", { reason: "mode" }));
    await wait(50);
    // The answer is not here yet: one-editor mode's copy already has the text.
    expect(loadUnsent("u1", WORKBOOK)?.ops).toEqual([expect.objectContaining({ op: "set", input: "hung" })]);
    expect(screen.queryByText("Saved")).toBeNull();
    // The page reloads in one-editor mode while the write still waits: the text is on its kept list.
    view.unmount();
    await open();
    expect(await screen.findByRole("button", { name: "Copy all" })).toBeInTheDocument();
    expect(screen.getByText(/hung/)).toBeInTheDocument();
    expect(screen.queryByText("Saved")).toBeNull();
  });

  it("takes a write that landed while the setting went off out of the one-editor copy again", async () => {
    mode = "coedit";
    await open();
    let land = () => {};
    cellHandler = () =>
      new Promise<Response>(resolve => {
        land = () => {
          const cell = { r: 0, c: 0, i: "lands", v: { t: "s", v: "lands" }, f: null, s: 0 };
          sheetCells.push(cell);
          server.rev += 1;
          resolve(json(200, { rev: server.rev, version: server.workbook.version, changed: [cell], styles: [], inverse: [], rows: 20, cols: 10, reload: false }));
        };
      });
    await typeCell("lands");
    await waitFor(() => expect(cellPosts).toHaveLength(1));
    // The tab is not the pane on screen any more: nothing hands its queue back to a visible list.
    fireEvent.click(screen.getByRole("tab", { name: /Budget/ }));
    await waitFor(() => expect(screen.getByRole("tab", { name: /Budget/ })).toHaveAttribute("aria-selected", "true"));
    mode = "lease";
    act(() => push("resync", { reason: "mode" }));
    await wait(50);
    expect(loadUnsent("u1", WORKBOOK)?.ops).toEqual([expect.objectContaining({ op: "set", input: "lands" })]);
    land();
    await waitFor(() => expect(loadUnsent("u1", WORKBOOK)).toBeNull());
    expect(screen.queryByRole("button", { name: "Copy all" })).toBeNull();
  });

  it.each(["the write is refused", "the write lands and another waits behind it"])("keeps nothing after access is revoked with one editor when %s later", async how => {
    mode = "lease";
    await open();
    const answers: ((response: Response) => void)[] = [];
    cellHandler = () => new Promise<Response>(resolve => { answers.push(resolve); });
    await typeCell("salary 9000");
    await waitFor(() => expect(answers).toHaveLength(1));
    if (how !== "the write is refused") await typeCell("bonus 500");
    expect(sessionStorage.length).toBeGreaterThan(0);
    act(() => push("revoked", {}));
    await screen.findByText("You no longer have access to this workbook.");
    await waitFor(() => expect(sessionStorage.length).toBe(0));
    const landed = { rev: server.rev + 1, version: server.workbook.version, changed: [], styles: [], inverse: [], rows: 20, cols: 10, reload: false };
    act(() => answers[0]!(how === "the write is refused" ? json(404, { error: "Not found", code: "not_found" }) : json(200, landed)));
    await wait(1000);
    expect(dump()).toEqual({});
  });

  it("keeps nothing after access is revoked while co-editing is still being turned off", async () => {
    mode = "coedit";
    await open();
    let fail = () => {};
    let entered = false;
    cellHandler = () =>
      new Promise<Response>((_resolve, reject) => {
        entered = true;
        fail = () => reject(new TypeError("Failed to fetch"));
      });
    await typeCell("salary 9000");
    await waitFor(() => expect(entered).toBe(true));
    mode = "lease";
    act(() => push("resync", { reason: "mode" }));
    await wait(50);
    act(() => push("revoked", {}));
    await screen.findByText("You no longer have access to this workbook.");
    await waitFor(() => expect(sessionStorage.length).toBe(0));
    fail();
    await wait(1000);
    expect(dump()).toEqual({});
  });

  it("keeps edits again once a workbook that was closed to this person opens again", async () => {
    mode = "lease";
    const view = await open();
    act(() => push("revoked", {}));
    await screen.findByText("You no longer have access to this workbook.");
    view.unmount();
    await open();
    cellHandler = () => new Promise<Response>(() => {});
    await typeCell("typed after");
    await waitFor(() => expect(Object.values(dump()).join()).toContain("typed after"));
  });
});

