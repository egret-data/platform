import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ObjectGrantBody, ObjectGrantDto } from "@/api/generated/model";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { FakeSheetsServer, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { TooltipProvider } from "@/components/ui/tooltip";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>(), toastError: vi.fn(), toastSuccess: vi.fn() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));
vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: h.toastError, success: h.toastSuccess }) }));

const GRANTS = `/api/ws/${WS}/objects/sheet/${WORKBOOK}/grants`;
const FOLDER_GRANTS = `/api/ws/${WS}/objects/folder/f1/grants`;
type Refusal = { status: number; error: string };

let server: FakeSheetsServer;
let grants: ObjectGrantDto[];
let folderGrants: ObjectGrantDto[];
let calls: { method: string; path: string; body?: ObjectGrantBody }[];
let listRefusal: Refusal | null;
let folderRefusal: Refusal | null;
let putRefusal: Refusal | null;

const grant = (id: string, name: string, role: string, type = "user"): ObjectGrantDto => ({
  id, principal_type: type, principal_id: `00000000-0000-0000-0000-0000000000${id}`, principal_name: name, role, effect: "allow", expires_at: null,
});

/** The share routes in front of the in-memory sheets server; everything else goes to it. */
function installFetch() {
  server.installFetch(vi.stubGlobal);
  const sheets = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const path = String(input).split("?")[0]!;
    if (!path.includes("/objects/")) return sheets(input, init);
    const method = (init?.method ?? "GET").toUpperCase();
    const body = typeof init?.body === "string" ? (JSON.parse(init.body) as ObjectGrantBody) : undefined;
    calls.push({ method, path, body });
    const reply = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { "content-type": "application/json" } });
    const refusal = method !== "GET" ? putRefusal : path === FOLDER_GRANTS ? folderRefusal : listRefusal;
    if (refusal !== null) return reply({ error: refusal.error }, refusal.status);
    if (path === FOLDER_GRANTS) return reply(folderGrants);
    if (path !== GRANTS) return reply({ error: "no such object" }, 404);
    if (method === "PUT") {
      const added = grant("09", body!.principal_id, body!.role, body!.principal_type);
      grants = [...grants, added];
      return reply({ ...added, principal_name: null });
    }
    return reply(grants);
  });
}

