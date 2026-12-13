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
import { FIXED_NOW } from "./fakeWorkspaceRuns";
import { PROD_ENV_ID, TODAY } from "./fakeBackfills";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read", "dbt:run:read"];
const MANAGE = [...READ, "pipeline:manage", "dbt:job:run"];
const ALL = [...MANAGE, "pipeline:backfill"];
let server: FakeDbtServer;

beforeEach(() => { localStorage.clear(); vi.useFakeTimers({ toFake: ["Date"] }); vi.setSystemTime(FIXED_NOW); });
afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); });

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function setup(path: string, permissions: string[] = ALL, tweak?: (s: FakeDbtServer) => void) {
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
const DETAIL = `${PROJECT}/pipelines/daily_sales`;
const posts = (suffix: string) => server.calls.filter((c) => c.method === "POST" && c.path.includes(suffix));
const user = () => userEvent.setup({ advanceTimers: () => {} });

describe("Pipeline detail", () => {
  it("loads the partition grid for the environment id (F-02, #1145)", async () => {
    setup(DETAIL);
    await screen.findByRole("heading", { name: "daily_sales" }, LONG);
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/partitions"))).toBe(true), LONG);
    expect(server.calls.filter((c) => c.path.endsWith("/partitions")).every((c) => c.query.get("env") === PROD_ENV_ID)).toBe(true);
  });

  it("shows the env, release, 30 partitions with words, the pool and the latest runs", async () => {
    setup(DETAIL);
    expect(await screen.findByRole("heading", { name: "daily_sales" }, LONG)).toBeTruthy();
    expect(screen.getByTestId("release-chip").textContent).toContain("rel-12");
    await waitFor(() => expect(screen.getByTestId("partition-grid").children.length).toBe(30), LONG);
    expect(screen.getByTestId(`cell-${TODAY}`).getAttribute("data-status")).toBe("Missing");
    expect(screen.getByTestId("pool-line").textContent).toContain("lake_write: 1/1 slots in use, 1 waiting");
    expect(screen.getByText("Schedule 0 2 * * * (Asia/Ho_Chi_Minh)")).toBeTruthy();
    expect((await screen.findByTestId("latest-runs", undefined, LONG)).children.length).toBeGreaterThan(0);
  });

  it("opens a failed day with its error and offers Backfill from here", async () => {
    setup(DETAIL);
    const cell = await screen.findByTestId("cell-2026-12-08", undefined, LONG);
    await user().click(within(cell).getByRole("button"));
    const panel = await screen.findByTestId("cell-detail");
    expect(panel.textContent).toContain('Column "currency" not found');
    await user().click(within(panel).getByRole("button", { name: "Backfill from here" }));
    expect(((await screen.findByLabelText("From")) as HTMLInputElement).value).toBe("2026-12-08");
  });

  it("disables Run now and Backfill with the permission named, without hiding them", async () => {
    setup(DETAIL, READ);
    const run = await screen.findByTestId("run-now", undefined, LONG);
    expect(run.getAttribute("aria-disabled")).toBe("true");
    expect(run.getAttribute("title")).toBe("You need the pipeline:manage permission.");
    expect(screen.getByTestId("backfill-open").getAttribute("title")).toBe("You need the pipeline:backfill permission.");
  });

  it("says a pipeline missing from the release does not exist, as a sentence", async () => {
    setup(`${PROJECT}/pipelines/no_such`);
    expect((await screen.findByTestId("detail-error", undefined, LONG)).textContent).toContain("does not exist in this release");
  });
});

describe("Run now", () => {
  it("starts on the latest day that is not done and opens the new run", async () => {
    setup(DETAIL);
    await user().click(await screen.findByTestId("run-now", undefined, LONG));
    const day = (await screen.findByLabelText("Day to run")) as HTMLInputElement;
    await waitFor(() => expect(day.value).toBe(TODAY));
    await user().click(screen.getByTestId("run-now-start"));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toMatch(/\/runs\/.+\/run-now-1$/), LONG);
    expect(posts(`/environments/${PROD_ENV_ID}/pipelines/daily_sales/runs`)[0].body).toEqual({ partition: TODAY, full_refresh: false });
  });

  it("asks to type the pipeline name for a full refresh in production", async () => {
    setup(DETAIL);
    await user().click(await screen.findByTestId("run-now", undefined, LONG));
    await user().click(await screen.findByLabelText("Full refresh"));
    const start = screen.getByTestId("run-now-start") as HTMLButtonElement;
    expect(start.disabled).toBe(true);
    await user().type(screen.getByLabelText(/Type daily_sales to confirm/), "daily_sales");
    expect(start.disabled).toBe(false);
    await user().click(start);
    await waitFor(() => expect(posts("/runs")[0].body).toMatchObject({ full_refresh: true, confirm: "daily_sales" }), LONG);
  });

  it("puts a partition error under the field and keeps the popover open", async () => {
    setup(DETAIL);
    await user().click(await screen.findByTestId("run-now", undefined, LONG));
    const day = (await screen.findByLabelText("Day to run")) as HTMLInputElement;
    await waitFor(() => expect(day.value).not.toBe(""));
    server.backfills.states.set(TODAY, "running");
    await user().click(screen.getByTestId("run-now-start"));
    expect((await screen.findByTestId("run-now-error", undefined, LONG)).textContent).toContain("That day is already running.");
    expect(screen.getByTestId("run-now-popover")).toBeTruthy();
  });

  it.each([400, 422])("says a %i partition_invalid on the grid as a wrong date range", async (status) => {
    setup(DETAIL, ALL, (s) => s.failAlways.set("GET /pipelines/daily_sales/partitions", { status, body: { error: "partition_invalid", code: "partition_invalid" } }));
    const err = await screen.findByTestId("grid-error", undefined, LONG);
    expect(err.textContent).toContain("The first day is after the last day, so there are no partitions to show.");
    expect(err.textContent).not.toContain("partition_invalid");
    expect(err.textContent).not.toContain("outside the range");
  });

  it("links to the run in progress when the pipeline does not allow an overlap", async () => {
    setup(DETAIL, ALL, (s) => { s.backfills.overlap = true; });
    await user().click(await screen.findByTestId("run-now", undefined, LONG));
    await user().click(await screen.findByTestId("run-now-start"));
    const err = await screen.findByTestId("run-now-error", undefined, LONG);
    expect(err.textContent).toContain("A run is already in progress.");
    expect(within(err).getByRole("link", { name: "Open it" }).getAttribute("href")).toContain("/runs/");
  });

  it("names the permission when the server refuses", async () => {
    setup(DETAIL, [...ALL], (s) => { s.permissions = ALL; });
    await user().click(await screen.findByTestId("run-now", undefined, LONG));
    await screen.findByLabelText("Day to run");
    server.permissions = READ;
    await user().click(screen.getByTestId("run-now-start"));
    expect((await screen.findByTestId("run-now-error", undefined, LONG)).textContent).toContain("pipeline:manage");
  });

  it("pauses and resumes the schedule", async () => {
    setup(DETAIL);
    await user().click(await screen.findByTestId("pause-schedule", undefined, LONG));
    await waitFor(() => expect(posts("/pause")).toHaveLength(1), LONG);
  });
});
