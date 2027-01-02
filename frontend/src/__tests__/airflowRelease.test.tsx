import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import { queryClient } from "@/api/queryClient";
import type { Me } from "@/api/hooks";
import { canEnterControlPlane } from "@/auth/appAccess";
import { AuthContext } from "@/auth/useAuth";
import { Sidebar } from "@/components/layout/Sidebar";
import { TooltipProvider } from "@/components/ui/tooltip";
import AirflowSettings from "@/routes/explore/settings/AirflowSettings";
import { wsEnvironment, wsView } from "@/routes/control-plane/airflow/__tests__/airflowMock";
import { fakeApi, renderAt } from "@/routes/control-plane/airflow/__tests__/harness";

/** What leads to the Airflow page, with the release switch off and on. */
const release = vi.hoisted(() => ({ on: false }));
vi.mock("@/lib/releasedFeatures", () => ({
  get AIRFLOW_RELEASED() {
    return release.on;
  },
}));

const me = (permissions: string[], platform_roles: string[] = []): Me => ({
  user_id: "u1",
  email: "u1@example.com",
  platform_roles,
  permissions,
});
const ADMIN = me([], ["platform_admin"]);

function sidebar(as: Me) {
  vi.stubGlobal("fetch", vi.fn(() => new Promise<Response>(() => {})));
  render(
    <QueryClientProvider client={new QueryClient()}>
      <AuthContext.Provider value={{ me: as, isLoading: false }}>
        <TooltipProvider>
          <MemoryRouter initialEntries={["/control-plane/users"]}>
            <Sidebar collapsed={false} onToggle={vi.fn()} />
          </MemoryRouter>
        </TooltipProvider>
      </AuthContext.Provider>
    </QueryClientProvider>,
  );
}

/** The real route table; only `/api/auth/me` answers. Returns the path `/control-plane` ends on. */
async function landing(as: Me) {
  vi.stubGlobal(
    "fetch",
    vi.fn((input: RequestInfo | URL) =>
      String(input) === "/api/auth/me"
        ? Promise.resolve(new Response(JSON.stringify(as), { status: 200, headers: { "content-type": "application/json" } }))
        : Promise.reject(new Error("no network in test")),
    ),
  );
  window.history.pushState({}, "", "/control-plane");
  render(<App />);
  await waitFor(() => expect(window.location.pathname).not.toBe("/control-plane"), { timeout: 4000 });
  return window.location.pathname;
}

async function settingsWithNoInstance() {
  fakeApi({
    "GET /me/workspaces": [{ id: "w1", slug: "sales", name: "Sales", status: "active", features: ["dbt"], permissions: ["dbt:environment:read"] }],
    "GET /ws/sales/airflow": wsView({ instances: [], environments: [wsEnvironment()] }),
  });
  renderAt("/explore/sales/settings/airflow", "/explore/:workspace/settings/airflow", <AirflowSettings />, ["airflow:read", "airflow:manage"]);
  await screen.findByText("No Airflow instance yet");
}

beforeEach(() => {
  release.on = false;
  localStorage.clear();
});

afterEach(() => {
  cleanup();
  queryClient.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  window.history.replaceState({}, "", "/");
});

describe("Airflow before its release", () => {
  it("has no sidebar entry, also for a platform admin", () => {
    sidebar(ADMIN);
    expect(screen.getByRole("link", { name: "Engines" })).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Airflow" })).not.toBeInTheDocument();
  });

  it("does not open Control Plane for someone who only holds airflow:read", () => {
    expect(canEnterControlPlane(me(["airflow:read"]))).toBe(false);
  });

  it("is not where Control Plane lands", async () => {
    expect(await landing(me(["airflow:read", "catalog_registry:read"]))).toBe("/control-plane/catalogs");
  }, 15_000);

  it("is not linked from the workspace settings section", async () => {
    await settingsWithNoInstance();
    expect(screen.queryByRole("link", { name: "Create one in Control Plane" })).not.toBeInTheDocument();
  });
});

describe("Airflow once released", () => {
  beforeEach(() => {
    release.on = true;
  });

  it("has its sidebar entry for airflow:read", () => {
    sidebar(me(["airflow:read"]));
    expect(screen.getByRole("link", { name: "Airflow" })).toHaveAttribute("href", "/control-plane/airflow");
  });

  it("opens Control Plane for airflow:read and lands there", async () => {
    expect(canEnterControlPlane(me(["airflow:read"]))).toBe(true);
    expect(await landing(me(["airflow:read", "catalog_registry:read"]))).toBe("/control-plane/airflow");
  }, 15_000);

  it("is linked from the workspace settings section", async () => {
    await settingsWithNoInstance();
    expect(screen.getByRole("link", { name: "Create one in Control Plane" })).toHaveAttribute("href", "/control-plane/airflow");
  });
});
