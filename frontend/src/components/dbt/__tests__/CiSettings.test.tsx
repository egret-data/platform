import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";
import { visibleProjectTabs } from "@/routes/dbt/projectTabs";
import { hasProblem, problemsOf, toForm, toSettings } from "@/components/dbt/ci/ciSettingsModel";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { FakeDbtServer, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const MANAGER = ["dbt:read", "dbt:cr:read", "dbt:cr:create", "dbt:ci:run", "dbt:policy:manage", "dbt:environment:read"];
const READER = ["dbt:read", "dbt:cr:read", "dbt:ci:run", "dbt:environment:read"];
const ENVS = [
  { id: "env-prod", name: "prod", deployment_type: "production" },
  { id: "env-ci", name: "ci", deployment_type: "staging" },
];

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function setup(path: string, permissions: string[], tweak?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.seedChangeRequests();
  server.environments.push(...ENVS.map((e) => ({ ...e })));
  server.ciSettings = { environment_id: null, defer_environment_id: null, no_baseline: "skip", vars: {}, max_concurrent: 2, stale_days: 14 };
  tweak?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${path}`]}>
          <Where />
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
            <Route path="/pipelines/:workspace/*" element={<RequireFeature feature="dbt"><PipelinesRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("CI settings model", () => {
  it("round-trips the saved settings and sends every field", () => {
    const s = { environment_id: "e1", defer_environment_id: null, no_baseline: "full" as const, vars: { limit: "100" }, max_concurrent: 3, stale_days: 30 };
    expect(toSettings(toForm(s))).toEqual(s);
  });

  it("rejects out-of-range numbers and duplicate or empty variable names", () => {
    const f = toForm({ environment_id: null, defer_environment_id: null, no_baseline: "skip", vars: {}, max_concurrent: 2, stale_days: 14 });
    expect(problemsOf({ ...f, maxConcurrent: "0" }).maxConcurrent).toBeTruthy();
    expect(problemsOf({ ...f, maxConcurrent: "11" }).maxConcurrent).toBeTruthy();
    expect(problemsOf({ ...f, staleDays: "366" }).staleDays).toBeTruthy();
    expect(problemsOf({ ...f, staleDays: "abc" }).staleDays).toBeTruthy();
    expect(problemsOf({ ...f, vars: [{ name: "", value: "1" }] }).vars).toBeTruthy();
    expect(problemsOf({ ...f, vars: [{ name: "a", value: "1" }, { name: "a", value: "2" }] }).vars).toBeTruthy();
    expect(hasProblem(problemsOf(f))).toBe(false);
  });
});

describe("CI tab", () => {
  it("is offered only with dbt:cr:read", () => {
    const ids = (...p: string[]) => visibleProjectTabs((perm) => !!perm && p.includes(perm)).map((t) => t.id);
    expect(ids("dbt:cr:read")).toContain("ci");
    expect(ids("dbt:read")).not.toContain("ci");
  });

  it("warns that CI does not run on a new project and saves the chosen environment", async () => {
    setup("p1?tab=ci", MANAGER);
    expect(await screen.findByTestId("ci-unset", undefined, LONG)).toBeTruthy();
    const save = screen.getByRole("button", { name: "Save" }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);
    await userEvent.click(screen.getByRole("combobox", { name: "CI environment" }));
    await userEvent.click(await screen.findByRole("option", { name: /ci \(staging\)/ }));
    await userEvent.click(screen.getByRole("button", { name: /Variable/ }));
    await userEvent.type(screen.getByRole("textbox", { name: "Variable 1 name" }), "row_limit");
    await userEvent.type(screen.getByRole("textbox", { name: "Variable 1 value" }), "1000");
    await userEvent.click(save);
    await waitFor(() => expect(server.ciSettings.environment_id).toBe("env-ci"));
    expect(server.ciSettings).toMatchObject({ defer_environment_id: null, no_baseline: "skip", vars: { row_limit: "1000" }, max_concurrent: 2, stale_days: 14 });
    await waitFor(() => expect(screen.queryByTestId("ci-unset")).toBeNull());
  });

  it("blocks Save on an invalid number and shows the reason", async () => {
    setup("p1?tab=ci", MANAGER);
    const max = (await screen.findByLabelText("Concurrent runs", undefined, LONG)) as HTMLInputElement;
    await userEvent.clear(max);
    await userEvent.type(max, "40");
    expect((screen.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByText(/whole number from 1 to 10/)).toBeTruthy();
  });

  it("shows the server's refusal when it rejects the save", async () => {
    setup("p1?tab=ci", MANAGER);
    await screen.findByTestId("ci-settings", undefined, LONG);
    server.failNext.set("PUT /ci-settings", { status: 400, body: { code: "validation", error: "the environment does not belong to this project" } });
    await userEvent.click(screen.getByRole("combobox", { name: "CI environment" }));
    await userEvent.click(await screen.findByRole("option", { name: /ci \(staging\)/ }));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect((await screen.findByTestId("ci-save-error")).textContent).toMatch(/does not belong/);
  });

  it("is read-only without dbt:policy:manage and says why", async () => {
    setup("p1?tab=ci", READER, (s) => {
      s.ciSettings.environment_id = "env-ci";
    });
    expect(await screen.findByTestId("ci-readonly", undefined, LONG)).toBeTruthy();
    expect(screen.getByRole("combobox", { name: "CI environment" }).hasAttribute("disabled")).toBe(true);
    expect((screen.getByLabelText("Concurrent runs") as HTMLInputElement).disabled).toBe(true);
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
  });

  it("offers a way to retry when the settings cannot be loaded", async () => {
    setup("p1?tab=ci", MANAGER, (s) => s.failNext.set("GET /ci-settings", { status: 500, body: { error: "boom" } }));
    const alert = await screen.findByTestId("ci-error", undefined, LONG);
    await userEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    expect(await screen.findByTestId("ci-settings", undefined, LONG)).toBeTruthy();
  });

  it("points to Environments when the project has none", async () => {
    setup("p1?tab=ci", MANAGER, (s) => {
      s.environments.length = 0;
    });
    expect(await screen.findByTestId("ci-no-envs", undefined, LONG)).toBeTruthy();
  });
});

describe("ci_not_configured on a change request", () => {
  it("explains it and leads to the CI settings from the Checks tab", async () => {
    setup("changes/p1/11?tab=checks", MANAGER);
    await userEvent.click(await screen.findByRole("button", { name: /Re-run checks/ }, LONG));
    const box = await screen.findByTestId("ci-not-configured");
    expect(box.textContent).toMatch(/CI is not set up/);
    await userEvent.click(within(box).getByTestId("open-ci-settings"));
    expect((await screen.findByTestId("where")).textContent).toBe(`/pipelines/${WS}/projects/p1?tab=ci`);
    expect(await screen.findByTestId("ci-settings", undefined, LONG)).toBeTruthy();
  });

  it("tells a reader who cannot change them whom to ask", async () => {
    setup("changes/p1/11?tab=checks", READER);
    await userEvent.click(await screen.findByRole("button", { name: /Re-run checks/ }, LONG));
    const box = await screen.findByTestId("ci-not-configured");
    expect(box.textContent).toMatch(/dbt:policy:manage/);
    expect(within(box).getByTestId("open-ci-settings").textContent).toMatch(/View CI settings/);
  });

  it("runs the checks after CI is configured", async () => {
    setup("p1?tab=ci", MANAGER);
    await screen.findByTestId("ci-unset", undefined, LONG);
    await userEvent.click(screen.getByRole("combobox", { name: "CI environment" }));
    await userEvent.click(await screen.findByRole("option", { name: /ci \(staging\)/ }));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(server.ciSettings.environment_id).toBe("env-ci"));
    const r = server.handle("POST", `/api/ws/${WS}/dbt/projects/p1/change-requests/11/ci-runs`);
    expect(r.status).toBe(202);
  });
});
