import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/sonner";
import { RequireFeature } from "@/components/explore/RequireFeature";
import { DBT_NOT_CONFIGURED_MESSAGE } from "../dbtErrors";
const RUN = (n: number) => `00000000-0000-4000-8000-0000000000${String(n).padStart(2, "0")}`;

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read", "dbt:run:read", "dbt:environment:read"];

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function open(path: string, permissions = [...READ, "dbt:job:run"], more?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.seedObservability();
  more?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${path}`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const sent = (method: string, suffix: string) => server.calls.filter((c) => c.method === method && c.path.endsWith(suffix));

describe("Health", () => {
  it("shows the 403 page when the project list is refused", async () => {
    open("health", [...READ, "dbt:job:run"], (s) => s.failAlways.set(`GET /api/ws/${WS}/dbt/projects`, { status: 403, body: { error: "forbidden" } }));
    expect(await screen.findByText(/dbt:read permission to see health/, undefined, LONG)).toBeTruthy();
  });

  it("says the server cannot be reached, not the browser's 'Failed to fetch'", async () => {
    open("health", [...READ, "dbt:job:run"], (s) => {
      const real = s.installFetch.bind(s);
      s.installFetch = (set) => {
        real(set);
        const inner = globalThis.fetch;
        set("fetch", (...a: Parameters<typeof fetch>) => (String(a[0]).includes("/health") ? Promise.reject(new TypeError("Failed to fetch")) : inner(...a)));
      };
    });
    await screen.findAllByText(/Could not reach the server/, undefined, LONG);
    expect(screen.queryByText("Failed to fetch")).toBeNull();
  });

  it("shows the four workspace cards and the four regions", async () => {
    open("health");
    expect(await screen.findByTestId("health-card-pipelines-value", undefined, LONG)).toHaveTextContent("2 failing");
    expect(screen.getByTestId("health-card-tests-value")).toHaveTextContent("5 failing");
    expect(screen.getByTestId("health-card-freshness-value")).toHaveTextContent("2 late");
    expect(screen.getByTestId("health-card-build-value")).toHaveTextContent("+18%");
    for (const r of ["failures", "freshness", "partitions", "slowest"]) expect(await screen.findByTestId(`region-${r}`)).toBeTruthy();
    expect(sent("GET", "/health").at(-1)?.query.get("env")).toBe("env-prod");
  });

  it("lists failures per node with the way out of each", async () => {
    open("health");
    const row = await screen.findByTestId("failure-test.shop.unique_orders_id", undefined, LONG);
    expect(within(row).getByText("Test failed")).toBeTruthy();
    expect(within(row).getByText("3×")).toBeTruthy();
    expect(within(row).getByRole("link", { name: /Open the last run/ })).toHaveAttribute("href", expect.stringContaining("/runs/"));
    expect(within(row).getByRole("button", { name: /Rerun unique_orders_id from failed/ })).toBeEnabled();
    const blocked = screen.getByTestId("failure-model.shop.staging.stg_payments");
    expect(within(blocked).getByRole("button", { name: /Rerun stg_payments/ })).toBeDisabled();
  });

  it("sorts freshness late first and says the policy in the server's seconds", async () => {
    open("health");
    const region = await screen.findByTestId("region-freshness", undefined, LONG);
    await within(region).findByText("raw.orders");
    const names = within(region).getAllByRole("row").slice(1).map((r) => within(r).getAllByRole("cell")[0]!.textContent);
    expect(names[0]).toContain("raw.orders");
    expect(names.at(-1)).toContain("orders_enriched");
    expect(within(region).getAllByText("warn 6h · error 12h").length).toBeGreaterThan(0);
    expect(within(region).getByText("Late (error)")).toBeTruthy();
  });

  it("checks one source now and refreshes", async () => {
    const user = userEvent.setup();
    open("health");
    await user.click(await screen.findByRole("button", { name: "Check raw.orders now" }, LONG));
    await vi.waitFor(() => expect(sent("POST", "/freshness/check")).toHaveLength(1), LONG);
    expect(sent("POST", "/freshness/check")[0]!.body).toEqual({ select: ["source.shop.raw.orders"] });
    await screen.findByText(/Checking raw.orders/, undefined, LONG);
    await vi.waitFor(() => expect(within(screen.getByTestId("fresh-source.shop.raw.orders")).getByText("Fresh")).toBeTruthy(), LONG);
  });

  it.each([
    [503, "dbt_not_configured", DBT_NOT_CONFIGURED_MESSAGE],
    [409, "freshness_not_configured", "This source has no freshness rule, so there is nothing to check."],
    [409, "freshness_check_running", "A freshness check is already running here."],
    [501, "not_implemented", "Check now is not available on this server yet."],
  ])("says a %i %s on Check now in plain words and leaves the table", async (status, code, text) => {
    const user = userEvent.setup();
    open("health", undefined, (s) => s.failAlways.set("POST /environments/env-prod/freshness/check", { status, body: { error: code, code } }));
    await user.click(await screen.findByRole("button", { name: "Check raw.orders now" }, LONG));
    expect(await screen.findByText(text, undefined, LONG)).toBeTruthy();
    expect(within(screen.getByTestId("fresh-source.shop.raw.orders")).getByText("Late (error)")).toBeTruthy();
  });

  it("says a 503 dbt_not_configured on Rerun with the same sentence", async () => {
    const user = userEvent.setup();
    open("health", undefined, (s) => s.failAlways.set(`POST /runs/${RUN(1)}/rerun`, { status: 503, body: { error: "x", code: "dbt_not_configured" } }));
    const row = await screen.findByTestId("failure-test.shop.unique_orders_id", undefined, LONG);
    await user.click(within(row).getByRole("button", { name: /Rerun unique_orders_id from failed/ }));
    // The request first: when the message is missing, this says whether the click or the message was lost.
    await vi.waitFor(() => expect(sent("POST", `/runs/${RUN(1)}/rerun`)).toHaveLength(1), LONG);
    expect(await screen.findByText(DBT_NOT_CONFIGURED_MESSAGE, undefined, LONG)).toBeTruthy();
  });

  it("locks Check now without dbt:job:run and says why", async () => {
    open("health", READ);
    const btn = await screen.findByRole("button", { name: "Check raw.orders now" }, LONG);
    expect(btn).toBeDisabled();
    expect(btn.closest("span")).toHaveAttribute("title", "You need the dbt:job:run permission.");
  });

  it("loads every failure on request", async () => {
    const user = userEvent.setup();
    open("health", undefined, (s) => {
      for (let i = 0; i < 6; i++) s.obs.failures.push({ ...s.obs.failures[0], unique_id: `test.shop.extra_${i}`, name: `extra_${i}` });
    });
    expect(await screen.findByTestId("failures-count", undefined, LONG)).toHaveTextContent("Showing 5 of 9");
    await user.click(screen.getByRole("button", { name: "Show all failures" }));
    await vi.waitFor(() => expect(screen.getByTestId("failures-count")).toHaveTextContent("Showing 9 of 9"), LONG);
  });

  it("goes back a day and says it is not today", async () => {
    const user = userEvent.setup();
    open("health");
    await screen.findByTestId("region-failures", undefined, LONG);
    await user.click(screen.getByRole("button", { name: "Previous day" }));
    expect(await screen.findByTestId("past-banner", undefined, LONG)).toHaveTextContent("Viewing 2026-12-09");
    await vi.waitFor(() => expect(sent("GET", "/health").at(-1)?.query.get("day")).toBe("2026-12-09"), LONG);
    await user.click(screen.getByRole("button", { name: "Today" }));
    await vi.waitFor(() => expect(screen.queryByTestId("past-banner")).toBeNull(), LONG);
  });

  it("does not say nothing failed when the header counts failed runs but no node failed", async () => {
    open("health", undefined, (s) => {
      s.obs.failures = [];
    });
    const line = await screen.findByTestId("nothing-failed", undefined, LONG);
    expect(line).toHaveTextContent("2 of 42 runs failed, but no model or test failure was recorded");
    expect(line).not.toHaveTextContent("Nothing failed");
  });

  it("collapses a clean day to one line instead of an empty page", async () => {
    open("health", undefined, (s) => {
      s.obs.noRuns = true;
    });
    expect(await screen.findByTestId("nothing-failed", undefined, LONG)).toHaveTextContent("No runs on this day.");
    expect(screen.getByTestId("partitions-empty")).toBeTruthy();
  });

  it("explains an environment with no release", async () => {
    open("health?env=env-stg");
    expect(await screen.findByText("No release in staging yet", undefined, LONG)).toBeTruthy();
    expect(screen.getByRole("link", { name: "Open Deploy" })).toBeTruthy();
  });

  it("says the server cannot answer yet when it is a 501, and keeps the page", async () => {
    open("health", undefined, (s) => {
      s.obs.healthReply = { status: 501, body: { error: "not implemented", code: "not_implemented" } };
      s.obs.summaryReply = { status: 501, body: { error: "not implemented", code: "not_implemented" } };
    });
    expect(await screen.findByText("Health is not available on this server yet.", undefined, LONG)).toBeTruthy();
    expect(screen.getByTestId("health-cards-error")).toBeTruthy();
  });

  it("retries a failed read and keeps the filters", async () => {
    const user = userEvent.setup();
    open("health", undefined, (s) => {
      s.obs.healthReply = { status: 500, body: { error: "boom", code: "internal" } };
    });
    await screen.findByTestId("health-error", undefined, LONG);
    server.obs.healthReply = null;
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByTestId("region-failures", undefined, LONG)).toBeTruthy();
  });
});

describe("Home health strip", () => {
  it("shows three cards, each opening Health at its region, and leaves the pipeline count to the pipeline cards", async () => {
    open("home");
    const card = await screen.findByTestId("health-card-freshness", undefined, LONG);
    expect(screen.getByTestId("health-card-tests")).toBeTruthy();
    expect(screen.getByTestId("health-card-build")).toBeTruthy();
    expect(screen.queryByTestId("health-card-pipelines")).toBeNull();
    expect(within(card).getByRole("link", { name: "Freshness" })).toHaveAttribute("href", `/pipelines/${WS}/health?section=freshness`);
  });

  it("leaves the strip out for a reader without dbt:run:read", async () => {
    open("home", ["dbt:read"]);
    await screen.findByText("My work", undefined, LONG);
    await vi.waitFor(() => expect(screen.queryByTestId("home-health-strip")).toBeNull(), LONG);
  });
});
