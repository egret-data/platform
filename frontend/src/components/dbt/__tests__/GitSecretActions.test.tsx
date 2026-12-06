import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";
import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { toast } from "sonner";
import { GitSecretActions } from "@/routes/dbt/GitSecretActions";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }));
vi.setConfig({ testTimeout: 20000 });
const LONG = { timeout: 6000 };

let server: FakeDbtServer;
let queryClient: QueryClient;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function renderSettings(opts: ConstructorParameters<typeof FakeDbtServer>[0]) {
  server = new FakeDbtServer(opts);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  queryClient = client;
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}/settings`]}>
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
    </QueryClientProvider>,
  );
}

const PERMS = ["dbt:read", "dbt:manage", "dbt:develop"];
const sent = (method: string, suffix: string) => server.calls.filter((c) => c.method === method && c.path.endsWith(suffix));

async function openDialog() {
  await screen.findByDisplayValue("shop", undefined, LONG);
  await userEvent.click(await screen.findByRole("button", { name: "Add git secret" }, LONG));
  return screen.findByRole("dialog");
}

describe("git secret create and delete", () => {
  it("creates a token, selects it in the picker, and never keeps the value", async () => {
    renderSettings({ permissions: PERMS });
    const dlg = await openDialog();
    await userEvent.type(within(dlg).getByLabelText("Name"), "gitlab-pat");
    await userEvent.type(within(dlg).getByLabelText("Username"), "ci-bot");
    const field = within(dlg).getByLabelText("Personal access token") as HTMLInputElement;
    expect(field.type).toBe("password");
    await userEvent.type(field, "glpat-SECRET-VALUE");
    await userEvent.click(within(dlg).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(sent("POST", "/dbt/git-secrets")).toHaveLength(1), LONG);
    expect(sent("POST", "/dbt/git-secrets")[0].body).toEqual({
      name: "gitlab-pat",
      kind: "token",
      username: "ci-bot",
      value: "glpat-SECRET-VALUE",
    });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull(), LONG);
    expect(toast.success).toHaveBeenCalledWith("Git secret created");
    await userEvent.click(await screen.findByRole("combobox", { name: "Git secret" }, LONG));
    expect((await screen.findByRole("option", { name: /gitlab-pat · token/ }, LONG)).getAttribute("aria-selected")).toBe("true");
    await userEvent.keyboard("{Escape}");
    expect(document.body.textContent).not.toContain("glpat-SECRET-VALUE");
    await userEvent.click(screen.getByRole("button", { name: "Add git secret" }));
    expect(((await screen.findByLabelText("Personal access token")) as HTMLInputElement).value).toBe("");
    // The dialog's submit must not save the project behind it.
    expect(sent("PATCH", "")).toHaveLength(0);
  });

  it("creates a deploy key: a multi-line private key, no username", async () => {
    renderSettings({ permissions: PERMS });
    const dlg = await openDialog();
    await userEvent.type(within(dlg).getByLabelText("Name"), "key2");
    await userEvent.click(within(dlg).getByRole("combobox", { name: "Kind" }));
    await userEvent.click(screen.getByRole("option", { name: /Deploy key/ }));
    expect(within(dlg).queryByLabelText("Username")).toBeNull();
    await userEvent.type(within(dlg).getByLabelText("Private key"), "line1{enter}line2");
    await userEvent.click(within(dlg).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(sent("POST", "/dbt/git-secrets")).toHaveLength(1), LONG);
    expect(sent("POST", "/dbt/git-secrets")[0].body).toEqual({ name: "key2", kind: "deploy_key", username: null, value: "line1\nline2" });
  });

  it("does not send a token without a username or a value", async () => {
    renderSettings({ permissions: PERMS });
    const dlg = await openDialog();
    await userEvent.type(within(dlg).getByLabelText("Name"), "x");
    await userEvent.click(within(dlg).getByRole("button", { name: "Create" }));
    expect(await within(dlg).findByText("Username is required for a token.")).toBeTruthy();
    await userEvent.type(within(dlg).getByLabelText("Username"), "u");
    await userEvent.click(within(dlg).getByRole("button", { name: "Create" }));
    expect(await within(dlg).findByText("Paste the personal access token.")).toBeTruthy();
    expect(sent("POST", "/dbt/git-secrets")).toHaveLength(0);
  });

  it("explains 409 secret_name_taken by its code, and empties the value field", async () => {
    renderSettings({ permissions: PERMS });
    const dlg = await openDialog();
    await userEvent.type(within(dlg).getByLabelText("Name"), "github-pat");
    await userEvent.type(within(dlg).getByLabelText("Username"), "u");
    await userEvent.type(within(dlg).getByLabelText("Personal access token"), "tok");
    await userEvent.click(within(dlg).getByRole("button", { name: "Create" }));
    expect(await within(dlg).findByText(/secret with this name already exists/, undefined, LONG)).toBeTruthy();
    expect((within(dlg).getByLabelText("Personal access token") as HTMLInputElement).value).toBe("");
  });

  it("explains 403 git_secret_bind_forbidden separately from a missing dbt:manage", async () => {
    renderSettings({ permissions: PERMS });
    server.bindForbidden = true;
    const dlg = await openDialog();
    await userEvent.type(within(dlg).getByLabelText("Name"), "n");
    await userEvent.type(within(dlg).getByLabelText("Username"), "u");
    await userEvent.type(within(dlg).getByLabelText("Personal access token"), "tok");
    await userEvent.click(within(dlg).getByRole("button", { name: "Create" }));
    expect(await within(dlg).findByText(/not use workspace secrets \(secret:use\)/, undefined, LONG)).toBeTruthy();
  });

  async function selectAndDelete(name: RegExp, typed: string) {
    await screen.findByDisplayValue("shop", undefined, LONG);
    await userEvent.click(await screen.findByRole("combobox", { name: "Git secret" }, LONG));
    await userEvent.click(await screen.findByRole("option", { name }));
    await userEvent.click(screen.getByRole("button", { name: /^Delete github-pat$|^Delete deploy-key$/ }));
    const dlg = await screen.findByRole("alertdialog");
    await userEvent.type(within(dlg).getByRole("textbox"), typed);
    await userEvent.click(within(dlg).getByRole("button", { name: "Delete" }));
  }

  it("deletes the selected secret and falls back to None", async () => {
    renderSettings({ permissions: PERMS });
    await selectAndDelete(/github-pat/, "github-pat");
    await waitFor(() => expect(sent("DELETE", "/dbt/git-secrets/sec1")).toHaveLength(1), LONG);
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Git secret deleted"), LONG);
    await waitFor(() => expect(screen.getByRole("combobox", { name: "Git secret" }).textContent).toMatch(/None/), LONG);
    await userEvent.click(screen.getByRole("combobox", { name: "Git secret" }));
    expect(screen.queryByRole("option", { name: /github-pat/ })).toBeNull();
  });

  it("explains 409 secret_in_use by its code and keeps the secret", async () => {
    renderSettings({ permissions: PERMS });
    server.inUseSecrets.add("sec1");
    await selectAndDelete(/github-pat/, "github-pat");
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith(expect.stringMatching(/project still uses this git secret/)), LONG);
    expect(screen.getByRole("combobox", { name: "Git secret" }).textContent).toMatch(/github-pat/);
  });

  it("keeps no secret value in the mutation cache after a failed create and after a create", async () => {
    renderSettings({ permissions: PERMS });
    // The value is write-only: react-query would otherwise hold the request's `variables` until gcTime.
    const held = () => queryClient.getMutationCache().getAll().filter((m) => JSON.stringify(m.state.variables ?? null).includes("SECRET-VALUE"));
    const dlg = await openDialog();
    await userEvent.type(within(dlg).getByLabelText("Name"), "github-pat");
    await userEvent.type(within(dlg).getByLabelText("Username"), "u");
    await userEvent.type(within(dlg).getByLabelText("Personal access token"), "SECRET-VALUE");
    await userEvent.click(within(dlg).getByRole("button", { name: "Create" }));
    await screen.findByText(/secret with this name already exists/, undefined, LONG);
    await waitFor(() => expect(held()).toHaveLength(0), LONG);
    await userEvent.clear(within(dlg).getByLabelText("Name"));
    await userEvent.type(within(dlg).getByLabelText("Name"), "fresh-one");
    await userEvent.type(within(dlg).getByLabelText("Personal access token"), "SECRET-VALUE");
    await userEvent.click(within(dlg).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Git secret created"), LONG);
    await waitFor(() => expect(held()).toHaveLength(0), LONG);
  });
});

describe("who is offered the create and delete buttons", () => {
  function renderActions(canManage: boolean) {
    const client = new QueryClient();
    return render(
      <QueryClientProvider client={client}>
        <GitSecretActions ws={WS} canManage={canManage} selected="sec1" selectedName="github-pat" onCreated={() => {}} onDeleted={() => {}} />
      </QueryClientProvider>,
    );
  }

  it("renders nothing when canManage is false", () => {
    const { container } = renderActions(false);
    expect(container.textContent).toBe("");
    expect(screen.queryByRole("button", { name: "Add git secret" })).toBeNull();
  });

  it("offers Add and Delete when canManage is true", () => {
    renderActions(true);
    expect(screen.getByRole("button", { name: "Add git secret" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Delete github-pat" })).toBeTruthy();
  });
});
