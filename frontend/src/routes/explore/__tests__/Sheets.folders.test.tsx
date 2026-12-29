import { render, screen, waitFor, within, act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { WorkbookSummary } from "@/api/generated/model";
import { TooltipProvider } from "@/components/ui/tooltip";
import { AuthContext } from "@/auth/useAuth";
import { folderCollapseKey } from "@/components/explore/folders";
import Sheets from "../Sheets";
import { workbook } from "@/test/sheetsFixtures";

const h = vi.hoisted(() => ({
  perms: new Set<string>(),
  userId: "u-me",
  calls: [] as { method: string; path: string; body?: unknown }[],
  server: null as null | FakeServer,
}));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));
vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async (path: string, init?: RequestInit) => {
    const body = typeof init?.body === "string" ? JSON.parse(init.body) : undefined;
    const method = init?.method ?? "GET";
    h.calls.push({ method, path, body });
    const r = h.server ? h.server.handle(path, method, body) : undefined;
    if (r instanceof Error) throw r;
    return r;
  }),
}));
vi.mock("sonner", () => ({ toast: { error: vi.fn(), success: vi.fn() } }));
import { toast } from "sonner";

type Folder = { id: string; name: string };

/**
 * A stateful stand-in for the Sheets list's API: folders, workbooks, bookmarks and moves
 * change what the next refetch answers, so the page is tested against real invalidation.
 */
class FakeServer {
  folders: Folder[] = [];
  books: WorkbookSummary[] = [];
  trash: WorkbookSummary[] = [];
  denyMove = new Set<string>();
  folderDeleteError: unknown = null;
  nextFolder = 1;
  private fakeFolder(id: string, name: string): Folder {
    return { id, name };
  }
  handle(path: string, method: string, body: unknown): unknown {
    const p = path.split("?")[0]!;
    const b = body as Record<string, unknown> | undefined;
    if (p === "/ws/eng/folders/sheets" && method === "GET") return this.folders;
    if (p === "/ws/eng/folders/sheets" && method === "POST") {
      const f = this.fakeFolder(`f${this.nextFolder++}`, String((b ?? {}).name));
      this.folders = [...this.folders, f];
      return f;
    }
    const fo = /^\/ws\/eng\/folders\/sheets\/([^/]+)$/.exec(p);
    if (fo && method === "PATCH") {
      const name = String((b ?? {}).name);
      this.folders = this.folders.map((f) => (f.id === fo[1] ? { ...f, name } : f));
      return this.folders.find((f) => f.id === fo[1]) ?? undefined;
    }
    if (fo && method === "DELETE") {
      if (this.folderDeleteError) {
        const e = this.folderDeleteError;
        this.folderDeleteError = null;
        throw e;
      }
      this.folders = this.folders.filter((f) => f.id !== fo[1]);
      this.books = this.books.map((w) => (w.folder_id === fo[1] ? { ...w, folder_id: null } : w));
      return { ok: true };
    }
    if (p === "/v1/ws/eng/sheets" && method === "GET") {
      return { items: path.includes("trash=true") ? this.trash : this.books };
    }
    if (p === "/v1/ws/eng/sheets" && method === "POST") {
      return { id: "new1", name: (b as { name?: string })?.name ?? "new", folder_id: (b as { folder_id?: string | null })?.folder_id ?? null };
    }
    const mf = /^\/v1\/ws\/eng\/sheets\/([^/]+)\/folder$/.exec(p);
    if (mf && method === "PATCH") {
      if (this.denyMove.has(mf[1]!)) return new ApiError(403, "forbidden");
      const fid = ((b as { folder_id?: string | null })?.folder_id ?? null) as string | null;
      this.books = this.books.map((w) => (w.id === mf[1] ? { ...w, folder_id: fid } : w));
      return { ok: true };
    }
    const bm = /^\/v1\/ws\/eng\/sheets\/([^/]+)\/bookmark$/.exec(p);
    if (bm && (method === "POST" || method === "DELETE")) {
      const on = method === "POST";
      this.books = this.books.map((w) => (w.id === bm[1] ? { ...w, bookmarked: on } : w));
      return { ok: true };
    }
    const tr = /^\/v1\/ws\/eng\/sheets\/([^/]+)\/trash$/.exec(p);
    if (tr && method === "POST") {
      const w = this.books.find((x) => x.id === tr[1]);
      if (w) {
        this.books = this.books.filter((x) => x.id !== tr[1]);
        this.trash = [...this.trash, { ...w, deleted_at: "2026-12-28T00:00:00Z" }];
      }
      return undefined;
    }
    const rs = /^\/v1\/ws\/eng\/sheets\/([^/]+)\/restore$/.exec(p);
    if (rs && method === "POST") {
      const w = this.trash.find((x) => x.id === rs[1]);
      if (w) {
        this.trash = this.trash.filter((x) => x.id !== rs[1]);
        this.books = [...this.books, { ...w, deleted_at: null }];
      }
      return undefined;
    }
    const del = /^\/v1\/ws\/eng\/sheets\/([^/]+)$/.exec(p);
    if (del && method === "DELETE") {
      this.trash = this.trash.filter((x) => x.id !== del[1]);
      return undefined;
    }
    const dup = /^\/v1\/ws\/eng\/sheets\/([^/]+)\/duplicate$/.exec(p);
    if (dup && method === "POST") {
      const src = this.books.find((x) => x.id === dup[1]) ?? workbook();
      const copy = { ...src, id: "copy1", name: String((b as { name?: string })?.name ?? "Copy") };
      this.books = [...this.books, copy];
      return copy;
    }
    if (p.includes("/databases")) return [{ id: "db1", name: "Warehouse" }];
    if (p.includes("/datasets")) return [{ id: "ds1", name: "Orders", database_id: "db1" }];
    if (p.includes("/sqllab/queries")) return [{ id: "q1", name: "Top customers", database_id: "db1", sql: "select 1" }];
    return undefined;
  }
}

