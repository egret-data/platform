import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ApiError } from "@/api/client";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { Credential, ServiceAccountDetailDto, ServiceAccountDto } from "@/api/serviceAccounts";
import type { Me, WorkspaceSummary } from "@/api/hooks";
import { TooltipProvider } from "@/components/ui/tooltip";
import { CredentialsPanel } from "@/routes/governance/service-accounts/CredentialsPanel";
import { MembershipSection } from "@/routes/governance/service-accounts/MembershipSection";
import ServiceAccountsRoutes from "@/routes/governance/service-accounts/ServiceAccountsRoutes";
import { AsUser, READER_ME, WRITER_ME, meWith } from "@/test/asUser";

const api = vi.hoisted(() => ({
  listServiceAccounts: vi.fn(),
  listCredentials: vi.fn(),
  createCredential: vi.fn(),
  rotateCredential: vi.fn(),
}));
const access = vi.hoisted(() => ({ listGroups: vi.fn(), listRoles: vi.fn() }));
const cp = vi.hoisted(() => ({ listWarehouses: vi.fn(), listRoles: vi.fn() }));
const hooks = vi.hoisted(() => ({ useMyWorkspaces: vi.fn() }));

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), warning: vi.fn() } }));
vi.mock("@/api/hooks", async (importActual) => ({
  ...(await importActual<typeof import("@/api/hooks")>()),
  useMyWorkspaces: hooks.useMyWorkspaces,
}));
vi.mock("@/api/serviceAccounts", async (importActual) => ({
  ...(await importActual<typeof import("@/api/serviceAccounts")>()),
  ...api,
}));
vi.mock("@/api/access", async (importActual) => ({
  ...(await importActual<typeof import("@/api/access")>()),
  ...access,
}));
vi.mock("@/api/controlPlane", async (importActual) => ({
  ...(await importActual<typeof import("@/api/controlPlane")>()),
  ...cp,
}));
vi.mock("@/api/generated/admin-workspaces/admin-workspaces", async (importActual) => ({
  ...(await importActual<typeof import("@/api/generated/admin-workspaces/admin-workspaces")>()),
  useAdminWorkspacesListWs: () => ({ data: { status: 200, data: [] } }),
}));

/**
 * N-1 for service accounts: the write controls follow the keys the routes check
 * (`user:create|update|delete`, `group:manage_members`, `user:assign_role`, and for a credential
 * `service_account:manage` or `catalog_registry:create`). A read-only principal sees the page
 * but no enabled write action.
 *
 * `service_account:manage` is workspace-scoped (rbac.rs), and `/auth/me` carries platform-scope
 * grants only, so `me.permissions` can never say whether a workspace admin holds it. On a
 * workspace-scoped account the Data API mint controls (Create credential, Rotate on a data-api
 * credential) follow `service_account:manage` for that account's workspace from `/me/workspaces`.
 * `platform_admin` sees them everywhere. `catalog_registry:create` and `user:*` are platform-scoped
 * and still gate on `me.permissions`. A refused call still becomes an inline message.
 */
const ACCOUNT: ServiceAccountDetailDto = {
  user_id: "sa-1",
  scope: "platform",
  workspace_id: null,
  name: "ci-bot",
  description: "",
  created_at: "2026-03-04T00:00:00Z",
  status: "active",
  groups: ["etl"],
  roles: ["viewer"],
};
const WS_ACCOUNT: ServiceAccountDetailDto = { ...ACCOUNT, scope: "workspace", workspace_id: "ws-1" };
const ROW: ServiceAccountDto = {
  user_id: "sa-1",
  scope: "platform",
  workspace_id: null,
  name: "ci-bot",
  description: "",
  created_at: "2026-03-04T00:00:00Z",
  status: "active",
};
const CRED: Credential = {
  id: "c-1",
  service_account_id: "sa-1",
  audience: "data-api",
  name: "api key",
  client_id: "client-1",
  status: "active",
  created_at: "2026-03-05T00:00:00Z",
};

function mount(ui: React.ReactNode, me: Me, path = "/") {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <AsUser me={me}>
          <MemoryRouter initialEntries={[path]}>{ui}</MemoryRouter>
        </AsUser>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  vi.resetAllMocks();
  api.listServiceAccounts.mockResolvedValue([ROW]);
  api.listCredentials.mockResolvedValue([CRED]);
  access.listGroups.mockResolvedValue([
    { id: "g1", name: "etl", source: "local", memberCount: 0, roles: [] },
    { id: "g2", name: "ops", source: "local", memberCount: 0, roles: [] },
  ]);
  access.listRoles.mockResolvedValue([
    { id: "r1", name: "viewer", scope: "platform", description: "", permissionCount: 0, assigneeCount: 0, inheritedPermissions: [] },
  ]);
  cp.listWarehouses.mockResolvedValue([]);
  cp.listRoles.mockResolvedValue([]);
  hooks.useMyWorkspaces.mockReturnValue({ data: undefined });
});

