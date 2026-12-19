import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, test, vi } from "vitest";
import { toast } from "sonner";

import SecretDetail from "@/routes/control-plane/SecretDetail";
import ControlPlaneSecrets from "@/routes/control-plane/ControlPlaneSecrets";
import { AuthContext } from "@/auth/useAuth";
import { ConsumerGroups, groupConsumers } from "@/routes/control-plane/SecretConsumers";
import * as api from "@/api/controlPlane";
import { ApiError } from "@/api/client";
import type { SecretConsumer } from "@/api/generated/model/secretConsumer";
import * as gen from "@/api/generated/control-plane-secrets/control-plane-secrets";

vi.mock("@/api/controlPlane");
vi.mock("sonner", () => ({ toast: { error: vi.fn(), success: vi.fn() } }));
vi.mock("@/api/generated/control-plane-secrets/control-plane-secrets", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/control-plane-secrets/control-plane-secrets")>()),
  useControlPlaneSecretsUsedBy: vi.fn(),
}));

const SECRET: api.Secret = {
  id: "sec-1",
  name: "prod-s3",
  description: null,
  created_at: new Date().toISOString(),
  used_by: 4,
  type: "Opaque",
  keys: ["value"],
  system_managed: false,
};
const CONSUMERS: SecretConsumer[] = [
  { kind: "catalog_secret_ref", id: "cat-1", name: "lake" },
  { kind: "dbt_project", id: "p-1", name: "shop" },
  { kind: "engine_catalog_attachment", id: "eng-1", name: "trino-a / lake" },
  { kind: "storage_connection", id: "st-1", name: "raw-bucket" },
];

const used = (value: unknown) => vi.mocked(gen.useControlPlaneSecretsUsedBy).mockReturnValue(value as never);
const ok = (data: SecretConsumer[]) => used({ isLoading: false, isError: false, data: { status: 200, data } });

function wrap(ui: React.ReactNode, path = "/", qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })) {
  return render(
    <QueryClientProvider client={qc}>
      <AuthContext.Provider
        value={{ me: { user_id: "1", email: "a@b.c", platform_roles: [], permissions: ["catalog_registry:read", "engine:read", "storage:read", "secret:update", "secret:delete"] }, isLoading: false }}
      >
        <MemoryRouter initialEntries={[path]}>{ui}</MemoryRouter>
      </AuthContext.Provider>
    </QueryClientProvider>,
  );
}
const detail = (tab = "usage") =>
  wrap(
    <Routes>
      <Route path="/control-plane/secrets/:id" element={<SecretDetail />} />
    </Routes>,
    `/control-plane/secrets/sec-1?tab=${tab}`,
  );

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(api.listSecrets).mockResolvedValue([SECRET]);
});

describe("groupConsumers", () => {
  test("groups by kind in a fixed reading order and drops empty kinds", () => {
    expect(groupConsumers(CONSUMERS).map((g) => g.kind)).toEqual([
      "storage_connection",
      "catalog_secret_ref",
      "engine_catalog_attachment",
      "dbt_project",
    ]);
  });
});

describe("Used by tab", () => {
  test("lists every kind under its heading, with links where the object has a page", async () => {
    ok(CONSUMERS);
    detail();
    expect(await screen.findByRole("region", { name: "Storage connections" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "raw-bucket" })).toHaveAttribute("href", "/control-plane/storage/st-1");
    expect(screen.getByRole("link", { name: "lake" })).toHaveAttribute("href", "/control-plane/catalogs/cat-1");
    // an engine attachment links to the engine (its id), and shows `engine / catalog`
    expect(screen.getByRole("link", { name: "trino-a / lake" })).toHaveAttribute("href", "/control-plane/engines/eng-1");
    // a dbt project lives in a workspace this page does not know: text, no link
    expect(screen.getByText("shop")).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "shop" })).toBeNull();
    expect(api.listStorage).not.toHaveBeenCalled();
  });

  test("empty", async () => {
    ok([]);
    detail();
    expect(await screen.findByText("Nothing uses this secret.")).toBeInTheDocument();
  });

  test("loading", async () => {
    used({ isLoading: true, isError: false, data: undefined });
    detail();
    await screen.findByRole("tab", { name: /Used by/ });
    expect(screen.queryByText("Nothing uses this secret.")).toBeNull();
  });

  test("error", async () => {
    used({ isLoading: false, isError: true, data: undefined });
    detail();
    expect(await screen.findByText(/Could not load what uses this secret/)).toBeInTheDocument();
  });
});

