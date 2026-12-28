import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CommentThread } from "@/api/generated/model";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>(), marks: vi.fn() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));
vi.mock("@/components/sheets/collab/comments/commentMarkers", async importOriginal => {
  const real = await importOriginal<typeof import("@/components/sheets/collab/comments/commentMarkers")>();
  return {
    ...real,
    commentMarks: (...args: Parameters<typeof real.commentMarks>) => {
      h.marks(...args);
      return real.commentMarks(...args);
    },
  };
});

const PLAN = "t9";
const THREAD_ID = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const thread = (over: Partial<CommentThread> = {}): CommentThread => ({
  id: THREAD_ID,
  anchor: { kind: "cell", tab: PLAN, r: 1, c: 1, column: null, row: null, detached: null },
  resolved: null,
  comments: [{ id: "c1", author: { id: "u2", name: "Lan" }, body: "Old comment", mentions: [], created_at: "2026-12-25T09:00:00Z", edited_at: null, deleted: false, can: { edit: false, delete: false } }],
  can: { reply: true, resolve: true },
  created_at: "2026-12-25T09:00:00Z",
  last_at: "2026-12-25T09:00:00Z",
  ...over,
});

class Server extends FakeSheetsServer {
  open: CommentThread[] = [thread()];
  canComment = false;
  commentGets = 0;
  push: (event: string, data: unknown) => void = () => undefined;

