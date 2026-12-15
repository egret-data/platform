import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import PoolsPage from "@/routes/dbt/pools/PoolsPage";
import PoolDetailPage from "@/routes/dbt/pools/PoolDetailPage";
import { LegacyWorkflowsRedirect } from "@/routes/explore/settings/WorkflowEngine";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { RUNS_NOW } from "./fakeWorkspaceRuns";
import { PROD_ENV_ID, STG_ENV_ID } from "./fakeBackfills";
import { HomeHealth } from "@/routes/dbt/HomeHealth";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read", "dbt:run:read"];
const ADMIN = [...READ, "dbt:manage", "pipeline:manage"];
let server: FakeDbtServer;

beforeEach(() => { localStorage.clear(); vi.useFakeTimers({ toFake: ["Date"] }); vi.setSystemTime(RUNS_NOW); });
afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); });

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function setup(path: string, permissions: string[] = ADMIN, tweak?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.wsRuns.seed();
  server.seedPipelineRuns();
  tweak?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[path]}>
          <Where />
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<DbtRoutes />} />
            <Route path="/explore/:workspace/settings/pools" element={<PoolsPage />} />
            <Route path="/explore/:workspace/settings/pools/:name" element={<PoolDetailPage />} />
            <Route path="/explore/:workspace/workflows/*" element={<LegacyWorkflowsRedirect />} />
            <Route path={`${legacyWorkflowsBase(":workspace")}/*`} element={<p>engine</p>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const POOLS = `/explore/${WS}/settings/pools`;
const user = () => userEvent.setup({ advanceTimers: () => {} });
const calls = (method: string) => server.calls.filter((c) => c.method === method && c.path.includes("/dbt/pools"));

describe("Concurrency pools", () => {
  it("lists pools with slots used/total, waiting and the pipelines that use each", async () => {
    setup(POOLS);
    const row = await screen.findByTestId("pool-lake_write", {}, LONG);
    expect(within(row).getByTestId("used-prod-lake_write").textContent).toBe("1/2");
    expect(within(row).getByRole("link", { name: "daily_sales" }).getAttribute("href")).toBe(`/pipelines/${WS}/p1/daily_sales`);
    expect(screen.getByTestId("pool-warehouse_heavy")).toBeTruthy();
  });

  it("says there are no pools, and what that means", async () => {
    setup(POOLS, ADMIN, (s) => { s.pools.pools = []; });
    expect(await screen.findByText("No pools", {}, LONG)).toBeTruthy();
    expect(screen.getByText("Pipelines without a pool run without a shared limit.")).toBeTruthy();
  });

  it("creates a pool and shows it", async () => {
    setup(POOLS);
    const u = user();
    await u.click(await screen.findByTestId("new-pool", {}, LONG));
    await u.type(screen.getByLabelText("Name"), "bq_load");
    await u.click(screen.getByTestId("save-pool"));
    expect(await screen.findByTestId("pool-bq_load", {}, LONG)).toBeTruthy();
    expect(calls("POST")[0].body).toMatchObject({ name: "bq_load", slots: { production: 2, staging: 1 } });
  });

  it("refuses a bad name on the form, and a taken name from the server", async () => {
    setup(POOLS);
    const u = user();
    await u.click(await screen.findByTestId("new-pool", {}, LONG));
    await u.type(screen.getByLabelText("Name"), "Bad Name");
    expect(screen.getByTestId("pool-problem").textContent).toMatch(/lower case/);
    expect((screen.getByTestId("save-pool") as HTMLButtonElement).disabled).toBe(true);
    await u.clear(screen.getByLabelText("Name"));
    await u.type(screen.getByLabelText("Name"), "lake_write");
    await u.click(screen.getByTestId("save-pool"));
    expect((await screen.findByTestId("pool-error", {}, LONG)).textContent).toMatch(/already exists/);
  });

  it("lowering slots below the ones in use is allowed and says it applies as runs finish", async () => {
    setup(POOLS, ADMIN, (s) => { s.pools.pools[0].used = { production: 2, staging: 0 }; });
    const u = user();
    await u.click(await screen.findByRole("button", { name: "Edit lake_write" }, LONG));
    const prod = screen.getByLabelText("Production slots");
    await u.clear(prod);
    await u.type(prod, "1");
    expect(screen.getByTestId("lowering-note")).toBeTruthy();
    await u.click(screen.getByTestId("save-pool"));
    await waitFor(() => expect(calls("PATCH")[0].body).toMatchObject({ slots: { production: 1, staging: 1 } }), LONG);
    expect(await screen.findByText("Applies as runs finish.", {}, LONG)).toBeTruthy();
  });

  it("will not delete a pool a pipeline uses, and names the pipeline", async () => {
    setup(POOLS);
    const u = user();
    await u.click(await screen.findByRole("button", { name: "Delete lake_write" }, LONG));
    await u.click(screen.getByTestId("delete-pool-confirm"));
    const err = await screen.findByTestId("delete-error", {}, LONG);
    expect(err.textContent).toMatch(/still use this pool/);
    expect(err.textContent).toMatch(/daily_sales/);
    expect(screen.getByTestId("pool-lake_write")).toBeTruthy();
  });

  it("deletes a pool nothing uses", async () => {
    setup(POOLS);
    const u = user();
    await u.click(await screen.findByRole("button", { name: "Delete warehouse_heavy" }, LONG));
    await u.click(screen.getByTestId("delete-pool-confirm"));
    await waitFor(() => expect(screen.queryByTestId("pool-warehouse_heavy")).toBeNull(), LONG);
  });

  it("a reader sees the pools but the buttons are locked with the permission named", async () => {
    setup(POOLS, READ);
    const u = user();
    const btn = await screen.findByTestId("new-pool", {}, LONG);
    await waitFor(() => expect(btn.getAttribute("aria-disabled")).toBe("true"), LONG);
    expect(btn.getAttribute("title")).toMatch(/dbt:manage/);
    await u.click(btn);
    expect(screen.queryByTestId("pool-dialog")).toBeNull();
  });

  it("refuses slots above 256 on the form", async () => {
    setup(POOLS);
    const u = user();
    await u.click(await screen.findByTestId("new-pool", {}, LONG));
    await u.type(await screen.findByLabelText("Name"), "big_pool");
    const prod = screen.getByLabelText("Production slots");
    await u.clear(prod);
    await u.type(prod, "257");
    expect(screen.getByTestId("pool-problem").textContent).toContain("1 to 256");
    expect((screen.getByTestId("save-pool") as HTMLButtonElement).disabled).toBe(true);
    await u.clear(prod);
    await u.type(prod, "256");
    expect(screen.queryByTestId("pool-problem")).toBeNull();
  });

  it("shows the server's slots_invalid when it refuses the numbers", async () => {
    setup(POOLS, ADMIN, (s) => { s.failAlways.set(`POST /api/ws/${WS}/dbt/pools`, { status: 422, body: { error: { code: "slots_invalid", message: "x" }, code: "slots_invalid", message: "x" } }); });
    const u = user();
    await u.click(await screen.findByTestId("new-pool", {}, LONG));
    await u.type(await screen.findByLabelText("Name"), "p2");
    await u.click(screen.getByTestId("save-pool"));
    expect((await screen.findByTestId("pool-error", {}, LONG)).textContent).toContain("1 to 256");
  });

  it("opens a pool from the list: slots, who holds them and the queue, each run a link", async () => {
    setup(POOLS);
    await user().click(await screen.findByTestId("pool-link-lake_write", {}, LONG));
    expect((await screen.findByRole("heading", { level: 1, name: "lake_write" }, LONG))).toBeTruthy();
    expect(screen.getByTestId("where").textContent).toBe(`${POOLS}/lake_write`);
    const prod = screen.getByTestId("slots-production");
    expect(prod.textContent).toBe("Production211");
    expect(screen.getByTestId("slots-staging").textContent).toBe("Staging100");
    const hold = within(screen.getByTestId("pool-holders"));
    expect(hold.getByText("daily_sales")).toBeTruthy();
    expect(hold.getByRole("link", { name: "r-hold" }).getAttribute("href")).toBe(`/pipelines/${WS}/runs/p1/r-hold`);
    const queue = within(screen.getByTestId("pool-queue"));
    expect(queue.getByRole("link", { name: "r-waiting" }).getAttribute("href")).toBe(`/pipelines/${WS}/runs/p1/r-waiting`);
    expect(within(screen.getByTestId("queue-r-waiting")).getByText("Production")).toBeTruthy();
    expect(within(screen.getByTestId("queue-r-waiting")).getByText("1")).toBeTruthy();
    expect(screen.getByRole("link", { name: "daily_sales", hidden: false })).toBeTruthy();
  });

  it("says so when nobody holds a slot and nothing waits", async () => {
    setup(`${POOLS}/warehouse_heavy`);
    expect(await screen.findByTestId("no-holders", {}, LONG)).toBeTruthy();
    expect(screen.getByTestId("no-queue")).toBeTruthy();
  });

  it("says a pool that does not exist does not exist, and a reader may open it", async () => {
    setup(`${POOLS}/nope`, READ);
    const box = await screen.findByTestId("pool-missing", {}, LONG);
    expect(within(box).getByText("This pool does not exist")).toBeTruthy();
    cleanup();
    setup(`${POOLS}/lake_write`, READ);
    expect(await screen.findByTestId("pool-holders", {}, LONG)).toBeTruthy();
  });

  it("without dbt:run:read the page shows the counts and says the run lists need that permission", async () => {
    setup(`${POOLS}/lake_write`, ["dbt:read"]);
    expect(await screen.findByTestId("runs-need-run-read", {}, LONG)).toBeTruthy();
    expect(screen.getByTestId("slots-production").textContent).toBe("Production211");
    expect(screen.queryByTestId("pool-holders")).toBeNull();
    expect(screen.queryByTestId("pool-queue")).toBeNull();
    expect(screen.queryByText("r-waiting")).toBeNull();
  });

  it("a server without pools says so on the detail page too", async () => {
    setup(`${POOLS}/lake_write`, ADMIN, (s) => { s.failAlways.set(`GET /api/ws/${WS}/dbt/pools/lake_write`, { status: 501, body: { error: { code: "not_implemented", message: "x" }, code: "not_implemented", message: "x" } }); });
    expect(within(await screen.findByTestId("pool-missing", {}, LONG)).getByText(/not turned on/)).toBeTruthy();
  });

  const off = (s: FakeDbtServer) => { s.failAlways.set(`GET /api/ws/${WS}/dbt/pools`, { status: 501, body: { error: { code: "not_implemented", message: "x" }, code: "not_implemented", message: "x" } }); };

  it("tells a server without pools that pools are not turned on, with no numbers and no create or edit buttons", async () => {
    setup(POOLS, ADMIN, off);
    const box = await screen.findByTestId("pools-not-enabled", {}, LONG);
    expect(within(box).getByText(/Pools are not turned on in this version/)).toBeTruthy();
    expect(screen.queryByTestId("new-pool")).toBeNull();
    expect(screen.queryByRole("button", { name: /New pool|Edit|Delete/ })).toBeNull();
    expect(screen.queryByRole("table")).toBeNull();
    expect(screen.queryByText(/\d+\/\d+/)).toBeNull();
  });

  const NC = { status: 503, body: { error: { code: "dbt_not_configured", message: "x" }, code: "dbt_not_configured", message: "x" } };

  it("answers 503 dbt_not_configured on the list with the plain not-switched-on message and no controls", async () => {
    setup(POOLS, ADMIN, (s) => { s.failAlways.set(`GET /api/ws/${WS}/dbt/pools`, NC); });
    const box = await screen.findByTestId("pools-not-configured", {}, LONG);
    expect(box.textContent).toMatch(/not switched on for this server/);
    expect(screen.queryByTestId("new-pool")).toBeNull();
    expect(screen.queryByRole("table")).toBeNull();
    expect(screen.queryByText(/Could not load/)).toBeNull();
  });

  it("answers 503 dbt_not_configured on the detail page the same way", async () => {
    setup(`${POOLS}/lake_write`, ADMIN, (s) => { s.failAlways.set(`GET /api/ws/${WS}/dbt/pools/lake_write`, NC); });
    expect(within(await screen.findByTestId("pool-missing", {}, LONG)).getAllByText(/not switched on for this server/).length).toBeGreaterThan(0);
  });

  it.each([
    ["dark mode", () => document.documentElement.classList.add("dark"), () => document.documentElement.classList.remove("dark")],
    ["a narrow screen", () => { vi.stubGlobal("innerWidth", 390); window.dispatchEvent(new Event("resize")); }, () => undefined],
  ])("keeps the not-turned-on state without controls in %s", async (_n, on, off2) => {
    on();
    try {
      setup(POOLS, ADMIN, off);
      const box = await screen.findByTestId("pools-not-enabled", {}, LONG);
      expect(box.textContent).toMatch(/later release/);
      expect(screen.queryByTestId("new-pool")).toBeNull();
      expect(screen.queryByRole("table")).toBeNull();
    } finally {
      off2();
    }
  });
});

describe("Pipelines list", () => {
  it("lists pipelines with status, trigger, last run and the 14-day strip", async () => {
    setup(`/explore/${WS}/dbt/pipelines`);
    const row = await screen.findByTestId("pipeline-daily_sales", {}, LONG);
    expect(within(row).getAllByText("Failing")).toHaveLength(2); // the Status badge and the Stage chip
    expect(within(row).getByText(/Schedule|0 2 \* \* \*/)).toBeTruthy();
    expect(within(row).getByLabelText("Last 14 days").children).toHaveLength(14);
    expect(within(screen.getByTestId("pipeline-events_hourly")).getByText("Not partitioned")).toBeTruthy();
    expect(within(row).getByRole("link", { name: "daily_sales" }).getAttribute("href")).toBe(`/pipelines/${WS}/${PROJECT}/daily_sales`);
  });

  // F-02 (#1145): the server parses `env` as an environment id (UUID); the name `production` is a 400 `invalid env`.
  const WITH_ENVS = [...ADMIN, "dbt:environment:read"];
  const listCalls = () => server.calls.filter((c) => c.method === "GET" && c.path.endsWith("/pipelines"));

  it("asks for the production environment by its id, not its name", async () => {
    setup(`/explore/${WS}/dbt/pipelines`, WITH_ENVS);
    await screen.findByTestId("pipeline-daily_sales", {}, LONG);
    expect(listCalls().map((c) => c.query.get("env"))).toEqual([PROD_ENV_ID]);
  });

  it("switches to staging and asks the server for its id", async () => {
    setup(`/explore/${WS}/dbt/pipelines?env=staging`, WITH_ENVS);
    await screen.findByTestId("pipeline-daily_sales", {}, LONG);
    expect(listCalls().map((c) => c.query.get("env"))).toEqual([STG_ENV_ID]);
  });

  it("without the right to list environments, production is asked for without `env` (the server's default) and never by name", async () => {
    setup(`/explore/${WS}/dbt/pipelines`, ADMIN);
    await screen.findByTestId("pipeline-daily_sales", {}, LONG);
    expect(listCalls().map((c) => c.query.get("env"))).toEqual([null]);
  });

  it("Pause schedule posts to the environment id", async () => {
    setup(`/explore/${WS}/dbt/pipelines`, WITH_ENVS);
    const row = await screen.findByTestId("pipeline-daily_sales", {}, LONG);
    await user().click(within(row).getByTestId("pause-daily_sales"));
    await waitFor(() => expect(server.calls.filter((c) => c.method === "POST" && c.path.endsWith(`/environments/${PROD_ENV_ID}/pipelines/daily_sales/pause`))).toHaveLength(1), LONG);
    expect(screen.queryByTestId("row-error-daily_sales")).toBeNull();
  });

  it("Home pipeline cards ask for the production environment by id", async () => {
    server = new FakeDbtServer({ permissions: WITH_ENVS });
    server.seedPipelineRuns();
    server.installFetch((name, value) => vi.stubGlobal(name, value));
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={client}>
        <MemoryRouter initialEntries={[`/explore/${WS}`]}>
          <Routes><Route path="/explore/:workspace" element={<HomeHealth />} /></Routes>
        </MemoryRouter>
      </QueryClientProvider>,
    );
    await waitFor(() => expect(listCalls().length).toBeGreaterThan(0), LONG);
    expect(listCalls().every((c) => c.query.get("env") === PROD_ENV_ID)).toBe(true);
    expect((await screen.findByTestId("home-health", {}, LONG)).textContent).not.toMatch(/Could not load/);
  });

  it("each row offers Run, Backfill and Pause schedule; Run and Backfill open the detail page's form", async () => {
    setup(`/explore/${WS}/dbt/pipelines`, [...ADMIN, "dbt:job:run", "pipeline:backfill"]);
    const row = await screen.findByTestId("pipeline-daily_sales", {}, LONG);
    expect(within(row).getByTestId("run-daily_sales").getAttribute("href")).toBe(`/pipelines/${WS}/${PROJECT}/daily_sales?action=run`);
    expect(within(row).getByTestId("backfill-daily_sales").getAttribute("href")).toBe(`/pipelines/${WS}/${PROJECT}/daily_sales?action=backfill`);
    await user().click(within(row).getByTestId("pause-daily_sales"));
    await waitFor(() => expect(server.calls.filter((c) => c.method === "POST" && c.path.endsWith("/pause"))).toHaveLength(1), LONG);
  });

  it("locks the row actions for a reader and names the permission; a pipeline without partitions cannot backfill", async () => {
    setup(`/explore/${WS}/dbt/pipelines`, READ);
    const row = await screen.findByTestId("pipeline-daily_sales", {}, LONG);
    await waitFor(() => expect(within(row).getByTestId("run-daily_sales").getAttribute("aria-disabled")).toBe("true"), LONG);
    expect(within(row).getByTestId("run-daily_sales").getAttribute("title")).toMatch(/pipeline:manage/);
    expect(within(row).getByTestId("pause-daily_sales").getAttribute("aria-disabled")).toBe("true");
    await user().click(within(row).getByTestId("pause-daily_sales"));
    expect(server.calls.some((c) => c.path.endsWith("/pause"))).toBe(false);
    expect(within(screen.getByTestId("pipeline-events_hourly")).getByTestId("backfill-events_hourly").getAttribute("title")).toMatch(/no partitions/);
  });

  it("the detail page opens the Run form or the Backfill wizard when the list sent you with ?action=", async () => {
    setup(`/explore/${WS}/dbt/${PROJECT}/pipelines/daily_sales?action=backfill`, [...ADMIN, "pipeline:backfill"]);
    expect(await screen.findByTestId("backfill-wizard", {}, LONG)).toBeTruthy();
  });

  it("a project that cannot list says so and the page stays", async () => {
    setup(`/explore/${WS}/dbt/pipelines`, ADMIN, (s) => { s.failAlways.set("GET /pipelines", { status: 501, body: { error: { code: "not_implemented", message: "x" }, code: "not_implemented", message: "x" } }); });
    expect((await screen.findByTestId(`list-error-${PROJECT}`, {}, LONG)).textContent).toMatch(/not available on this server yet/);
  });
});

