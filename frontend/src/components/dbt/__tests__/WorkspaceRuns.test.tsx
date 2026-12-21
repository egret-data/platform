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
import { FakeDbtServer, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read", "dbt:run:read"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function setup(path = "runs", permissions: string[] = READ, tweak?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.wsRuns.seed();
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
const runCalls = () => server.calls.filter((c) => c.method === "GET" && c.path.endsWith("/dbt/runs"));
const last = () => runCalls()[runCalls().length - 1];
async function choose(label: string, option: string) {
  await userEvent.click(screen.getByRole("combobox", { name: label }));
  await userEvent.click(await screen.findByRole("option", { name: option }));
}

describe("Runs page", () => {
  it("lists runs of every kind with what each one is doing", async () => {
    setup();
    const running = await screen.findByTestId("run-row-r-running", undefined, LONG);
    expect(within(running).getByText("Running")).toBeTruthy();
    expect(within(running).getByTestId("run-detail-r-running").textContent).toBe("build_marts, 4 of 14 models");
    // A run held back by a pool or an asset is Waiting, and the row says for what and for how long.
    expect(within(screen.getByTestId("run-row-r-waiting")).getByText("Waiting")).toBeTruthy();
    expect(screen.getByTestId("run-detail-r-waiting").textContent).toBe("Waiting for pool lake_write, position 2 · waiting 12m");
    expect(screen.getByTestId("run-detail-r-asset").textContent).toBe("Waiting for asset raw_sales (Dec 9) · waiting 8m");
    expect(within(screen.getByTestId("run-row-r-asset")).getByText("Asset raw_sales")).toBeTruthy();
    // `models_total` is null while the step has not counted its models yet.
    expect(screen.getByTestId("run-detail-r-nototal").textContent).toBe("dbt run, 3 models");
    expect(screen.getByTestId("run-detail-r-failed").textContent).toBe('fct_revenue: Column "currency" not found');
    expect(within(screen.getByTestId("run-row-b1")).getByText("Backfill daily_sales")).toBeTruthy();
    expect(screen.getByTestId("run-detail-b1").textContent).toBe("4 of 7 partitions · 1 failed");
    expect(within(screen.getByTestId("run-row-b1")).getByText("Dec 3 to Dec 9")).toBeTruthy();
    // F-24: a rejected backfill reads Rejected, not Failed.
    expect(within(screen.getByTestId("run-row-b-rej")).getByText("Rejected")).toBeTruthy();
    expect(within(screen.getByTestId("run-row-b-rej")).queryByText("Failed")).toBeNull();
    expect(screen.getByTestId("run-detail-b-rej").textContent).toBe("Rejected: Range too wide");
    // CI is not in the default list.
    expect(screen.queryByTestId("run-row-ci1")).toBeNull();
  });

  it("asks for the last 24 hours and no CI by default", async () => {
    setup();
    await screen.findByTestId("run-row-r-running", undefined, LONG);
    const q = last().query;
    expect(q.getAll("kind")).toEqual([]);
    expect(q.get("since")).toBeTruthy();
    expect(q.get("limit")).toBe("25");
  });

  it("includes CI on request and links the row to its change request", async () => {
    setup("runs", [...READ, "dbt:cr:read"]);
    await screen.findByTestId("run-row-r-running", undefined, LONG);
    expect(screen.getByTestId("runs-ci-hidden").textContent).toBe("1 hidden");
    await userEvent.click(screen.getByRole("switch", { name: /Include CI/ }));
    const ci = await screen.findByTestId("run-row-ci1", undefined, LONG);
    expect(last().query.getAll("kind")).toEqual(["pipeline", "job", "backfill", "ci"]);
    expect(within(ci).getByRole("link", { name: "CR #31 checks" }).getAttribute("href")).toBe(`/pipelines/${WS}/changes/p1/31`);
    expect(screen.getByTestId("where").textContent).toContain("ci=1");
  });

  it("hides the CI switch without the permission to read change requests", async () => {
    setup("runs", READ);
    await screen.findByTestId("run-row-r-running", undefined, LONG);
    expect(screen.queryByRole("switch", { name: /Include CI/ })).toBeNull();
  });

  it("filters by status with a repeated query key and keeps the filter in the URL", async () => {
    setup();
    await screen.findByTestId("run-row-r-running", undefined, LONG);
    await choose("Status", "Failed");
    await waitFor(() => expect(screen.queryByTestId("run-row-r-running")).toBeNull(), LONG);
    expect(last().query.getAll("status")).toEqual(["error"]);
    expect(screen.getByTestId("where").textContent).toContain("status=error");
    expect(screen.getByTestId("run-row-r-failed")).toBeTruthy();
  });

  it("opens a backfill to show its partitions", async () => {
    setup();
    await screen.findByTestId("run-row-b1", undefined, LONG);
    await userEvent.click(screen.getByRole("button", { name: "Show partitions of daily_sales" }));
    expect(await screen.findByTestId("run-row-c2", undefined, LONG)).toBeTruthy();
    expect(screen.getByTestId("run-detail-c2").textContent).toBe("stg_payments: Timeout after 30 min");
    expect(server.calls.some((c) => c.query.get("parent_id") === "b1")).toBe(true);
    await userEvent.click(screen.getByRole("button", { name: "Hide partitions of daily_sales" }));
    expect(screen.queryByTestId("run-row-c2")).toBeNull();
  });

  it("offers the last 7 days when the last 24 hours are empty", async () => {
    setup("runs", READ, (s) => { s.wsRuns.rows = []; });
    expect(await screen.findByText("No runs in the last 24 hours", undefined, LONG)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Show last 7 days" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toContain("since=7d"), LONG);
  });

  it("says what a first-time workspace sees", async () => {
    setup("runs?since=all", READ, (s) => { s.wsRuns.rows = []; });
    expect(await screen.findByText("No runs yet", undefined, LONG)).toBeTruthy();
    expect(screen.getByText(/Runs appear here after a pipeline runs or a change request is checked/)).toBeTruthy();
  });

  it("loads the next page on request", async () => {
    setup("runs", READ, (s) => {
      s.wsRuns.pageSize = 2;
      const rows = s.wsRuns.rows;
      for (let i = 0; i < 30; i++) rows.push({ ...rows[3], id: `extra${i}`, queued_at: rows[3].queued_at });
    });
    await screen.findByTestId("run-row-r-running", undefined, LONG);
    expect(screen.getByText("25 runs loaded")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Load more" }));
    await waitFor(() => expect(last().query.get("cursor")).toBe("25"), LONG);
    expect(await screen.findByText(/^\d+ runs$/, undefined, LONG)).toBeTruthy();
  });

  it("refuses without dbt:run:read and shows no rows", async () => {
    setup("runs", ["dbt:read"]);
    expect(await screen.findByText(/dbt:run:read/, undefined, LONG)).toBeTruthy();
    expect(screen.queryByTestId("run-row-r-running")).toBeNull();
  });

  it("filters by a model the run built, not only by the one that failed", async () => {
    setup("runs?model=dim_customers&since=all");
    expect(await screen.findByTestId("run-row-r-ok", undefined, LONG)).toBeTruthy();
    expect(screen.queryByTestId("run-row-r-running")).toBeNull();
    expect(last().query.get("model")).toBe("dim_customers");
  });

  it("filters by Waiting: asks for status=waiting and lists only the waiting runs", async () => {
    setup();
    await screen.findByTestId("run-row-r-running", undefined, LONG);
    await choose("Status", "Waiting");
    await waitFor(() => expect(screen.queryByTestId("run-row-r-running")).toBeNull(), LONG);
    expect(screen.getByTestId("run-row-r-waiting")).toBeTruthy();
    expect(screen.getByTestId("run-row-r-asset")).toBeTruthy();
    expect(runCalls().at(-1)!.query.getAll("status")).toEqual(["waiting"]);
  });

  it("says CI runs are left out when the server marks that source forbidden", async () => {
    setup("runs?ci=1", READ);
    expect(await screen.findByTestId("runs-source-ci-forbidden", undefined, LONG)).toBeTruthy();
    expect(screen.queryByTestId("run-row-ci1")).toBeNull();
    expect(screen.getByTestId("run-row-r-running")).toBeTruthy();
  });

  it("does not warn about CI permission when the reader did not ask for CI runs", async () => {
    setup("runs", READ);
    await screen.findByTestId("run-row-r-running", undefined, LONG);
    expect(screen.queryByTestId("runs-source-ci-forbidden")).toBeNull();
  });

  it("shows a plain server sentence when the list fails, not the raw response body", async () => {
    setup("runs", READ, (s) => s.failAlways.set(`GET /api/ws/${WS}/dbt/runs`, { status: 500, body: { error: "boom (simulated)" } }));
    await waitFor(() => expect(runCalls().length).toBeGreaterThan(0), LONG);
    expect(await screen.findByText(SERVER_ERROR_TEXT, undefined, LONG)).toBeInTheDocument();
    expect(screen.queryByText("boom (simulated)")).toBeNull();
    expect(screen.queryByText(/not available on this server yet/)).toBeNull();
    expect(screen.queryByTestId("run-row-r-running")).toBeNull();
  });
});
