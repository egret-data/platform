import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { TooltipProvider } from "@/components/ui/tooltip";
import { AuthContext } from "@/auth/useAuth";
import Sheets from "../Sheets";
import { workbook } from "@/test/sheetsFixtures";
import { settle as elapse } from "@/test/settle";

const h = vi.hoisted(() => ({
  perms: new Set<string>(),
  userId: "u-me",
  calls: [] as { method: string; path: string; body?: unknown }[],
  reply: (_path: string, _init?: RequestInit): unknown => undefined,
  /** Send the trash list as the test wrote it, without the server's own filter (owner or sheet:manage). */
  rawTrash: false,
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
    h.calls.push({ method: init?.method ?? "GET", path, body });
    const r = h.reply(path, init);
    if (r instanceof Error) throw r;
    return h.rawTrash ? r : serverTrashFilter(path, init, r);
  }),
}));

/** Like the server: GET ?trash=true lists only workbooks the caller created or has sheet:manage on. */
function serverTrashFilter(path: string, init: RequestInit | undefined, reply: unknown): unknown {
  if ((init?.method ?? "GET") !== "GET" || !path.includes("trash=true") || h.perms.has("sheet:manage")) return reply;
  const items = (reply as { items?: { created_by: string }[] } | undefined)?.items;
  return items === undefined ? reply : { ...(reply as object), items: items.filter((w) => w.created_by === h.userId) };
}

const LIVE = [workbook(), workbook({ id: "w2", name: "Churn cohort" })];
const TRASHED = [workbook({ id: "w9", name: "Old export", deleted_at: "2026-12-21T10:00:00Z" })];

function defaultReply(path: string, init?: RequestInit): unknown {
  const method = init?.method ?? "GET";
  if (method === "GET" && path.includes("/folders/")) return [];
  if (path.includes("/databases")) return [{ id: "db1", name: "Warehouse" }];
  if (path.includes("/datasets")) return [{ id: "ds1", name: "Orders", database_id: "db1" }];
  if (path.includes("/sqllab/queries")) return [{ id: "q1", name: "Top customers", database_id: "db1", sql: "select 1" }];
  if (method === "POST" && /\/sheets$/.test(path.split("?")[0])) return workbook({ id: "new1", name: "x" });
  if (method === "GET" && path.includes("/sheets") && !path.includes("/folders/")) return { items: path.includes("trash=true") ? TRASHED : LIVE };
  return undefined;
}

function renderPage(url = "/explore/eng/sheets") {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return { queryClient, ...render(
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
  ) };
}

/** Open a Radix select by its accessible name and choose an option by its text. */
async function pick(name: string, option: string) {
  await userEvent.click(await screen.findByRole("combobox", { name }));
  await userEvent.click(await screen.findByRole("option", { name: option }));
}

const posts = () => h.calls.filter((c) => c.method === "POST");

beforeEach(() => {
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  h.userId = "u-me";
  h.rawTrash = false;
  h.calls = [];
  h.reply = defaultReply;
});

