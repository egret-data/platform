import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, test, vi } from "vitest";

import * as api from "@/api/controlPlane";
import { ApiError } from "@/api/client";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import * as access from "@/api/access";
import * as hooks from "@/api/hooks";
import * as gen from "@/api/generated/control-plane-secrets/control-plane-secrets";
import ControlPlaneSecrets from "@/routes/control-plane/ControlPlaneSecrets";
import ControlPlaneStorage from "@/routes/control-plane/ControlPlaneStorage";
import SecretDetail from "@/routes/control-plane/SecretDetail";
import StorageDetail from "@/routes/control-plane/StorageDetail";
import GroupsPage from "@/routes/control-plane/access/GroupsPage";
import UsersPage from "@/routes/control-plane/access/UsersPage";
import { BrowseTab } from "@/routes/control-plane/warehouse-tabs/BrowseTab";
import { ClientsTab } from "@/routes/control-plane/warehouse-tabs/ClientsTab";
import { RolesTab } from "@/routes/control-plane/warehouse-tabs/RolesTab";
import { SettingsTab } from "@/routes/control-plane/warehouse-tabs/SettingsTab";
import { AsUser, READER_ME, WRITER_ME, meWith } from "@/test/asUser";
import type { Me } from "@/api/hooks";

vi.mock("@/api/controlPlane");
vi.mock("@/api/access");
vi.mock("@/api/hooks");
vi.mock("@/api/generated/control-plane-secrets/control-plane-secrets", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/control-plane-secrets/control-plane-secrets")>()),
  useControlPlaneSecretsUsedBy: vi.fn(),
}));

/**
 * N-1: a write control shows only to a principal who holds the key the route checks (the
 * server stays the gate). Each page is rendered twice, once as a read-only principal and once
 * as a writer who holds the write keys but is NOT platform_admin, so the key itself is tested.
 */
function mount(ui: React.ReactNode, me: Me, path = "/") {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <AsUser me={me}>
        <MemoryRouter initialEntries={[path]}>{ui}</MemoryRouter>
      </AsUser>
    </QueryClientProvider>,
  );
}

const SECRET: api.Secret = {
  id: "sec-1",
  name: "prod-s3",
  description: "d",
  created_at: new Date().toISOString(),
  used_by: 0,
  type: "Opaque",
  keys: ["value"],
  system_managed: false,
};
const STORAGE: api.Storage = {
  id: "s1",
  name: "prod-lake",
  purpose: "catalog",
  provider: "s3",
  endpoint: null,
  region: "us-east-1",
  bucket: "lake",
  key_prefix: null,
  access_key: "AKIA",
  path_style: true,
  secret_ref: "sec-1",
  created_at: new Date().toISOString(),
};
const GROUP: access.AccessGroup = { id: "g1", name: "Engineering", source: "local", memberCount: 0, roles: [] };
const USER: access.AccessUser = {
  id: "u1",
  email: "alice@example.com",
  name: "Alice",
  provider: "local",
  status: "active",
  roles: [],
  effectiveRoles: [],
  groups: [],
};

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(gen.useControlPlaneSecretsUsedBy).mockReturnValue({
    isLoading: true,
    isError: false,
    data: undefined,
  } as never);
  vi.mocked(api.listSecrets).mockResolvedValue([SECRET]);
  vi.mocked(api.listStorage).mockResolvedValue([STORAGE]);
  vi.mocked(api.getStorage).mockResolvedValue(STORAGE);
  vi.mocked(access.listGroups).mockResolvedValue([GROUP]);
  vi.mocked(access.listUsers).mockResolvedValue([USER]);
  vi.mocked(access.listRoles).mockResolvedValue([]);
  vi.mocked(hooks.useMyWorkspaces).mockReturnValue({ data: [] } as unknown as ReturnType<typeof hooks.useMyWorkspaces>);
  vi.mocked(hooks.useAuthConfig).mockReturnValue({
    data: { oidc_enabled: false, local_login: true },
  } as unknown as ReturnType<typeof hooks.useAuthConfig>);
});

