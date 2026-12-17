import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { pipelineRunDtos } from "./fakePipelineRuns";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read", "dbt:run:read"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function runWith(step: Record<string, unknown>) {
  const base = pipelineRunDtos()[0] as Record<string, any>;
  return {
    ...base,
    id: "r-condition",
    status: "running",
    finished_at: null,
    pipeline: "daily_sales",
    steps: [
      {
        index: 0,
        command: "wait_asset",
        status: "running",
        step_id: "wait_inputs",
        step_type: "wait_asset",
        label: "Wait for inputs",
        kind: "asset",
        attempts: 1,
        ...step,
      },
    ],
  };
}

function setup(run: Record<string, unknown>) {
  server = new FakeDbtServer({ permissions: READ });
  server.wsRuns.seed();
  server.seedPipelineRuns();
  server.runs.unshift(run as never);
  server.installFetch((n, v) => vi.stubGlobal(n, v));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/pipelines/${WS}/runs/${PROJECT}/r-condition`]}>
          <Routes>
            <Route path="/pipelines/:workspace/*" element={<RequireFeature feature="dbt"><PipelinesRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("Run step condition chips", () => {
  it("shows the satisfied and missing leaves in their own groups", async () => {
    setup(
      runWith({
        condition_status: {
          satisfied: ["marts.orders", "ext.sales_raw"],
          missing: ["ext.sales_backfill"],
        },
      }),
    );
    const status = await screen.findByTestId("condition-status", undefined, LONG);
    const satisfied = within(status).getByTestId("condition-satisfied");
    const missing = within(status).getByTestId("condition-missing");
    expect(satisfied.textContent).toContain("marts.orders");
    expect(satisfied.textContent).toContain("ext.sales_raw");
    expect(satisfied.textContent).not.toContain("ext.sales_backfill");
    expect(missing.textContent).toContain("ext.sales_backfill");
    expect(missing.textContent).not.toContain("marts.orders");
    expect(missing.textContent).not.toContain("ext.sales_raw");
  });

  it("hides the chips when an older server sends no condition_status", async () => {
    setup(runWith({}));
    await screen.findByRole("button", { name: /Wait for inputs/ }, LONG);
    expect(screen.queryByTestId("condition-status")).toBeNull();
  });

  it("lays out 32 leaves with wrapping and keeps every leaf", async () => {
    const satisfied = Array.from({ length: 16 }, (_, i) => `marts.leaf_${String(i).padStart(2, "0")}`);
    const missing = Array.from({ length: 16 }, (_, i) => `ext.leaf_${String(i).padStart(2, "0")}`);
    setup(runWith({ condition_status: { satisfied, missing } }));
    const status = await screen.findByTestId("condition-status", undefined, LONG);
    expect(status.className).toContain("flex-wrap");
    const satisfiedGroup = within(status).getByTestId("condition-satisfied");
    const missingGroup = within(status).getByTestId("condition-missing");
    expect(satisfiedGroup.className).toContain("flex-wrap");
    expect(missingGroup.className).toContain("flex-wrap");
    expect(within(satisfiedGroup).getAllByText(/^marts\.leaf_/)).toHaveLength(16);
    expect(within(missingGroup).getAllByText(/^ext\.leaf_/)).toHaveLength(16);
  });

  it("truncates a 131-character name and keeps the full name in a tooltip", async () => {
    const name = `ext.${"a".repeat(127)}`;
    expect(name).toHaveLength(131);
    setup(runWith({ condition_status: { satisfied: [], missing: [name] } }));
    const chip = await screen.findByTitle(name, undefined, LONG);
    expect(chip.textContent).toBe(name);
    const text = within(chip).getByText(name);
    expect(text.className).toContain("truncate");
    expect(chip.className).toContain("max-w-64");
  });

  it("keeps every missing chip neutral while the step is running", async () => {
    const missing = Array.from({ length: 32 }, (_, i) => `ext.leaf_${String(i).padStart(2, "0")}`);
    setup(runWith({ status: "running", condition_status: { satisfied: [], missing } }));
    const status = await screen.findByTestId("condition-status", undefined, LONG);
    const group = within(status).getByTestId("condition-missing");
    const chips = within(group).getAllByTitle(/^ext\.leaf_/);
    expect(chips).toHaveLength(32);
    expect(chips.every((c) => c.getAttribute("data-status-tone") === "neutral")).toBe(true);
  });

  it("keeps missing chips neutral while a run has not started its step", async () => {
    setup(runWith({ status: "queued", condition_status: { satisfied: ["marts.orders"], missing: ["ext.sales_backfill"] } }));
    const status = await screen.findByTestId("condition-status", undefined, LONG);
    const chip = within(within(status).getByTestId("condition-missing")).getByTitle("ext.sales_backfill");
    expect(chip.getAttribute("data-status-tone")).toBe("neutral");
  });

  it.each(["timed_out", "error"])("marks missing chips destructive when the step ended %s", async (ended) => {
    setup(runWith({ status: ended, condition_status: { satisfied: ["marts.orders"], missing: ["ext.sales_backfill"] } }));
    const status = await screen.findByTestId("condition-status", undefined, LONG);
    const chip = within(within(status).getByTestId("condition-missing")).getByTitle("ext.sales_backfill");
    expect(chip.getAttribute("data-status-tone")).toBe("destructive");
  });

  it.each(["cancelled", "skipped", undefined])("keeps missing chips neutral when the step status is %s", async (stepStatus) => {
    setup(runWith({ status: stepStatus, condition_status: { satisfied: ["marts.orders"], missing: ["ext.sales_backfill"] } }));
    const status = await screen.findByTestId("condition-status", undefined, LONG);
    const missingChip = within(within(status).getByTestId("condition-missing")).getByTitle("ext.sales_backfill");
    expect(missingChip.getAttribute("data-status-tone")).toBe("neutral");
    const satisfiedChip = within(within(status).getByTestId("condition-satisfied")).getByTitle("marts.orders");
    expect(satisfiedChip.getAttribute("data-status-tone")).toBe("success");
  });

  it("renders only the missing group when nothing is satisfied", async () => {
    setup(runWith({ condition_status: { satisfied: [], missing: ["ext.only_missing"] } }));
    const status = await screen.findByTestId("condition-status", undefined, LONG);
    expect(within(status).queryByTestId("condition-satisfied")).toBeNull();
    expect(within(status).getByTestId("condition-missing").textContent).toContain("ext.only_missing");
  });

  it("renders only the satisfied group when nothing is missing", async () => {
    setup(runWith({ condition_status: { satisfied: ["marts.orders"], missing: [] } }));
    const status = await screen.findByTestId("condition-status", undefined, LONG);
    expect(within(status).queryByTestId("condition-missing")).toBeNull();
    expect(within(status).getByTestId("condition-satisfied").textContent).toContain("marts.orders");
  });
});