function workspacePermissions(permissions: string[] | undefined): WorkspaceSummary[] {
  return [{ id: "ws-1", slug: "ws", name: "Workspace", features: [], ...(permissions ? { permissions } : {}) }];
}

describe("Service accounts index", () => {
  const index = (me: Me) =>
    mount(
      <Routes>
        <Route path="/governance/service-accounts/*" element={<ServiceAccountsRoutes />} />
      </Routes>,
      me,
      "/governance/service-accounts",
    );

  it("shows a read-only principal the list and no Create, Disable or Delete", async () => {
    index(READER_ME);
    await screen.findByText("ci-bot");
    expect(screen.queryByRole("button", { name: /Create service account/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Disable ci-bot" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Delete ci-bot" })).not.toBeInTheDocument();
  });

  it("gives a writer enabled Create, Disable and Delete", async () => {
    index(WRITER_ME);
    expect(await screen.findByRole("button", { name: "Disable ci-bot" })).toBeEnabled();
    expect(screen.getByRole("button", { name: /Create service account/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Delete ci-bot" })).toBeEnabled();
  });

  it("shows a data_steward (a platform role that is not platform_admin) the list and no write control", async () => {
    index(meWith(["user:read", "workspace:read", "policy:read", "tag:read"], ["data_steward"]));
    await screen.findByText("ci-bot");
    expect(screen.queryByRole("button", { name: /Create service account/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Disable ci-bot" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Delete ci-bot" })).not.toBeInTheDocument();
  });

  it("gates Disable on user:update and Delete on user:delete separately", async () => {
    index(meWith(["user:read", "user:update"]));
    expect(await screen.findByRole("button", { name: "Disable ci-bot" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Delete ci-bot" })).not.toBeInTheDocument();
  });
});

describe("Credentials panel", () => {
  const CATALOG_CRED: Credential = {
    ...CRED,
    id: "c-2",
    audience: "catalog",
    name: "lake key",
    catalog: { warehouse_id: "w1", catalog_role_id: "r1", consumer_type: "spark" },
  } as Credential;

  it("shows a read-only principal the credential but no Expiry or Revoke", async () => {
    mount(<CredentialsPanel account={ACCOUNT} />, READER_ME);
    await screen.findByText("api key");
    expect(screen.queryByRole("button", { name: "Rotate api key" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Set expiry for api key" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Revoke api key" })).not.toBeInTheDocument();
  });

  it("gives a writer all four, enabled", async () => {
    mount(<CredentialsPanel account={ACCOUNT} />, WRITER_ME);
    expect(await screen.findByRole("button", { name: "Rotate api key" })).toBeEnabled();
    expect(screen.getByRole("button", { name: /Create credential/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Set expiry for api key" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Revoke api key" })).toBeEnabled();
  });

  it("keeps Create and Rotate for a workspace admin who holds service_account:manage there", async () => {
    hooks.useMyWorkspaces.mockReturnValue({ data: workspacePermissions(["service_account:manage", "service_account:read"]) });
    mount(<CredentialsPanel account={WS_ACCOUNT} />, meWith(["user:read", "user:update"]));
    expect(await screen.findByRole("button", { name: "Rotate api key" })).toBeEnabled();
    expect(screen.getByRole("button", { name: /Create credential/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Revoke api key" })).toBeEnabled();
  });

  it("hides Create and Rotate on a workspace account for a principal who lacks service_account:manage there", async () => {
    hooks.useMyWorkspaces.mockReturnValue({ data: workspacePermissions(["service_account:read"]) });
    mount(<CredentialsPanel account={WS_ACCOUNT} />, meWith(["user:read", "user:update"]));
    await screen.findByText("api key");
    expect(screen.queryByRole("button", { name: /Create credential/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Rotate api key" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Revoke api key" })).toBeEnabled();
  });

  it("shows Create and Rotate on a workspace account when service_account:manage is held in its own workspace only", async () => {
    hooks.useMyWorkspaces.mockReturnValue({
      data: [
        ...workspacePermissions(["service_account:manage", "service_account:read"]),
        { id: "ws-2", slug: "ws2", name: "Other", features: [], permissions: ["service_account:read"] },
      ],
    });
    mount(<CredentialsPanel account={WS_ACCOUNT} />, meWith(["user:read", "user:update"]));
    expect(await screen.findByRole("button", { name: "Rotate api key" })).toBeEnabled();
    expect(screen.getByRole("button", { name: /Create credential/i })).toBeEnabled();
  });

  it("hides Create and Rotate on a workspace account when service_account:manage is only held in another workspace", async () => {
    hooks.useMyWorkspaces.mockReturnValue({
      data: [
        ...workspacePermissions(["service_account:manage", "service_account:read"]),
        { id: "ws-2", slug: "ws2", name: "Other", features: [], permissions: ["service_account:read"] },
      ],
    });
    mount(<CredentialsPanel account={{ ...WS_ACCOUNT, workspace_id: "ws-2" }} />, meWith(["user:read", "user:update"]));
    await screen.findByText("api key");
    expect(screen.queryByRole("button", { name: /Create credential/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Rotate api key" })).not.toBeInTheDocument();
  });

  it("hides Create and Rotate when the account's workspace is missing from /me/workspaces", async () => {
    hooks.useMyWorkspaces.mockReturnValue({
      data: [{ id: "ws-2", slug: "ws2", name: "Other", features: [], permissions: ["service_account:manage"] }],
    });
    mount(<CredentialsPanel account={WS_ACCOUNT} />, meWith(["user:read", "user:update"]));
    await screen.findByText("api key");
    expect(screen.queryByRole("button", { name: /Create credential/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Rotate api key" })).not.toBeInTheDocument();
  });

  it("fails closed while /me/workspaces is loading", async () => {
    hooks.useMyWorkspaces.mockReturnValue({ data: undefined });
    mount(<CredentialsPanel account={WS_ACCOUNT} />, meWith(["user:read", "user:update"]));
    await screen.findByText("api key");
    expect(screen.queryByRole("button", { name: /Create credential/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Rotate api key" })).not.toBeInTheDocument();
  });

  it("fails closed for a server that does not send workspace permissions", async () => {
    hooks.useMyWorkspaces.mockReturnValue({ data: workspacePermissions(undefined) });
    mount(<CredentialsPanel account={WS_ACCOUNT} />, meWith(["user:read", "user:update"]));
    await screen.findByText("api key");
    expect(screen.queryByRole("button", { name: /Create credential/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Rotate api key" })).not.toBeInTheDocument();
  });

  it("shows Create and Rotate to platform_admin even when workspace permissions omit service_account:manage", async () => {
    hooks.useMyWorkspaces.mockReturnValue({ data: workspacePermissions([]) });
    mount(<CredentialsPanel account={WS_ACCOUNT} />, meWith([], ["platform_admin"]));
    expect(await screen.findByRole("button", { name: "Rotate api key" })).toBeEnabled();
    expect(screen.getByRole("button", { name: /Create credential/i })).toBeEnabled();
  });

  it("hides Create on a platform-scoped account without catalog_registry:create (its only audience is catalog)", async () => {
    mount(<CredentialsPanel account={ACCOUNT} />, meWith(["user:update"]));
    await screen.findByText("api key");
    expect(screen.queryByRole("button", { name: /Create credential/i })).not.toBeInTheDocument();
  });

  it("hides Rotate on a catalog credential without catalog_registry:create, shows it with the key", async () => {
    api.listCredentials.mockResolvedValue([CATALOG_CRED]);
    const { unmount } = mount(<CredentialsPanel account={ACCOUNT} />, meWith(["user:update"]));
    await screen.findByText("lake key");
    expect(screen.getByRole("button", { name: "Revoke lake key" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Rotate lake key" })).not.toBeInTheDocument();
    unmount();
    mount(<CredentialsPanel account={ACCOUNT} />, meWith(["user:update", "catalog_registry:create"]));
    expect(await screen.findByRole("button", { name: "Rotate lake key" })).toBeEnabled();
  });

  it("turns a 403 on Rotate into an inline message", async () => {
    api.rotateCredential.mockRejectedValue(new ApiError(403, "Forbidden"));
    mount(<CredentialsPanel account={ACCOUNT} />, meWith(["user:update"]));
    await userEvent.setup().click(await screen.findByRole("button", { name: "Rotate api key" }));
    expect(await screen.findByText(/don't have permission/i)).toBeInTheDocument();
  });

  it("turns a 403 on Create credential into an inline message in the dialog", async () => {
    api.createCredential.mockRejectedValue(new ApiError(403, "Forbidden"));
    hooks.useMyWorkspaces.mockReturnValue({ data: workspacePermissions(["service_account:manage"]) });
    const user = userEvent.setup();
    mount(<CredentialsPanel account={WS_ACCOUNT} />, meWith([]));
    await user.click(await screen.findByRole("button", { name: /Create credential/i }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: /^Create/ }));
    await waitFor(() => expect(within(dialog).getByText(/don't have permission/i)).toBeInTheDocument());
  });
});

describe("Membership section", () => {
  it("shows a read-only principal the memberships with no Remove, Add group or Add role", async () => {
    mount(<MembershipSection account={ACCOUNT} />, READER_ME);
    await screen.findByText("etl");
    expect(screen.getByText("viewer")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Remove/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add group" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add role" })).not.toBeInTheDocument();
  });

  it("gives a writer Remove, Add group and Add role", async () => {
    mount(<MembershipSection account={ACCOUNT} />, WRITER_ME);
    expect(await screen.findByRole("button", { name: "Remove etl" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Remove viewer" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Add group" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Add role" })).toBeInTheDocument();
  });

  it("gates groups on group:manage_members and roles on user:assign_role separately", async () => {
    mount(<MembershipSection account={ACCOUNT} />, meWith(["user:read", "group:manage_members"]));
    expect(await screen.findByRole("button", { name: "Remove etl" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Add group" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Remove viewer" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add role" })).not.toBeInTheDocument();
  });
});
