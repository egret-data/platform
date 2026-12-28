import { act, render, screen, waitFor, within } from "@testing-library/react";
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
import userEvent from "@testing-library/user-event";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

let server: FakeSheetsServer;
let liveInstalled: unknown = null;

/** The signed-in user the screen sees; the fake workbook is created by "u1". */
function renderScreen(userId = "u1") {
  if (liveInstalled === null) server.installFetch(vi.stubGlobal);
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



const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

interface Seen { method: string; url: string; headers: Headers; body: unknown }
interface Lease {
  seen: Seen[];
  push: (event: string, data: unknown) => void;
  starts: () => Seen[];
}
type Mode = "501" | "grant" | "locked" | "ahead";

const ME = { id: "u1", name: "Ada" };
const LAN = { id: "u2", name: "Lan" };
const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

/** Fake server plus the lease routes. `501`: none of them exist (today's server). */
function install(mode: Mode): Lease {
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
  let controller: ReadableStreamDefaultController<Uint8Array> | null = null;
  const enc = new TextEncoder();
  const held = editState({ status: "held", holder: { user: LAN, you: false, this_client: false }, remaining_ms: 40_000, rev: server.rev });
  const lease: Lease = {
    seen: [],
    push: (event, data) => controller?.enqueue(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`)),
    starts: () => lease.seen.filter(s => s.method === "POST" && s.url.split("?")[0] === `${WB_URL}/edit/start`),
  };
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const url = String(input);
    const path = url.split("?")[0]!;
    const method = (init?.method ?? "GET").toUpperCase();
    lease.seen.push({ method, url, headers: new Headers(init?.headers), body: typeof init?.body === "string" ? JSON.parse(init.body) : undefined });
    if (path === `${WB_URL}/stream`) {
      if (mode === "501") return json(501, { error: "no", code: "not_built" });
      return new Response(new ReadableStream<Uint8Array>({ start: c => { controller = c; } }), { status: 200, headers: { "content-type": "text/event-stream" } });
    }
    if (path.startsWith(`${WB_URL}/edit`)) {
      if (mode === "501") return json(501, { error: "not implemented", code: "not_implemented" });
      if (path === `${WB_URL}/edit/start`) {
        if (mode === "locked") return json(409, { error: "Lan is editing this workbook.", code: "edit_locked", details: { state: held } });
        return json(200, { lease_id: "lease-1", renew_every_ms: 15_000, state: editState({ status: "held", holder: { user: ME, you: true, this_client: true }, rev: server.rev + (mode === "ahead" ? 3 : 0) }) });
      }
      if (path === `${WB_URL}/edit`) return json(200, mode === "locked" ? held : editState({ rev: server.rev }));
      return json(200, editState({ rev: server.rev }));
    }
    return base(input, init);
  });
  liveInstalled = true;
  return lease;
}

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
  server = dataTabServer();
  liveInstalled = null;
  sessionStorage.clear();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const user = () => userEvent.setup({ advanceTimers: ms => vi.advanceTimersByTime(ms) });
const puts = (l: Lease) => l.seen.filter(s => s.method === "PUT");
const leaseCalls = (l: Lease) => l.seen.filter(s => s.url.split("?")[0]!.startsWith(`${WB_URL}/edit`));

describe("workbook screen: edit lease (S5 F2)", () => {
  it("a server that answers 501 to every lease route: editing works as before, with no bar, no message and one request", async () => {
    const lease = install("501");
    const u = user();
    renderScreen();
    const name = await screen.findByRole("textbox", { name: "Workbook name" });
    await u.clear(name);
    await u.type(name, "Revenue");
    await wait(2000);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    await u.type(name, " 2027");
    await wait(2000);
    await waitFor(() => expect(server.puts).toHaveLength(2));
    expect(server.puts.at(-1)!.name).toBe("Revenue 2027");
    expect(name).not.toBeDisabled();
    await wait(10 * 60 * 1000);
    expect(lease.starts()).toHaveLength(1);
    expect(leaseCalls(lease).filter(c => c.method !== "GET")).toHaveLength(1);
    for (const put of puts(lease)) {
      expect(put.headers.get("x-egret-sheet-lease")).toBeNull();
      expect(put.headers.get("x-egret-sheet-write")).toBeNull();
      expect(put.headers.get("if-match")).not.toBeNull();
    }
    expect(document.querySelector("[data-name='edit-bar']")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("Saved");
  });

  it("with a lease: the first change starts exactly once and every save carries both headers", async () => {
    const lease = install("grant");
    const u = user();
    renderScreen();
    const name = await screen.findByRole("textbox", { name: "Workbook name" });
    await u.clear(name);
    await u.type(name, "Revenue");
    await wait(2000);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    await u.type(name, " 2027");
    await wait(2000);
    await waitFor(() => expect(server.puts).toHaveLength(2));
    expect(lease.starts()).toHaveLength(1);
    const [a, b] = puts(lease);
    expect(a!.headers.get("x-egret-sheet-lease")).toBe("lease-1");
    expect(b!.headers.get("x-egret-sheet-lease")).toBe("lease-1");
    expect(a!.headers.get("x-egret-sheet-write")).toMatch(/\S/);
    expect(b!.headers.get("x-egret-sheet-write")).not.toBe(a!.headers.get("x-egret-sheet-write"));
    expect(await screen.findByText("You are editing")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Done editing" })).toBeInTheDocument();
  });

  it("a file imported after an edit carries this tab's lease, and one imported first gets it", async () => {
    const lease = install("grant");
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    const commits = () => lease.seen.filter(s => s.method === "POST" && s.url.endsWith("/commit"));
    for (const n of [1, 2]) {
      await u.upload(screen.getByLabelText("Import file"), new File(["a,b\n1,2\n"], `f${n}.csv`, { type: "text/csv" }));
      await u.click(within(await screen.findByRole("dialog", { name: `Import f${n}.csv` })).getByRole("button", { name: "Import" }));
      await waitFor(() => expect(commits()).toHaveLength(n));
      await wait(2000);
    }
    expect(commits().map(c => c.headers.get("x-egret-sheet-lease"))).toEqual(["lease-1", "lease-1"]);
    expect(new Set(commits().map(c => c.headers.get("x-egret-sheet-write"))).size).toBe(2);
    expect(lease.starts()).toHaveLength(1);
  });

  it("while someone else edits, Import stores nothing and says who, with the preview as it was", async () => {
    const lease = install("grant");
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await u.upload(screen.getByLabelText("Import file"), new File(["a,b\n1,2\n"], "f.csv", { type: "text/csv" }));
    const dialog = await screen.findByRole("dialog", { name: "Import f.csv" });
    install("locked");
    await u.click(within(dialog).getByRole("button", { name: "Import" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(/Lan is editing/);
    expect(server.importCommits).toHaveLength(0);
    expect(lease.starts()).toHaveLength(0);
  });

  it("a grant that carries a newer revision does not throw away what was typed in the workbook before the grant", async () => {
    install("ahead");
    const u = user();
    renderScreen();
    const name = await screen.findByRole("textbox", { name: "Workbook name" });
    await u.clear(name);
    await u.type(name, "Mine");
    await wait(2500);
    // The typed name is saved, or at least still there: the reload that follows a grant never moves it into a hidden copy.
    await waitFor(() => expect(server.puts.at(-1)?.name).toBe("Mine"));
    expect(name).toHaveValue("Mine");
  });

  it("another person holds the lease: the bar names them, the save is refused with a message and the text stays", async () => {
    const lease = install("locked");
    const u = user();
    renderScreen();
    const name = await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(lease.seen.some(s => s.url.startsWith(`${WB_URL}/stream`))).toBe(true));
    await u.clear(name);
    await u.type(name, "Mine");
    await wait(2500);
    expect(await screen.findByText("Lan is editing")).toBeInTheDocument();
    expect(server.puts).toHaveLength(0);
    expect(name).toHaveValue("Mine");
    expect(screen.getByRole("status")).toHaveTextContent("Someone else is editing, so this change was not saved.");
    expect(screen.getByRole("button", { name: "Ask to edit" })).toBeInTheDocument();
    // The toolbar is off and says why in the same words as the bar, not "view only".
    const bold = screen.getByRole("button", { name: "Bold" });
    expect(bold).toHaveAttribute("aria-disabled", "true");
    expect(bold).toHaveAttribute("title", "Lan is editing this workbook.");
    await wait(60_000);
    expect(lease.starts()).toHaveLength(1);
  });

  it("each tab has its own client id, held in memory and not in sessionStorage", async () => {
    const a = install("grant");
    const first = renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(a.seen.some(s => s.url.includes("/stream?client="))).toBe(true));
    const idOf = (l: Lease) => new URL(l.seen.find(s => s.url.includes("/stream?client="))!.url, "http://x").searchParams.get("client");
    const id1 = idOf(a);
    first.unmount();
    vi.unstubAllGlobals();
    vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
    const b = install("grant");
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(b.seen.some(s => s.url.includes("/stream?client="))).toBe(true));
    const id2 = idOf(b);
    expect(id1).toBeTruthy();
    expect(id2).toBeTruthy();
    expect(id2).not.toBe(id1);
    expect(JSON.stringify({ ...sessionStorage })).not.toContain(id1!);
    expect(JSON.stringify({ ...localStorage })).not.toContain(id1!);
  });

  it("leaving the page releases with a keepalive request that carries the CSRF header", async () => {
    document.cookie = "egret_csrf=tok; path=/";
    const lease = install("grant");
    const u = user();
    renderScreen();
    const name = await screen.findByRole("textbox", { name: "Workbook name" });
    await u.clear(name);
    await u.type(name, "X");
    await wait(2000);
    await waitFor(() => expect(lease.starts()).toHaveLength(1));
    await wait(500);
    act(() => { window.dispatchEvent(new Event("pagehide")); });
    const release = lease.seen.find(s => s.url.split("?")[0] === `${WB_URL}/edit/release`);
    expect(release).toBeDefined();
    expect(release!.method).toBe("POST");
    expect(release!.headers.get("x-egret-csrf")).not.toBeNull();
  });
});
