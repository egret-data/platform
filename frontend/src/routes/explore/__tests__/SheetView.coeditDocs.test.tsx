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

const SOURCE = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
const PLAN = { key: "s1", name: "Plan", kind: "sheet" as const };
const BUDGET = { key: "s2", name: "Budget", kind: "sheet" as const };
/** A sheet one table fills: what a data tab is at schema 2. It has no cell grid of its own. */
const ORDERS = { key: "t1", name: "Orders", kind: "sheet" as const, objects: [{ type: "table" as const, id: "o1", name: "Orders", anchor: { r: 0, c: 0 }, size: { rows: 10, cols: 5 }, fill_sheet: true, source: SOURCE }] };
/** A data tab of a schema-1 document. */
const DATA = { key: "d1", name: "Raw", kind: "data" as const, source: SOURCE };

type Mode = "ok" | "hang" | "refuse" | "offline";
let mode: Mode = "ok";
/** Ops the server took, whatever the mode was when they were asked. */
let taken: Record<string, unknown>[] = [];

/**
 * The fake server plus a co-edit stream. Like the real one, a document save may change the name only (409 `coedit_active`),
 * and `mode` makes the op route hang, refuse or drop the connection.
 */
function installCoedit() {
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
  cellsPosts = [];
  streamController = null;
  taken = [];
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const url = String(input);
    const path = url.split("?")[0]!;
    const method = (init?.method ?? "GET").toUpperCase();
    if (path === `${WB_URL}/stream`) {
      return new Response(new ReadableStream<Uint8Array>({ start: c => { streamController = c; } }), { status: 200, headers: { "content-type": "text/event-stream" } });
    }
    if (path === `${WB_URL}/presence` && method === "POST") return new Response(null, { status: 204 });
    if (path === `${WB_URL}/edit` || path.startsWith(`${WB_URL}/edit/`)) return json(200, { ...editState({ rev: server.rev }), mode: "coedit" });
    if (path.endsWith("/cells/read") && method === "POST") return json(200, { cells: [] });
    if (path === WB_URL && method === "PUT") {
      const body = JSON.parse(String(init?.body)) as { doc: { active_tab?: string } };
      if (JSON.stringify({ ...body.doc, active_tab: "" }) !== JSON.stringify({ ...server.workbook.doc, active_tab: "" })) {
        documentPuts.push(body);
        return json(409, { error: "This workbook is edited together.", code: "coedit_active" });
      }
      return base(input, init);
    }
    if (/\/tabs\/[^/]+\/cells$/.test(path) && method === "POST") {
      const body = JSON.parse(String(init?.body)) as { ops: Record<string, unknown>[]; base_rev?: number; client?: string; undo?: boolean };
      cellsPosts.push({ path, body, headers: new Headers(init?.headers) });
      if (mode === "hang") return new Promise<Response>(() => {});
      if (mode === "offline") throw new TypeError("Failed to fetch");
      if (mode === "refuse") return json(409, { error: "no", code: "op_rejected", details: { index: 0, reason: "changed_by_other", by: { id: "u2", name: "Lan" } } });
      const op = body.ops[0]!;
      taken.push(...body.ops);
      server.rev += 1;
      if (op.op === "tab_rename") {
        const doc = server.workbook.doc;
        server.workbook = { ...server.workbook, doc: { ...doc, tabs: doc.tabs!.map(t => (t.key === op.key ? { ...t, name: String(op.name) } : t)) } };
      }
      return json(200, { rev: server.rev, version: server.workbook.version, changed: [], styles: [], inverse: [], rows: 0, cols: 0, reload: true });
    }
    return base(input, init);
  });
}

let documentPuts: unknown[] = [];

async function openCoedit(tabs: object[] = [PLAN, BUDGET], schema = 2) {
  server = new FakeSheetsServer();
  server.workbook = { ...server.workbook, doc: { schema, active_tab: (tabs[0] as { key: string }).key, tabs: tabs as never } };
  server.sheetSnapshot = { rows: 20, cols: 10, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] };
  mode = "ok";
  documentPuts = [];
  installCoedit();
  renderScreen();
  await screen.findByRole("textbox", { name: "Workbook name" });
  push("hello", { ...editState({ rev: server.rev, doc_rev: 0, layout_rev: 0, refresh_min_ms: 0 }), mode: "coedit" });
  await wait(150);
  if ((tabs[0] as { key: string }).key === "s1") await waitFor(() => expect(document.querySelector("[data-name='presence-layer']")).not.toBeNull());
}