describe("Sheets list", () => {
  it("lists live workbooks, links each to its screen, and does not show trashed ones", async () => {
    renderPage();
    expect(await screen.findByRole("link", { name: "Revenue 2026" })).toHaveAttribute("href", "/explore/eng/sheets/w1");
    expect(screen.getByText("Churn cohort")).toBeInTheDocument();
    expect(screen.queryByText("Old export")).not.toBeInTheDocument();
  });

  it("shows trashed workbooks only after switching to the Trash, and offers Restore there", async () => {
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Trash" }));
    expect(await screen.findByText("Old export")).toBeInTheDocument();
    expect(screen.queryByText("Revenue 2026")).not.toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Trash");
    await userEvent.click(screen.getByRole("button", { name: "Actions for Old export" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Restore" }));
    await waitFor(() => expect(posts().some((c) => c.path.endsWith("/sheets/w9/restore"))).toBe(true));
  });

  it("moves a workbook to the Trash only after a confirmation", async () => {
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Actions for Revenue 2026" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Move to Trash" }));
    expect(posts().some((c) => c.path.endsWith("/trash"))).toBe(false);
    await userEvent.click(await screen.findByRole("button", { name: "Move to Trash" }));
    await waitFor(() => expect(posts().some((c) => c.path.endsWith("/sheets/w1/trash"))).toBe(true));
  });

  it("filters by the search box", async () => {
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.type(screen.getByPlaceholderText("Search workbooks…"), "churn");
    expect(screen.queryByText("Revenue 2026")).not.toBeInTheDocument();
    expect(screen.getByText("Churn cohort")).toBeInTheDocument();
  });

  it("says the feature is off when the server answers 503 sheets_not_enabled", async () => {
    h.reply = () => new ApiError(503, "Egret Sheets is not enabled", "sheets_not_enabled");
    renderPage();
    expect(await screen.findByText(/not turned on for this workspace/i)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /New workbook/ })).not.toBeInTheDocument();
  });

  it("hides every write control and the Trash switch from a reader (no sheet:write, no sheet:manage)", async () => {
    h.perms = new Set(["sheet:read"]);
    renderPage();
    await screen.findByText("Revenue 2026");
    expect(screen.queryByRole("button", { name: /New workbook/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Trash" })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Actions for Revenue 2026" }));
    expect(screen.queryByRole("menuitem", { name: "Duplicate" })).not.toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Move to Trash" })).not.toBeInTheDocument();
  });
});

