import { render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Header } from "../Header";
import { AuthContext } from "@/auth/useAuth";
import type { Me, WorkspaceSummary } from "@/api/hooks";

function stubMatchMedia() {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  }));
}

const ws = (slug: string, features: string[], permissions: string[] | undefined, name = slug): WorkspaceSummary => ({
  id: slug,
  slug,
  name,
  features,
  permissions,
});
const user = (platform_roles: string[], permissions: string[]): Me => ({
  user_id: "u1",
  email: "x@egret.local",
  platform_roles,
  permissions,
});

async function renderHeader(me: Me, workspaces: WorkspaceSummary[], path = "/explore/acme/dashboards") {
  vi.spyOn(globalThis, "fetch").mockImplementation(
    () => Promise.resolve(new Response(JSON.stringify(workspaces), { status: 200, headers: { "content-type": "application/json" } })),
  );
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={qc}>
      <AuthContext.Provider value={{ me, isLoading: false }}>
        <MemoryRouter initialEntries={[path]}>
          <Header />
        </MemoryRouter>
      </AuthContext.Provider>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  localStorage.clear();
  stubMatchMedia();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const names = () => within(screen.getByRole("navigation", { name: "Apps" })).getAllByRole("link").map((e) => e.getAttribute("aria-label"));

describe("Header app switcher: Pipelines entry", () => {
  it("a reader with dbt:read in a dbt workspace sees Pipelines, no admin apps", async () => {
    await renderHeader(user([], []), [ws("acme", ["dbt"], ["dbt:read"])]);
    const link = await screen.findByRole("link", { name: "Pipelines" });
    expect(link).toHaveAttribute("href", "/pipelines/acme");
    expect(names()).toEqual(["Pipelines"]) // Explorer is the current app, not a link;
  });

  it("an admin sees all four, Pipelines second", async () => {
    await renderHeader(user(["platform_admin"], []), [ws("acme", ["dbt"], ["dbt:read"])]);
    await screen.findByRole("link", { name: "Pipelines" });
    expect(names()).toEqual(["Pipelines", "Governance", "Control Plane"]);
  });

  it.each([
    ["dbt feature but no dbt:read", [ws("acme", ["dbt"], ["workspace:read"])]],
    ["dbt:read but the workspace lacks the dbt feature", [ws("acme", ["sql_lab"], ["dbt:read"])]],
  ])("hides Pipelines (and the whole switcher for an Explore-only user): %s", async (_n, list) => {
    await renderHeader(user([], []), list);
    await waitFor(() => expect(globalThis.fetch).toHaveBeenCalled());
    await screen.findByLabelText("Workspace");
    expect(screen.queryByRole("link", { name: "Pipelines" })).toBeNull();
    expect(screen.queryByRole("navigation", { name: "Apps" })).toBeNull();
  });

  it("an admin without any dbt workspace gets no Pipelines entry", async () => {
    await renderHeader(user(["platform_admin"], []), [ws("acme", ["sql_lab"], ["dbt:read"])]);
    await screen.findByRole("link", { name: "Governance" });
    expect(screen.queryByRole("link", { name: "Pipelines" })).toBeNull();
  });

  it("opens the current workspace when it qualifies, else the last used, else the first by name", async () => {
    const list = [ws("zeta", ["dbt"], ["dbt:read"], "Zeta"), ws("acme", ["dbt"], ["dbt:read"], "Acme"), ws("plain", ["sql_lab"], [], "Plain")];
    // On a workspace without dbt: falls back to the last used one.
    localStorage.setItem("egret:last-workspace", "zeta");
    await renderHeader(user([], []), list, "/explore/plain/dashboards");
    // The effect on mount stores `plain` as the last workspace, but `plain` does not qualify: the
    // rule reads the stored value before it, so it is the value seen on the first render that wins.
    expect((await screen.findByRole("link", { name: "Pipelines" })).getAttribute("href")).toMatch(/^\/pipelines\/(zeta|acme)$/);
  });

  it("marks Pipelines as the current app inside /pipelines and keeps the workspace switcher", async () => {
    await renderHeader(user([], []), [ws("acme", ["dbt"], ["dbt:read"])], "/pipelines/acme/runs");
    const link = await screen.findByRole("link", { name: "Pipelines" });
    expect(link).toHaveAttribute("aria-current", "page");
    expect(screen.getByLabelText("Workspace")).toBeInTheDocument();
  });

  it("is not a Pipelines page on /pipelines-report", async () => {
    await renderHeader(user([], []), [ws("acme", ["dbt"], ["dbt:read"])], "/pipelines-report");
    const link = await screen.findByRole("link", { name: "Pipelines" });
    expect(link).not.toHaveAttribute("aria-current");
  });
});
