import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/sonner";
import { RequireFeature } from "@/components/explore/RequireFeature";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const READ = ["dbt:read", "dbt:environment:read", "dbt:release:read", "dbt:job:read", "dbt:run:read"];
const DEPLOYER = [...READ, "dbt:deploy"];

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


const MANAGER = [...DEPLOYER, "dbt:policy:manage"];
const viewerCan = (request: boolean, approve = true, rollback = true) => ({ viewer_can: { request, approve, rollback } });
const seed = (s: FakeDbtServer, over: Record<string, unknown> = {}) => {
  s.environments.push(env({ id: "env1", name: "prod", release_id: "rel1", ...over }), env({ id: "env2", name: "staging", deployment_type: "staging", ...over }));
  s.releases.push(release(2), release(1));
};
async function openDeploy() {
  await userEvent.click(await screen.findByRole("button", { name: /Deploy release/ }, LONG));
  return screen.findByRole("dialog");
}
async function pick(dialog: HTMLElement, env: string, rel = /r2/) {
  await userEvent.click(within(dialog).getByRole("combobox", { name: "Environment" }));
  await userEvent.click(screen.getByRole("option", { name: new RegExp(env) }));
  await userEvent.click(within(dialog).getByRole("combobox", { name: "Release" }));
  await userEvent.click(screen.getByRole("option", { name: rel }));
}

