import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read", "dbt:run:read"];
const MANAGE = [...READ, "pipeline:manage", "dbt:job:run"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function setup(path: string, permissions: string[] = READ, tweak?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.wsRuns.seed();
  server.seedPipelineRuns();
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
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const rerunCalls = () => server.calls.filter((c) => c.method === "POST" && c.path.endsWith("/rerun"));

describe("Pipeline run detail", () => {
  it("opens a failed run on the error: where it broke, since which release, and the models", async () => {
    setup(`${PROJECT}/runs/r-failed`);
    const banner = await screen.findByTestId("run-failed", undefined, LONG);
    expect(within(banner).getByText("Model fct_revenue failed")).toBeTruthy();
    expect(banner.textContent).toContain('Column "currency" not found in table "stg_payments"');
    expect(banner.textContent).toContain("Step Build marts · models/marts/fct_revenue.sql:14");
    expect(screen.getByTestId("run-failing-since").textContent).toContain("release #12");
    expect(screen.getByText("marts_hourly · Dec 9")).toBeTruthy();
    expect(screen.getByText("Build staging")).toBeTruthy();
    // Failures first in the models table.
    const names = screen.getAllByTestId(/^run-model-/).map((e) => e.getAttribute("data-testid"));
    expect(names[0]).toBe("run-model-fct_revenue");
    expect(screen.getByText("Variables").nextSibling?.textContent).toBe("None");
  });

  it("explains a wait instead of showing an error", async () => {
    setup(`${PROJECT}/runs/r-waiting`);
    const note = await screen.findByTestId("run-waiting", undefined, LONG);
    expect(note.textContent).toContain("Waiting for pool lake_write, position 2");
    expect(screen.queryByTestId("run-failed")).toBeNull();
    expect(screen.getByText("Models appear when the run starts.")).toBeTruthy();
    expect(screen.getByText("Manual · Lan")).toBeTruthy();
    // Nothing has run, so no step is open on a log.
    expect(document.querySelector("[aria-expanded=true]")).toBeNull();
  });

  it("hides the rerun buttons without pipeline:manage", async () => {
    setup(`${PROJECT}/runs/r-failed`, READ);
    await screen.findByTestId("run-failed", undefined, LONG);
    expect(screen.queryByRole("button", { name: /Rerun/ })).toBeNull();
  });

  it("reruns from the failed model and goes to the new run", async () => {
    setup(`${PROJECT}/runs/r-failed`, MANAGE);
    await userEvent.click(await screen.findByRole("button", { name: "Rerun from failed model" }, LONG));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toContain("/runs/r-failed-again"), LONG);
    expect(rerunCalls()[0].body).toEqual({ from: "failed" });
    expect(await screen.findByText(/Rerun of/, undefined, LONG)).toBeTruthy();
  });

  it("offers a rerun from the start when the server cannot continue from the failed model", async () => {
    setup(`${PROJECT}/runs/r-failed`, MANAGE, (s) => { s.retryUnavailable = true; });
    await userEvent.click(await screen.findByRole("button", { name: "Rerun from failed model" }, LONG));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Rerun from failed model" })).toBeNull(), LONG);
    await userEvent.click(screen.getByRole("button", { name: "Rerun from start" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toContain("/runs/r-failed-again"), LONG);
    expect(rerunCalls().map((c) => (c.body as { from: string }).from)).toEqual(["failed", "start"]);
  });

  it("says why a rerun is not possible", async () => {
    setup(`${PROJECT}/runs/r-failed`, MANAGE, (s) => {
      const r = s.runs.find((x) => x.id === "r-failed")!;
      r.rerun = { can: false, reason: "release_not_active" };
    });
    expect(await screen.findByText("The environment has moved to another release since this run.", undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Rerun/ })).toBeNull();
  });

  it("says a missing run does not exist", async () => {
    setup(`${PROJECT}/runs/nope`);
    expect(await screen.findByText("This run does not exist.", undefined, LONG)).toBeTruthy();
  });
});

describe("Runs list links and environment filter", () => {
  it("links a pipeline row to its detail", async () => {
    setup("runs");
    const row = await screen.findByTestId("run-row-r-failed", undefined, LONG);
    expect(within(row).getByRole("link", { name: "marts_hourly" }).getAttribute("href")).toBe(`/explore/${WS}/dbt/p1/runs/r-failed`);
  });

  it("filters by environment name when one project is in view", async () => {
    setup("runs", [...READ, "dbt:environment:read"], (s) => {
      s.environments.push({ id: "env-prod", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production", git_ref: null, target_catalog: "a", target_schema: "m", dbt_version: "1.9.4", env_vars: {}, run_as: null, job_count: 0, state: null, created_by: "u1", created_at: "2026-12-01T00:00:00Z", updated_at: "2026-12-01T00:00:00Z" });
    });
    await screen.findByTestId("run-row-r-waiting", undefined, LONG);
    await userEvent.click(await screen.findByRole("combobox", { name: "Environment" }, LONG));
    await userEvent.click(await screen.findByRole("option", { name: "prod" }));
    await waitFor(() => expect(screen.queryByTestId("run-row-r-waiting")).toBeNull(), LONG);
    expect(screen.getByTestId("where").textContent).toContain("env=prod");
    expect(screen.getByTestId("run-row-r-running")).toBeTruthy();
  });
});