describe("Secrets list", () => {
  test("a read-only principal sees the list but no Add or Delete", async () => {
    mount(<ControlPlaneSecrets />, READER_ME);
    await screen.findByText("prod-s3");
    expect(screen.queryByRole("button", { name: /Add secret/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Delete prod-s3" })).not.toBeInTheDocument();
  });

  test("an empty list offers no Add action to a read-only principal", async () => {
    vi.mocked(api.listSecrets).mockResolvedValue([]);
    mount(<ControlPlaneSecrets />, READER_ME);
    await screen.findByText("No secrets yet");
    expect(screen.queryByRole("button", { name: /Add secret/i })).not.toBeInTheDocument();
  });

  test("a writer gets an enabled Add and Delete", async () => {
    mount(<ControlPlaneSecrets />, WRITER_ME);
    await screen.findByText("prod-s3");
    expect(screen.getByRole("button", { name: /Add secret/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Delete prod-s3" })).toBeEnabled();
  });

  test("create and delete are gated on their own keys", async () => {
    mount(<ControlPlaneSecrets />, meWith(["secret:read", "secret:create"]));
    await screen.findByText("prod-s3");
    expect(screen.getByRole("button", { name: /Add secret/i })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Delete prod-s3" })).not.toBeInTheDocument();
  });
});

describe("Secret detail", () => {
  const detail = (me: Me) =>
    mount(
      <Routes>
        <Route path="/control-plane/secrets/:id" element={<SecretDetail />} />
      </Routes>,
      me,
      "/control-plane/secrets/sec-1?tab=overview",
    );

  test("a read-only principal sees no Rotate, Delete or Edit", async () => {
    detail(READER_ME);
    await screen.findByRole("heading", { name: /prod-s3/ });
    expect(screen.queryByRole("button", { name: /Rotate value/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Delete/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Edit$/i })).not.toBeInTheDocument();
  });

  test("a writer gets enabled Rotate, Delete and Edit", async () => {
    detail(WRITER_ME);
    expect(await screen.findByRole("button", { name: /Rotate value/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: /Delete/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: /^Edit$/i })).toBeEnabled();
  });
});

describe("Storage list", () => {
  test("a read-only principal sees no Add or Delete", async () => {
    mount(<ControlPlaneStorage />, READER_ME);
    await screen.findByText("prod-lake");
    expect(screen.queryByRole("button", { name: /Add connection/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Delete prod-lake" })).not.toBeInTheDocument();
  });

  test("a writer gets an enabled Add and Delete", async () => {
    mount(<ControlPlaneStorage />, WRITER_ME);
    await screen.findByText("prod-lake");
    expect(screen.getByRole("button", { name: /Add connection/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Delete prod-lake" })).toBeEnabled();
  });
});

describe("Storage detail", () => {
  const detail = (me: Me) =>
    mount(
      <Routes>
        <Route path="/control-plane/storage/:id" element={<StorageDetail />} />
      </Routes>,
      me,
      "/control-plane/storage/s1",
    );

  test("a read-only principal sees no Delete or Edit", async () => {
    detail(READER_ME);
    await screen.findByRole("heading", { name: /prod-lake/ });
    await screen.findByText("Connection settings for this S3-compatible object store.");
    expect(screen.queryByRole("button", { name: /Delete/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Edit$/i })).not.toBeInTheDocument();
  });

  test("a writer gets enabled Delete and Edit", async () => {
    detail(WRITER_ME);
    expect(await screen.findByRole("button", { name: /Edit/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: /Delete/i })).toBeEnabled();
  });
});

describe("Groups", () => {
  test("a read-only principal sees no New group, Rename or Delete", async () => {
    const user = userEvent.setup();
    mount(<GroupsPage />, READER_ME);
    await screen.findByText("Engineering");
    expect(screen.queryByRole("button", { name: /New group/i })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /Actions for Engineering/i }));
    await screen.findByRole("menuitem", { name: /View access/i });
    expect(screen.queryByRole("menuitem", { name: "Rename" })).not.toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Delete" })).not.toBeInTheDocument();
  });

  test("a writer gets enabled New group, Rename and Delete", async () => {
    const user = userEvent.setup();
    mount(<GroupsPage />, WRITER_ME);
    await screen.findByText("Engineering");
    expect(screen.getByRole("button", { name: /New group/i })).toBeEnabled();
    await user.click(screen.getByRole("button", { name: /Actions for Engineering/i }));
    expect(await screen.findByRole("menuitem", { name: "Rename" })).not.toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("menuitem", { name: "Delete" })).not.toHaveAttribute("aria-disabled", "true");
  });
});

describe("Users", () => {
  test("a read-only principal sees no New user, Edit, Reset password or Delete", async () => {
    const user = userEvent.setup();
    mount(<UsersPage />, READER_ME);
    await screen.findByText("alice@example.com");
    expect(screen.queryByRole("button", { name: /New user/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Bulk select/i })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /Actions for alice@example.com/i }));
    await screen.findByRole("menuitem", { name: /View access/i });
    for (const name of ["Edit", "Reset password", "Delete"]) {
      expect(screen.queryByRole("menuitem", { name })).not.toBeInTheDocument();
    }
  });

  test("a data_steward (a platform role that is not platform_admin) sees no write control", async () => {
    const user = userEvent.setup();
    mount(<UsersPage />, meWith(["user:read", "workspace:read", "policy:read", "tag:read"], ["data_steward"]));
    await screen.findByText("alice@example.com");
    expect(screen.queryByRole("button", { name: /New user/i })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /Actions for alice@example.com/i }));
    await screen.findByRole("menuitem", { name: /View access/i });
    for (const name of ["Edit", "Reset password", "Delete"]) {
      expect(screen.queryByRole("menuitem", { name })).not.toBeInTheDocument();
    }
  });

  // KI-435: a failed user list read hides the zero-count strip and disables New user.
  test("a failed users read hides the summary strip and disables New user", async () => {
    vi.mocked(access.listUsers).mockRejectedValue(new ApiError(500, "boom"));
    mount(<UsersPage />, WRITER_ME);
    expect(await screen.findByText(SERVER_ERROR_TEXT)).toBeInTheDocument();
    expect(screen.queryByText(/active/, { selector: "button" })).toBeNull();
    expect(screen.getByRole("button", { name: /New user/i })).toBeDisabled();
  });

  test("a writer gets enabled New user, Edit, Reset password and Delete", async () => {
    const user = userEvent.setup();
    mount(<UsersPage />, WRITER_ME);
    await screen.findByText("alice@example.com");
    expect(screen.getByRole("button", { name: /New user/i })).toBeEnabled();
    await user.click(screen.getByRole("button", { name: /Actions for alice@example.com/i }));
    for (const name of ["Edit", "Reset password", "Delete"]) {
      expect(await screen.findByRole("menuitem", { name })).not.toHaveAttribute("aria-disabled", "true");
    }
  });
});

describe("Warehouse tabs", () => {
  const ROLE = { id: "r1", name: "engine", consumerType: "engine", description: null };
  const CLIENT = {
    id: "c1",
    name: "spark",
    consumerType: "engine",
    catalogRoleId: "r1",
    clientId: "cid",
  } as unknown as api.CatalogClient;
  const GRANT = { id: "gr1", securableType: "warehouse", privilege: "read" } as unknown as api.Grant;

  beforeEach(() => {
    vi.mocked(api.listRoles).mockResolvedValue([ROLE] as never);
    vi.mocked(api.listClients).mockResolvedValue([CLIENT]);
    vi.mocked(api.listGrants).mockResolvedValue([GRANT]);
    vi.mocked(api.getWarehouseConfig).mockResolvedValue({
      active: true,
      deleteProfileSeconds: null,
      numTables: 1,
      numViews: 0,
      statsUpdatedMs: 0,
    });
    vi.mocked(api.listNamespaces).mockResolvedValue([{ parts: ["analytics"], id: "ns1", protected: true }]);
    vi.mocked(api.listTabulars).mockResolvedValue([]);
    vi.mocked(api.listDeletedTabulars).mockResolvedValue([]);
  });

  test("Roles: a read-only principal sees no Add role, Add grant, Delete role or Revoke grant", async () => {
    mount(<RolesTab warehouseId="w1" />, READER_ME);
    await screen.findByText("read"); // the grant chip: the role row has loaded
    expect(screen.queryByRole("button", { name: /Add role/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Add grant/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Delete role/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Revoke read/i })).not.toBeInTheDocument();
  });

  test("Roles: a writer gets them enabled", async () => {
    mount(<RolesTab warehouseId="w1" />, WRITER_ME);
    expect(await screen.findByRole("button", { name: /Add grant/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: /Add role/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: /Delete role engine/i })).toBeEnabled();
    expect(await screen.findByRole("button", { name: /^Revoke read/i })).toBeEnabled();
  });

  test("Clients: a read-only principal sees no Add client or Revoke", async () => {
    mount(<ClientsTab warehouseId="w1" />, READER_ME);
    await screen.findByText("spark");
    expect(screen.queryByRole("button", { name: /Add client/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Revoke spark/i })).not.toBeInTheDocument();
  });

  test("Clients: a writer gets Add client and Revoke enabled", async () => {
    mount(<ClientsTab warehouseId="w1" />, WRITER_ME);
    await screen.findByText("spark");
    expect(screen.getByRole("button", { name: /Add client/i })).toBeEnabled();
    expect(screen.getByRole("button", { name: /Revoke spark/i })).toBeEnabled();
  });

  test("Settings: a read-only principal sees no Edit", async () => {
    mount(<SettingsTab warehouseId="w1" />, READER_ME);
    await screen.findByText(/Hard delete/);
    expect(screen.queryByRole("button", { name: /Edit/i })).not.toBeInTheDocument();
  });

  test("Settings: a writer gets Edit enabled", async () => {
    mount(<SettingsTab warehouseId="w1" />, WRITER_ME);
    expect(await screen.findByRole("button", { name: /Edit/i })).toBeEnabled();
  });

  test("Browse: a read-only principal can see a protected namespace but cannot toggle protection", async () => {
    mount(<BrowseTab warehouseId="w1" />, READER_ME);
    await screen.findByText("analytics");
    expect(screen.getByRole("img", { name: "Protected" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Unprotect" })).not.toBeInTheDocument();
  });

  test("Browse: a writer can unprotect it", async () => {
    mount(<BrowseTab warehouseId="w1" />, WRITER_ME);
    await screen.findByText("analytics");
    expect(await screen.findByRole("button", { name: "Unprotect" })).toBeEnabled();
  });
});