describe("deleting a secret that is in use", () => {
  test("detail: the Delete button shows what blocks it instead of the confirm box", async () => {
    ok(CONSUMERS);
    detail("overview");
    await userEvent.click(await screen.findByRole("button", { name: /Delete/ }));
    const dlg = await screen.findByRole("dialog", { name: /Can’t delete «prod-s3»/ });
    expect(within(dlg).getByText("raw-bucket")).toBeInTheDocument();
    expect(within(dlg).queryByRole("textbox")).toBeNull();
  });

  test("detail: a 409 on delete (attached since the page loaded) opens the same list", async () => {
    ok(CONSUMERS);
    vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, used_by: 0 }]);
    vi.mocked(api.deleteSecret).mockRejectedValue(new ApiError(409, "secret is in use by 1 reference(s)"));
    detail("overview");
    await userEvent.click(await screen.findByRole("button", { name: /Delete/ }));
    await userEvent.type(await screen.findByRole("textbox"), "delete");
    await userEvent.click(screen.getByRole("button", { name: /^Delete$/ }));
    expect(await screen.findByRole("dialog", { name: /Can’t delete «prod-s3»/ })).toBeInTheDocument();
  });

  test("detail: after a 409 the list is fetched fresh, not read from a cache that still says empty", async () => {
    // The real bug: the page loaded when nothing used the secret, so the cached used-by list was [].
    // Opening the dialog must refetch, and must not show "Nothing uses this secret" while it does.
    vi.mocked(gen.useControlPlaneSecretsUsedBy).mockImplementation(((_id: string, o?: { query?: { refetchOnMount?: unknown } }) =>
      o?.query?.refetchOnMount === "always"
        ? { isLoading: false, isFetching: true, isError: false, data: { status: 200, data: [] } }
        : { isLoading: false, isFetching: false, isError: false, data: { status: 200, data: [] } }) as never);
    vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, used_by: 0 }]);
    vi.mocked(api.deleteSecret).mockRejectedValue(new ApiError(409, "secret is in use by 1 reference(s)"));
    detail("overview");
    await userEvent.click(await screen.findByRole("button", { name: /Delete/ }));
    await userEvent.type(await screen.findByRole("textbox"), "delete");
    await userEvent.click(screen.getByRole("button", { name: /^Delete$/ }));
    const dlg = await screen.findByRole("dialog", { name: /Can’t delete «prod-s3»/ });
    expect(within(dlg).queryByText("Nothing uses this secret.")).not.toBeInTheDocument();
  });

  test("list: Delete on an in-use secret opens the list", async () => {
    ok(CONSUMERS);
    wrap(<ControlPlaneSecrets />);
    await userEvent.click(await screen.findByRole("button", { name: "Delete prod-s3" }));
    const dlg = await screen.findByRole("dialog", { name: /Can’t delete «prod-s3»/ });
    expect(within(dlg).getByRole("link", { name: "lake" })).toBeInTheDocument();
  });

  test("list: a 409 on delete (attached since the list loaded) opens the same list", async () => {
    ok(CONSUMERS);
    vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, used_by: 0 }]);
    vi.mocked(api.deleteSecret).mockRejectedValue(new ApiError(409, "secret is in use by 1 reference(s)"));
    wrap(<ControlPlaneSecrets />);
    await userEvent.click(await screen.findByRole("button", { name: "Delete prod-s3" }));
    await userEvent.type(await screen.findByRole("textbox"), "delete");
    await userEvent.click(screen.getByRole("button", { name: /^Delete$/ }));
    const dlg = await screen.findByRole("dialog", { name: /Can’t delete «prod-s3»/ });
    expect(within(dlg).getByRole("link", { name: "lake" })).toBeInTheDocument();
  });
});