describe("deploy gate in the deploy dialog", () => {
  it("shows the rules before deploying and sends the backfill range", async () => {
    open("deploy", DEPLOYER, (s) => seed(s));
    const dialog = await openDeploy();
    await pick(dialog, "prod");
    expect(await within(dialog).findByTestId("deploy-gate", undefined, LONG)).toBeTruthy();
    expect(within(dialog).getByTestId("deploy-gate-headline").textContent).toContain("Ready to deploy");
    fireEvent.change(within(dialog).getByLabelText("Backfill from"), { target: { value: "2026-12-01" } });
    fireEvent.change(within(dialog).getByLabelText("Backfill to"), { target: { value: "2026-12-12" } });
    await userEvent.click(within(dialog).getByRole("button", { name: "Deploy" }));
    await waitFor(() => expect(sent("POST", "/environments/env1/deployments")).toHaveLength(1), LONG);
    expect(sent("POST", "/environments/env1/deployments")[0].body).toMatchObject({ kind: "promote", backfill: { from: "2026-12-01", to: "2026-12-12" } });
    expect(sent("POST", "/environments/env1/deployments")[0].body).not.toHaveProperty("backfill_partitions");
    await waitFor(() => expect(server.calls.some((c) => c.path.includes("/deploy-gate") && c.query.get("backfill_from") === "2026-12-01" && c.query.get("backfill_to") === "2026-12-12")).toBe(true), LONG);
  });

  it("says from the gate that a production backfill needs an approval, and says nothing without a range", async () => {
    open("deploy", DEPLOYER, (s) => seed(s));
    const dialog = await openDeploy();
    await pick(dialog, "prod");
    await within(dialog).findByTestId("deploy-gate", undefined, LONG);
    expect(within(dialog).queryByTestId("backfill-note")).toBeNull();
    fireEvent.change(within(dialog).getByLabelText("Backfill from"), { target: { value: "2026-12-01" } });
    fireEvent.change(within(dialog).getByLabelText("Backfill to"), { target: { value: "2026-12-12" } });
    const note = await within(dialog).findByTestId("backfill-note", undefined, LONG);
    expect(note.textContent).toContain("needs an approval");
    expect(note.textContent).toContain("12 partitions");
  });

  it("refuses a backfill whose first day is after its last day", async () => {
    open("deploy", DEPLOYER, (s) => seed(s));
    const dialog = await openDeploy();
    await pick(dialog, "prod");
    fireEvent.change(within(dialog).getByLabelText("Backfill from"), { target: { value: "2026-12-12" } });
    fireEvent.change(within(dialog).getByLabelText("Backfill to"), { target: { value: "2026-12-01" } });
    expect((await within(dialog).findByTestId("backfill-range-error")).textContent).toContain("must not be after");
    expect((within(dialog).getByRole("button", { name: "Deploy" }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.change(within(dialog).getByLabelText("Backfill to"), { target: { value: "" } });
    expect((await within(dialog).findByTestId("backfill-range-error")).textContent).toContain("both days");
    expect((within(dialog).getByRole("button", { name: "Deploy" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("disables Deploy and says why when the gate is not met", async () => {
    open("deploy", DEPLOYER, (s) => {
      seed(s);
      s.deployGate = { release_id: "rel2", environment_id: "env1", kind: "promote", evaluated_at: "x", can_deploy: false, next_step: { requirement_id: "freeze_window", text: "Wait for the freeze to end." }, requirements: [{ id: "freeze_window", title: "Freeze window", status: "unmet", summary: "The environment is in a freeze window.", waiting_on: [], evidence: {} }], viewer: { can_request: false, why_not: "Wait for the freeze to end." } };
    });
    const dialog = await openDeploy();
    await pick(dialog, "prod");
    expect((await within(dialog).findByTestId("deploy-gate-headline", undefined, LONG)).textContent).toContain("Wait for the freeze to end.");
    expect(within(dialog).getByRole("button", { name: "Deploy" }).hasAttribute("disabled")).toBe(true);
  });

  it("shows an error with Try again when the gate cannot be read", async () => {
    open("deploy", DEPLOYER, (s) => seed(s));
    server.failNext.set("GET /releases/rel2/deploy-gate", { status: 500, body: { error: "gate store down" } });
    const dialog = await openDeploy();
    await pick(dialog, "prod");
    expect(await within(dialog).findByText(SERVER_ERROR_TEXT, undefined, LONG)).toBeTruthy();
    expect(within(dialog).queryByText("gate store down")).toBeNull();
    await userEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
    expect(await within(dialog).findByTestId("deploy-gate", undefined, LONG)).toBeTruthy();
  });
});

describe("buttons follow the environment's viewer_can", () => {
  it("locks an environment the user cannot deploy to, with the reason", async () => {
    open("deploy", DEPLOYER, (s) => {
      seed(s);
      s.environments[0] = { ...s.environments[0], ...viewerCan(false) };
    });
    const dialog = await openDeploy();
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Environment" }));
    expect(screen.getByRole("option", { name: /prod \(no access\)/ }).getAttribute("aria-disabled")).toBe("true");
  });

  it("disables Roll back with an explanation", async () => {
    open("deploy", DEPLOYER, (s) => {
      seed(s);
      s.environments[0] = { ...s.environments[0], ...viewerCan(true, true, false) };
    });
    const btn = await screen.findByRole("button", { name: "Roll back prod" }, LONG);
    expect(btn.hasAttribute("disabled")).toBe(true);
    expect(btn.getAttribute("title")).toContain("access list");
  });

  it("disables the Deploy button when no environment lets the user request", async () => {
    open("deploy", DEPLOYER, (s) => {
      seed(s);
      s.environments = s.environments.map((e) => ({ ...e, ...viewerCan(false) }));
    });
    const btn = await screen.findByRole("button", { name: /Deploy release/ }, LONG);
    await waitFor(() => expect(btn.getAttribute("title") ?? "").toContain("access list"), LONG);
    expect(btn.hasAttribute("disabled")).toBe(true);
  });

  it("explains deploy_not_allowed_in_env", async () => {
    open("deploy", DEPLOYER, (s) => seed(s));
    server.failNext.set("POST /environments/env1/deployments", { status: 403, body: { error: "no", code: "deploy_not_allowed_in_env" } });
    const dialog = await openDeploy();
    await pick(dialog, "prod");
    await userEvent.click(within(dialog).getByRole("button", { name: "Deploy" }));
    expect(await within(dialog).findByText(/do not have deploy access to this environment/, undefined, LONG)).toBeTruthy();
    expect(dbtErrorMessage({ code: "deploy_not_allowed_in_env" }, "x")).toBeTruthy();
  });
});

describe("environment access screen", () => {
  const LIST = { restricted: true, items: [{ principal_kind: "group", principal_id: "data-platform", principal_name: "data-platform", can_request: true, can_approve: true, can_rollback: false }] };
  const openAccess = async (perms: string[], seedFn?: (s: FakeDbtServer) => void) => {
    open(`${PROJECT}?tab=environments`, perms, (s) => {
      seed(s);
      seedFn?.(s);
    });
    await userEvent.click(await screen.findByRole("button", { name: "Who can deploy to prod" }, LONG));
    return screen.findByRole("dialog");
  };

  it("is read-only without dbt:policy:manage", async () => {
    const dialog = await openAccess([...DEPLOYER, "dbt:release:read"], (s) => { s.rg.access.set("env1", LIST.items); });
    expect((await within(dialog).findByTestId("access-table", undefined, LONG)).textContent).toContain("data-platform");
    expect(within(dialog).getByTestId("access-readonly").textContent).toContain("dbt:policy:manage");
    expect(within(dialog).queryByRole("button", { name: "Save access" })).toBeNull();
  });

  it("shows the empty state", async () => {
    const dialog = await openAccess([...DEPLOYER, "dbt:release:read"]);
    expect((await within(dialog).findByTestId("access-empty", undefined, LONG)).textContent).toContain("everyone with the dbt:deploy permission");
  });

  it("says no-permission when the list cannot be read", async () => {
    const dialog = await openAccess([...DEPLOYER, "dbt:release:read"], (s) => s.failNext.set("GET /environments/env1/access", { status: 403, body: { error: "forbidden" } }));
    expect(await within(dialog).findByText(/dbt:release:read/, undefined, LONG)).toBeTruthy();
  });

  it("shows an error with Try again", async () => {
    const dialog = await openAccess([...DEPLOYER, "dbt:release:read"], (s) => s.failNext.set("GET /environments/env1/access", { status: 500, body: { error: "access store down" } }));
    expect(await within(dialog).findByText(SERVER_ERROR_TEXT, undefined, LONG)).toBeTruthy();
    expect(within(dialog).queryByText("access store down")).toBeNull();
    await userEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
    expect(await within(dialog).findByTestId("access-empty", undefined, LONG)).toBeTruthy();
  });

  it("lets a policy manager add a group and save the whole list", async () => {
    const dialog = await openAccess([...MANAGER, "dbt:release:read"], (s) => { s.rg.access.set("env1", LIST.items); });
    await within(dialog).findByTestId("access-table", undefined, LONG);
    await userEvent.type(within(dialog).getByLabelText("Name"), "finance");
    await userEvent.click(within(dialog).getByRole("button", { name: "Add" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Save access" }));
    await waitFor(() => expect(sent("PUT", "/environments/env1/access")).toHaveLength(1), LONG);
    const items = (sent("PUT", "/environments/env1/access")[0].body as { items: { principal_id: string }[] }).items;
    expect(items.map((i) => i.principal_id)).toEqual(["data-platform", "finance"]);
  });

  it("finds a person by name or email and adds them by id", async () => {
    const dialog = await openAccess([...MANAGER, "dbt:release:read"], (s) => {
      s.people = [{ kind: "user", key: "u-77", label: "Mai Tran", detail: "mai@example.com" }, { kind: "user", key: "u-78", label: "Bao Le", detail: "bao@example.com" }];
    });
    await within(dialog).findByTestId("access-empty", undefined, LONG);
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Kind" }));
    await userEvent.click(screen.getByRole("option", { name: "User" }));
    await userEvent.type(within(dialog).getByLabelText("Find a person"), "mai@");
    await userEvent.click(await within(dialog).findByRole("button", { name: "Add Mai Tran" }, LONG));
    expect(within(dialog).getByTestId("access-table").textContent).toContain("Mai Tran");
    expect(within(dialog).queryByLabelText("User id")).toBeNull();
    await userEvent.click(within(dialog).getByRole("button", { name: "Save access" }));
    await waitFor(() => expect(sent("PUT", "/environments/env1/access")).toHaveLength(1), LONG);
    expect((sent("PUT", "/environments/env1/access")[0].body as { items: { principal_id: string; principal_kind: string }[] }).items).toMatchObject([{ principal_kind: "user", principal_id: "u-77" }]);
  });

  it("falls back to typing a user id and says why when people cannot be searched", async () => {
    const dialog = await openAccess([...MANAGER, "dbt:release:read"]);
    await within(dialog).findByTestId("access-empty", undefined, LONG);
    await userEvent.click(within(dialog).getByRole("combobox", { name: "Kind" }));
    await userEvent.click(screen.getByRole("option", { name: "User" }));
    expect(await within(dialog).findByLabelText("User id", undefined, LONG)).toBeTruthy();
    expect(within(dialog).getByTestId("access-people-unavailable").textContent).toContain("policy:read");
  });
});