const nameBox = () => screen.getByRole("textbox", { name: "Workbook name" }) as HTMLInputElement;
function typeName(value: string) {
  fireEvent.focus(nameBox());
  fireEvent.change(nameBox(), { target: { value } });
}
async function renameSheet(from: string, to: string) {
  fireEvent.doubleClick(screen.getByRole("tab", { name: new RegExp(from) }));
  const field = await screen.findByRole("textbox", { name: "Tab name" });
  fireEvent.change(field, { target: { value: to } });
  fireEvent.keyDown(field, { key: "Enter" });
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

describe("edited together: the name is saved over the server's document, never the screen's", () => {
  it.each(["hang", "offline"] as const)("a sheet rename that is unanswered (%s) does not leave with the workbook name", async how => {
    await openCoedit();
    mode = how;
    await renameSheet("Plan", "Sales");
    await waitFor(() => expect(cellsPosts.length).toBeGreaterThan(0));
    typeName("Revenue 2027");
    await wait(1800);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.puts[0]!.name).toBe("Revenue 2027");
    expect(server.puts[0]!.doc.tabs!.map(t => t.name)).toEqual(["Plan", "Budget"]);
    expect(documentPuts).toEqual([]);
    // The rename is still on the screen, still to be sent: nothing reads as saved.
    expect(screen.getByRole("tab", { name: /Sales/ })).toBeInTheDocument();
    expect(nameBox().value).toBe("Revenue 2027");
  });

  it("a typed name is kept when somebody else's document change arrives before it is saved", async () => {
    await openCoedit();
    typeName("Revenue 2027");
    await wait(300);
    const doc = server.workbook.doc;
    server.rev += 1;
    server.workbook = { ...server.workbook, doc: { ...doc, tabs: doc.tabs!.map(t => (t.key === "s2" ? { ...t, name: "Costs" } : t)) } };
    act(() => { push("edits", { rev: server.rev, author: { id: "u2", name: "Lan" }, client: "c-lan", steps: [{ step: "doc" }], refresh_min_ms: 0 }); });
    await screen.findByRole("tab", { name: /Costs/ });
    expect(nameBox().value).toBe("Revenue 2027");
    await wait(1800);
    await waitFor(() => expect(server.workbook.name).toBe("Revenue 2027"));
    expect(server.workbook.doc.tabs![1]!.name).toBe("Costs");
    expect(documentPuts).toEqual([]);
  });

  it("a refused sheet rename leaves the screen and says so", async () => {
    await openCoedit();
    mode = "refuse";
    await renameSheet("Plan", "Sales");
    await waitFor(() => expect(screen.getByRole("tab", { name: /Plan/ })).toBeInTheDocument());
    expect(await screen.findByText(/That change was not saved/)).toBeInTheDocument();
    await wait(1800);
    expect(server.puts).toEqual([]);
  });
});

describe("edited together: document changes work on every kind of sheet", () => {
  it.each([
    ["a sheet one table fills", [ORDERS, PLAN], 2, "Orders"],
    ["a workbook with no cell sheet at all", [ORDERS], 2, "Orders"],
    ["a data tab of a schema-1 document", [DATA], 1, "Raw"],
  ] as const)("%s: a rename is sent as an op", async (_what, tabs, schema, name) => {
    await openCoedit([...tabs], schema);
    await renameSheet(name, "Sales");
    await waitFor(() => expect(taken).toContainEqual({ op: "tab_rename", key: tabs[0].key, name: "Sales" }));
    await waitFor(() => expect(screen.getByRole("tab", { name: /Sales/ })).toBeInTheDocument());
    // A co-editing write: its own rev and browser tab, never the single editor's `If-Match`.
    expect(cellsPosts[0]!.body.base_rev).toBeGreaterThan(0);
    expect(cellsPosts[0]!.body.client).toMatch(/\S/);
    expect(screen.queryByText(/That change was not saved/)).toBeNull();
    await wait(1800);
    expect(server.puts).toEqual([]);
  });

  it("a filter removed on a sheet a table fills is one object op", async () => {
    const table = { ...ORDERS.objects[0]!, filters: [{ column: "region", op: "eq", values: ["north"] }] };
    await openCoedit([{ ...ORDERS, objects: [table] }, PLAN]);
    fireEvent.click(await screen.findByRole("button", { name: "Remove filter on region" }));
    await waitFor(() => expect(cellsPosts).toHaveLength(1));
    expect(cellsPosts[0]!.body.ops).toMatchObject([{ op: "object_update", tab: "t1", object: { id: "o1" } }]);
    expect(cellsPosts[0]!.body.base_rev).toBeGreaterThan(0);
    await wait(1800);
    expect(server.puts).toEqual([]);
  });
});