describe("follow-ups", () => {
  // Backend wording (crates/egret-controlplane/src/secrets.rs), with and without the body's code.
  const sysMsg = "conflict: «prod-s3» is managed by egret: it is rotated and deleted with the engine or catalog that created it, not here";
  const sys409 = () => new ApiError(409, sysMsg, "secret_system_managed");
  const sys409NoCode = () => new ApiError(409, sysMsg);

  test("detail: a 409 that is not 'in use' does not open the Nothing-uses-this dialog", async () => {
    ok([]);
    vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, used_by: 0 }]);
    vi.mocked(api.deleteSecret).mockRejectedValue(sys409());
    detail("overview");
    await userEvent.click(await screen.findByRole("button", { name: /^Delete/ }));
    await userEvent.type(await screen.findByRole("textbox"), "delete");
    await userEvent.click(screen.getByRole("button", { name: /^Delete$/ }));
    await vi.waitFor(() => expect(api.deleteSecret).toHaveBeenCalled());
    expect(screen.queryByText("Nothing uses this secret.")).not.toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: /Can’t delete/ })).not.toBeInTheDocument();
  });

  for (const [label, make] of [["with code", sys409], ["without code (fallback)", sys409NoCode]] as const) {
    test(`detail: ${label}: the toast shows and the confirm box closes`, async () => {
      ok([]);
      vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, used_by: 0 }]);
      vi.mocked(api.deleteSecret).mockRejectedValue(make());
      detail("overview");
      await userEvent.click(await screen.findByRole("button", { name: /^Delete/ }));
      await userEvent.type(await screen.findByRole("textbox"), "delete");
      await userEvent.click(screen.getByRole("button", { name: /^Delete$/ }));
      await vi.waitFor(() => expect(toast.error).toHaveBeenCalledWith(sysMsg));
      await vi.waitFor(() => expect(screen.queryByRole("textbox")).not.toBeInTheDocument());
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
  }

  test("list: a 409 that is not 'in use' does not open the blocked dialog", async () => {
    ok([]);
    vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, used_by: 0 }]);
    vi.mocked(api.deleteSecret).mockRejectedValue(sys409());
    wrap(<ControlPlaneSecrets />);
    await userEvent.click(await screen.findByRole("button", { name: "Delete prod-s3" }));
    await userEvent.type(await screen.findByRole("textbox"), "delete");
    await userEvent.click(screen.getByRole("button", { name: /^Delete$/ }));
    await vi.waitFor(() => expect(api.deleteSecret).toHaveBeenCalled());
    expect(screen.queryByRole("dialog", { name: /Can’t delete/ })).not.toBeInTheDocument();
  });

  const withPerms = (permissions: string[]) =>
    wrap(
      <AuthContext.Provider value={{ me: { user_id: "1", email: "a@b.c", platform_roles: [], permissions }, isLoading: false }}>
        <ConsumerGroups items={CONSUMERS} />
      </AuthContext.Provider>,
    );

  test("links to catalogs and engines need catalog_registry:read / engine:read", () => {
    withPerms([]);
    expect(screen.queryByRole("link", { name: "lake" })).not.toBeInTheDocument();
    expect(screen.getByText("lake")).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "trino-a / lake" })).not.toBeInTheDocument();
  });

  test("links to storage connections need storage:read", () => {
    withPerms([]);
    expect(screen.queryByRole("link", { name: "raw-bucket" })).not.toBeInTheDocument();
    expect(screen.getByText("raw-bucket")).toBeInTheDocument();
  });

  test("platform_admin with no listed permissions still gets every link", () => {
    wrap(
      <AuthContext.Provider value={{ me: { user_id: "1", email: "a@b.c", platform_roles: ["platform_admin"], permissions: [] }, isLoading: false }}>
        <ConsumerGroups items={CONSUMERS} />
      </AuthContext.Provider>,
    );
    for (const name of ["lake", "trino-a / lake", "raw-bucket"]) expect(screen.getByRole("link", { name })).toBeInTheDocument();
  });

  test("with the permissions the rows are links", () => {
    withPerms(["catalog_registry:read", "engine:read", "storage:read"]);
    expect(screen.getByRole("link", { name: "raw-bucket" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "lake" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "trino-a / lake" })).toBeInTheDocument();
  });
});