describe("Trash toolbar button (sheet:write or sheet:manage)", () => {
  it("an editor without sheet:manage who owns nothing in the Trash gets no Trash button (it would lead to an empty page)", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    renderPage();
    await screen.findByText("Revenue 2026");
    await waitFor(() => expect(h.calls.some((c) => c.path.includes("trash=true"))).toBe(true));
    expect(screen.queryByRole("button", { name: "Trash" })).not.toBeInTheDocument();
  });

  it("an editor who created a trashed workbook sees the Trash button, labelled, even without sheet:manage", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    h.userId = "u-me";
    h.reply = (path, init) =>
      (init?.method ?? "GET") === "GET" && path.includes("trash=true")
        ? { items: [workbook({ id: "w8", name: "Mine", created_by: "u-me", deleted_at: "2026-12-21T10:00:00Z" })] }
        : defaultReply(path, init);
    renderPage();
    await screen.findByText("Revenue 2026");
    const button = await screen.findByRole("button", { name: "Trash" });
    expect(button).toHaveTextContent("Trash");
  });

  it("a sheet:manage holder without sheet:write sees the Trash button", async () => {
    h.perms = new Set(["sheet:read", "sheet:manage"]);
    renderPage();
    await screen.findByText("Revenue 2026");
    expect(screen.getByRole("button", { name: "Trash" })).toBeInTheDocument();
  });

  it("a creator with only sheet:read still reaches the Trash and Move to Trash for their own workbook", async () => {
    h.perms = new Set(["sheet:read"]);
    h.userId = "u-me";
    h.reply = (path, init) =>
      (init?.method ?? "GET") === "GET" && path.includes("/sheets") && !path.includes("/folders/")
        ? { items: path.includes("trash=true")
            ? [workbook({ id: "w8", name: "Mine", created_by: "u-me", deleted_at: "2026-12-21T10:00:00Z" })]
            : [workbook({ created_by: "u-me" })] }
        : defaultReply(path, init);
    renderPage();
    await screen.findByText("Revenue 2026");
    expect(await screen.findByRole("button", { name: "Trash" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Actions for Revenue 2026" }));
    expect(await screen.findByRole("menuitem", { name: "Move to Trash" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Duplicate" })).not.toBeInTheDocument();
  });

  it("a sheet:read user who created none of the listed workbooks gets no Trash button", async () => {
    h.perms = new Set(["sheet:read"]);
    h.userId = "u-stranger";
    renderPage();
    await screen.findByText("Revenue 2026");
    expect(screen.queryByRole("button", { name: "Trash" })).not.toBeInTheDocument();
  });

  it("a ws_editor non-owner sees no Trash and no per-item Move to Trash; the owner sees Move to Trash", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    h.reply = (path, init) =>
      (init?.method ?? "GET") === "GET" && path.includes("/sheets") && !path.includes("/folders/") && !path.includes("trash=true")
        ? { items: [workbook({ created_by: "u-other" })] }
        : defaultReply(path, init);
    h.userId = "u-me";
    const first = renderPage();
    await screen.findByText("Revenue 2026");
    expect(screen.queryByRole("button", { name: "Trash" })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Actions for Revenue 2026" }));
    await screen.findByRole("menuitem", { name: "Open" });
    expect(screen.queryByRole("menuitem", { name: "Move to Trash" })).not.toBeInTheDocument();
    first.unmount();
    h.userId = "u-other";
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Actions for Revenue 2026" }));
    expect(await screen.findByRole("menuitem", { name: "Move to Trash" })).toBeInTheDocument();
  });
});

describe("Owner column", () => {
  const listReply = (items: unknown[]) => (path: string, init?: RequestInit) =>
    (init?.method ?? "GET") === "GET" && path.includes("/sheets") && !path.includes("/folders/") && !path.includes("trash=true")
      ? { items }
      : defaultReply(path, init);

  it("shows You for mine, created_by_name for others, and a dash when the name is null", async () => {
    h.userId = "u-me";
    h.reply = listReply([
      workbook({ id: "a", name: "Mine", created_by: "u-me", created_by_name: "Me Myself" }),
      workbook({ id: "b", name: "Anns", created_by: "u-ann", created_by_name: "Ann Lee" }),
    ]);
    renderPage();
    await screen.findByText("Mine");
    expect(screen.getByRole("columnheader", { name: /Owner/ })).toBeInTheDocument();
    expect(within(screen.getByText("Mine").closest("tr")!).getByText("You")).toBeInTheDocument();
    expect(within(screen.getByText("Anns").closest("tr")!).getByText("Ann Lee")).toBeInTheDocument();
  });

  it("shows an em dash, never the raw id, when created_by_name is null", async () => {
    h.userId = "u-me";
    h.reply = listReply([workbook({ id: "c", name: "Ghost", created_by: "u-gone", created_by_name: null })]);
    renderPage();
    await screen.findByText("Ghost");
    const row = screen.getByText("Ghost").closest("tr")!;
    expect(within(row).getByText("—")).toBeInTheDocument();
    expect(row).not.toHaveTextContent("u-gone");
  });

  it("never requests /members, even a delayed one; with /members at 403 the Owner column shows no UUID and logs no error", async () => {
    h.userId = "u-me";
    h.reply = listReply([
      workbook({ id: "a", name: "Mine", created_by: "u-me", created_by_name: "Me" }),
      workbook({ id: "b", name: "Anns", created_by: "11111111-2222-3333-4444-555555555555", created_by_name: null }),
    ]);
    // apiJson calls the module-internal apiFetch, so the apiFetch mock cannot see it: watch the wire instead.
    const wire = vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response("[]", { status: 403 }));
    const err = vi.spyOn(console, "error").mockImplementation(() => {});
    const { queryClient } = renderPage();
    await screen.findByText("Mine");
    // A request that starts after a delay is not on the wire yet when the rows appear: give timers a 60ms grace
    // window (twice the 30ms the mutation check uses), then let every query it started settle.
    await elapse(60);
    await waitFor(() => expect(queryClient.isFetching()).toBe(0));
    expect(wire.mock.calls.some(([u]) => String(u).includes("/members"))).toBe(false);
    const row = screen.getByText("Anns").closest("tr")!;
    expect(within(row).getByText("—")).toBeInTheDocument();
    expect(row).not.toHaveTextContent("11111111-2222");
    expect(err).not.toHaveBeenCalled();
    wire.mockRestore();
    err.mockRestore();
  });
});

describe("Move to Trash permission (owner or sheet:manage, spec §5 API table)", () => {
  // Revenue 2026 is u-me's own workbook; Churn cohort belongs to someone else.
  beforeEach(() => {
    h.reply = (path, init) =>
      (init?.method ?? "GET") === "GET" && path.includes("/sheets") && !path.includes("/folders/") && !path.includes("trash=true")
        ? { items: [workbook({ created_by: "u-me" }), workbook({ id: "w2", name: "Churn cohort", created_by: "u-other" })] }
        : defaultReply(path, init);
  });
  async function trashItemFor(name: string) {
    await userEvent.click(await screen.findByRole("button", { name: `Actions for ${name}` }));
    await screen.findByRole("menuitem", { name: "Open" });
    const item = screen.queryByRole("menuitem", { name: "Move to Trash" });
    await userEvent.keyboard("{Escape}");
    return item;
  }

  it("an editor without sheet:manage can trash their own workbook but not someone else's", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    renderPage();
    expect(await trashItemFor("Revenue 2026")).not.toBeNull();
    expect(await trashItemFor("Churn cohort")).toBeNull();
    // Duplicate is a sheet:write action and stays on someone else's workbook.
    await userEvent.click(screen.getByRole("button", { name: "Actions for Churn cohort" }));
    expect(await screen.findByRole("menuitem", { name: "Duplicate" })).toBeInTheDocument();
  });

  it("a sheet:manage holder can trash someone else's workbook, and the request goes out", async () => {
    h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Actions for Churn cohort" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Move to Trash" }));
    await userEvent.click(await screen.findByRole("button", { name: "Move to Trash" }));
    await waitFor(() => expect(posts().some((c) => c.path.endsWith("/sheets/w2/trash"))).toBe(true));
  });

  it("a viewer who is neither owner nor manager gets no Move to Trash", async () => {
    h.perms = new Set(["sheet:read"]);
    renderPage();
    expect(await trashItemFor("Churn cohort")).toBeNull();
  });
});

