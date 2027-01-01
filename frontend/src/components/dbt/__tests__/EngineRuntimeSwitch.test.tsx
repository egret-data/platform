import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/sonner";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const READ = ["dbt:read", "dbt:environment:read", "dbt:release:read", "dbt:job:read", "dbt:run:read"];
const MANAGE = [...READ, "dbt:environment:manage"];
const LABEL = /Run scheduled pipelines step by step in prod/;

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const env = (over: Record<string, unknown> = {}) => ({
  id: "env1",
  project_id: PROJECT,
  name: "prod",
  kind: "deployment",
  deployment_type: "production",
  git_ref: null,
  target_catalog: "analytics",
  target_schema: "marts",
  dbt_version: "1.9.4",
  env_vars: {},
  run_as: { principal: "svc" },
  job_count: 0,
  state: null,
  release_id: null,
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 0, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
  wap: { enabled: false, adopted: false },
  ...over,
});

function open(permissions: string[], seed?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  seed?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}?tab=environments`]}>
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
const patches = () => server.calls.filter((c) => c.method === "PATCH" && c.path.endsWith("/environments/env1"));

describe("Step-by-step switch on the Environments tab", () => {
  it("shows the state read-only, with no switch, without dbt:environment:manage", async () => {
    open(READ, (s) => s.environments.push(env({ engine_runtime: true })));
    const row = await screen.findByTestId("engine-runtime-prod", undefined, LONG);
    expect(row).toHaveTextContent("Scheduled pipelines run on Egret's pipeline engine");
    expect(row).toHaveAttribute("data-state", "on");
    expect(screen.queryByRole("switch", { name: LABEL })).toBeNull();
    expect(screen.getByTestId("engine-runtime-explainer").textContent).toContain("whether a schedule, Run now, a rerun, a backfill or an asset starts them");
  });

  it("reads off when the server omits the field", async () => {
    open(READ, (s) => s.environments.push(env()));
    expect(await screen.findByTestId("engine-runtime-prod", undefined, LONG)).toHaveAttribute("data-state", "off");
  });

  it("offers the switch with dbt:environment:manage, off by default, and sends PATCH { engine_runtime: true }", async () => {
    open(MANAGE, (s) => s.environments.push(env()));
    const sw = await screen.findByRole("switch", { name: LABEL }, LONG);
    expect(sw).toHaveAttribute("aria-checked", "false");
    await userEvent.click(sw);
    await waitFor(() => expect(patches()).toHaveLength(1), LONG);
    expect(patches()[0].body).toEqual({ engine_runtime: true });
    expect(await screen.findByText(/will run on Egret's pipeline engine within a few minutes/, undefined, LONG)).toBeTruthy();
    await waitFor(() => expect(screen.getByRole("switch", { name: LABEL })).toHaveAttribute("aria-checked", "true"), LONG);
  });

  it("turning it off sends PATCH { engine_runtime: false }", async () => {
    open(MANAGE, (s) => s.environments.push(env({ engine_runtime: true })));
    const sw = await screen.findByRole("switch", { name: LABEL }, LONG);
    expect(sw).toHaveAttribute("aria-checked", "true");
    await userEvent.click(sw);
    await waitFor(() => expect(patches()).toHaveLength(1), LONG);
    expect(patches()[0].body).toEqual({ engine_runtime: false });
    expect(await screen.findByText(/will stop running on Egret's pipeline engine within a few minutes/, undefined, LONG)).toBeTruthy();
  });

  it("a failed save toasts the server's reason and leaves the switch where it was", async () => {
    open(MANAGE, (s) => {
      s.environments.push(env());
      s.failAlways.set("PATCH /environments/env1", { status: 403, body: { error: "missing dbt:environment:manage", code: "forbidden" } });
    });
    const sw = await screen.findByRole("switch", { name: LABEL }, LONG);
    await userEvent.click(sw);
    await waitFor(() => expect(patches()).toHaveLength(1), LONG);
    expect(await screen.findByText(/dbt:environment:manage/, undefined, LONG)).toBeTruthy();
    await waitFor(() => expect(screen.getByRole("switch", { name: LABEL })).toHaveAttribute("aria-checked", "false"), LONG);
  });
});
