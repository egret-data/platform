import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";
import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import { DELETE_WARNING } from "@/routes/dbt/ProjectForm";
import { AuthContext } from "@/auth/useAuth";
import type { Me } from "@/api/hooks";
import { GIT_HOST_CHANGE_FORBIDDEN, GIT_SECRET_FORBIDDEN, GIT_SECRET_LOCKED } from "@/components/dbt/dbtErrors";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }));
vi.setConfig({ testTimeout: 20000 });
const LONG = { timeout: 6000 };

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const meWith = (permissions: string[], platform_roles: string[] = []) => ({ user_id: "u1", email: "u1@example.com", platform_roles, permissions }) as unknown as Me;

function renderSettings(opts: ConstructorParameters<typeof FakeDbtServer>[0], me: Me | null = null, path = `${PROJECT}/settings`, setup?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer(opts);
  setup?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <AuthContext.Provider value={{ me, isLoading: false }}>
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${path}`]}>
          <Routes>
            <Route
              path="/explore/:workspace/dbt/*"
              element={
                <RequireFeature feature="dbt">
                  <DbtRoutes />
                </RequireFeature>
              }
            />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

describe("project form git secret", () => {
  it("lists the workspace's git secrets from the dbt endpoint, with their kind", async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"] });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/dbt/git-secrets"))).toBe(true), LONG);
    await userEvent.click(screen.getByRole("combobox", { name: "Git secret" }));
    expect(await screen.findByRole("option", { name: /github-pat · token/ })).toBeTruthy();
    expect(screen.getByRole("option", { name: /deploy-key · deploy key/ })).toBeTruthy();
  });

  it("says the secret list needs dbt:develop when it answers 403, and still lets the form save", async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage"] });
    await screen.findByDisplayValue("shop", undefined, LONG);
    expect((await screen.findByText(/dbt:develop permission to list git secrets/, undefined, LONG)).getAttribute("role")).toBe("alert");
    expect((screen.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("shows the server's 422 subdirectory message on save, naming the path and branch", async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"] });
    await screen.findByDisplayValue("shop", undefined, LONG);
    const msg = "the project subdirectory is not in the repository (subdirectory 'nope/dir', branch 'trunk')";
    server.failNext.set("PATCH ", { status: 422, body: { error: msg, code: "subdirectory_not_found" } });
    const subdir = screen.getByLabelText(/subdirectory/i);
    await userEvent.clear(subdir);
    await userEvent.type(subdir, "nope/dir");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    const alert = await screen.findByRole("alert", undefined, LONG);
    expect(alert.textContent).toBe(msg);
  });

  it("explains a 403 on save when a secret is attached (secret:use or secret:read is separate)", async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"] });
    await screen.findByDisplayValue("shop", undefined, LONG);
    server.failNext.set("PATCH ", { status: 403, body: { error: "forbidden" } });
    await userEvent.click(screen.getByRole("combobox", { name: "Git secret" }));
    await userEvent.click(await screen.findByRole("option", { name: /github-pat/ }));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect((await screen.findByRole("alert", undefined, LONG)).textContent).toBe(GIT_SECRET_FORBIDDEN);
    expect(screen.getByRole("alert").textContent).toMatch(/secret:use/);
    expect(screen.getByRole("alert").textContent).toMatch(/secret:read/);
    expect(screen.getByRole("alert").textContent).toMatch(/choose "None"/);
  });

  it("explains a 403 on save when the host of a credentialed repository changes, apart from the attach message", async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"], bindRight: false, attachedSecret: "sec1" });
    await screen.findByDisplayValue("shop", undefined, LONG);
    const url = screen.getByLabelText(/repository/i);
    await userEvent.clear(url);
    await userEvent.type(url, "https://git.other.example/acme/shop.git");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    const alert = await screen.findByRole("alert", undefined, LONG);
    expect(alert.textContent).toBe(GIT_HOST_CHANGE_FORBIDDEN);
    expect(alert.textContent).not.toBe(GIT_SECRET_FORBIDDEN);
  });

  it("uses the general 403 message when the credential and the host both stay the same", async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"], attachedSecret: "sec1" });
    await screen.findByDisplayValue("shop", undefined, LONG);
    server.failNext.set("PATCH ", { status: 403, body: { error: "forbidden" } });
    const url = screen.getByLabelText(/repository/i);
    await userEvent.clear(url);
    await userEvent.type(url, "https://git.example.com/acme/shop2.git");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    const alert = await screen.findByRole("alert", undefined, LONG);
    expect(alert.textContent).toBe(GIT_SECRET_FORBIDDEN);
    expect(alert.textContent).not.toBe(GIT_HOST_CHANGE_FORBIDDEN);
  });

  describe("bind-right 403 picked by its code", () => {
    const dbt = ["dbt:read", "dbt:manage", "dbt:develop"];
    const retype = async (to: string) => {
      await screen.findByDisplayValue("shop", undefined, LONG);
      const url = screen.getByLabelText(/repository/i);
      await userEvent.clear(url);
      await userEvent.type(url, to);
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      return (await screen.findByRole("alert", undefined, LONG)).textContent;
    };

    it("git_host_change_requires_bind gives the host message although the host in the URL is the same (https to ssh)", async () => {
      renderSettings({ permissions: dbt, bindRight: false, attachedSecret: "sec1" });
      expect(await retype("ssh://git@git.example.com/acme/shop.git")).toBe(GIT_HOST_CHANGE_FORBIDDEN);
      expect(server.calls.filter((c) => c.method === "PATCH")).toHaveLength(1);
    });

    it("git_secret_bind_forbidden gives the general message even when the host changed", async () => {
      renderSettings({ permissions: dbt, attachedSecret: "sec1" });
      server.failNext.set("PATCH ", { status: 403, body: { error: "forbidden", code: "git_secret_bind_forbidden" } });
      expect(await retype("https://git.other.example/acme/shop.git")).toBe(GIT_SECRET_FORBIDDEN);
    });

    it("without a code it still compares the hosts", async () => {
      renderSettings({ permissions: dbt, bindRight: false, bindCode: false, attachedSecret: "sec1" });
      expect(await retype("https://git.other.example/acme/shop.git")).toBe(GIT_HOST_CHANGE_FORBIDDEN);
    });
  });

  it("does not block a same-host change of a credentialed repository without a bind right", async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"], bindRight: false, attachedSecret: "sec1" });
    await screen.findByDisplayValue("shop", undefined, LONG);
    const url = screen.getByLabelText(/repository/i);
    await userEvent.clear(url);
    await userEvent.type(url, "https://git.example.com/acme/shop2.git");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(server.calls.some((c) => c.method === "PATCH")).toBe(true), LONG);
    expect(screen.queryByText(GIT_HOST_CHANGE_FORBIDDEN)).toBeNull();
  });
});

describe("project form git secret picker without a bind right", () => {
  const dbt = ["dbt:read", "dbt:manage", "dbt:develop"];
  const picker = () => screen.getByRole("combobox", { name: "Git secret" }) as HTMLButtonElement;

  it("locks the picker and says why when the user holds neither secret:use here nor secret:read", async () => {
    renderSettings({ permissions: dbt }, meWith([]));
    await screen.findByDisplayValue("shop", undefined, LONG);
    expect((await screen.findByText(GIT_SECRET_LOCKED, undefined, LONG)).getAttribute("role")).toBe("alert");
    expect(picker().disabled).toBe(true);
    expect((screen.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it.each([
    ["secret:use in this workspace", { permissions: [...dbt, "secret:use"] }, meWith([])],
    ["the Platform secret:read", { permissions: dbt }, meWith(["secret:read"])],
    ["platform_admin", { permissions: dbt }, meWith([], ["platform_admin"])],
  ])("leaves the picker open with %s", async (_n, opts, me) => {
    renderSettings(opts, me);
    await screen.findByDisplayValue("shop", undefined, LONG);
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/dbt/git-secrets"))).toBe(true), LONG);
    expect(picker().disabled).toBe(false);
    expect(screen.queryByText(GIT_SECRET_LOCKED)).toBeNull();
  });

  it("hides Add git secret while the picker is locked, since creating one would be refused", async () => {
    renderSettings({ permissions: dbt }, meWith([]));
    await screen.findByText(GIT_SECRET_LOCKED, undefined, LONG);
    expect(screen.queryByRole("button", { name: "Add git secret" })).toBeNull();
  });

  it.each([
    ["secret:use in this workspace", { permissions: [...dbt, "secret:use"] }, meWith([])],
    ["the Platform secret:read", { permissions: dbt }, meWith(["secret:read"])],
  ])("offers Add git secret with %s", async (_n, opts, me) => {
    renderSettings(opts, me);
    expect(await screen.findByRole("button", { name: "Add git secret" }, LONG)).toBeTruthy();
  });

  it("does not lock while the user is not known yet", async () => {
    renderSettings({ permissions: dbt }, null);
    await screen.findByDisplayValue("shop", undefined, LONG);
    expect(picker().disabled).toBe(false);
  });

  it("explains 422 repo_host_blocked on save", async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"] });
    await screen.findByDisplayValue("shop", undefined, LONG);
    server.failNext.set("PATCH ", { status: 422, body: { error: "blocked", code: "repo_host_blocked" } });
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText(/internal network/, undefined, LONG)).toBeTruthy();
  });
});

describe("deleting a project", () => {
  const open = async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"] });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: "Delete project" }));
    return await screen.findByRole("alertdialog", undefined, LONG);
  };

  it("warns that every user's working copy goes, uncommitted work and unpushed commits included", async () => {
    const dialog = await open();
    const warning = within(dialog).getByTestId("dbt-delete-warning").textContent;
    expect(warning).toBe(DELETE_WARNING);
    expect(warning).toMatch(/every user's working copy/);
    expect(warning).toMatch(/uncommitted changes and commits that were not pushed/);
    expect(warning).toMatch(/cannot be undone/);
  });

  it("needs the project's name typed (case included) before it deletes, then deletes once", async () => {
    const dialog = await open();
    const confirm = within(dialog).getByRole("button", { name: "Delete project" }) as HTMLButtonElement;
    expect(confirm.disabled).toBe(true);
    await userEvent.type(within(dialog).getByRole("textbox"), "SHOP");
    expect(confirm.disabled).toBe(true);
    await userEvent.clear(within(dialog).getByRole("textbox"));
    await userEvent.type(within(dialog).getByRole("textbox"), "shop");
    expect(confirm.disabled).toBe(false);
    expect(server.projectDeleted).toBe(false);
    await userEvent.click(confirm);
    await waitFor(() => expect(server.projectDeleted).toBe(true), LONG);
  });

  it("cancel deletes nothing", async () => {
    const dialog = await open();
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(server.projectDeleted).toBe(false);
  });
});

describe("project form engine support", () => {
  const dbt = ["dbt:read", "dbt:manage", "dbt:develop"];
  const connections = [
    { id: "db1", name: "Trino prod", engine: "trino", delegated: true },
    { id: "db2", name: "StarRocks dev", engine: "starrocks", delegated: true },
    { id: "db3", name: "Postgres app", engine: "postgres", delegated: true },
  ];
  const pickEngine = async (name: RegExp) => {
    await userEvent.click(screen.getByRole("combobox", { name: "Engine" }));
    await userEvent.click(await screen.findByRole("option", { name }));
  };

  it("offers Trino and StarRocks connections with their engine label and leaves other engines out with the reason", async () => {
    renderSettings({ permissions: dbt, connections });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await userEvent.click(screen.getByRole("combobox", { name: "Engine" }));
    expect(await screen.findByRole("option", { name: "Trino prod · Trino" })).toBeTruthy();
    expect(screen.getByRole("option", { name: "StarRocks dev · StarRocks" })).toBeTruthy();
    expect(screen.queryByRole("option", { name: /Postgres app/ })).toBeNull();
    expect(screen.getByText(/Only Trino and StarRocks connections/)).toBeTruthy();
  });

  it("explains on a StarRocks project that Studio sessions and safe publish are not available", async () => {
    renderSettings({ permissions: dbt, connections: [{ id: "db1", name: "StarRocks dev", engine: "starrocks", delegated: true }], engineKind: "starrocks" });
    await screen.findByDisplayValue("shop", undefined, LONG);
    const note = await screen.findByTestId("engine-limits");
    expect(note.textContent).toMatch(/Studio sessions/);
    expect(note.textContent).toMatch(/personal schema/);
    expect(note.textContent).toMatch(/Write-audit-publish \(safe publish\) is not available on StarRocks projects/);
  });

  it("claims nothing about the adapter while the selected connection's flags are unknown", async () => {
    renderSettings({ permissions: dbt, connections });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await pickEngine(/StarRocks dev/);
    await waitFor(() => expect(screen.queryByTestId("engine-limits")).toBeNull());
    expect(screen.getByText("The catalog dbt builds in.")).toBeTruthy();
  });

  it("sends the selected StarRocks connection as engine_database_id when switching a project from Trino", async () => {
    renderSettings({ permissions: dbt, connections });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await pickEngine(/StarRocks dev/);
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(server.calls.some((c) => c.method === "PATCH")).toBe(true), LONG);
    expect(server.calls.find((c) => c.method === "PATCH")?.body).toMatchObject({ engine_database_id: "db2" });
  });

  it("drops the probe's capability claim when another connection of the same kind is selected", async () => {
    renderSettings({
      permissions: dbt,
      connections: [
        { id: "db1", name: "Trino Ranger", engine: "trino", delegated: true },
        { id: "db2", name: "Trino plain", engine: "trino", delegated: true },
      ],
      engineKind: "trino",
    });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: "Test connection" }));
    const status = await screen.findByRole("status", undefined, LONG);
    expect(status.textContent).toMatch(/Studio sessions: available/);
    expect(screen.getByText("Each developer gets a personal schema inside it.")).toBeTruthy();
    await pickEngine(/Trino plain/);
    await waitFor(() => expect(screen.queryByTestId("engine-limits")).toBeNull());
    expect(screen.getByText("The catalog dbt builds in.")).toBeTruthy();
    expect(screen.queryByText(/personal schema inside/)).toBeNull();
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("after probing a Trino connection, selecting StarRocks does not reuse the probe's flags", async () => {
    renderSettings({
      permissions: dbt,
      connections: [
        { id: "db1", name: "Trino prod", engine: "trino", delegated: true },
        { id: "db2", name: "StarRocks dev", engine: "starrocks", delegated: true },
      ],
      engineKind: "trino",
    });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: "Test connection" }));
    const status = await screen.findByRole("status", undefined, LONG);
    expect(status.textContent).toMatch(/Studio sessions: available/);
    await pickEngine(/StarRocks dev/);
    await waitFor(() => expect(screen.queryByTestId("engine-limits")).toBeNull());
    expect(screen.getByText("The catalog dbt builds in.")).toBeTruthy();
    expect(screen.queryByText(/personal schema inside/)).toBeNull();
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("shows the capability lines from test-connection for a StarRocks project", async () => {
    renderSettings({ permissions: dbt, connections, engineKind: "starrocks" });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: "Test connection" }));
    const status = await screen.findByRole("status", undefined, LONG);
    expect(status.textContent).toMatch(/Studio sessions: not available/);
    expect(status.textContent).toMatch(/Write-audit-publish: not available/);
    expect(status.textContent).toMatch(/Data diff: available/);
    expect(status.textContent).toMatch(/Preview: available/);
  });

  it("attributes a probe to the saved connection, not the one picked when Test is clicked", async () => {
    renderSettings({
      permissions: dbt,
      connections: [
        { id: "db1", name: "Trino Ranger", engine: "trino", delegated: true },
        { id: "db2", name: "Trino plain", engine: "trino", delegated: true },
      ],
      engineKind: "trino",
    });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await pickEngine(/Trino plain/);
    expect(screen.getByText("The catalog dbt builds in.")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Test connection" }));
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/test-connection"))).toBe(true), LONG);
    await waitFor(() => expect(screen.getByRole("button", { name: "Test connection" })).toBeTruthy(), LONG);
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.getByText("The catalog dbt builds in.")).toBeTruthy();
    await pickEngine(/Trino Ranger/);
    const status = await screen.findByRole("status", undefined, LONG);
    expect(status.textContent).toMatch(/Studio sessions: available/);
    expect(screen.getByText("Each developer gets a personal schema inside it.")).toBeTruthy();
  });

  it("shows a probe failure inline and clears the previous probe result", async () => {
    renderSettings({ permissions: dbt, connections, engineKind: "trino" });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: "Test connection" }));
    await screen.findByRole("status", undefined, LONG);
    await waitFor(() => expect(screen.getByRole("button", { name: "Test connection" })).toBeTruthy(), LONG);
    server.failNext.set("POST /test-connection", { status: 500, body: { error: "The engine did not answer." } });
    await userEvent.click(screen.getByRole("button", { name: "Test connection" }));
    const alert = await screen.findByRole("alert", undefined, LONG);
    expect(alert.textContent).toBe(SERVER_ERROR_TEXT);
    expect(screen.queryByRole("status")).toBeNull();
  });
  it("keeps the legacy personal-schema line from test-connection and claims nothing else when flags are absent (old server)", async () => {
    renderSettings({ permissions: dbt, connections, engineKind: "trino", projectCapabilities: null, omitTestCapabilities: true });
    await screen.findByDisplayValue("shop", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: "Test connection" }));
    const status = await screen.findByRole("status", undefined, LONG);
    expect(status.textContent).toMatch(/Personal schemas: supported/);
    expect(screen.queryByTestId("engine-limits")).toBeNull();
  });

  it("shows the server's 400 message inline when the chosen connection's engine is not supported", async () => {
    renderSettings({ permissions: dbt });
    await screen.findByDisplayValue("shop", undefined, LONG);
    server.failNext.set("PATCH ", { status: 400, body: { error: "engine_database_id: dbt supports Trino and StarRocks, not postgres", code: "invalid_input" } });
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    const alert = await screen.findByRole("alert", undefined, LONG);
    expect(alert.textContent).toBe("engine_database_id: dbt supports Trino and StarRocks, not postgres");
  });

  it("shows the 422 personal_schema_unsupported message inline for a Trino connection without Ranger", async () => {
    renderSettings({ permissions: dbt });
    await screen.findByDisplayValue("shop", undefined, LONG);
    server.failNext.set("PATCH ", { status: 422, body: { error: "this engine cannot enforce a personal schema; dbt sessions need a Ranger-compiled profile", code: "personal_schema_unsupported" } });
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    const alert = await screen.findByRole("alert", undefined, LONG);
    expect(alert.textContent).toBe("This engine cannot give you a personal schema. Choose a Trino engine that Ranger controls.");
  });

  it("shows the 422 wap_unsupported_engine message inline when the engine changes on a project with safe publish on", async () => {
    renderSettings({ permissions: dbt });
    await screen.findByDisplayValue("shop", undefined, LONG);
    server.failNext.set("PATCH ", { status: 422, body: { error: "write-audit-publish is not available on this project's engine: it cannot rename a table into another schema", code: "wap_unsupported_engine" } });
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    const alert = await screen.findByRole("alert", undefined, LONG);
    expect(alert.textContent).toBe("Write-audit-publish (safe publish) is not available on StarRocks projects: StarRocks cannot move a table into another schema.");
  });

  it("offers StarRocks connections on the new project form and claims no adapter limits before the server answers", async () => {
    renderSettings({ permissions: dbt, connections }, null, "new");
    expect(await screen.findByLabelText(/Repository/i, undefined, LONG)).toBeTruthy();
    await pickEngine(/StarRocks dev/);
    // A project that does not exist yet carries no capabilities, and nothing probes the picker: no claim.
    expect(screen.queryByTestId("engine-limits")).toBeNull();
    expect(screen.getByText("The catalog dbt builds in.")).toBeTruthy();
  });
});

describe("new project form", () => {
  it("names what is missing beside the disabled Create button", async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"] }, null, "new");
    const hint = await screen.findByTestId("project-missing", undefined, LONG);
    expect(hint.textContent).toMatch(/^Fill in: .*Name/);
    expect(screen.getByRole("button", { name: /^Create/ })).toBeDisabled();
  });
});

describe("project form DAG folder", () => {
  const open = async (airflow: boolean) => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"] }, null, `${PROJECT}/settings`, (s) => (s.airflowEnabled = airflow));
    await screen.findByDisplayValue("shop", undefined, LONG);
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/airflow"))).toBe(true), LONG);
  };
  const patch = () => server.calls.find((c) => c.method === "PATCH")?.body as Record<string, unknown>;

  it("is not there with Airflow switched off, and a save leaves the folder alone", async () => {
    await open(false);
    expect(screen.queryByLabelText("DAG folder")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(patch()).toBeDefined(), LONG);
    expect(patch()).not.toHaveProperty("dags_folder");
  });

  it("is saved when Airflow is on", async () => {
    await open(true);
    const field = await screen.findByLabelText("DAG folder", undefined, LONG);
    await userEvent.clear(field);
    await userEvent.type(field, "orchestration/dags");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(patch()).toHaveProperty("dags_folder", "orchestration/dags"), LONG);
  });

  it("shows the server's 400 at the field", async () => {
    await open(true);
    const field = await screen.findByLabelText("DAG folder", undefined, LONG);
    const msg = "dags_folder must be a relative path inside the project";
    server.failNext.set("PATCH ", { status: 400, body: { error: msg, code: "validation" } });
    await userEvent.type(field, "..");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(field).toHaveAccessibleDescription(msg), LONG);
    expect(field).toHaveAttribute("aria-invalid", "true");
    expect(screen.getAllByText(msg)).toHaveLength(1);
  });

  it("drops the server's answer once the folder is edited", async () => {
    await open(true);
    const field = await screen.findByLabelText("DAG folder", undefined, LONG);
    const msg = "dags_folder must be a relative path inside the project";
    server.failNext.set("PATCH ", { status: 400, body: { error: msg, code: "validation" } });
    await userEvent.type(field, "..");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(field).toHaveAccessibleDescription(msg), LONG);
    await userEvent.type(field, "x");
    expect(screen.queryByText(msg)).toBeNull();
    expect(field).toHaveAttribute("aria-invalid", "false");
  });
});
