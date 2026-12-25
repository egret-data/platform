import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Routes, Route } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

// ── Mock factories ────────────────────────────────────────────────────────────

const roleCatalogMock = vi.fn();
const sharesMock = vi.fn();
const membersMock = vi.fn();
const rolesMock = vi.fn();
const authMock = vi.fn();

vi.mock("@/api/workspaceAccess", () => ({
  useWorkspaceRoleCatalog: (...args: unknown[]) => roleCatalogMock(...args),
  useWorkspaceShares: (...args: unknown[]) => sharesMock(...args),
}));

vi.mock("@/api/members", () => ({
  membersKey: (ws: string) => ["ws", ws, "members"],
  useWorkspaceMembers: (...args: unknown[]) => membersMock(...args),
  useWorkspaceRoles: () => rolesMock(),
  useAddMember: () => ({ mutate: vi.fn(), mutateAsync: vi.fn(), isPending: false }),
  useRemoveMember: () => ({ mutate: vi.fn(), mutateAsync: vi.fn(), isPending: false }),
  useWorkspaceInvites: () => ({ data: [], isLoading: false, error: null }),
  useDeleteInvite: () => ({ mutate: vi.fn(), isPending: false }),
}));

vi.mock("@/api/hooks", async () => ({
  ...(await vi.importActual<typeof import("@/api/hooks")>("@/api/hooks")),
  useAuthConfig: () => ({ data: { oidc_enabled: false } }),
}));

vi.mock("@/api/policies", () => ({
  listPrincipals: vi.fn(() => Promise.resolve([])),
}));

vi.mock("@/auth/useAuth", () => ({
  useAuth: () => authMock(),
}));

vi.mock("@/components/sharing/ShareDialog", () => ({
  ShareDialog: () => null,
}));

const requestsMock = vi.fn();

vi.mock("@/api/accessRequests", () => ({
  useWorkspaceRequests: (...args: unknown[]) => requestsMock(...args),
  useApproveRequest: () => ({ mutate: vi.fn(), isPending: false }),
  useDenyRequest: () => ({ mutate: vi.fn(), isPending: false }),
}));

import WorkspaceSettings, { SettingsIndex } from "@/routes/explore/settings/WorkspaceSettings";
import Members from "@/routes/explore/settings/Members";
import RolesPermissions from "@/routes/explore/settings/RolesPermissions";
import SharedObjects from "@/routes/explore/settings/SharedObjects";
import AccessRequests from "@/routes/explore/settings/AccessRequests";

describe("WorkspaceSettings section strip (KI-397)", () => {
  it("wraps the narrow section strip so no section is clipped", () => {
    renderAt("/explore/demo/settings/general");
    const strip = screen
      .getAllByRole("navigation", { name: "Workspace settings sections" })
      .find((n) => n.className.includes("lg:hidden"))!;
    expect(strip.className).toMatch(/\bflex-wrap\b/);
  });
});

// ── Render helper ─────────────────────────────────────────────────────────────

