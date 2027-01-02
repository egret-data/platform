import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within, act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/sonner";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const READ = ["dbt:read", "dbt:environment:read", "dbt:job:read", "dbt:run:read"];
const ALL = [...READ, "dbt:job:run", "dbt:job:manage"];

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
// The pages poll on the clock: move it instead of sleeping until the next poll. `shouldAdvanceTime` keeps `findBy` going.
const fakeClock = () => vi.useFakeTimers({ shouldAdvanceTime: true });
const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function seed() {
  server.environments.push(
    { id: "env1", name: "prod", deployment_type: "production", job_count: 1 },
    { id: "env2", name: "staging", deployment_type: "staging", job_count: 1 },
  );
  server.jobs.push(
    { id: "job1", project_id: PROJECT, environment_id: "env1", name: "nightly", enabled: true, steps: ["build", "test"], on_overlap: "skip", schedule: null, api_trigger: false },
    { id: "job2", project_id: PROJECT, environment_id: "env2", name: "hourly", enabled: true, steps: ["run"], on_overlap: "queue", schedule: null, api_trigger: false },
  );
}

function aRun(id: string, over: Record<string, unknown> = {}) {
  return {
    id,
    job_id: "job1",
    environment_id: "env1",
    status: "success",
    git_sha: "0123456789abcdef0123456789abcdef01234567",
    triggered_by: { kind: "schedule", user: null },
    queued_at: "2026-12-06T07:00:00Z",
    started_at: "2026-12-06T07:00:05Z",
    finished_at: "2026-12-06T07:03:10Z",
    error: null,
    overlap_skipped: false,
    steps: [
      { index: 0, command: "dbt build", status: "success", invocation_id: null },
      { index: 1, command: "dbt test", status: "success", invocation_id: null },
    ],
    artifacts: [{ name: "run_results.json", size: 2048 }],
    ...over,
  };
}