describe("Home health cards", () => {
  it("count failing pipelines, missing partitions and running backfills", async () => {
    setup(`/explore/${WS}/dbt/home`, ADMIN, (s) => { s.backfills.seedRunningBackfill(); });
    expect((await screen.findByTestId("card-failing-value", {}, LONG)).textContent).toBe("1");
    expect(screen.getByTestId("card-backfills-value").textContent).toBe("1");
    expect(Number(screen.getByTestId("card-missing-value").textContent)).toBeGreaterThan(0);
  });

  it("say Not available when the pipelines endpoint is a stub, and My work still loads", async () => {
    setup(`/explore/${WS}/dbt/home`, ADMIN, (s) => { s.failAlways.set("GET /pipelines", { status: 501, body: { error: { code: "not_implemented", message: "x" }, code: "not_implemented", message: "x" } }); });
    expect(await screen.findByTestId("card-failing-unavailable", {}, LONG)).toBeTruthy();
    expect(screen.getByRole("heading", { name: "My work" })).toBeTruthy();
  });
});

describe("Old Workflows links", () => {
  it("land on the same page under Pipelines → Legacy workflows, keeping the query", async () => {
    setup(`/explore/${WS}/workflows/executions/abc?tab=logs`);
    await screen.findByText("engine", {}, LONG);
    expect(screen.getByTestId("where").textContent).toBe(`${legacyWorkflowsBase(WS)}/executions/abc?tab=logs`);
  });
});
