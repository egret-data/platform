import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { fill } from "@/test/fill";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/sonner";
import { AuthContext } from "@/auth/useAuth";
import type { Me } from "@/api/hooks";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const ALL = [
  "dbt:read",
  "dbt:environment:read",
  "dbt:environment:manage",
  "dbt:environment:set_run_as",
  "dbt:job:read",
  "dbt:job:manage",
  "secret:use",
];

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function seedEnv(over: Record<string, unknown> = {}) {
  const env = {
    id: "env1",
    project_id: PROJECT,
    name: "prod",
    kind: "deployment",
    deployment_type: "production",
    git_ref: null,
    target_catalog: "analytics",
    target_schema: "marts",
    dbt_version: "1.9.4",
    env_vars: { REGION: "eu" },
    run_as: { principal: "svc_dbt_acme_prod" },
    job_count: 0,
    state: null,
    created_by: "u1",
    created_at: "2026-12-01T00:00:00Z",
    updated_at: "2026-12-01T00:00:00Z",
    ...over,
  };
  server.environments.push(env);
  return env;
}
function seedJob(over: Record<string, unknown> = {}) {
  const job = {
    id: "job1",
    project_id: PROJECT,
    environment_id: "env1",
    name: "nightly",
    enabled: true,
    steps: ["build"],
    generate_docs: false,
    defer_to: null,
    timeout_s: 3600,
    schedule: { cron: "0 6 * * *", timezone: "UTC" },
    api_trigger: false,
    on_overlap: "skip",
    notifications: {},
    last_run: null,
    next_run_at: null,
    created_by: "u1",
    created_at: "2026-12-01T00:00:00Z",
    updated_at: "2026-12-01T00:00:00Z",
    ...over,
  };
  server.jobs.push(job);
  return job;
}