describe("delete refused for a secret egret manages", () => {
  // Backend wording, crates/egret-controlplane/src/secrets.rs.
  const managedMsg = (name: string) =>
    `«${name}» is managed by egret: it is rotated and deleted with the engine or catalog that created it, not here`;
  const TOAST_NAME = "engine-tls-1";

  // The Delete button is disabled for a system secret, so the way to get this 409 is a row that
  // looked ordinary when the page loaded and is flagged system_managed by the time the DELETE answers.
  function refuse(qc: QueryClient, name: string) {
    const sys = { ...SECRET, name, used_by: 0, system_managed: true };
    vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, name, used_by: 0 }]);
    vi.mocked(api.deleteSecret).mockImplementation(async () => {
      vi.mocked(api.listSecrets).mockResolvedValue([sys]);
      await qc.refetchQueries({ queryKey: ["control-plane", "secrets"] });
      await new Promise((r) => setTimeout(r, 50)); // let the page re-render with the new flag
      throw new ApiError(409, managedMsg(name));
    });
  }
  const newQc = () => new QueryClient({ defaultOptions: { queries: { retry: false } } });
  async function confirmDelete(button: string | RegExp) {
    await userEvent.click(await screen.findByRole("button", { name: button }));
    await userEvent.type(await screen.findByRole("textbox"), "delete");
    await userEvent.click(screen.getByRole("button", { name: /^Delete$/ }));
  }
  const expectToastNoDialog = async (name: string) => {
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalledWith(managedMsg(name)));
    expect(screen.queryByRole("dialog", { name: /Can’t delete/ })).not.toBeInTheDocument();
  };

  for (const name of [TOAST_NAME, "in use cache"]) {
    // The second name makes the real message contain "in use": only the system_managed flag tells it apart.
    test(`detail: «${name}» is refused with the backend message as a toast, no dialog`, async () => {
      ok([]);
      const qc = newQc();
      refuse(qc, name);
      wrap(
        <Routes>
          <Route path="/control-plane/secrets/:id" element={<SecretDetail />} />
        </Routes>,
        "/control-plane/secrets/sec-1?tab=overview",
        qc,
      );
      await confirmDelete(/Delete/);
      await expectToastNoDialog(name);
    });

    test(`list: «${name}» is refused with the backend message as a toast, no dialog`, async () => {
      ok([]);
      const qc = newQc();
      refuse(qc, name);
      wrap(<ControlPlaneSecrets />, "/", qc);
      await confirmDelete(`Delete ${name}`);
      await expectToastNoDialog(name);
    });
  }
});


describe("a 409 body that carries a code", () => {
  // The code decides; the message wording and the system_managed flag are only the fallback.
  const reworded = "this secret cannot be removed while other objects point at it";
  const inUse = () => new ApiError(409, reworded, "secret_in_use");
  const managed = () => new ApiError(409, "this one is in use by egret itself", "secret_system_managed");
  async function confirmDelete(button: string | RegExp) {
    await userEvent.click(await screen.findByRole("button", { name: button }));
    await userEvent.type(await screen.findByRole("textbox"), "delete");
    await userEvent.click(screen.getByRole("button", { name: /^Delete$/ }));
  }
  const detailPage = () =>
    wrap(
      <Routes>
        <Route path="/control-plane/secrets/:id" element={<SecretDetail />} />
      </Routes>,
      "/control-plane/secrets/sec-1?tab=overview",
    );

  test("detail: secret_in_use opens the list even though the message does not say 'in use'", async () => {
    ok(CONSUMERS);
    vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, used_by: 0 }]);
    vi.mocked(api.deleteSecret).mockRejectedValue(inUse());
    detailPage();
    await confirmDelete(/Delete/);
    expect(await screen.findByRole("dialog", { name: /Can’t delete «prod-s3»/ })).toBeInTheDocument();
  });

  test("list: secret_in_use opens the list even though the message does not say 'in use'", async () => {
    ok(CONSUMERS);
    vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, used_by: 0 }]);
    vi.mocked(api.deleteSecret).mockRejectedValue(inUse());
    wrap(<ControlPlaneSecrets />);
    await confirmDelete(`Delete ${SECRET.name}`);
    expect(await screen.findByRole("dialog", { name: /Can’t delete/ })).toBeInTheDocument();
  });

  test("detail: secret_system_managed is a toast even when the message says 'in use' and the flag is not set", async () => {
    ok([]);
    vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, used_by: 0 }]);
    vi.mocked(api.deleteSecret).mockRejectedValue(managed());
    detailPage();
    await confirmDelete(/Delete/);
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalledWith("this one is in use by egret itself"));
    expect(screen.queryByRole("dialog", { name: /Can’t delete/ })).not.toBeInTheDocument();
  });

  test("list: secret_system_managed is a toast even when the message says 'in use' and the flag is not set", async () => {
    ok([]);
    vi.mocked(api.listSecrets).mockResolvedValue([{ ...SECRET, used_by: 0 }]);
    vi.mocked(api.deleteSecret).mockRejectedValue(managed());
    wrap(<ControlPlaneSecrets />);
    await confirmDelete(`Delete ${SECRET.name}`);
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalledWith("this one is in use by egret itself"));
    expect(screen.queryByRole("dialog", { name: /Can’t delete/ })).not.toBeInTheDocument();
  });
});