function renderScreen(userId = "u1", client = new QueryClient({ defaultOptions: { queries: { retry: false } } })) {
  installFetch();
  return render(
    <AuthContext.Provider value={{ me: { user_id: userId, email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
      <QueryClientProvider client={client}>
        <ThemeProvider defaultTheme="light">
          <TooltipProvider>
            <MemoryRouter initialEntries={[`/explore/${WS}/sheets/${WORKBOOK}`]}>
              <Routes>
                <Route path="/explore/:workspace/sheets/:id" element={<SheetView />} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </ThemeProvider>
      </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

const listCalls = () => calls.filter((c) => c.method === "GET" && c.path === GRANTS).length;
const puts = () => calls.filter((c) => c.method === "PUT");

async function openShare(u: ReturnType<typeof userEvent.setup>) {
  await u.click(await screen.findByRole("button", { name: "Share" }));
  return screen.findByRole("dialog", { name: /^Share / });
}

beforeEach(() => {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  h.toastError.mockReset();
  h.toastSuccess.mockReset();
  server = new FakeSheetsServer();
  grants = [grant("01", "bob@example.com", "ws_viewer"), grant("02", "analysts", "ws_editor", "group")];
  folderGrants = [];
  calls = [];
  listRefusal = null;
  folderRefusal = null;
  putRefusal = null;
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("workbook screen: Share", () => {
  it("shows Share to a sheet:manage holder, and reads no grants until it is opened", async () => {
    renderScreen("someone-else");
    expect(await screen.findByRole("button", { name: "Share" })).toBeEnabled();
    expect(calls).toEqual([]);
  });

  // The share routes ask for sheet:manage alone: unlike Trash, creating the workbook (u1 did) is not enough.
  it.each([
    ["an editor who created the workbook", ["sheet:read", "sheet:write", "sheet:export"]],
    ["a viewer", ["sheet:read"]],
  ])("has no Share for %s", async (_who, perms) => {
    h.perms = new Set(perms);
    renderScreen("u1");
    await screen.findByRole("textbox", { name: "Workbook name" });
    expect(screen.queryByRole("button", { name: "Share" })).toBeNull();
    expect(calls).toEqual([]);
  });

  it("lists who has access to this workbook, and calls it a workbook", async () => {
    const u = userEvent.setup();
    renderScreen();
    const dialog = await openShare(u);
    expect(dialog).toHaveAccessibleName(`Share "${server.workbook.name}"`);
    expect(dialog).toHaveTextContent("access to this workbook");
    expect(await within(dialog).findByRole("combobox", { name: "Role for bob@example.com" })).toHaveTextContent("Viewer");
    expect(within(dialog).getByRole("combobox", { name: "Role for analysts" })).toHaveTextContent("Editor");
    expect(calls).toEqual([{ method: "GET", path: GRANTS, body: undefined }]);
  });

  it("shows what the workbook's folder already shares, read-only", async () => {
    server.workbook.folder_id = "f1";
    folderGrants = [grant("03", "finance", "ws_viewer", "group")];
    const u = userEvent.setup();
    renderScreen();
    const inherited = await within(await openShare(u)).findByRole("region", { name: "Inherited access" });
    expect(await within(inherited).findByText("finance")).toBeInTheDocument();
    expect(within(inherited).queryByRole("button")).toBeNull();
  });

  it.each([
    [403, "forbidden", /permission/],
    [503, "The metadata store is not available.", /The metadata store is not available\./],
  ])("says so once when the folder's shares answer %i, never that the folder shares nothing", async (status, error, said) => {
    server.workbook.folder_id = "f1";
    folderRefusal = { status, error };
    const u = userEvent.setup();
    renderScreen("u1", new QueryClient());
    const dialog = await openShare(u);
    const inherited = await within(dialog).findByRole("region", { name: "Inherited access" });
    const alert = await within(inherited).findByRole("alert");
    expect(alert).toHaveTextContent(/^Couldn't load the folder's access\./);
    expect(alert).toHaveTextContent(said);
    expect(inherited).not.toHaveTextContent("No access inherited from the folder.");
    // The workbook's own shares are still there to manage.
    expect(within(dialog).getByRole("combobox", { name: "Role for bob@example.com" })).toBeEnabled();
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(calls.filter((c) => c.path === FOLDER_GRANTS)).toHaveLength(1);
    expect(h.toastError).not.toHaveBeenCalled();
  });

  it("names the workbook as it is on screen after a rename that is not saved yet", async () => {
    const u = userEvent.setup();
    renderScreen();
    const name = await screen.findByRole("textbox", { name: "Workbook name" });
    const old = server.workbook.name;
    server.delay = (method) => (method === "PUT" ? new Promise<void>(() => {}) : null);
    // In one step: typed key by key on a slow machine, the autosave runs in between.
    fireEvent.change(name, { target: { value: "Q4 revenue" } });
    expect(await openShare(u)).toHaveAccessibleName('Share "Q4 revenue"');
    expect(server.workbook.name).toBe(old);
  });

  it("adds a person as Editor with one PUT, then reads the list again", async () => {
    const u = userEvent.setup();
    renderScreen();
    const dialog = await openShare(u);
    await u.type(await within(dialog).findByRole("textbox", { name: "User email" }), "carol@example.com");
    await u.click(within(dialog).getByRole("combobox", { name: "Role" }));
    await u.click(await screen.findByRole("option", { name: "Editor" }));
    await u.click(within(dialog).getByRole("button", { name: "Add" }));

    expect(await within(dialog).findByRole("combobox", { name: "Role for carol@example.com" })).toHaveTextContent("Editor");
    expect(puts()).toEqual([
      { method: "PUT", path: GRANTS, body: { principal_type: "user", principal_id: "carol@example.com", role: "ws_editor", effect: "allow" } },
    ]);
    expect(listCalls()).toBe(2);
    expect(h.toastSuccess).toHaveBeenCalledTimes(1);
  });

  it("answers a 403 on the list with a sentence and no controls", async () => {
    listRefusal = { status: 403, error: "forbidden" };
    const u = userEvent.setup();
    renderScreen();
    const dialog = await openShare(u);
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("You don't have permission to manage sharing for this workbook.");
    expect(within(dialog).queryByRole("button", { name: "Add" })).toBeNull();
    expect(within(dialog).queryByRole("textbox")).toBeNull();
  });

  it.each([
    [404, "not found: sheet"],
    [503, "The metadata store is not available."],
  ])("says so once when the list answers %i, without asking again or toasting", async (status, error) => {
    listRefusal = { status, error };
    const u = userEvent.setup();
    // A client with TanStack's own defaults retries: only the dialog's `retry: false` stops it here.
    renderScreen("u1", new QueryClient());
    const dialog = await openShare(u);
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(`Couldn't load sharing settings. ${error}`);
    expect(within(dialog).queryByRole("button", { name: "Add" })).toBeNull();
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(listCalls()).toBe(1);
    expect(h.toastError).not.toHaveBeenCalled();
  });

  it.each([
    [403, "forbidden", /permission/],
    [404, "not found: user: nobody@example.com", /nobody@example\.com/],
    [503, "The metadata store is not available.", /metadata store/],
  ])("a refused add (%i) toasts once and leaves the list as it was", async (status, error, said) => {
    putRefusal = { status, error };
    const u = userEvent.setup();
    renderScreen();
    const dialog = await openShare(u);
    await u.type(await within(dialog).findByRole("textbox", { name: "User email" }), "nobody@example.com");
    await u.click(within(dialog).getByRole("button", { name: "Add" }));
    await waitFor(() => expect(h.toastError).toHaveBeenCalled());
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(h.toastError).toHaveBeenCalledTimes(1);
    expect(h.toastError.mock.calls[0]![0]).toMatch(said);
    expect(puts()).toHaveLength(1);
    expect(h.toastSuccess).not.toHaveBeenCalled();
    expect(within(dialog).getByRole("combobox", { name: "Role for bob@example.com" })).toBeInTheDocument();
  });

  it("gives focus back to Share when the dialog closes", async () => {
    const u = userEvent.setup();
    renderScreen();
    await openShare(u);
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.getByRole("button", { name: "Share" })).toHaveFocus();
  });
});