  install(stub: typeof vi.stubGlobal) {
    this.installFetch(stub);
    const inner = globalThis.fetch;
    const enc = new TextEncoder();
    const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
    stub("fetch", async (input: string, init?: RequestInit) => {
      const [path] = String(input).split("?");
      if (path === `${WB_URL}/stream`) {
        return new Response(
          new ReadableStream<Uint8Array>({
            start: c => {
              this.push = (event, data) => c.enqueue(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`));
              this.push("hello", editState({ rev: this.rev, can: { edit: true, take_over: false, comment: this.canComment } }));
            },
          }),
          { status: 200, headers: { "content-type": "text/event-stream" } },
        );
      }
      if (path === `${WB_URL}/edit`) return json(200, editState({ rev: this.rev, can: { edit: true, take_over: false, comment: this.canComment } }));
      if (path === `${WB_URL}/comments/${THREAD_ID}`) return json(200, this.open[0]);
      if (path === `${WB_URL}/comments`) {
        this.commentGets += 1;
        return json(200, { threads: this.open, next: null, open_count: this.open.length });
      }
      return inner(input, init);
    });
  }
}

let server: Server;
const wait = (ms: number) => act(async () => { await new Promise(r => setTimeout(r, ms)); });

function renderScreen(url = `/explore/${WS}/sheets/${WORKBOOK}`) {
  server.install(vi.stubGlobal);
  return render(
    <AuthContext.Provider value={{ me: { user_id: "u1", email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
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
  h.marks.mockClear();
  server = new Server();
  // The comments are for sheet tabs: the workbook's active tab is a sheet.
  const doc = server.workbook.doc;
  server.workbook = { ...server.workbook, doc: { ...doc, active_tab: PLAN, tabs: [...doc.tabs!, { key: PLAN, name: "Plan", kind: "sheet", content: "c-plan" }] } };
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const toggle = () => document.querySelector("[data-name='comments-toggle']");
const ctrlAltM = () => fireEvent.keyDown(window, { key: "m", code: "KeyM", ctrlKey: true, altKey: true });

describe("workbook screen: comments while EditState.can.comment is false (plan F4: hidden only with no threads)", () => {
  it("no threads: shows and reaches nothing of comments: toggle, pane, cell marks, Ctrl+Alt+M", async () => {
    server.canComment = false;
    server.open = [];
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(server.commentGets).toBeGreaterThan(0));
    await wait(100);
    expect(toggle()).toBeNull();
    expect(screen.queryByRole("button", { name: /^Comments/ })).toBeNull();
    expect(h.marks).not.toHaveBeenCalled();
    ctrlAltM();
    await wait(100);
    expect(screen.queryByRole("textbox", { name: /^Comment/ })).toBeNull();
    expect(toggle()).toBeNull();
  });

  it("a link to a comment opens the comment's sheet, not the one this person looked at last", async () => {
    localStorage.setItem("egret.sheets.viewed-tabs", JSON.stringify([[WORKBOOK, server.workbook.doc.tabs![0]!.key]]));
    server.open = [thread()];
    renderScreen(`/explore/${WS}/sheets/${WORKBOOK}?comment=${THREAD_ID}`);
    expect(await screen.findByText("Old comment")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("tab", { name: "Plan" })).toHaveAttribute("aria-selected", "true"));
    localStorage.clear();
  });

  it("with threads: a reader who cannot comment reads them, with no box, reply, resolve or edit, and Ctrl+Alt+M opens no box", async () => {
    server.canComment = false;
    // Even a server whose `can` says yes: the reader's own flag decides what is offered.
    server.open = [thread({ comments: [{ ...thread().comments[0], can: { edit: true, delete: true } }], can: { reply: true, resolve: true } })];
    renderScreen(`/explore/${WS}/sheets/${WORKBOOK}?comment=${THREAD_ID}`);
    await screen.findByRole("textbox", { name: "Workbook name" });
    expect(await screen.findByText("Old comment")).toBeInTheDocument();
    expect(toggle()).not.toBeNull();
    await waitFor(() => expect(h.marks).toHaveBeenCalled());
    expect(screen.queryByRole("textbox", { name: /^Comment/ })).toBeNull();
    expect(screen.queryByRole("textbox", { name: /^Reply/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /^Reply/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /^(Resolve|Reopen) thread/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /^Edit/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /^Delete/ })).toBeNull();
    ctrlAltM();
    await wait(100);
    expect(screen.queryByRole("textbox", { name: /^Comment/ })).toBeNull();
  });

  it.each([[false, 0], [true, 1]])("the cell menu has Add comment only for a person who may comment (%s)", async (may, times) => {
    server.canComment = may;
    server.open = [];
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    const canvas = await waitFor(() => {
      const el = document.querySelector<HTMLElement>("[data-name='sheet-tab-grid'] canvas[data-testid='data-grid-canvas']");
      expect(el).not.toBeNull();
      return el!;
    });
    if (may) await waitFor(() => expect(toggle()).not.toBeNull());
    else await wait(100);
    fireEvent.keyDown(canvas, { key: "F10", shiftKey: true });
    await screen.findAllByRole("menuitem");
    expect(screen.queryAllByRole("menuitem", { name: "Add comment" })).toHaveLength(times);
  });

  it("with the flag on, the same screen shows the toggle, the marks, the thread and Ctrl+Alt+M (control)", async () => {
    server.canComment = true;
    renderScreen(`/explore/${WS}/sheets/${WORKBOOK}?comment=${THREAD_ID}`);
    await screen.findByRole("textbox", { name: "Workbook name" });
    expect(await screen.findByText("Old comment")).toBeInTheDocument();
    expect(toggle()).not.toBeNull();
    await waitFor(() => expect(h.marks).toHaveBeenCalled());
  });
});

describe("workbook screen: Ctrl+Alt+M", () => {
  it("opens the comment box when the reader may comment", async () => {
    server.canComment = true;
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(toggle()).not.toBeNull());
    expect(screen.queryByRole("textbox", { name: /^Comment/ })).toBeNull();
    ctrlAltM();
    expect(await screen.findByRole("textbox", { name: /^Comment/ })).toBeInTheDocument();
  });
});

describe("workbook screen: the live `comments` event (S5 §9.3)", () => {
  it("reads the threads again and keeps the draft being typed", async () => {
    server.canComment = true;
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await waitFor(() => expect(toggle()).not.toBeNull());
    fireEvent.click(toggle()!);
    const box = (await screen.findByRole("textbox", { name: /^Comment/ })) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "half a thought" } });
    expect(box.value).toBe("half a thought");
    const gets = server.commentGets;
    server.open = [thread(), thread({ id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", comments: [{ ...thread().comments[0]!, id: "c2", body: "New from someone else" }] })];
    act(() => server.push("comments", {}));
    expect(await screen.findByText("New from someone else")).toBeInTheDocument();
    expect(server.commentGets).toBeGreaterThan(gets);
    expect((screen.getByRole("textbox", { name: /^Comment/ }) as HTMLTextAreaElement).value).toBe("half a thought");
  });
});
