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
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { frontRollout } from "@/routes/dbt/deploy/rollout/__tests__/fakeRollout";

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
const deployment = (id: string, over: Record<string, unknown> = {}) => ({
  id,
  environment_id: "env1",
  release_id: "rel2",
  from_release_id: "rel1",
  kind: "promote",
  status: "active",
  note: null,
  required_approvals: 0,
  updated_at: "2026-12-06T07:00:00Z",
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
  frontRollout(server, (name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[path.includes("/deployments/") ? `/pipelines/${WS}/${path}` : `/explore/${WS}/dbt/${path}`]}>
          <Routes>
            <Route
              path="/pipelines/:workspace/*"
              element={
                <RequireFeature feature="dbt">
                  <PipelinesRoutes />
                </RequireFeature>
              }
            />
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

describe("Safe publish (WAP) on StarRocks", () => {
  const seed = (s: FakeDbtServer) => {
    s.engineKind = "starrocks";
    s.environments.push(env({ release_id: "rel1" }));
  };

  it("disables the switch and says why, and sends nothing when clicked", async () => {
    open(`${PROJECT}?tab=environments`, POLICY, seed);
    const sw = (await screen.findByRole("switch", { name: /Safe publish/ }, LONG)) as HTMLButtonElement;
    expect(sw.disabled).toBe(true);
    expect(await screen.findByText(/Write-audit-publish \(safe publish\) is not available on StarRocks projects/, undefined, LONG)).toBeTruthy();
    await userEvent.click(sw);
    expect(sent("PUT", "/environments/env1/wap")).toHaveLength(0);
  });

  it("follows a project whose flags say safe publish is unavailable, whatever the engine is called", async () => {
    open(`${PROJECT}?tab=environments`, POLICY, (s) => {
      s.engineKind = "duckdb";
      s.projectCapabilities = { personal_schema: true, write_audit_publish: false, data_diff: true, preview: true };
      s.environments.push(env({ release_id: "rel1" }));
    });
    const sw = (await screen.findByRole("switch", { name: /Safe publish/ }, LONG)) as HTMLButtonElement;
    expect(sw.disabled).toBe(true);
    expect(await screen.findByText(/not available on StarRocks projects/, undefined, LONG)).toBeTruthy();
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

describe("Safe publish steps on the deployment page", () => {
  const seed = (dep: Record<string, unknown>) => (s: FakeDbtServer) => {
    s.environments.push(env({ release_id: "rel1", wap: { enabled: true, adopted: true } }));
    s.releases.push(release(2), release(1));
    s.deployments.push(deployment("dep1", dep));
  };
  const states = () => ["granting", "writing", "auditing", "publishing", "gc"].map((p) => screen.getByTestId(`phase-${p}`).getAttribute("data-state"));
  const wapInfo = { schema_suffix: "__r2", schemas: ["marts__r2"], models_rebuilt: 3, models_reused: 1 };

  it("shows all five steps done for a deployment that went through", async () => {
    open(`deploy/${PROJECT}/deployments/dep1`, READ, seed({ status: "active", phase: "gc", wap: wapInfo, timeline: { requested_at: "2026-12-06T07:00:00Z", approvals: [], phases: [{ kind: "audit_passed", at: "2026-12-06T07:01:00Z" }, { kind: "gc_done", at: "2026-12-06T07:02:00Z" }] } }));
    await screen.findByTestId("phase-stepper", undefined, LONG);
    expect(states()).toEqual(["done", "done", "done", "done", "done"]);
    expect(screen.queryByTestId("phase-failed")).toBeNull();
  });

  it("marks the running step and leaves the later ones pending", async () => {
    open(`deploy/${PROJECT}/deployments/dep1`, READ, seed({ status: "deploying", phase: "writing", wap: wapInfo }));
    await screen.findByTestId("phase-stepper", undefined, LONG);
    expect(states()).toEqual(["done", "active", "pending", "pending", "pending"]);
  });

  it("marks a failed audit red and says readers still see the previous release (guard: failed_phase)", async () => {
    open(
      `deploy/${PROJECT}/deployments/dep1`,
      READ,
      seed({
        status: "failed",
        failed_phase: "auditing",
        wap: wapInfo,
        timeline: { requested_at: "2026-12-06T07:00:00Z", approvals: [], error: "audit_failed", phases: [{ kind: "audit_failed", at: "2026-12-06T07:01:00Z", detail: "unique_orders_id: 3 rows failed" }] },
      }),
    );
    await screen.findByTestId("phase-stepper", undefined, LONG);
    expect(states()).toEqual(["done", "done", "failed", "pending", "pending"]);
    const alert = screen.getByTestId("phase-failed");
    expect(alert.textContent).toContain("Audit failed: tests did not pass, readers still see the previous release.");
    expect(alert.textContent).toContain("unique_orders_id: 3 rows failed");
    // A bare code in `timeline.error` is not shown next to the explanation the step already gives.
    expect(document.body.textContent).not.toContain("audit_failed");
  });

  it.each([
    ["writing", "copy_failed", "Build failed", "Could not copy mart.events"],
    ["publishing", "schema_failed", "Publish failed: no view was switched.", "The schema analytics.mart is missing"],
  ])("shows the server's line for a %s failure (%s)", async (failed_phase, kind, text, detail) => {
    open(
      `deploy/${PROJECT}/deployments/dep1`,
      READ,
      seed({ status: "failed", failed_phase, wap: wapInfo, timeline: { requested_at: "2026-12-06T07:00:00Z", approvals: [], phases: [{ kind: "publish_started", at: "2026-12-06T07:00:30Z" }, { kind, at: "2026-12-06T07:01:00Z", detail }] } }),
    );
    await screen.findByTestId("phase-stepper", undefined, LONG);
    const alert = screen.getByTestId("phase-failed");
    expect(alert.textContent).toContain(text);
    expect(alert.textContent).toContain(detail);
    expect(alert.textContent).not.toContain("may already show");
  });

  it("says a taken-over publish may already show the new release when putting the views back failed", async () => {
    open(
      `deploy/${PROJECT}/deployments/dep1`,
      READ,
      seed({
        status: "failed",
        failed_phase: "publishing",
        wap: wapInfo,
        timeline: {
          requested_at: "2026-12-06T07:00:00Z",
          approvals: [],
          phases: [
            { kind: "publish_started", at: "2026-12-06T07:00:30Z" },
            { kind: "revert_failed", at: "2026-12-06T07:00:40Z", detail: "mart.orders" },
            {
              kind: "publish_failed",
              at: "2026-12-06T07:01:00Z",
              detail: "Could not check that the schema analytics.mart exists. A few views may already show the new release. Deploy again, or roll back.",
            },
          ],
        },
      }),
    );
    await screen.findByTestId("phase-stepper", undefined, LONG);
    const alert = screen.getByTestId("phase-failed");
    expect(alert.textContent).toContain("Publish failed: switching the views stopped part-way, so a few views may already show the new release. Deploy again, or roll back.");
    expect(alert.textContent).toContain("Could not check that the schema analytics.mart exists.");
    expect(alert.textContent).not.toContain("no view was switched");
  });

  it("shows no steps for a deployment without safe publish (guard: hasPhases)", async () => {
    open(`deploy/${PROJECT}/deployments/dep1`, READ, (s) => {
      s.environments.push(env({ release_id: "rel1" }));
      s.releases.push(release(2), release(1));
      s.deployments.push(deployment("dep1"));
    });
    await screen.findByText("Timeline", undefined, LONG);
    expect(screen.queryByTestId("phase-stepper")).toBeNull();
  });

  it("says grant_not_effective in words on a failed deployment", async () => {
    open(`deploy/${PROJECT}/deployments/dep1`, READ, seed({ status: "failed", failed_phase: "granting", wap: wapInfo, timeline: { requested_at: "2026-12-06T07:00:00Z", approvals: [], error: "grant_not_effective: the engine has not loaded the policy" } }));
    await screen.findByTestId("phase-stepper", undefined, LONG);
    expect(screen.getAllByText(/The engine has not loaded the access rules/).length).toBeGreaterThan(0);
    expect(document.body.textContent).not.toContain("grant_not_effective");
  });
});

describe("New safe-publish errors read as sentences", () => {
  it("wap_macro_conflict on the switch (guard: its message)", async () => {
    open(`${PROJECT}?tab=environments`, POLICY, (s) => {
      s.environments.push(env({ release_id: "rel1" }));
      s.wapFailure = { status: 422, code: "wap_macro_conflict", message: "the repository defines its own generate_schema_name macro" };
    });
    await userEvent.click(await screen.findByRole("switch", { name: /Safe publish/ }, LONG));
    expect(await screen.findByText("This project overrides generate_schema_name; safe publish can't be enabled.", undefined, LONG)).toBeTruthy();
    expect(document.body.textContent).not.toContain("wap_macro_conflict");
  });

  it("wap_catalog_mismatch on the switch", async () => {
    open(`${PROJECT}?tab=environments`, POLICY, (s) => {
      s.environments.push(env({ release_id: "rel1" }));
      s.wapFailure = { status: 422, code: "wap_catalog_mismatch", message: "not attached" };
    });
    await userEvent.click(await screen.findByRole("switch", { name: /Safe publish/ }, LONG));
    expect(await screen.findByText(/catalog is not attached to the engine under that name/, undefined, LONG)).toBeTruthy();
  });

  it("wap_unsupported_engine on the switch", async () => {
    open(`${PROJECT}?tab=environments`, POLICY, (s) => {
      s.environments.push(env({ release_id: "rel1" }));
      s.wapFailure = { status: 422, code: "wap_unsupported_engine", message: "not on this engine" };
    });
    await userEvent.click(await screen.findByRole("switch", { name: /Safe publish/ }, LONG));
    expect(await screen.findByText(/not available on StarRocks projects/, undefined, LONG)).toBeTruthy();
  });

  it("release_data_gone on a rollback, in the dialog", async () => {
    open("deploy", DEPLOYER, (s) => {
      s.environments.push(env({ release_id: "rel2", wap: { enabled: true, adopted: true } }));
      s.releases.push(release(2), release(1), release(0));
      s.deployments.push(deployment("dep2", { status: "active", from_release_id: "rel0" }));
      s.wapFailure = { status: 409, code: "release_data_gone", message: "the data of this release was already removed" };
    });
    await userEvent.click(await screen.findByRole("button", { name: "Roll back prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Roll back" }));
    expect(await within(dialog).findByText(/only the active release and the 2 before it are kept/, undefined, LONG)).toBeTruthy();
    expect(dialog.textContent).not.toContain("release_data_gone");
  });
});

describe("Running the current release again through the audit", () => {
  const seed = (s: FakeDbtServer) => {
    s.environments.push(env({ release_id: "rel1", wap: { enabled: true, adopted: true } }));
    s.releases.push(release(1));
  };

  it("offers the action beside the environment, asks to confirm, and sends POST /redeploy", async () => {
    open("deploy", DEPLOYER, seed);
    await userEvent.click(await screen.findByRole("button", { name: /Run the current release again in prod/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toContain("Run r1 again?");
    expect(dialog.textContent).toContain("current tables of snapshots and incremental models are copied");
    expect(dialog.textContent).toContain("cheaper than a full rebuild");
    await userEvent.click(within(dialog).getByRole("button", { name: "Run again" }));
    await waitFor(() => expect(sent("POST", "/environments/env1/redeploy")).toHaveLength(1), LONG);
    expect(sent("POST", "/environments/env1/redeploy")[0].body).toEqual({ note: null });
    expect(await screen.findByText("Timeline", undefined, LONG)).toBeTruthy();
  });

  it("sends nothing when the confirmation is cancelled and is hidden without safe publish", async () => {
    open("deploy", DEPLOYER, seed);
    await userEvent.click(await screen.findByRole("button", { name: /Run the current release again in prod/ }, LONG));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(sent("POST", "/environments/env1/redeploy")).toHaveLength(0);
  });

  it("is not shown when safe publish is off", async () => {
    open("deploy", DEPLOYER, (s) => {
      s.environments.push(env({ release_id: "rel1", wap: { enabled: false, adopted: false } }));
      s.releases.push(release(1));
    });
    await screen.findByText("Environments", undefined, LONG);
    expect(screen.queryByRole("button", { name: /Run the current release again/ })).toBeNull();
  });
});

describe("Safe publish on the Jobs tab", () => {
  const seed = (s: FakeDbtServer) => {
    s.environments.push(env({ release_id: "rel1", wap: { enabled: true, adopted: true } }));
    s.releases.push(release(1));
    s.jobs.push({
      id: "job1",
      project_id: PROJECT,
      environment_id: "env1",
      name: "nightly",
      enabled: true,
      steps: ["build"],
      generate_docs: false,
      defer_to: null,
      timeout_s: 3600,
      schedule: null,
      api_trigger: false,
      on_overlap: "skip",
      notifications: {},
      last_run: null,
      next_run_at: null,
      created_by: "u1",
      created_at: "2026-12-01T00:00:00Z",
      updated_at: "2026-12-01T00:00:00Z",
    });
  };

  it("shows the refusal sentence at a stopped job and in its edit form", async () => {
    open(`${PROJECT}?tab=jobs`, [...DEPLOYER, "dbt:job:manage", "dbt:job:run"], seed);
    const sentence = await screen.findByTestId("job-wap-stopped-nightly", undefined, LONG);
    expect(sentence.textContent).toContain("so a run that builds models is stopped here; use Run the current release again");
    await userEvent.click(await screen.findByRole("button", { name: "Edit nightly" }, LONG));
    expect((await screen.findByTestId("job-wap-refusal", undefined, LONG)).textContent).toContain("Run the current release again");
  });
});

describe("rolling back with safe publish", () => {
  const WARNING = "Safe publish shows that release's older tables again, without the rows added since.";
  const rollingBack = (wap: boolean) => (s: FakeDbtServer) => {
    s.environments.push(env({ release_id: "rel2", wap: { enabled: wap, adopted: wap } }));
    s.releases.push(release(2), release(1));
    s.deployments.push(deployment("dep2"));
  };

  it.each([
    [true, 1],
    [false, 0],
  ])("says what data the rollback shows (safe publish %s)", async (wap, times) => {
    open("deploy", DEPLOYER, rollingBack(wap));
    await userEvent.click(await screen.findByRole("button", { name: "Roll back prod" }, LONG));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).queryAllByText(WARNING, { exact: false })).toHaveLength(times);
  });
});