function renderAt(path: string) {
  const qc = new QueryClient();
  return render(
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[path]}>
          <Routes>
            <Route path="/explore/:workspace/settings" element={<WorkspaceSettings />}>
              <Route index element={<SettingsIndex />} />
              <Route path="general" element={<p>General pane</p>} />
              <Route path="members" element={<Members />} />
              <Route path="roles" element={<RolesPermissions />} />
              <Route path="shares" element={<SharedObjects />} />
              <Route path="requests" element={<AccessRequests />} />
              <Route path="pools" element={<p>Pools pane</p>} />
              <Route path="pipelines/legacy-workflows/*" element={<p>Legacy workflows pane</p>} />
            </Route>
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

// ── Setup ─────────────────────────────────────────────────────────────────────

/** `/me/workspaces` as the server sends it; `permissions` omitted = an older server. */
function serveWorkspaces(permissions?: string[], features: string[] = []) {
  vi.spyOn(globalThis, "fetch").mockImplementation(() =>
    Promise.resolve(
      new Response(
        JSON.stringify([
          { id: "1", slug: "demo", name: "Demo", features, ...(permissions ? { permissions } : {}) },
        ]),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    ),
  );
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

beforeEach(() => {
  serveWorkspaces();
  roleCatalogMock.mockReset();
  sharesMock.mockReset();
  membersMock.mockReset();
  rolesMock.mockReset();
  authMock.mockReset();
  requestsMock.mockReset();

  roleCatalogMock.mockReturnValue({ data: [], isLoading: false, isError: false, error: null });
  sharesMock.mockReturnValue({ data: [], isLoading: false, isError: false, error: null });
  requestsMock.mockReturnValue({ data: [], isLoading: false, isError: false, error: null });
  membersMock.mockReturnValue({ data: [], isLoading: false, isError: false, error: null });
  rolesMock.mockReturnValue({ data: [], isLoading: false, isError: false });
  authMock.mockReturnValue({
    me: { user_id: "me-id", email: "me@egret.local", platform_roles: [], permissions: [] },
    isLoading: false,
  });
});

// ── Tests ─────────────────────────────────────────────────────────────────────

// The shell renders two navs — a grouped vertical one for desktop and a
// horizontal strip for mobile — and CSS (absent in jsdom) shows only one at a
// time. So each section link appears twice here; query with getAllByRole and
// assert across every copy.
const links = (name: string) => screen.getAllByRole("link", { name });
const isActive = (el: Element) => el.getAttribute("aria-current") === "page";

describe("WorkspaceSettings section navigation", () => {
  it("renders every section link", () => {
    renderAt("/explore/demo/settings/members");

    for (const name of ["Members", "Roles & permissions", "Shared objects", "Access requests"]) {
      expect(links(name).length).toBeGreaterThan(0);
    }
  });

  it("marks Roles & permissions active at /roles, and Members not active", () => {
    renderAt("/explore/demo/settings/roles");

    expect(links("Roles & permissions").every(isActive)).toBe(true);
    expect(links("Members").some(isActive)).toBe(false);

    // Not color-only: the active section is distinguished by more than color
    // (weight/background/border), so its class differs structurally from idle.
    expect(links("Roles & permissions")[0].className).not.toEqual(links("Members")[0].className);

    // The Roles & permissions page itself renders.
    expect(screen.getByText(/what each workspace role can do/i)).toBeInTheDocument();
  });

  it("redirects the settings index to members", async () => {
    renderAt("/explore/demo/settings");

    await waitFor(() => expect(links("Members").some(isActive)).toBe(true), { timeout: 5000 });
  });

  it("marks Shared objects active at /shares", () => {
    renderAt("/explore/demo/settings/shares");

    expect(links("Shared objects").every(isActive)).toBe(true);
    expect(screen.getByText(/everything shared inside/i)).toBeInTheDocument();
  });
});

describe("WorkspaceSettings Pipelines group", () => {
  it("puts Concurrency pools and Legacy workflows under Pipelines with their addresses", async () => {
    serveWorkspaces(["dbt:read", "workflow:manage"]);
    renderAt("/explore/demo/settings/pools");

    expect(await screen.findByText("Pipelines")).toBeInTheDocument();
    expect(screen.getByText("Pools pane")).toBeInTheDocument();
    expect(links("Concurrency pools").length).toBeGreaterThan(0);
    expect(links("Legacy workflows").length).toBeGreaterThan(0);
    expect(
      links("Concurrency pools").every(
        (el) => el.getAttribute("href") === "/explore/demo/settings/pools",
      ),
    ).toBe(true);
    expect(
      links("Legacy workflows").every(
        (el) => el.getAttribute("href") === "/explore/demo/settings/pipelines/legacy-workflows",
      ),
    ).toBe(true);
    expect(links("Concurrency pools").every(isActive)).toBe(true);
    expect(links("Legacy workflows").some(isActive)).toBe(false);
  });

  it("marks Legacy workflows active on its own address and its subpaths", async () => {
    serveWorkspaces(["dbt:read", "workflow:manage"]);
    renderAt("/explore/demo/settings/pipelines/legacy-workflows/flows");

    expect(await screen.findByText("Legacy workflows pane")).toBeInTheDocument();
    expect(links("Legacy workflows").every(isActive)).toBe(true);
    expect(links("Concurrency pools").some(isActive)).toBe(false);
  });

  it("leaves out the Pipelines group when neither dbt:read nor workflow:manage is held", async () => {
    serveWorkspaces([]);
    renderAt("/explore/demo/settings/general");

    expect(await screen.findByText("General pane")).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.queryByText("Pipelines")).not.toBeInTheDocument();
      expect(screen.queryByRole("link", { name: "Concurrency pools" })).not.toBeInTheDocument();
      expect(screen.queryByRole("link", { name: "Legacy workflows" })).not.toBeInTheDocument();
    });
  });
});

// KI-005: one Collapse on the page, the app sidebar's.
describe("WorkspaceSettings has no Collapse of its own", () => {
  it("renders no collapse control for the settings nav", async () => {
    renderAt("/explore/demo/settings/members");
    await screen.findAllByRole("link", { name: "Members" });
    expect(screen.queryByRole("button", { name: /collapse/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /expand/i })).not.toBeInTheDocument();
  });
});