function open(path: string, permissions = ALL, more?: () => void) {
  server = new FakeDbtServer({ permissions });
  seed();
  more?.();
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}${path}`]}>
          <Routes>
            <Route
              path="/explore/:workspace/dbt/*"
              element={
                <RequireFeature feature="dbt">
                  <DbtRoutes />
                </RequireFeature>
              }
            />
            <Route path="/pipelines/:workspace/*" element={<RequireFeature feature="dbt"><PipelinesRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const sent = (method: string, suffix: string) => server.calls.filter((c) => c.method === method && c.path.endsWith(suffix));

describe("Runs tab", () => {
  it("lists runs with the job and environment names", async () => {
    open("?tab=runs", ALL, () => server.runs.push(aRun("run00001"), aRun("run00002", { job_id: "job2", environment_id: "env2", status: "error" })));
    const rows = await screen.findAllByRole("row", undefined, LONG);
    expect(rows).toHaveLength(3);
    expect(within(rows[1]!).getByText("nightly")).toBeTruthy();
    expect(within(rows[1]!).getByText("Success")).toBeTruthy();
    expect(within(rows[1]!).getByText("prod")).toBeTruthy();
    expect(within(rows[1]!).getByText("0123456")).toBeTruthy();
    expect(within(rows[1]!).getByText("3m 5s")).toBeTruthy();
    expect(within(rows[2]!).getByText("hourly")).toBeTruthy();
    expect(within(rows[2]!).getByText("Error")).toBeTruthy();
  });

  it("filters by job and by status on the server", async () => {
    const user = userEvent.setup();
    open("?tab=runs", ALL, () => server.runs.push(aRun("run00001"), aRun("run00002", { job_id: "job2", environment_id: "env2", status: "error" })));
    await screen.findByText("nightly", undefined, LONG);

    await user.click(screen.getByRole("combobox", { name: "Status" }));
    await user.click(await screen.findByRole("option", { name: "Error" }));
    await vi.waitFor(() => expect(within(screen.getByRole("table")).queryByText("nightly")).toBeNull(), LONG);
    expect(within(screen.getByRole("table")).getByText("hourly")).toBeTruthy();
    expect(sent("GET", "/runs").at(-1)?.query.getAll("status")).toEqual(["error"]);

    await user.click(screen.getByRole("button", { name: "Clear filters" }));
    await user.click(screen.getByRole("combobox", { name: "Job" }));
    await user.click(await screen.findByRole("option", { name: "nightly" }));
    await vi.waitFor(() => expect(within(screen.getByRole("table")).queryByText("hourly")).toBeNull(), LONG);
    expect(within(screen.getByRole("table")).getByText("nightly")).toBeTruthy();
    expect(sent("GET", "/runs").at(-1)?.query.get("job")).toBe("job1");
    expect(sent("GET", "/runs").at(-1)?.query.getAll("status")).toEqual([]);
  });

  it("says when a filter matches nothing", async () => {
    const user = userEvent.setup();
    open("?tab=runs", ALL, () => server.runs.push(aRun("run00001")));
    await screen.findByText("nightly", undefined, LONG);
    await user.click(screen.getByRole("combobox", { name: "Status" }));
    await user.click(await screen.findByRole("option", { name: "Queued" }));
    await screen.findByText("No run matches these filters", undefined, LONG);
  });

  it("pages by cursor with Load more", async () => {
    const user = userEvent.setup();
    open("?tab=runs", ALL, () => {
      for (let i = 0; i < 30; i++) server.runs.push(aRun(`run${String(i).padStart(5, "0")}`));
    });
    await screen.findAllByRole("row", undefined, LONG);
    expect(screen.getAllByRole("row")).toHaveLength(26);
    await user.click(screen.getByRole("button", { name: "Load more" }));
    await vi.waitFor(() => expect(screen.getAllByRole("row")).toHaveLength(31), LONG);
    expect(sent("GET", "/runs").at(-1)?.query.get("cursor")).toBe("25");
    expect(screen.queryByRole("button", { name: "Load more" })).toBeNull();
  });

  it("without job and environment read it leaves those filters out and shows a short id", async () => {
    open("?tab=runs", ["dbt:read", "dbt:run:read"], () => server.runs.push(aRun("run00001")));
    await screen.findByText("Job job1", undefined, LONG);
    expect(screen.queryByRole("combobox", { name: "Job" })).toBeNull();
    expect(screen.queryByRole("combobox", { name: "Environment" })).toBeNull();
    expect(screen.getByRole("combobox", { name: "Status" })).toBeTruthy();
    // The names are not fetched at all: those lists would answer 403.
    expect(sent("GET", "/jobs")).toHaveLength(0);
    expect(sent("GET", "/environments")).toHaveLength(0);
  });

  it("refreshes a list that holds an active run until it finishes", async () => {
    fakeClock();
    open("?tab=runs", ALL, () => server.runs.push(aRun("run00001", { status: "running", finished_at: null })));
    await screen.findByText("Running", undefined, LONG);
    server.runs[0]!.status = "success";
    server.runs[0]!.finished_at = "2026-12-06T07:03:10Z";
    await later(2500);
    await screen.findByText("Success", undefined, LONG);
  });

  it("shows an overlap-skipped run as skipped", async () => {
    open("?tab=runs", ALL, () => server.runs.push(aRun("run00001", { status: "cancelled", overlap_skipped: true })));
    await screen.findByText("Skipped: overlap", undefined, LONG);
  });
});

describe("Run now", () => {
  it("queues a run and opens it", async () => {
    const user = userEvent.setup();
    open("?tab=jobs");
    await user.click(await screen.findByRole("button", { name: "Run nightly now" }, LONG));
    await screen.findByRole("heading", { name: "nightly" }, LONG);
    expect(sent("POST", "/jobs/job1/run")).toHaveLength(1);
    expect(sent("POST", "/jobs/job1/run")[0]!.body).toEqual({});
    expect(screen.getAllByText("Queued").length).toBeGreaterThan(0);
  });

  it("is not offered without dbt:job:run", async () => {
    open("?tab=jobs", READ);
    await screen.findByText("nightly", undefined, LONG);
    expect(screen.queryByRole("button", { name: /now$/ })).toBeNull();
  });

  it("is not offered to dbt:job:manage alone, which only edits the job", async () => {
    open("?tab=jobs", [...READ, "dbt:job:manage"]);
    await screen.findByRole("button", { name: "Edit nightly" }, LONG);
    expect(screen.queryByRole("button", { name: "Run nightly now" })).toBeNull();
  });

  it("explains a skipped overlap and stays on the list", async () => {
    const user = userEvent.setup();
    open("?tab=jobs", ALL, () => server.runs.push(aRun("run00001", { status: "running" })));
    await user.click(await screen.findByRole("button", { name: "Run nightly now" }, LONG));
    await screen.findByText(/already has a run in progress/, undefined, LONG);
    expect(screen.getByText("nightly")).toBeTruthy();
  });

  it("without dbt:run:read it says the job was queued and stays on the list", async () => {
    const user = userEvent.setup();
    open("?tab=jobs", ["dbt:read", "dbt:job:read", "dbt:job:run"]);
    await user.click(await screen.findByRole("button", { name: "Run nightly now" }, LONG));
    await screen.findByText("nightly queued", undefined, LONG);
    expect(sent("POST", "/jobs/job1/run")).toHaveLength(1);
  });
});

describe("Run page", () => {
  it("shows the steps, opens the failed one and streams its log", async () => {
    open("/runs/run00001", ALL, () => {
      server.runs.push(
        aRun("run00001", {
          status: "error",
          error: "step 2 failed",
          steps: [
            { index: 0, command: "dbt build", status: "error", invocation_id: null },
            { index: 1, command: "dbt test", status: "cancelled", invocation_id: null },
          ],
        }),
      );
      server.runLogs.set("run00001/0", ["Running build", "1 of 2 FAIL not_null_orders_id"]);
    });
    await screen.findByText("step 2 failed", undefined, LONG);
    expect(screen.getByRole("heading", { name: "nightly" })).toBeTruthy();
    await screen.findByText("1 of 2 FAIL not_null_orders_id", undefined, LONG);
    expect(sent("GET", "/runs/run00001/steps/0/logs")).toHaveLength(1);
    expect(sent("GET", "/runs/run00001/steps/1/logs")).toHaveLength(0);
  });

  it("follows the running step: a later line arrives and the stream resumes after the last one", async () => {
    open("/runs/run00001", ALL, () => {
      server.runs.push(
        aRun("run00001", {
          status: "running",
          finished_at: null,
          steps: [{ index: 0, command: "dbt build", status: "running", invocation_id: null }],
        }),
      );
      server.runLogs.set("run00001/0", ["first line"]);
    });
    await screen.findByText("first line", undefined, LONG);
    server.runLogs.set("run00001/0", ["first line", "second line"]);
    await screen.findByText("second line", undefined, LONG);
    expect(sent("GET", "/runs/run00001/steps/0/logs").some((c) => c.query.get("after") === "1")).toBe(true);
    expect(screen.getAllByText("first line")).toHaveLength(1);
  });

  it("polls a running run until it shows the result", async () => {
    fakeClock();
    open("/runs/run00001", ALL, () => server.runs.push(aRun("run00001", { status: "running", finished_at: null })));
    await screen.findByRole("button", { name: /Cancel run/ }, LONG);
    server.runs[0]!.status = "success";
    server.runs[0]!.finished_at = "2026-12-06T07:03:10Z";
    await later(2500);
    await vi.waitFor(() => expect(screen.queryByRole("button", { name: /Cancel run/ })).toBeNull(), LONG);
  });

  it("opens another step on click and closes it again", async () => {
    const user = userEvent.setup();
    open("/runs/run00001", ALL, () => server.runs.push(aRun("run00001")));
    const first = await screen.findByRole("button", { name: /dbt build/ }, LONG);
    await user.click(first);
    await vi.waitFor(() => expect(first.getAttribute("aria-expanded")).toBe("true"), LONG);
    expect(sent("GET", "/runs/run00001/steps/0/logs")).toHaveLength(1);
    await user.click(first);
    await vi.waitFor(() => expect(first.getAttribute("aria-expanded")).toBe("false"), LONG);
  });

  it("offers Cancel on an active run to dbt:job:run and posts it", async () => {
    const user = userEvent.setup();
    open("/runs/run00001", ALL, () => server.runs.push(aRun("run00001", { status: "running", finished_at: null })));
    await user.click(await screen.findByRole("button", { name: /Cancel run/ }, LONG));
    await vi.waitFor(() => expect(sent("POST", "/runs/run00001/cancel")).toHaveLength(1), LONG);
    await screen.findAllByText("Cancelled", undefined, LONG);
    expect(screen.queryByRole("button", { name: /Cancel run/ })).toBeNull();
  });

  it("hides Cancel without dbt:job:run and on a finished run", async () => {
    open("/runs/run00001", READ, () => server.runs.push(aRun("run00001", { status: "running", finished_at: null })));
    await screen.findAllByText("Running", undefined, LONG);
    expect(screen.queryByRole("button", { name: /Cancel run/ })).toBeNull();
    cleanup();
    open("/runs/run00001", ALL, () => server.runs.push(aRun("run00001")));
    await screen.findAllByText("Success", undefined, LONG);
    expect(screen.queryByRole("button", { name: /Cancel run/ })).toBeNull();
  });

  it("tells the user when the run finished before Cancel went through", async () => {
    const user = userEvent.setup();
    open("/runs/run00001", ALL, () => server.runs.push(aRun("run00001", { status: "running", finished_at: null })));
    const cancel = await screen.findByRole("button", { name: /Cancel run/ }, LONG);
    server.runs[0]!.status = "success";
    await user.click(cancel);
    await screen.findByText("the run has already finished", undefined, LONG);
    await screen.findAllByText("Success", undefined, LONG);
  });

  it("lists the artifacts and downloads one through the API", async () => {
    const user = userEvent.setup();
    const create = vi.fn(() => "blob:artifact");
    const revoke = vi.fn();
    vi.stubGlobal("URL", Object.assign(URL, { createObjectURL: create, revokeObjectURL: revoke }));
    const click = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    open("/runs/run00001", ALL, () => server.runs.push(aRun("run00001")));
    await screen.findByText("run_results.json", undefined, LONG);
    expect(screen.getByText("2.0 KiB")).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Download run_results.json" }));
    await vi.waitFor(() => expect(create).toHaveBeenCalled(), LONG);
    expect(sent("GET", "/runs/run00001/artifacts/run_results.json")).toHaveLength(1);
    expect(click).toHaveBeenCalled();
    click.mockRestore();
  });

  it("says a run that does not exist does not exist", async () => {
    open("/runs/nope");
    await screen.findByText("This run does not exist.", undefined, LONG);
  });

  it("is refused without dbt:run:read", async () => {
    open("/runs/run00001", ["dbt:read"], () => server.runs.push(aRun("run00001")));
    await screen.findByText(/dbt:run:read/, undefined, LONG);
  });
});

describe("Run history (UX gaps)", () => {
  it("opens a run when its row is clicked and names who started it", async () => {
    const user = userEvent.setup();
    open("?tab=runs", ALL, () => server.runs.push(aRun("run00001", { triggered_by: { kind: "user", user: "someone-else-id" } })));
    const row = (await screen.findAllByRole("row", undefined, LONG))[1]!;
    expect(within(row).getByText("Manual · someone-")).toBeTruthy();
    await user.click(within(row).getByText("nightly"));
    expect(await screen.findByRole("heading", { name: "Steps" }, LONG)).toBeTruthy();
  });

  it("the Jobs tab links to the history of one job", async () => {
    const user = userEvent.setup();
    open("?tab=jobs", ALL, () => server.runs.push(aRun("run00001"), aRun("run00002", { job_id: "job2", environment_id: "env2" })));
    await user.click(await screen.findByRole("button", { name: "Run history of hourly" }, LONG));
    const rows = await screen.findAllByRole("row", undefined, LONG);
    expect(rows).toHaveLength(2);
    expect(within(rows[1]!).getByText("hourly")).toBeTruthy();
  });
});

describe("Docs and results viewers", () => {
  const manifest = {
    nodes: {
      "model.shop.orders": {
        resource_type: "model", name: "orders", package_name: "shop", description: "One row per <b>order</b>",
        original_file_path: "models/orders.sql", schema: "analytics", config: { materialized: "table" }, tags: ["daily"],
        depends_on: { nodes: ["source.shop.raw.orders_raw"] }, columns: { id: { description: "Order id" } },
      },
      "test.shop.not_null": { resource_type: "test", name: "not_null" },
    },
    sources: { "source.shop.raw.orders_raw": { resource_type: "source", name: "orders_raw", source_name: "raw", description: "", columns: {} } },
  };
  const catalog = { nodes: { "model.shop.orders": { columns: { id: { type: "BIGINT", index: 1 }, total: { type: "NUMERIC", index: 2 } } } }, sources: {} };
  const results = {
    elapsed_time: 4.2,
    results: [
      { unique_id: "model.shop.orders", status: "success", execution_time: 1.5, adapter_response: { rows_affected: 42 }, message: "OK" },
      { unique_id: "test.shop.not_null_orders_id", status: "fail", execution_time: 0.2, message: "Got 3 results" },
    ],
  };
  const art = (run: Record<string, unknown>) => {
    server.artifactBodies = { "manifest.json": manifest, "catalog.json": catalog, "run_results.json": results };
    server.runs.push(run);
  };

  it("shows the docs of a run as text, joining the catalog types, and never as markup", async () => {
    const user = userEvent.setup();
    open("/runs/run00001/docs", ALL, () =>
      art(aRun("run00001", { artifacts: [{ name: "manifest.json", size: 9 }, { name: "catalog.json", size: 9 }] })),
    );
    expect(await screen.findByRole("heading", { name: "orders" }, LONG)).toBeTruthy();
    expect(screen.getByText("One row per <b>order</b>")).toBeTruthy(); // literal text, not a bold tag
    expect(screen.getByText("BIGINT")).toBeTruthy();
    expect(screen.getByText("NUMERIC")).toBeTruthy();
    expect(screen.queryByText("not_null")).toBeNull(); // tests are not in the index
    await user.click(screen.getByRole("button", { name: "raw.orders_raw" }));
    expect(await screen.findByRole("heading", { name: "raw.orders_raw" })).toBeTruthy();
  });

  it("embeds the run's index.html in a sandboxed frame without same-origin", async () => {
    const user = userEvent.setup();
    open("/runs/run00001/docs", ALL, () =>
      art(
        aRun("run00001", {
          artifacts: [{ name: "manifest.json", size: 9 }, { name: "catalog.json", size: 9 }, { name: "index.html", size: 9 }],
        }),
      ),
    );
    await screen.findByRole("heading", { name: "orders" }, LONG);
    expect(screen.queryByTitle("dbt docs site")).toBeNull();
    await user.click(screen.getByRole("button", { name: "dbt docs site" }));
    const frame = screen.getByTitle("dbt docs site") as HTMLIFrameElement;
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(frame.getAttribute("src")).toMatch(/\/runs\/run00001\/artifacts\/index\.html$/);
  });

  it("offers no docs site view when the run has no index.html", async () => {
    open("/runs/run00001/docs", ALL, () =>
      art(aRun("run00001", { artifacts: [{ name: "manifest.json", size: 9 }, { name: "catalog.json", size: 9 }] })),
    );
    await screen.findByRole("heading", { name: "orders" }, LONG);
    expect(screen.queryByRole("button", { name: "dbt docs site" })).toBeNull();
  });

  it("opens the newest successful run that generated docs from the project docs link", async () => {
    open("/docs", ALL, () => {
      art(aRun("run00002", { artifacts: [{ name: "manifest.json", size: 9 }, { name: "catalog.json", size: 9 }] }));
      server.runs.push(aRun("run00003", { status: "error" }));
    });
    expect(await screen.findByRole("heading", { name: "orders" }, LONG)).toBeTruthy();
    expect(screen.getByText(/From run run00002/)).toBeTruthy();
  });

  it("says so when no run has docs", async () => {
    open("/docs", ALL, () => server.runs.push(aRun("run00001")));
    expect(await screen.findByText("No docs yet", undefined, LONG)).toBeTruthy();
  });

  // KI-431: a 403 on the run subpages is a Forbidden panel, not a missing artifact.
  it("shows the Forbidden panel on a run's docs when dbt:run:read is refused (KI-431)", async () => {
    open("/runs/run00001/docs", ["dbt:read"], () =>
      server.runs.push(aRun("run00001", { artifacts: [{ name: "manifest.json", size: 9 }, { name: "catalog.json", size: 9 }] })),
    );
    expect(await screen.findByText("403 — Forbidden", undefined, LONG)).toBeTruthy();
    expect(screen.getByText(/dbt:run:read permission to see this run's docs/)).toBeTruthy();
    expect(screen.queryByText(/has no docs to show/)).toBeNull();
  });

  it("shows the Forbidden panel on run results when dbt:run:read is refused (KI-431)", async () => {
    open("/runs/run00001/results", ["dbt:read"], () => server.runs.push(aRun("run00001")));
    expect(await screen.findByText("403 — Forbidden", undefined, LONG)).toBeTruthy();
    expect(screen.getByText(/dbt:run:read permission to see this run's results/)).toBeTruthy();
    expect(screen.queryByText(/no run_results\.json to show/)).toBeNull();
  });

  it("lists run_results as a table with the failing node first", async () => {
    open("/runs/run00001/results", ALL, () => art(aRun("run00001", { artifacts: [{ name: "run_results.json", size: 9 }] })));
    const rows = await screen.findAllByRole("row", undefined, LONG);
    expect(within(rows[1]!).getByText(/^fail$/i)).toBeTruthy();
    expect(within(rows[1]!).getByText("Got 3 results")).toBeTruthy();
    expect(within(rows[2]!).getByText("42")).toBeTruthy();
  });

  it("offers the viewers on the run page only for the artifacts the run has", async () => {
    open("/runs/run00001", ALL, () => art(aRun("run00001", { artifacts: [{ name: "run_results.json", size: 9 }] })));
    expect(await screen.findByRole("link", { name: "View results" }, LONG)).toBeTruthy();
    expect(screen.queryByRole("link", { name: "View docs" })).toBeNull();
  });
});