function renderPage(url = "/explore/eng/sheets") {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return {
    queryClient,
    ...render(
      <AuthContext.Provider value={{ me: { user_id: h.userId, email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
        <QueryClientProvider client={queryClient}>
          <TooltipProvider>
            <MemoryRouter initialEntries={[url]}>
              <Routes>
                <Route path="/explore/:workspace/sheets" element={<Sheets />} />
                <Route path="/explore/:workspace/sheets/:id" element={<p>workbook screen</p>} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </QueryClientProvider>
      </AuthContext.Provider>,
    ),
  };
}

const patched = () => h.calls.filter((c) => c.method === "PATCH");
const posts = () => h.calls.filter((c) => c.method === "POST");
const deletes = () => h.calls.filter((c) => c.method === "DELETE");

/** The tbody of one folder section (its header row and the rows under it). */
function groupOf(name: string): HTMLElement {
  const heading = screen.getByRole("button", { name: `Toggle ${name}` });
  return heading.closest("tbody")!;
}

function seed(server: FakeServer) {
  server.folders = [
    { id: "f-fin", name: "Finance" },
    { id: "f-ops", name: "Ops" },
  ];
  server.books = [
    workbook({ id: "w1", name: "Revenue 2026", created_by: "u-me", folder_id: "f-fin" }),
    workbook({ id: "w2", name: "Churn cohort", created_by: "u-other", folder_id: null }),
  ];
}

beforeEach(() => {
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  h.userId = "u-me";
  h.calls = [];
  localStorage.clear();
  vi.mocked(toast.error).mockClear();
  vi.mocked(toast.success).mockClear();
  const server = new FakeServer();
  seed(server);
  h.server = server;
});

describe("Sheets folders — create, rename and delete", () => {
  it("creates a folder from the toolbar and shows its empty section", async () => {
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "New folder" }));
    const dlg = within(await screen.findByRole("dialog"));
    await userEvent.type(dlg.getByPlaceholderText("Folder name"), "Planning");
    await userEvent.click(dlg.getByRole("button", { name: "Create" }));
    await waitFor(() =>
      expect(posts().some((c) => c.method === "POST" && c.path === "/ws/eng/folders/sheets" && (c.body as { name: string }).name === "Planning")).toBe(true),
    );
    expect(await screen.findByRole("button", { name: "Toggle Planning" })).toBeInTheDocument();
    expect(toast.success).toHaveBeenCalledWith("Folder created");
  });

  it("renames a folder from its heading menu", async () => {
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Folder Finance actions" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Rename" }));
    const dlg = within(await screen.findByRole("dialog"));
    const input = dlg.getByPlaceholderText("Folder name");
    await userEvent.clear(input);
    await userEvent.type(input, "Budget");
    await userEvent.click(dlg.getByRole("button", { name: "Rename" }));
    await waitFor(() => expect(patched().some((c) => c.path === "/ws/eng/folders/sheets/f-fin" && (c.body as { name: string }).name === "Budget")).toBe(true));
    expect(await screen.findByRole("button", { name: "Toggle Budget" })).toBeInTheDocument();
  });

  it("asks before deleting a folder, says where its workbooks go, and leaves them Uncategorized", async () => {
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Folder Finance actions" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Delete" }));
    const dlg = within(await screen.findByRole("alertdialog"));
    expect(dlg.getByText(/Delete the folder "Finance"/)).toBeInTheDocument();
    expect(dlg.getByText(/The workbook in it moves to Uncategorized/)).toBeInTheDocument();
    expect(deletes()).toHaveLength(0);
    await userEvent.click(dlg.getByRole("button", { name: "Delete folder" }));
    await waitFor(() => expect(deletes().some((c) => c.path === "/ws/eng/folders/sheets/f-fin")).toBe(true));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Toggle Finance" })).toBeNull());
    expect(screen.getByText("Revenue 2026")).toBeInTheDocument();
    expect(within(screen.getByRole("button", { name: "Toggle Uncategorized" }).closest("tbody")!).getByText("Revenue 2026")).toBeInTheDocument();
  });

  it("shows the server's sentence when a folder delete is refused", async () => {
    const refusal = "You need write access to this folder.";
    h.server!.folderDeleteError = new ApiError(403, refusal);
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Folder Finance actions" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Delete" }));
    const dlg = within(await screen.findByRole("alertdialog"));
    await userEvent.click(dlg.getByRole("button", { name: "Delete folder" }));
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith(refusal));
  });

  it("shows an empty folder as a heading with zero workbooks", async () => {
    h.server!.folders = [{ id: "f-empty", name: "Empty" }];
    h.server!.books = [workbook({ id: "w1", name: "Revenue 2026", created_by: "u-me" })];
    renderPage();
    await screen.findByText("Revenue 2026");
    const heading = screen.getByRole("button", { name: "Toggle Empty" });
    expect(heading).toHaveTextContent("Empty");
    expect(heading).toHaveTextContent("(0)");
  });
});

