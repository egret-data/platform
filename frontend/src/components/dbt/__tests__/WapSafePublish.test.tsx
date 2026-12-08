import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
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
const DEPLOYER = [...READ, "dbt:deploy"];
const POLICY = [...READ, "dbt:policy:manage"];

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
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 2, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
  ...over,
});
const release = (n: number, over: Record<string, unknown> = {}) => ({
  id: `rel${n}`,
  number: n,
  label: `r${n}`,
  sha: `${n}`.repeat(40).slice(0, 40),
  created_at: "2026-12-05T08:00:00Z",
  created_by: null,
  dbt_version: "1.9.4",
  change_requests: [],
  running_in: [],
  source: "ci",
  ...over,
});

function open(path: string, permissions: string[], seed?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  seed?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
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
    </QueryClientProvider>,
  );
}
const sent = (method: string, suffix: string) => server.calls.filter((c) => c.method === method && c.path.endsWith(suffix));


describe("Safe publish (WAP) on the Environments tab", () => {
  const seed = (s: FakeDbtServer) => s.environments.push(env({ release_id: "rel1" }));

  it("shows the state and the plain-words explanation to everyone who sees environments, with no switch", async () => {
    open(`${PROJECT}?tab=environments`, READ, seed);
    expect(await screen.findByTestId("wap-state-prod", undefined, LONG)).toHaveTextContent("Off");
    expect(screen.getByTestId("wap-explainer").textContent).toContain("Readers never see half-built data");
    expect(screen.queryByRole("switch")).toBeNull();
  });

  it("offers the switch only with dbt:policy:manage and sends PUT /wap (guard: dbt:policy:manage)", async () => {
    open(`${PROJECT}?tab=environments`, POLICY, seed);
    const sw = await screen.findByRole("switch", { name: /Safe publish \(write–audit–publish\) for prod/ }, LONG);
    await userEvent.click(sw);
    await waitFor(() => expect(sent("PUT", "/environments/env1/wap")).toHaveLength(1), LONG);
    expect(sent("PUT", "/environments/env1/wap")[0].body).toEqual({ enabled: true });
    expect(await screen.findByText("On, not adopted yet", undefined, LONG)).toBeTruthy();
    expect(screen.getByText("The first deployment moves the existing tables.")).toBeTruthy();
  });

  it("shows the adopted state", async () => {
    open(`${PROJECT}?tab=environments`, READ, (s) => s.environments.push(env({ wap: { enabled: true, adopted: true } })));
    expect(await screen.findByTestId("wap-state-prod", undefined, LONG)).toHaveTextContent(/^On$/);
  });
});

describe("Deploying into a safe-publish environment", () => {
  const seed = (s: FakeDbtServer) => {
    s.environments.push(env({ release_id: "rel1", wap: { enabled: true, adopted: false } }));
    s.releases.push(release(2), release(1, { running_in: [{ environment_id: "env1", name: "prod" }] }));
  };
  async function startDeploy() {
    await userEvent.click(await screen.findByRole("button", { name: /Deploy release/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Environment" }));
    await userEvent.click(screen.getByRole("option", { name: "prod" }));
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Release" }));
    await userEvent.click(screen.getByRole("option", { name: /r2/ }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Deploy" }));
  }

  it("asks for confirmation on 409 wap_adoption_required, says both consequences, and resends with confirm_adopt (guard: 409)", async () => {
    open("deploy", DEPLOYER, seed);
    await startDeploy();
    const dialog = await screen.findByRole("dialog", undefined, LONG);
    await within(dialog).findByText(/Switch prod to safe publish/, undefined, LONG);
    const text = within(dialog).getByTestId("adopt-consequences").textContent ?? "";
    expect(text).toContain("about 1 second per model");
    expect(text).toContain("table does not exist");
    expect(text).toContain("marts__r2");
    expect(text).toContain("a view takes their place");
    expect(dialog.textContent).not.toContain("wap_adoption_required");
    // One primary action, plus Cancel.
    expect(within(dialog).getAllByRole("button").map((b) => b.textContent)).toEqual(expect.arrayContaining(["Cancel", "Move the tables and deploy"]));
    expect(sent("POST", "/environments/env1/deployments")).toHaveLength(1);
    expect(sent("POST", "/environments/env1/deployments")[0].body).not.toHaveProperty("confirm_adopt");
    await userEvent.click(within(dialog).getByRole("button", { name: "Move the tables and deploy" }));
    await waitFor(() => expect(sent("POST", "/environments/env1/deployments")).toHaveLength(2), LONG);
    expect(sent("POST", "/environments/env1/deployments")[1].body).toMatchObject({ release_id: "rel2", kind: "promote", confirm_adopt: true });
    expect(await screen.findByText("Timeline", undefined, LONG)).toBeTruthy();
  });

  it("does not resend when the confirmation is cancelled", async () => {
    open("deploy", DEPLOYER, seed);
    await startDeploy();
    const dialog = await screen.findByRole("dialog", undefined, LONG);
    await within(dialog).findByText(/Switch prod to safe publish/, undefined, LONG);
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(sent("POST", "/environments/env1/deployments")).toHaveLength(1);
  });

  it("asks nothing once the environment is adopted", async () => {
    open("deploy", DEPLOYER, (s) => {
      seed(s);
      s.environments[0] = env({ release_id: "rel1", wap: { enabled: true, adopted: true } });
    });
    await startDeploy();
    expect(await screen.findByText("Timeline", undefined, LONG)).toBeTruthy();
    expect(sent("POST", "/environments/env1/deployments")).toHaveLength(1);
  });
});