// KI-231: a section the reader cannot open is left out, on the server's word.
describe("WorkspaceSettings sections follow the reader's permissions", () => {
  const ADMIN_ONLY = ["Members", "Roles & permissions", "Access requests", "Shared objects", "Connections", "Notifications"];

  it("a member without workspace:manage_members sees General only, and lands on it", async () => {
    serveWorkspaces([]);
    renderAt("/explore/demo/settings");
    expect(await screen.findByText("General pane")).toBeInTheDocument();
    for (const name of ADMIN_ONLY) expect(screen.queryByRole("link", { name })).not.toBeInTheDocument();
    expect(links("General").length).toBeGreaterThan(0);
  });

  it("an admin sees every section and lands on Members", async () => {
    serveWorkspaces(["workspace:manage_members"]);
    renderAt("/explore/demo/settings");
    await waitFor(() => expect(links("Members").some(isActive)).toBe(true), { timeout: 5000 });
    for (const name of [...ADMIN_ONLY, "General"]) expect(links(name).length).toBeGreaterThan(0);
  });

  it("lists Egret Sheets only while the Sheets module is on, even when sheet:manage is held", async () => {
    serveWorkspaces(["sheet:manage"], ["sheets"]);
    renderAt("/explore/demo/settings/general");
    await waitFor(() => expect(links("Egret Sheets").length).toBeGreaterThan(0));
    cleanup();
    vi.restoreAllMocks();
    serveWorkspaces(["sheet:manage"], []);
    renderAt("/explore/demo/settings/general");
    await waitFor(() => expect(links("General").length).toBeGreaterThan(0));
    await waitFor(() => expect(screen.queryByRole("link", { name: "Egret Sheets" })).not.toBeInTheDocument());
  });

  it("keeps Egret Sheets out of the nav while /me/workspaces is loading, so it cannot flash in and vanish", () => {
    vi.restoreAllMocks();
    vi.spyOn(globalThis, "fetch").mockImplementation(() => new Promise<Response>(() => {}));
    renderAt("/explore/demo/settings/general");
    expect(links("General").length).toBeGreaterThan(0);
    expect(screen.queryAllByRole("link", { name: "Egret Sheets" })).toHaveLength(0);
  });

  it("a section opened by URL that the server refuses shows the shared refusal", async () => {
    serveWorkspaces([]);
    membersMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      error: Object.assign(new Error("forbidden"), { status: 403 }),
    });
    renderAt("/explore/demo/settings/members");
    expect(
      await screen.findByRole("heading", { level: 2, name: "You don't have access to this section." }),
    ).toBeInTheDocument();
    expect(screen.getByText("Only a workspace admin can manage members.")).toBeInTheDocument();
    expect(screen.getByText("403 — Forbidden")).toBeInTheDocument();
  });
});

describe("WorkspaceSettings → Pipelines group", () => {
  it("lists Concurrency pools and Legacy workflows under a Pipelines heading, and no Advanced or Workflow engine", async () => {
    serveWorkspaces(["workspace:manage_members", "dbt:read", "workflow:manage"]);
    renderAt("/explore/demo/settings/general");
    await waitFor(() => expect(links("Legacy workflows").length).toBeGreaterThan(0));
    expect(links("Legacy workflows")[0]).toHaveAttribute("href", "/explore/demo/settings/pipelines/legacy-workflows");
    expect(links("Concurrency pools")[0]).toHaveAttribute("href", "/explore/demo/settings/pools");
    expect(screen.getAllByText("Pipelines").length).toBeGreaterThan(0);
    expect(screen.queryByText("Advanced")).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Workflow engine" })).not.toBeInTheDocument();
  });

  it("leaves Legacy workflows out without workflow:manage, but keeps the pools", async () => {
    serveWorkspaces(["dbt:read"]);
    renderAt("/explore/demo/settings/general");
    await waitFor(() => expect(links("Concurrency pools").length).toBeGreaterThan(0));
    await waitFor(() => expect(screen.queryByRole("link", { name: "Legacy workflows" })).not.toBeInTheDocument());
  });

  it("keeps Legacy workflows active on its sub-pages", async () => {
    serveWorkspaces(["workflow:manage"]);
    renderAt("/explore/demo/settings/pipelines/legacy-workflows/executions/abc");
    await waitFor(() => expect(links("Legacy workflows").some(isActive)).toBe(true));
  });
});