describe("Trash view actions (Restore, Delete permanently: owner or sheet:manage, spec §5 API table)", () => {
  // Mine is u-me's own trashed workbook; Theirs belongs to someone else.
  beforeEach(() => {
    h.reply = (path, init) =>
      (init?.method ?? "GET") === "GET" && path.includes("trash=true")
        ? { items: [
            workbook({ id: "w8", name: "Mine", created_by: "u-me", deleted_at: "2026-12-21T10:00:00Z" }),
            workbook({ id: "w9", name: "Theirs", created_by: "u-other", deleted_at: "2026-12-21T10:00:00Z" }),
          ] }
        : defaultReply(path, init);
  });
  async function openTrash() {
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "Trash" }));
    await screen.findByText("Mine");
  }
  /** The Restore / Delete permanently items on a row's menu; [] when the row has no menu at all. */
  async function trashActionsFor(name: string) {
    const btn = screen.queryByRole("button", { name: `Actions for ${name}` });
    if (!btn) return [];
    await userEvent.click(btn);
    const items = (await screen.findAllByRole("menuitem")).map((i) => i.textContent);
    await userEvent.keyboard("{Escape}");
    return items;
  }

  it("the Trash lists exactly what the server returns, each with both actions: the server already filters it, the page does not filter again", async () => {
    // The server lists only workbooks the caller created or has sheet:manage on; whatever it sends is the caller's to act on.
    h.perms = new Set(["sheet:read", "sheet:write"]);
    h.rawTrash = true;
    await openTrash();
    expect(screen.getAllByRole("row")).toHaveLength(3); // header + Mine + Theirs
    expect(await trashActionsFor("Mine")).toEqual(["Restore", "Delete permanently"]);
    expect(await trashActionsFor("Theirs")).toEqual(["Restore", "Delete permanently"]);
  });

  it("gives an editor no Trash button when it only holds other people's workbooks", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    h.userId = "u-nobody";
    renderPage();
    await screen.findByText("Revenue 2026");
    await waitFor(() => expect(h.calls.some((c) => c.path.includes("trash=true"))).toBe(true));
    expect(screen.queryByRole("button", { name: "Trash" })).not.toBeInTheDocument();
  });

  it("a sheet:manage holder gets both on someone else's trashed workbook, and Restore goes out", async () => {
    h.perms = new Set(["sheet:read", "sheet:manage"]);
    await openTrash();
    expect(screen.getByText("Mine")).toBeInTheDocument();
    expect(await trashActionsFor("Theirs")).toEqual(["Restore", "Delete permanently"]);
    await userEvent.click(screen.getByRole("button", { name: "Actions for Theirs" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Restore" }));
    await waitFor(() => expect(posts().some((c) => c.path.endsWith("/sheets/w9/restore"))).toBe(true));
  });

  it("Delete permanently asks first, and only then sends DELETE", async () => {
    h.perms = new Set(["sheet:read", "sheet:write"]);
    await openTrash();
    await userEvent.click(screen.getByRole("button", { name: "Actions for Mine" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Delete permanently" }));
    const dlg = within(await screen.findByRole("alertdialog"));
    expect(h.calls.some((c) => c.method === "DELETE")).toBe(false);
    await userEvent.type(dlg.getByRole("textbox"), "delete");
    await userEvent.click(dlg.getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(h.calls.some((c) => c.method === "DELETE" && c.path.endsWith("/sheets/w8"))).toBe(true));
  });
});

describe("New workbook (OpenSourceDialog)", () => {
  async function openDialog() {
    renderPage();
    await screen.findByText("Revenue 2026");
    await userEvent.click(screen.getByRole("button", { name: "+ Workbook" }));
    return screen.findByRole("dialog");
  }
  const createBody = () => posts().find((c) => /\/sheets$/.test(c.path))!.body as {
    name: string;
    folder_id?: string | null;
    doc: { schema: number; active_tab: string; tabs: { key: string; name: string; kind: string; source: unknown }[] };
  };

  it("creates from a table source and opens the new workbook", async () => {
    const dlg = within(await openDialog());
    await userEvent.click(dlg.getByRole("tab", { name: "Table" }));
    await pick("Database", "Warehouse");
    await userEvent.type(dlg.getByLabelText("Catalog"), "ice");
    await userEvent.type(dlg.getByLabelText("Schema"), "sales");
    await userEvent.type(dlg.getByLabelText("Table"), "orders");
    expect(dlg.getByLabelText("Workbook name")).toHaveValue("orders");
    await userEvent.click(dlg.getByRole("button", { name: "Create" }));
    expect(await screen.findByText("workbook screen")).toBeInTheDocument();
    const b = createBody();
    expect(b.name).toBe("orders");
    expect(b.doc).toMatchObject({ schema: 1, active_tab: b.doc.tabs[0].key });
    expect(b.doc.tabs[0]).toMatchObject({ kind: "data", name: "orders", source: { type: "table", database_id: "db1", catalog: "ice", schema: "sales", table: "orders" } });
  });

  it("creates from a dataset source", async () => {
    const dlg = within(await openDialog());
    await userEvent.click(dlg.getByRole("tab", { name: "Dataset" }));
    await pick("Dataset", "Orders");
    await userEvent.click(dlg.getByRole("button", { name: "Create" }));
    await screen.findByText("workbook screen");
    expect(createBody().doc.tabs[0].source).toEqual({ type: "dataset", dataset_id: "ds1" });
    expect(createBody().name).toBe("Orders");
  });

  it("creates from a saved query source", async () => {
    const dlg = within(await openDialog());
    await userEvent.click(dlg.getByRole("tab", { name: "Saved query" }));
    await pick("Saved query", "Top customers");
    await userEvent.click(dlg.getByRole("button", { name: "Create" }));
    await screen.findByText("workbook screen");
    expect(createBody().doc.tabs[0].source).toEqual({ type: "saved_query", query_id: "q1" });
  });

  it("creates from SQL, using the name the person typed", async () => {
    const dlg = within(await openDialog());
    await userEvent.click(dlg.getByRole("tab", { name: "SQL" }));
    await pick("Database", "Warehouse");
    await userEvent.type(dlg.getByLabelText("SQL"), "select 1");
    await userEvent.type(dlg.getByLabelText("Workbook name"), "One row");
    await userEvent.click(dlg.getByRole("button", { name: "Create" }));
    await screen.findByText("workbook screen");
    expect(createBody().name).toBe("One row");
    expect(createBody().doc.tabs[0].source).toEqual({ type: "sql", database_id: "db1", sql: "select 1" });
  });

  it("does not create with an incomplete source (negative)", async () => {
    const dlg = within(await openDialog());
    await userEvent.click(dlg.getByRole("tab", { name: "SQL" }));
    expect(dlg.getByRole("button", { name: "Create" })).toBeDisabled();
    await userEvent.type(dlg.getByLabelText("SQL"), "   ");
    expect(dlg.getByRole("button", { name: "Create" })).toBeDisabled();
    expect(posts()).toHaveLength(0);
  });

  it("shows the access message with the Access requests link on 403 source_forbidden, and stays open", async () => {
    h.reply = (path, init) => {
      if (init?.method === "POST") return new ApiError(403, "forbidden", "source_forbidden", { object: "ice.sales.orders" });
      return defaultReply(path, init);
    };
    const dlg = within(await openDialog());
    await userEvent.click(dlg.getByRole("tab", { name: "Dataset" }));
    await pick("Dataset", "Orders");
    await userEvent.click(dlg.getByRole("button", { name: "Create" }));
    const alert = await dlg.findByRole("alert");
    expect(alert).toHaveTextContent("You do not have access to ice.sales.orders.");
    expect(within(alert).getByRole("link", { name: "Access requests" })).toHaveAttribute("href", "/explore/eng/settings/requests");
    expect(screen.queryByText("workbook screen")).not.toBeInTheDocument();
  });

  it("opens prefilled from the catalog page link", async () => {
    renderPage("/explore/eng/sheets?new=table&catalog=ice&schema=sales&table=orders");
    const dlg = within(await screen.findByRole("dialog"));
    expect(dlg.getByRole("tab", { name: "Table", selected: true })).toBeInTheDocument();
    expect(dlg.getByLabelText("Catalog")).toHaveValue("ice");
    expect(dlg.getByLabelText("Schema")).toHaveValue("sales");
    expect(dlg.getByLabelText("Table")).toHaveValue("orders");
  });

  it("creates the workbook inside the folder a File → New workbook link names", async () => {
    renderPage("/explore/eng/sheets?new=1&folder=f1");
    const dlg = within(await screen.findByRole("dialog"));
    await userEvent.click(dlg.getByRole("tab", { name: "Dataset" }));
    await pick("Dataset", "Orders");
    await userEvent.click(dlg.getByRole("button", { name: "Create" }));
    await screen.findByText("workbook screen");
    expect(createBody().folder_id).toBe("f1");
  });

  it("sends no folder when the dialog was not opened from a folder", async () => {
    const dlg = within(await openDialog());
    await userEvent.click(dlg.getByRole("tab", { name: "Dataset" }));
    await pick("Dataset", "Orders");
    await userEvent.click(dlg.getByRole("button", { name: "Create" }));
    await screen.findByText("workbook screen");
    expect(createBody().folder_id).toBeUndefined();
  });
});

describe("Mentions entry (S5 §7.4)", () => {
  const MENTION = { comment: "c1", thread: "t1", workbook: { id: "w1", name: "Sales Q4" }, author: { id: "u-lan", name: "Lan" }, at: "2026-12-25T09:00:00Z", read: false };

  it("shows the unread count, and opening a mention marks it read and goes to its thread", async () => {
    h.reply = (path, init) => {
      if (path.includes("/sheets/mentions/read")) return undefined;
      if (path.includes("/sheets/mentions")) return { mentions: [MENTION], next: null, unread_count: 1 };
      return defaultReply(path, init);
    };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Mentions, 1 unread" }));
    await userEvent.click(await screen.findByRole("link", { name: /Lan mentioned you in Sales Q4/ }));
    expect(await screen.findByText("workbook screen")).toBeInTheDocument();
    expect(posts()).toEqual([{ method: "POST", path: expect.stringContaining("/sheets/mentions/read"), body: { comments: ["c1"] } }]);
  });

  it("shows no Mentions entry when the server has none (501)", async () => {
    h.reply = (path, init) => (path.includes("/sheets/mentions") ? new ApiError(501, "x", "not_implemented") : defaultReply(path, init));
    renderPage();
    await screen.findByText("Churn cohort");
    await waitFor(() => expect(h.calls.some((c) => c.path.includes("/sheets/mentions"))).toBe(true));
    expect(screen.queryByRole("button", { name: /Mentions/ })).toBeNull();
  });
});
