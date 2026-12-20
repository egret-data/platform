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
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { withProject } from "@/routes/dbt/runs/runsModel";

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
            <Route path="/pipelines/:workspace/*" element={<RequireFeature feature="dbt"><PipelinesRoutes /></RequireFeature>} />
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

  it("shows the rerun buttons off, and says which permission is missing", async () => {
    setup(`${PROJECT}/runs/r-failed`, READ);
    await screen.findByTestId("run-failed", undefined, LONG);
    for (const name of ["Rerun from failed model", "Rerun from start"]) {
      expect((screen.getByRole("button", { name }) as HTMLButtonElement).disabled).toBe(true);
    }
    expect(screen.getByTestId("rerun-why").textContent).toBe("You need the pipeline:manage and dbt:job:run permissions to rerun.");
  });

  it("names only the permission that is missing", async () => {
    setup(`${PROJECT}/runs/r-failed`, [...READ, "pipeline:manage"]);
    expect((await screen.findByTestId("rerun-why", undefined, LONG)).textContent).toBe("You need the dbt:job:run permission to rerun.");
  });

  it("reruns from the failed model and goes to the new run", async () => {
    setup(`${PROJECT}/runs/r-failed`, MANAGE);
    await userEvent.click(await screen.findByRole("button", { name: "Rerun from failed model" }, LONG));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toContain("/runs/r-failed-again"), LONG);
    expect(rerunCalls()[0].body).toEqual({ from: "failed" });
    expect(await screen.findByText(/Rerun of/, undefined, LONG)).toBeTruthy();
  });

  it("when the server cannot continue, says so on the page and leaves the rerun from the start", async () => {
    setup(`${PROJECT}/runs/r-failed`, MANAGE, (s) => { s.retryUnavailable = true; });
    await userEvent.click(await screen.findByRole("button", { name: "Rerun from failed model" }, LONG));
    expect((await screen.findByTestId("rerun-problem", undefined, LONG)).textContent).toContain("cannot continue from the failed model");
    expect((screen.getByRole("button", { name: "Rerun from failed model" }) as HTMLButtonElement).disabled).toBe(true);
    await userEvent.click(screen.getByRole("button", { name: "Rerun from start" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toContain("/runs/r-failed-again"), LONG);
    expect(rerunCalls().map((c) => (c.body as { from: string }).from)).toEqual(["failed", "start"]);
  });

  it("a pipeline run links to its pipeline editor", async () => {
    setup(`${PROJECT}/runs/r-failed`, MANAGE);
    const link = await screen.findByRole("link", { name: "Open pipeline" }, LONG);
    expect(link.getAttribute("href")).toBe(`/pipelines/${WS}/${PROJECT}/marts_hourly/edit`);
  });

  it("shows any other rerun failure on the page too, as the shared server sentence", async () => {
    setup(`${PROJECT}/runs/r-failed`, MANAGE, (s) => s.failAlways.set("POST /runs/r-failed/rerun", { status: 500, body: { error: "Boom" } }));
    await userEvent.click(await screen.findByRole("button", { name: "Rerun from start" }, LONG));
    const problem = await screen.findByTestId("rerun-problem", undefined, LONG);
    expect(problem.textContent).toContain(SERVER_ERROR_TEXT);
    expect(problem.textContent).not.toContain("Boom");
  });

  it("says why a rerun is not possible and keeps both buttons off", async () => {
    setup(`${PROJECT}/runs/r-failed`, MANAGE, (s) => {
      const r = s.runs.find((x) => x.id === "r-failed")!;
      r.rerun = { can: false, reason: "release_not_active" };
    });
    expect((await screen.findByTestId("rerun-why", undefined, LONG)).textContent).toBe("The environment has moved to another release since this run.");
    for (const name of ["Rerun from failed model", "Rerun from start"]) {
      expect((screen.getByRole("button", { name }) as HTMLButtonElement).disabled).toBe(true);
    }
  });

  it("says so on a 403 and on a 501", async () => {
    setup(`${PROJECT}/runs/r-failed`, READ, (s) => s.failAlways.set("GET /runs/r-failed", { status: 403, body: { error: "forbidden" } }));
    expect(await screen.findByText(/dbt:run:read/, undefined, LONG)).toBeTruthy();
    cleanup();
    setup(`${PROJECT}/runs/r-failed`, READ, (s) => s.failAlways.set("GET /runs/r-failed", { status: 501, body: { error: "not implemented", code: "not_implemented" } }));
    expect(await screen.findByRole("alert", undefined, LONG)).toBeTruthy();
  });

  it("opened from the Runs list it goes back with the filters, and a rerun refreshes the list", async () => {
    setup("runs?status=error", MANAGE);
    const row = await screen.findByTestId("run-row-r-failed", undefined, LONG);
    await userEvent.click(within(row).getByRole("link", { name: "marts_hourly" }));
    await userEvent.click(await screen.findByRole("button", { name: "Rerun from start" }, LONG));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toContain("/pipelines/acme/runs/p1/r-failed-again"), LONG);
    const listCalls = () => server.calls.filter((c) => c.method === "GET" && c.path.endsWith("/dbt/runs")).length;
    const before = listCalls();
    await userEvent.click(await screen.findByRole("link", { name: "Back to runs" }, LONG));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe(`/pipelines/${WS}/runs?status=error`), LONG);
    await screen.findByTestId("run-row-r-failed", undefined, LONG);
    expect(listCalls()).toBeGreaterThan(before);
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
    expect(within(row).getByRole("link", { name: "marts_hourly" }).getAttribute("href")).toBe(`/pipelines/${WS}/runs/p1/r-failed`);
  });

  it("clears the environment when you change the project", () => {
    const next = withProject(new URLSearchParams("project=p1&env=prod&status=error"), "p2");
    expect(next.toString()).toBe("project=p2&status=error");
    expect(withProject(new URLSearchParams("project=p1&env=prod"), "").toString()).toBe("");
  });

  it("filters by environment name when one project is in view", async () => {
    setup("runs", [...READ, "dbt:environment:read"]); // seedPipelineRuns() brings prod and stg
    await screen.findByTestId("run-row-r-waiting", undefined, LONG);
    await userEvent.click(await screen.findByRole("combobox", { name: "Environment" }, LONG));
    await userEvent.click(await screen.findByRole("option", { name: "prod" }));
    await waitFor(() => expect(screen.queryByTestId("run-row-r-waiting")).toBeNull(), LONG);
    expect(screen.getByTestId("where").textContent).toContain("env=prod");
    expect(screen.getByTestId("run-row-r-running")).toBeTruthy();
  });
});