describe("Sheets folders — moving one workbook", () => {
  it("moves a workbook into a folder from its row menu and removes it again", async () => {
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Actions for Churn cohort" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: 'Move to "Finance"' }));
    await waitFor(() =>
      expect(patched().some((c) => c.path === "/v1/ws/eng/sheets/w2/folder" && (c.body as { folder_id: string }).folder_id === "f-fin")).toBe(true),
    );
    await waitFor(() => expect(within(groupOf("Finance")).getByText("Churn cohort")).toBeInTheDocument());

    await userEvent.click(screen.getByRole("button", { name: "Actions for Churn cohort" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Remove from folder" }));
    await waitFor(() =>
      expect(patched().some((c) => c.path === "/v1/ws/eng/sheets/w2/folder" && (c.body as { folder_id: null }).folder_id === null)).toBe(true),
    );
    await waitFor(() => expect(within(groupOf("Uncategorized")).getByText("Churn cohort")).toBeInTheDocument());
  });

  it("a refused move says why in Charts' words and leaves the list as it was", async () => {
    h.server!.denyMove.add("w1");
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Actions for Revenue 2026" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: 'Move to "Ops"' }));
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith("You don’t have permission to do that. Ask a workspace admin for access."));
    expect(within(groupOf("Finance")).getByText("Revenue 2026")).toBeInTheDocument();
    expect(within(groupOf("Ops")).queryByText("Revenue 2026")).toBeNull();
  });

  it("offers no move to an editor who is not the owner and lacks sheet:manage, while the owner still has it", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    renderPage();
    await screen.findByText("Churn cohort");
    await userEvent.click(screen.getByRole("button", { name: "Actions for Churn cohort" }));
    expect(await screen.findByRole("menuitem", { name: "Duplicate" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: /^Move to "/ })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: "Move to new folder…" })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: "Move to Trash" })).toBeNull();
    await userEvent.keyboard("{Escape}");

    await userEvent.click(screen.getByRole("button", { name: "Actions for Revenue 2026" }));
    expect(await screen.findByRole("menuitem", { name: 'Move to "Ops"' })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Move to new folder…" })).toBeInTheDocument();
  });

  it("offers no move to a creator who lost sheet:write", async () => {
    h.perms = new Set(["sheet:read"]);
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Actions for Revenue 2026" }));
    expect(await screen.findByRole("menuitem", { name: "Move to Trash" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: /^Move to "/ })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: "Remove from folder" })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: "Move to new folder…" })).toBeNull();
  });

  it("duplicates a workbook without touching its folder (the server keeps it)", async () => {
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Actions for Revenue 2026" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Duplicate" }));
    expect(await screen.findByText("workbook screen")).toBeInTheDocument();
    expect(posts().some((c) => c.path === "/v1/ws/eng/sheets/w1/duplicate")).toBe(true);
    expect(patched().some((c) => c.path.includes("/folder"))).toBe(false);
  });
});

describe("Sheets folders — bulk select and move", () => {
  it("moves several selected workbooks into a folder from the bulk menu", async () => {
    h.server!.books = [
      workbook({ id: "w1", name: "Revenue 2026", created_by: "u-me" }),
      workbook({ id: "w2", name: "Churn cohort", created_by: "u-me" }),
    ];
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Bulk select" }));
    await userEvent.click(screen.getByLabelText("Select all"));
    await userEvent.click(screen.getByRole("button", { name: /Move 2 to folder/ }));
    expect(screen.getAllByRole("menuitem").map((m) => m.textContent)).toEqual(["Finance", "Ops", "Uncategorized", "New folder…"]);
    await userEvent.click(screen.getByRole("menuitem", { name: "Finance" }));
    await waitFor(() => expect(patched().filter((c) => c.path.endsWith("/folder")).map((c) => (c.body as { folder_id: string }).folder_id)).toEqual(["f-fin", "f-fin"]));
    expect(toast.success).toHaveBeenCalledWith("Moved 2 workbooks");
    await waitFor(() => expect(within(groupOf("Finance")).getByText("Revenue 2026")).toBeInTheDocument());
    expect(within(groupOf("Finance")).getByText("Churn cohort")).toBeInTheDocument();
  });

  it("a collapsed folder's rows are not selected by Select all and not moved", async () => {
    h.server!.books = [
      workbook({ id: "w1", name: "Revenue 2026", created_by: "u-me", folder_id: "f-fin" }),
      workbook({ id: "w2", name: "Churn cohort", created_by: "u-me", folder_id: null }),
    ];
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Toggle Finance" }));
    expect(screen.queryByText("Revenue 2026")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Bulk select" }));
    await userEvent.click(screen.getByLabelText("Select all"));
    expect(screen.getByRole("button", { name: /Move 1 to folder/ })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: /Move 1 to folder/ }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Ops" }));
    await waitFor(() => expect(patched().filter((c) => c.path.endsWith("/folder"))).toHaveLength(1));
    expect(patched().filter((c) => c.path.endsWith("/folder"))[0]!.path).toBe("/v1/ws/eng/sheets/w2/folder");
  });

  it("bulk trash asks first, names the count and moves only the selection", async () => {
    h.server!.books = [
      workbook({ id: "w1", name: "Revenue 2026", created_by: "u-me" }),
      workbook({ id: "w2", name: "Churn cohort", created_by: "u-me" }),
    ];
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Bulk select" }));
    await userEvent.click(screen.getByLabelText("Select all"));
    await userEvent.click(screen.getByRole("button", { name: "Move 2 to Trash" }));
    const dlg = within(await screen.findByRole("alertdialog"));
    expect(dlg.getByText(/2 workbooks move to the Trash/)).toBeInTheDocument();
    await userEvent.click(dlg.getByRole("button", { name: "Move to Trash" }));
    await waitFor(() => expect(posts().filter((c) => c.path.endsWith("/trash"))).toHaveLength(2));
  });

  it("offers no Move to folder with a sheet:read creator's selection that cannot be moved", async () => {
    h.perms = new Set(["sheet:read"]);
    h.server!.books = [workbook({ id: "w1", name: "Revenue 2026", created_by: "u-me" })];
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Bulk select" }));
    await userEvent.click(screen.getByLabelText("Select all"));
    expect(screen.getByRole("button", { name: "Move 1 to Trash" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Move 1 to folder/ })).toBeNull();
  });
});

describe("Sheets folders — bookmarks and filters", () => {
  it("star bookmarks and unbookmarks, and the Bookmarks filter keeps only bookmarked rows", async () => {
    h.server!.books = [
      workbook({ id: "w1", name: "Revenue 2026", created_by: "u-me", folder_id: "f-fin", bookmarked: false }),
      workbook({ id: "w2", name: "Churn cohort", created_by: "u-other", folder_id: "f-ops", bookmarked: false }),
    ];
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "bookmark Revenue 2026" }));
    await waitFor(() => expect(posts().some((c) => c.path === "/v1/ws/eng/sheets/w1/bookmark")).toBe(true));
    expect(await screen.findByRole("button", { name: "unbookmark Revenue 2026" })).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Bookmarks" }));
    expect(screen.getByText("Revenue 2026")).toBeInTheDocument();
    expect(screen.queryByText("Churn cohort")).toBeNull();
    expect(screen.queryByRole("button", { name: "Toggle Ops" })).toBeNull();
    expect(screen.getByRole("button", { name: "Toggle Finance" })).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "unbookmark Revenue 2026" }));
    await waitFor(() => expect(deletes().some((c) => c.path === "/v1/ws/eng/sheets/w1/bookmark")).toBe(true));
    expect(await screen.findByText("No bookmarked workbooks.")).toBeInTheDocument();
  });

  it("search and filters stay under folder headings, hiding empty folders", async () => {
    h.server!.books = [
      workbook({ id: "w1", name: "Revenue 2026", created_by: "u-me", folder_id: "f-fin", bookmarked: true }),
      workbook({ id: "w3", name: "Revenue by region", created_by: "u-me", folder_id: "f-fin", bookmarked: false }),
      workbook({ id: "w2", name: "Churn cohort", created_by: "u-other", folder_id: null, bookmarked: true }),
    ];
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.type(screen.getByPlaceholderText("Search workbooks…"), "revenue");
    expect(screen.getByText("Revenue 2026")).toBeInTheDocument();
    expect(screen.getByText("Revenue by region")).toBeInTheDocument();
    expect(screen.queryByText("Churn cohort")).toBeNull();
    expect(screen.queryByRole("button", { name: "Toggle Ops" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Bookmarks" }));
    expect(screen.getByText("Revenue 2026")).toBeInTheDocument();
    expect(screen.queryByText("Revenue by region")).toBeNull();
    expect(screen.getByRole("button", { name: "Toggle Finance" })).toBeInTheDocument();
  });

  it("puts a row whose folder was deleted elsewhere under Uncategorized, even if that folder was collapsed", async () => {
    h.server!.folders = [{ id: "f-fin", name: "Finance" }];
    h.server!.books = [workbook({ id: "w1", name: "Revenue 2026", created_by: "u-me", folder_id: "f-fin" })];
    // What a previous visit left behind: Finance collapsed, so its row is hidden behind the header.
    localStorage.setItem(folderCollapseKey("eng", "sheets"), JSON.stringify(["f-fin"]));
    const { queryClient } = renderPage();
    expect(await screen.findByRole("button", { name: "Toggle Finance" })).toBeInTheDocument();
    expect(screen.queryByText("Revenue 2026")).toBeNull();
    // Somebody else deletes the folder; the next refetch no longer lists it.
    h.server!.folders = [];
    await act(async () => {
      await queryClient.invalidateQueries();
    });
    await waitFor(() => expect(screen.queryByRole("button", { name: "Toggle Finance" })).toBeNull());
    expect(screen.getByText("Revenue 2026")).toBeInTheDocument();
  });
});

describe("Sheets folders — Trash and toolbar gating", () => {
  it("the Trash is a flat list: no folders or folder count, no New folder or Bulk select, no bookmarks", async () => {
    h.server!.trash = [workbook({ id: "w9", name: "Old export", created_by: "u-me", deleted_at: "2026-12-21T10:00:00Z" })];
    renderPage();
    await screen.findByText("Revenue 2026");
    expect(screen.getByText("folders")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Trash" }));
    await screen.findByText("Old export");
    expect(screen.queryByRole("button", { name: /^Toggle / })).toBeNull();
    expect(screen.queryByText("folders")).toBeNull();
    expect(screen.queryByText("folder")).toBeNull();
    expect(screen.queryByRole("button", { name: "New folder" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Bulk select" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Bookmarks" })).toBeNull();
    expect(screen.queryByRole("button", { name: "+ Workbook" })).toBeNull();
    expect(screen.queryByRole("button", { name: /bookmark Old export/i })).toBeNull();
  });

  it("labels the folder controls and row selection for a screen reader", async () => {
    renderPage();
    await screen.findByText("Revenue 2026");
    expect(screen.getByRole("button", { name: "Toggle Finance" })).toHaveAttribute("aria-label", "Toggle Finance");
    expect(screen.getByRole("button", { name: "Folder Finance actions" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "bookmark Revenue 2026" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Bulk select" }));
    expect(screen.getByLabelText("Select Revenue 2026")).toBeInTheDocument();
    expect(screen.getByLabelText("Select all")).toBeInTheDocument();
    expect(screen.getAllByRole("rowheader").map((h) => h.textContent)).toEqual([
      expect.stringContaining("Finance"),
      expect.stringContaining("Ops"),
      expect.stringContaining("Uncategorized"),
    ]);
  });
});
