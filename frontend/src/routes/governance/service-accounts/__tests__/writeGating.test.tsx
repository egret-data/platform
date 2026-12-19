import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { Credential, ServiceAccountDetailDto, ServiceAccountDto } from "@/api/serviceAccounts";
import type { Me } from "@/api/hooks";
import { TooltipProvider } from "@/components/ui/tooltip";
import { CredentialsPanel } from "@/routes/governance/service-accounts/CredentialsPanel";
import { MembershipSection } from "@/routes/governance/service-accounts/MembershipSection";
import ServiceAccountsRoutes from "@/routes/governance/service-accounts/ServiceAccountsRoutes";
import { AsUser, READER_ME, WRITER_ME, meWith } from "@/test/asUser";

const api = vi.hoisted(() => ({
  listServiceAccounts: vi.fn(),
  listCredentials: vi.fn(),
}));
const access = vi.hoisted(() => ({ listGroups: vi.fn(), listRoles: vi.fn() }));
const cp = vi.hoisted(() => ({ listWarehouses: vi.fn(), listRoles: vi.fn() }));

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), warning: vi.fn() } }));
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
});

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

  it("gates Disable on user:update and Delete on user:delete separately", async () => {
    index(meWith(["user:read", "user:update"]));
    expect(await screen.findByRole("button", { name: "Disable ci-bot" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Delete ci-bot" })).not.toBeInTheDocument();
  });
});

describe("Credentials panel", () => {
  it("shows a read-only principal the credential but no Create, Rotate, Expiry or Revoke", async () => {
    mount(<CredentialsPanel account={ACCOUNT} />, READER_ME);
    await screen.findByText("api key");
    expect(screen.queryByRole("button", { name: /Create credential/i })).not.toBeInTheDocument();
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

  it("keeps Revoke and Expiry for user:update but hides Rotate and Create without a mint key", async () => {
    mount(<CredentialsPanel account={ACCOUNT} />, meWith(["user:read", "user:update"]));
    expect(await screen.findByRole("button", { name: "Revoke api key" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Set expiry for api key" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Rotate api key" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Create credential/i })).not.toBeInTheDocument();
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
