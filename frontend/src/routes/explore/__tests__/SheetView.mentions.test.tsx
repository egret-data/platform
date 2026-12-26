import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CommentThread } from "@/api/generated/model";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { FakeSheetsServer, TAB, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

const GONE = "This comment is on a row you cannot see or that no longer exists.";
const THREAD_ID = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

function linkedThread(over: Partial<CommentThread> = {}): CommentThread {
  return {
    id: THREAD_ID,
    anchor: { kind: "cell", tab: TAB, r: 1, c: 1, column: null, row: null, detached: null },
    resolved: null,
    comments: [{ id: "c1", author: { id: "u2", name: "Lan" }, body: "Linked comment text", mentions: [], created_at: "2026-12-25T09:00:00Z", edited_at: null, deleted: false, can: { edit: false, delete: false } }],
    can: { reply: true, resolve: true },
    created_at: "2026-12-25T09:00:00Z",
    last_at: "2026-12-25T09:00:00Z",
    ...over,
  };
}

type Reply = { status: number; body?: unknown };

/** The fake workbook server, plus the comment routes this file needs. */
class Server extends FakeSheetsServer {
  thread: Reply | (() => Promise<Reply>) = { status: 404, body: { error: "x", code: "comment_gone" } };
  open: CommentThread[] = [];
  resolved: CommentThread[] = [];

  installCommentFetch(stub: typeof vi.stubGlobal) {
    this.installFetch(stub);
    const inner = globalThis.fetch;
    stub("fetch", async (input: string, init?: RequestInit) => {
      const [path, query = ""] = String(input).split("?");
      if (path === `${WB_URL}/stream`) {
        // The reader may comment (EditState.can.comment); until B6 the real server says false and nothing of comments shows.
        const hello = `event: hello\ndata: ${JSON.stringify(editState({ rev: this.rev, can: { edit: true, take_over: false, comment: true } }))}\n\n`;
        return new Response(new ReadableStream<Uint8Array>({ start: c => c.enqueue(new TextEncoder().encode(hello)) }), { status: 200, headers: { "content-type": "text/event-stream" } });
      }
      if (path === `${WB_URL}/comments/${THREAD_ID}`) {
        const r = typeof this.thread === "function" ? await this.thread() : this.thread;
        return new Response(r.body === undefined ? null : JSON.stringify(r.body), { status: r.status, headers: { "content-type": "application/json" } });
      }
      if (path === `${WB_URL}/comments`) {
        const threads = query.includes("status=resolved") ? this.resolved : this.open;
        return new Response(JSON.stringify({ threads, next: null, open_count: this.open.length }), { status: 200, headers: { "content-type": "application/json" } });
      }
      if (path === `${WB_URL}/mention-candidates`) {
        return new Response(JSON.stringify({ people: [{ id: "u2", name: "Lan Pham", hint: null }] }), { status: 200, headers: { "content-type": "application/json" } });
      }
      if (path!.includes("/objects/")) return new Response("[]", { status: 200, headers: { "content-type": "application/json" } });
      return inner(input, init);
    });
  }
}

let server: Server;

function renderScreen(url = `/explore/${WS}/sheets/${WORKBOOK}?comment=${THREAD_ID}`, userId = "u1") {
  server.installCommentFetch(vi.stubGlobal);
  return render(
    <AuthContext.Provider value={{ me: { user_id: userId, email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <ThemeProvider defaultTheme="light">
          <TooltipProvider>
            <MemoryRouter initialEntries={[url]}>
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

beforeEach(() => {
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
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
  HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  server = new Server();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("workbook screen: ?comment= link (S5 §7.4, §10)", () => {
  it.each([
    ["gone", { status: 404, body: { error: "x", code: "comment_gone" } }],
    ["on a row the person cannot see", { status: 404, body: { error: "x", code: "comment_gone" } }],
    ["in a workbook the person cannot open", { status: 403, body: { error: "x", code: "forbidden" } }],
  ])("a thread that is %s shows only the sentence, nothing of the workbook", async (_what, reply) => {
    server.thread = reply;
    renderScreen();
    expect(await screen.findByText(GONE)).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /Sheets/ })).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Workbook name" })).toBeNull();
    expect(document.body.textContent).not.toContain(server.workbook.name);
  });

  it("shows nothing of the workbook while the thread is being looked up", async () => {
    let answer: (r: Reply) => void = () => undefined;
    server.thread = () => new Promise(r => (answer = r));
    renderScreen();
    await waitFor(() => expect(server.requests.some(r => r.path.split("?")[0] === WB_URL)).toBe(true));
    await new Promise(r => setTimeout(r, 50));
    expect(screen.queryByRole("textbox", { name: "Workbook name" })).toBeNull();
    answer({ status: 404, body: { code: "comment_gone" } });
    expect(await screen.findByText(GONE)).toBeInTheDocument();
  });

  it.each([
    ["a 501", { status: 501, body: { error: "x", code: "not_implemented" } }],
    ["an answer that is not a thread", { status: 200, body: { hello: 1 } }],
    ["a server error", { status: 500, body: { error: "x", code: "internal" } }],
  ])("%s opens the workbook as if there were no link", async (_what, reply) => {
    server.thread = reply;
    renderScreen();
    expect(await screen.findByRole("textbox", { name: "Workbook name" })).toBeInTheDocument();
    expect(screen.queryByText(GONE)).toBeNull();
  });

  it("an open thread opens the comments pane with the thread focused", async () => {
    const t = linkedThread();
    server.thread = { status: 200, body: t };
    server.open = [t];
    renderScreen();
    const panel = await screen.findByRole("complementary", { name: /Comments/ }).catch(() => null);
    const article = await screen.findByRole("article", { name: /Sheet1!B2|!B2/ });
    expect(article).toHaveAttribute("data-thread-id", THREAD_ID);
    await waitFor(() => expect(article).toHaveFocus());
    expect(within(article).getByText("Linked comment text")).toBeInTheDocument();
    expect(panel === null || panel.contains(article)).toBe(true);
    expect(screen.getByRole("button", { name: /^Open/ })).toHaveAttribute("aria-pressed", "true");
  });

  it("the link goes to the thread's cell once; later renders do not move the selection back", async () => {
    const t = linkedThread();
    server.thread = { status: 200, body: t };
    server.open = [t];
    renderScreen();
    const box = (await screen.findByRole("textbox", { name: "Name box" })) as HTMLInputElement;
    await waitFor(() => expect(box.value).toBe("B2"));
    // Go somewhere else by the name box; the screen renders again many times on the way.
    fireEvent.focus(box);
    fireEvent.change(box, { target: { value: "D5" } });
    fireEvent.keyDown(box, { key: "Enter" });
    await waitFor(() => expect(box.value).toBe("D5"));
    await new Promise(r => setTimeout(r, 50));
    expect(box.value).toBe("D5");
    expect(screen.getByRole("article", { name: /B2/ })).toBeInTheDocument();
  });

  it("a resolved thread opens with the Resolved filter", async () => {
    const t = linkedThread({ resolved: { by: { id: "u2", name: "Lan" }, at: "2026-12-25T10:00:00Z" } });
    server.thread = { status: 200, body: t };
    server.open = [linkedThread({ id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb" })];
    server.resolved = [t];
    renderScreen();
    const article = await screen.findByText("Linked comment text");
    await waitFor(() => expect(screen.getByRole("button", { name: "Resolved" })).toHaveAttribute("aria-pressed", "true"));
    await waitFor(() => expect(article.closest("article")).toHaveFocus());
  });

  it("a thread not on the first page is still shown", async () => {
    const t = linkedThread();
    server.thread = { status: 200, body: t };
    server.open = [linkedThread({ id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", comments: [] })];
    renderScreen();
    expect(await screen.findByText("Linked comment text")).toBeInTheDocument();
  });

  it("without a link the thread is not asked for", async () => {
    renderScreen(`/explore/${WS}/sheets/${WORKBOOK}`);
    await screen.findByRole("textbox", { name: "Workbook name" });
    expect(server.requests.some(r => r.path.includes(`/comments/${THREAD_ID}`))).toBe(false);
  });
});

describe("workbook screen: the share link under the people to mention (S5 §7.4)", () => {
  /** Types `@la` in the linked thread's reply box and waits for the list. */
  async function mention(u: ReturnType<typeof userEvent.setup>) {
    const article = await screen.findByRole("article", { name: /B2/ });
    await u.type(within(article).getByRole("textbox"), "@la");
    await within(article).findByRole("option", { name: /Lan Pham/ });
  }

  beforeEach(() => {
    const t = linkedThread();
    server.thread = { status: 200, body: t };
    server.open = [t];
  });

  // The share routes ask for sheet:manage alone: the workbook's creator (u1) would only get a 403 in the dialog.
  it("is not offered to the workbook's creator without sheet:manage", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    const u = userEvent.setup();
    renderScreen();
    await mention(u);
    expect(screen.queryByRole("button", { name: "Not here? Share the workbook" })).toBeNull();
  });

  it("opens the one share dialog for a sheet:manage holder who did not create the workbook", async () => {
    const u = userEvent.setup();
    renderScreen(undefined, "u9");
    await mention(u);
    await u.click(screen.getByRole("button", { name: "Not here? Share the workbook" }));
    expect(await screen.findByRole("dialog", { name: `Share "${server.workbook.name}"` })).toBeInTheDocument();
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
  });
});
