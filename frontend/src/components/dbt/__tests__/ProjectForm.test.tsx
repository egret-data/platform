import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";
import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { DELETE_WARNING } from "@/routes/dbt/ProjectForm";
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

function renderSettings(opts: ConstructorParameters<typeof FakeDbtServer>[0]) {
  server = new FakeDbtServer(opts);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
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

  it("explains a 403 on save when a secret is attached (secret:read is separate)", async () => {
    renderSettings({ permissions: ["dbt:read", "dbt:manage", "dbt:develop"] });
    await screen.findByDisplayValue("shop", undefined, LONG);
    server.failNext.set("PATCH ", { status: 403, body: { error: "forbidden" } });
    await userEvent.click(screen.getByRole("combobox", { name: "Git secret" }));
    await userEvent.click(await screen.findByRole("option", { name: /github-pat/ }));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect((await screen.findByRole("alert", undefined, LONG)).textContent).toMatch(/secret:read/);
    expect(screen.getByRole("alert").textContent).toMatch(/choose "None"/);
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