function open(tab: string, permissions = ALL, seed?: () => void, platform: { roles?: string[]; permissions?: string[] } = {}) {
  server = new FakeDbtServer({ permissions, platformRoles: platform.roles, platformPermissions: platform.permissions });
  seed?.();
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  const me = { user_id: "u1", email: "u1@example.com", platform_roles: platform.roles ?? [], permissions: platform.permissions ?? [] } as unknown as Me;
  return render(
    <AuthContext.Provider value={{ me, isLoading: false }}>
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}?tab=${tab}`]}>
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
const sent = (method: string, suffix: string) => server.calls.filter((c) => c.method === method && c.path.endsWith(suffix));

describe("Environments and Jobs row actions stay reachable (KI-436)", () => {
  it("pins the Environments actions column to the table's right edge", async () => {
    open("environments", ALL, () => seedEnv());
    const edit = await screen.findByRole("button", { name: "Edit prod" }, LONG);
    const cell = edit.closest("td")!;
    expect(cell.className).toMatch(/\bsticky\b/);
    expect(cell.className).toMatch(/\bright-0\b/);
    const table = edit.closest("table")!;
    const headers = within(table).getAllByRole("columnheader");
    expect(headers[headers.length - 1].className).toMatch(/\bsticky\b/);
  });

  it("pins the Jobs actions column to the table's right edge", async () => {
    open("jobs", ALL, () => {
      seedEnv();
      seedJob();
    });
    const edit = await screen.findByRole("button", { name: "Edit nightly" }, LONG);
    const cell = edit.closest("td")!;
    expect(cell.className).toMatch(/\bsticky\b/);
    expect(cell.className).toMatch(/\bright-0\b/);
    const table = edit.closest("table")!;
    const headers = within(table).getAllByRole("columnheader");
    expect(headers[headers.length - 1].className).toMatch(/\bsticky\b/);
  });
});

describe("Environments tab", () => {
  it("lists environments with type, target, job count and state, and shows no actions without manage", async () => {
    open("environments", ["dbt:read", "dbt:environment:read"], () => seedEnv());
    expect(await screen.findByText("prod", undefined, LONG)).toBeTruthy();
    expect(screen.getByText("production")).toBeTruthy();
    expect(screen.getAllByText("analytics.marts")).not.toHaveLength(0);
    expect(screen.getAllByText("default branch")).not.toHaveLength(0);
    expect(screen.getAllByText("No successful run yet")).not.toHaveLength(0);
    expect(screen.queryByRole("button", { name: /Environment/ })).toBeNull();
    expect(screen.queryByRole("button", { name: "Edit prod" })).toBeNull();
  });

  it("creates a staging environment and lists it", async () => {
    open("environments");
    await userEvent.click(await screen.findByRole("button", { name: /Environment/ }, LONG));
    await userEvent.type(screen.getByLabelText("Name"), "stage");
    await userEvent.type(screen.getByLabelText("Target catalog"), "analytics");
    await userEvent.type(screen.getByLabelText("Target schema"), "stage");
    await userEvent.click(screen.getByRole("button", { name: /Variable/ }));
    await userEvent.type(screen.getByLabelText("Variable 1 name"), "REGION");
    await userEvent.type(screen.getByLabelText("Variable 1 value"), "eu");
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findAllByText("analytics.stage", undefined, LONG)).not.toHaveLength(0);
    expect(sent("POST", "/environments")[0].body).toMatchObject({
      name: "stage",
      deployment_type: "staging",
      git_ref: null,
      target_catalog: "analytics",
      target_schema: "stage",
      env_vars: { REGION: "eu" },
    });
    expect(sent("POST", "/environments")[0].body).not.toHaveProperty("run_as");
  });

  async function fillBasics() {
    await userEvent.click(await screen.findByRole("button", { name: /Environment/ }, LONG));
    await userEvent.type(screen.getByLabelText("Name"), "stage");
    await userEvent.type(screen.getByLabelText("Target catalog"), "c");
    await userEvent.type(screen.getByLabelText("Target schema"), "s");
  }
  async function bindSecret(variable: string, secret: string) {
    await userEvent.click(screen.getByRole("button", { name: /^Secret$|\bSecret\b/ }));
    await userEvent.type(screen.getByLabelText("Secret variable 1 name"), variable);
    await userEvent.click(screen.getByRole("combobox", { name: "Secret 1" }));
    await userEvent.click(await screen.findByRole("option", { name: secret }, LONG));
  }

  it("binds a workspace secret by name and sends only the name", async () => {
    open("environments", ALL, () => { server.workspaceSecrets = ["warehouse-pass", "api-key"]; });
    await fillBasics();
    await bindSecret("DB_PASS", "warehouse-pass");
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findAllByText("c.s", undefined, LONG)).not.toHaveLength(0);
    expect(sent("POST", "/environments")[0].body).toMatchObject({ secret_env: { DB_PASS: "warehouse-pass" } });
    expect(JSON.stringify(sent("POST", "/environments")[0].body)).not.toMatch(/value/i);
  });

  it("does not load the secret list, and says why, without the bind right", async () => {
    open("environments", ALL.filter((p) => p !== "secret:use"), () => { server.workspaceSecrets = ["api-key"]; });
    await fillBasics();
    expect(screen.getByText(/You need the secret:use permission/)).toBeTruthy();
    expect(server.calls.filter((c) => c.path.endsWith("/secrets"))).toHaveLength(0);
  });

  it("refuses a bad secret variable name before it reaches the server", async () => {
    open("environments", ALL, () => { server.workspaceSecrets = ["api-key"]; });
    await fillBasics();
    await userEvent.click(screen.getByRole("button", { name: /Secret/ }));
    await userEvent.type(screen.getByLabelText("Secret variable 1 name"), "DBT_ENV_SECRET_X");
    expect(screen.getByTestId("secret-row-error").textContent).toContain("DBT_ENV_SECRET_");
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(sent("POST", "/environments")).toHaveLength(0);
  });

  it("says what permission is missing when the server answers secret_bind_forbidden", async () => {
    open("environments", ALL, () => { server.workspaceSecrets = ["api-key"]; server.bindForbidden = true; });
    await fillBasics();
    await bindSecret("TOKEN_A", "api-key");
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    expect((await screen.findByRole("alert", undefined, LONG)).textContent).toContain("secret:use");
  });

  it("marks the line whose secret does not exist when the server answers secret_not_found", async () => {
    open("environments", ALL, () => { server.workspaceSecrets = ["api-key"]; });
    await fillBasics();
    await bindSecret("KEY_A", "api-key");
    server.workspaceSecrets = [];
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    expect((await screen.findByTestId("secret-row-error", undefined, LONG)).textContent).toContain("api-key");
    expect(screen.getByLabelText("Secret variable 1 name").getAttribute("aria-invalid")).toBe("true");
  });

  it("refuses a secret-looking variable name before it reaches the server", async () => {
    open("environments");
    await userEvent.click(await screen.findByRole("button", { name: /Environment/ }, LONG));
    await userEvent.type(screen.getByLabelText("Name"), "stage");
    await userEvent.type(screen.getByLabelText("Target catalog"), "c");
    await userEvent.type(screen.getByLabelText("Target schema"), "s");
    await userEvent.click(screen.getByRole("button", { name: /Variable/ }));
    await userEvent.type(screen.getByLabelText("Variable 1 name"), "WAREHOUSE_PASSWORD");
    expect(screen.getByText(/secrets do not belong in environment variables/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findByText(/WAREHOUSE_PASSWORD: Names ending/)).toBeTruthy();
    expect(sent("POST", "/environments")).toHaveLength(0);
  });

  it("explains a second production environment (409 production_environment_exists)", async () => {
    open("environments", ALL, () => seedEnv());
    await userEvent.click(await screen.findByRole("button", { name: /Environment/ }, LONG));
    await userEvent.type(screen.getByLabelText("Name"), "prod2");
    await userEvent.type(screen.getByLabelText("Target catalog"), "c");
    await userEvent.type(screen.getByLabelText("Target schema"), "s");
    await userEvent.click(screen.getByRole("combobox", { name: "Type" }));
    await userEvent.click(screen.getByRole("option", { name: /Production/ }));
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findByText(/already has a production environment/, undefined, LONG)).toBeTruthy();
  });

  it("links the run-as account to its Grant access dialog, only for who may write policy", async () => {
    open("environments", ALL, () => seedEnv(), { permissions: ["policy:read", "policy:update"] });
    const link = (await screen.findAllByRole("link", { name: "Grant access to svc_dbt_acme_prod" }, LONG))[0];
    expect(screen.getAllByText("svc_dbt_acme_prod")).not.toHaveLength(0);
    expect(link.getAttribute("href")).toBe("/governance/people/users/by-name/svc_dbt_acme_prod?grant=build");
    cleanup();

    // `platform_admin` carries no permission list of its own and passes both gates.
    open("environments", ALL, () => seedEnv(), { roles: ["platform_admin"] });
    expect(await screen.findAllByRole("link", { name: "Grant access to svc_dbt_acme_prod" }, LONG)).not.toHaveLength(0);
    cleanup();

    // Read without write: no link, and the row says why.
    open("environments", ALL, () => seedEnv(), { permissions: ["policy:read"] });
    expect(await screen.findAllByText("svc_dbt_acme_prod", undefined, LONG)).not.toHaveLength(0);
    expect(screen.queryByRole("link", { name: /Grant access/ })).toBeNull();
    expect(screen.getAllByText(/needs policy:update/)).not.toHaveLength(0);
  });

  it("offers Run as only with dbt:environment:set_run_as, and sends it only when changed", async () => {
    open("environments", ALL.filter((p) => p !== "dbt:environment:set_run_as"), () => seedEnv());
    await userEvent.click(await screen.findByRole("button", { name: "Edit prod" }, LONG));
    expect(screen.queryByRole("textbox", { name: "Run as" })).toBeNull();
    expect(within(screen.getByRole("dialog")).getByText("svc_dbt_acme_prod")).toBeTruthy();
    expect(screen.getByText(/needs the dbt:environment:set_run_as permission/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(() => expect(sent("PATCH", "/environments/env1")).toHaveLength(1), LONG);
    expect(sent("PATCH", "/environments/env1")[0].body).not.toHaveProperty("run_as");
    cleanup();

    open("environments", ALL, () => seedEnv());
    await userEvent.click(await screen.findByRole("button", { name: "Edit prod" }, LONG));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(() => expect(sent("PATCH", "/environments/env1")).toHaveLength(1), LONG);
    expect(sent("PATCH", "/environments/env1")[0].body).not.toHaveProperty("run_as");
    await userEvent.click(await screen.findByRole("button", { name: "Edit prod" }));
    const field = screen.getByRole("textbox", { name: "Run as" });
    await userEvent.clear(field);
    await userEvent.type(field, "svc_dbt_acme_other");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(() => expect(sent("PATCH", "/environments/env1")).toHaveLength(2), LONG);
    expect(sent("PATCH", "/environments/env1")[1].body).toMatchObject({ run_as: { principal: "svc_dbt_acme_other" } });
  });

  it("clears the git ref with clear_git_ref when the field is emptied", async () => {
    open("environments", ALL, () => seedEnv({ git_ref: "release" }));
    await userEvent.click(await screen.findByRole("button", { name: "Edit prod" }, LONG));
    await userEvent.clear(screen.getByLabelText("Git ref"));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(() => expect(sent("PATCH", "/environments/env1")).toHaveLength(1), LONG);
    expect(sent("PATCH", "/environments/env1")[0].body).toMatchObject({ clear_git_ref: true, git_ref: null });
  });

  it("does not offer to delete an environment that still has jobs, and says why", async () => {
    open("environments", ALL, () => {
      seedEnv();
      seedJob();
    });
    await userEvent.click(await screen.findByRole("button", { name: "Delete prod" }, LONG));
    expect(screen.getByText(/1 job\(s\) still run in this environment/)).toBeTruthy();
    expect(screen.getByText("Delete or move its jobs first.")).toBeTruthy();
    expect(sent("DELETE", "/environments/env1")).toHaveLength(0);
  });

  it("deletes an empty environment, and toasts the 409 environment_has_jobs the server can still send", async () => {
    open("environments", ALL, () => seedEnv());
    server.failNext.set(`DELETE /environments/env1`, {
      status: 409,
      body: { error: "jobs still run in or defer to the environment", code: "environment_has_jobs" },
    });
    await userEvent.click(await screen.findByRole("button", { name: "Delete prod" }, LONG));
    const dlg = await screen.findByRole("alertdialog");
    await userEvent.type(within(dlg).getByRole("textbox"), "prod");
    await userEvent.click(within(dlg).getByRole("button", { name: "Delete" }));
    expect(await screen.findByText(/Jobs still run in, or defer to, this environment/, undefined, LONG)).toBeTruthy();
    expect(screen.getByText("prod")).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Delete prod" }));
    const dlg2 = await screen.findByRole("alertdialog");
    await userEvent.type(within(dlg2).getByRole("textbox"), "prod");
    await userEvent.click(within(dlg2).getByRole("button", { name: "Delete" }));
    expect(await screen.findByText("No environments yet", undefined, LONG)).toBeTruthy();
  });
});

describe("Jobs tab", () => {
  const withEnv = () => seedEnv();

  it("lists jobs with environment, described schedule, last run and enabled switch", async () => {
    open("jobs", ALL, () => {
      withEnv();
      seedJob({ last_run: { id: "r1", status: "success", finished_at: "2026-12-05T06:01:00Z" } });
      seedJob({ id: "job2", name: "adhoc", schedule: null, api_trigger: true, enabled: false });
    });
    expect(await screen.findByText("nightly", undefined, LONG)).toBeTruthy();
    expect(screen.getAllByText("prod").length).toBeGreaterThan(0);
    expect(screen.getByText(/every day at 06:00/i)).toBeTruthy();
    expect(screen.getByText("Success")).toBeTruthy();
    expect(screen.getByText("Manual or API")).toBeTruthy();
    expect(screen.getByText("Never run")).toBeTruthy();
    expect(screen.getByRole("switch", { name: "Disable nightly" }).getAttribute("aria-checked")).toBe("true");
    expect(screen.getByRole("switch", { name: "Enable adhoc" }).getAttribute("aria-checked")).toBe("false");
  });

  it("is read only without dbt:job:manage", async () => {
    open("jobs", ["dbt:read", "dbt:job:read"], () => {
      withEnv();
      seedJob();
    });
    await screen.findByText("nightly", undefined, LONG);
    expect(screen.queryByRole("button", { name: /^Job$/ })).toBeNull();
    expect(screen.queryByRole("button", { name: "Edit nightly" })).toBeNull();
    expect((screen.getByRole("switch", { name: "Disable nightly" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("disables New job until an environment exists", async () => {
    open("jobs");
    const btn = (await screen.findByRole("button", { name: /Job/ }, LONG)) as HTMLButtonElement;
    await vi.waitFor(() => expect(btn.disabled).toBe(true), LONG);
    expect(screen.getByText(/Create an environment first/)).toBeTruthy();
  });

  it("switches a job off with PATCH enabled:false", async () => {
    open("jobs", ALL, () => {
      withEnv();
      seedJob();
    });
    await userEvent.click(await screen.findByRole("switch", { name: "Disable nightly" }, LONG));
    await vi.waitFor(() => expect(sent("PATCH", "/jobs/job1")).toHaveLength(1), LONG);
    expect(sent("PATCH", "/jobs/job1")[0].body).toEqual({ enabled: false });
    expect(await screen.findByRole("switch", { name: "Enable nightly" })).toBeTruthy();
  });

  it("creates a manual job: steps one per line, timeout in seconds, no schedule", async () => {
    open("jobs", ALL, withEnv);
    await vi.waitFor(() => undefined);
    const btn = await screen.findByRole("button", { name: /Job/ }, LONG);
    await vi.waitFor(() => expect((btn as HTMLButtonElement).disabled).toBe(false), LONG);
    await userEvent.click(btn);
    await userEvent.type(screen.getByLabelText("Name"), "hourly");
    await userEvent.click(screen.getByRole("combobox", { name: "Environment" }));
    await userEvent.click(screen.getByRole("option", { name: /prod/ }));
    const steps = screen.getByLabelText("Steps");
    await userEvent.clear(steps);
    await userEvent.type(steps, "run --select tag:hourly{enter}test");
    await userEvent.clear(screen.getByLabelText("Timeout (minutes)"));
    await userEvent.type(screen.getByLabelText("Timeout (minutes)"), "30");
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findByText("hourly", undefined, LONG)).toBeTruthy();
    expect(sent("POST", "/jobs")[0].body).toMatchObject({
      name: "hourly",
      environment_id: "env1",
      steps: ["run --select tag:hourly", "test"],
      timeout_s: 1800,
      schedule: null,
      defer_to: null,
      on_overlap: "skip",
    });
  });

  it("does not send a step that starts with dbt", async () => {
    open("jobs", ALL, withEnv);
    const btn = await screen.findByRole("button", { name: /Job/ }, LONG);
    await vi.waitFor(() => expect((btn as HTMLButtonElement).disabled).toBe(false), LONG);
    await userEvent.click(btn);
    await userEvent.type(screen.getByLabelText("Name"), "bad");
    await userEvent.click(screen.getByRole("combobox", { name: "Environment" }));
    await userEvent.click(screen.getByRole("option", { name: /prod/ }));
    const steps = screen.getByLabelText("Steps");
    await userEvent.clear(steps);
    await userEvent.type(steps, "dbt build");
    expect(screen.getAllByText(/without the leading dbt/).length).toBeGreaterThan(0);
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(sent("POST", "/jobs")).toHaveLength(0);
  });

  it("explains a docs generate step and does not send it", async () => {
    open("jobs", ALL, withEnv);
    const btn = await screen.findByRole("button", { name: /Job/ }, LONG);
    await vi.waitFor(() => expect((btn as HTMLButtonElement).disabled).toBe(false), LONG);
    await userEvent.click(btn);
    await userEvent.type(screen.getByLabelText("Name"), "docs-step");
    await userEvent.click(screen.getByRole("combobox", { name: "Environment" }));
    await userEvent.click(screen.getByRole("option", { name: /prod/ }));
    const steps = screen.getByLabelText("Steps");
    await userEvent.clear(steps);
    await userEvent.type(steps, "seed{enter}build{enter}docs generate");
    expect(screen.getAllByText(/Step 3: .*Generate docs after the run/).length).toBeGreaterThan(0);
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(sent("POST", "/jobs")).toHaveLength(0);
  });

  it("shows the next five runs of a valid schedule and sends it", async () => {
    open("jobs", ALL, withEnv);
    const btn = await screen.findByRole("button", { name: /Job/ }, LONG);
    await vi.waitFor(() => expect((btn as HTMLButtonElement).disabled).toBe(false), LONG);
    await userEvent.click(btn);
    await userEvent.type(screen.getByLabelText("Name"), "scheduled");
    await userEvent.click(screen.getByRole("combobox", { name: "Environment" }));
    await userEvent.click(screen.getByRole("option", { name: /prod/ }));
    await userEvent.click(screen.getByRole("switch", { name: "Run on a schedule" }));
    expect(await screen.findByText("Next runs:", undefined, LONG)).toBeTruthy();
    expect(within(screen.getByText("Next runs:").nextElementSibling as HTMLElement).getAllByRole("listitem")).toHaveLength(5);
    expect(sent("POST", "/jobs/validate-schedule")[0].body).toMatchObject({ cron: "0 6 * * *" });
    await userEvent.click(screen.getByRole("button", { name: "Create" }));
    await vi.waitFor(() => expect(sent("POST", "/jobs")).toHaveLength(1), LONG);
    expect(sent("POST", "/jobs")[0].body).toMatchObject({ schedule: { cron: "0 6 * * *" } });
  });

  // The 20 s of this file is only a hang guard. This dialog test is about 1.1 s of queries and re-renders when
  // quiet, spread over a dozen steps, and took 20.8 s on a loaded nightly runner: no single wait to give an event.
  it("blocks a schedule the server refuses and shows its reason", async () => {
    const user = userEvent.setup();
    open("jobs", ALL, withEnv);
    const btn = await screen.findByRole("button", { name: /Job/ }, LONG);
    await vi.waitFor(() => expect((btn as HTMLButtonElement).disabled).toBe(false), LONG);
    await user.click(btn);
    await fill(user, screen.getByLabelText("Name"), "fast");
    await user.click(screen.getByRole("combobox", { name: "Environment" }));
    await user.click(screen.getByRole("option", { name: /prod/ }));
    await user.click(screen.getByRole("switch", { name: "Run on a schedule" }));
    await screen.findByText("Next runs:", undefined, LONG);
    await user.click(screen.getByRole("button", { name: "Write the cron expression instead" }));
    const cron = screen.getByLabelText("Cron expression");
    await user.clear(cron);
    await fill(user, cron, "* * * * *");
    expect(await screen.findByText(/more often than every 5 minutes/, undefined, LONG)).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findByText("Fix the schedule first, or turn it off.")).toBeTruthy();
    expect(sent("POST", "/jobs")).toHaveLength(0);
  }, 60_000);

  it("turning the schedule off on an edit sends clear_schedule", async () => {
    open("jobs", ALL, () => {
      withEnv();
      seedJob();
    });
    await userEvent.click(await screen.findByRole("button", { name: "Edit nightly" }, LONG));
    await userEvent.click(screen.getByRole("switch", { name: "Run on a schedule" }));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(() => expect(sent("PATCH", "/jobs/job1")).toHaveLength(1), LONG);
    expect(sent("PATCH", "/jobs/job1")[0].body).toMatchObject({ clear_schedule: true, schedule: null });
  });

  it("sets email notifications on a job and keeps a webhook target set through the API", async () => {
    open("jobs", ALL, () => {
      withEnv();
      seedJob({ notifications: { on_failure: [{ kind: "webhook", target: "https://hooks.example.com/x" }] } });
    });
    await userEvent.click(await screen.findByRole("button", { name: "Edit nightly" }, LONG));
    await userEvent.type(screen.getByLabelText("When a run fails"), "ana@example.com, ops@example.com");
    await userEvent.type(screen.getByLabelText("When a run succeeds"), "lead@example.com");
    // Save refuses while the schedule is unchecked; the form checks it 400 ms after opening.
    await screen.findByText("Next runs:", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await vi.waitFor(() => expect(sent("PATCH", "/jobs/job1")).toHaveLength(1), LONG);
    expect((sent("PATCH", "/jobs/job1")[0].body as { notifications: unknown }).notifications).toEqual({
      on_failure: [
        { kind: "email", target: "ana@example.com" },
        { kind: "email", target: "ops@example.com" },
        { kind: "webhook", target: "https://hooks.example.com/x" },
      ],
      on_success: [{ kind: "email", target: "lead@example.com" }],
    });
  });

  it("shows the saved addresses when a job is edited, and refuses a bad address before the server", async () => {
    open("jobs", ALL, () => {
      withEnv();
      seedJob({ notifications: { on_success: [{ kind: "email", target: "lead@example.com" }] } });
    });
    await userEvent.click(await screen.findByRole("button", { name: "Edit nightly" }, LONG));
    expect((screen.getByLabelText("When a run succeeds") as HTMLInputElement).value).toBe("lead@example.com");
    await userEvent.type(screen.getByLabelText("When a run fails"), "not-an-address");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText(/"not-an-address" is not an email address/)).toBeTruthy();
    expect(sent("PATCH", "/jobs/job1")).toHaveLength(0);
  });

  it("deletes a job after typing its name", async () => {
    open("jobs", ALL, () => {
      withEnv();
      seedJob();
    });
    await userEvent.click(await screen.findByRole("button", { name: "Delete nightly" }, LONG));
    const dlg = await screen.findByRole("alertdialog");
    await userEvent.type(within(dlg).getByRole("textbox"), "nightly");
    await userEvent.click(within(dlg).getByRole("button", { name: "Delete" }));
    expect(await screen.findByText("No jobs yet", undefined, LONG)).toBeTruthy();
  });
});
