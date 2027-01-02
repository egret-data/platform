import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { at, NOW, serve, show } from "./harness";

vi.mock("@/api/client", async (orig) => ({ ...(await orig<typeof import("@/api/client")>()), apiFetch: vi.fn() }));
vi.mock("@/routes/dbt/pipelines/PipelinesListPage", () => ({ default: () => <h1>Pipelines of today</h1> }));

let fake: ReturnType<typeof serve>;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(NOW);
  fake = serve();
});
afterEach(() => vi.useRealTimers());

/** The row of one DAG, found by its name link: cheaper than asking roles of the whole table. */
const row = async (dag: string) => (await screen.findByText(dag, { selector: "a" })).closest("tr")!;
const tab = (name: RegExp) => screen.getByRole("tab", { name });

describe("which list /pipelines shows", () => {
  it("shows today's page and nothing new while Airflow is off", async () => {
    fake.db.enabled = false;
    const { container } = show();
    expect(await screen.findByText("Pipelines of today")).toBeInTheDocument();
    expect(container.textContent).toBe("Pipelines of today");
  });

  it.each([
    ["no environment is mapped", () => fake.db.environments.forEach((e) => (e.instance_id = null))],
    ["the read is refused", () => (fake.db.failReads = { status: 403, code: "forbidden", error: "forbidden" })],
    ["the server fails", () => (fake.db.failReads = { status: 500, code: "internal", error: "boom" })],
  ])("shows today's page when %s", async (_, arrange) => {
    arrange();
    const { container } = show();
    expect(await screen.findByText("Pipelines of today")).toBeInTheDocument();
    expect(container.textContent).toBe("Pipelines of today");
  });

  it("does not ask about Airflow for a reader without dbt:run:read", async () => {
    show("/pipelines/ws", ["dbt:read"]);
    expect(await screen.findByText("Pipelines of today")).toBeInTheDocument();
    expect(fake.calls).toHaveLength(0);
  });

  it("does not flash today's page before it knows, and keeps it reachable", async () => {
    show();
    expect(screen.queryByText("Pipelines of today")).toBeNull();
    const link = await screen.findByRole("link", { name: "their own list" });
    expect(link).toHaveAttribute("href", "/pipelines/ws?list=yaml");
    // A sentence under the description, not a word beside the environment choice.
    expect(link.parentElement).toHaveTextContent("Your YAML pipelines are in their own list.");
    expect(link.closest("header div")).toContainElement(screen.getByRole("heading", { level: 1 }));
    expect(link).toHaveClass("underline");
    fireEvent.click(link);
    expect(await screen.findByText("Pipelines of today")).toBeInTheDocument();
  });
});

describe("the list", () => {
  it("heads the page with the release, and drops it when the rows differ", async () => {
    show();
    expect(await screen.findByText("The DAGs that run in the chosen environment, from release r8.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Scheduled dbt job/ })).toBeNull();
  });

  it("drops the release when the rows have more than one", async () => {
    fake.db.pipelines[0].release = { id: "rel-9", label: "r9" };
    show();
    expect(await screen.findByText("The DAGs that run in the chosen environment.")).toBeInTheDocument();
  });

  it("counts the tabs, keeps them in the address and says when one is empty", async () => {
    fake.db.pipelines.forEach((p) => {
      p.switch = "on";
      p.last_run = { ...p.last_run!, state: "success" };
    });
    show();
    await row("daily_sales");
    expect(tab(/^All/)).toHaveTextContent("All 4");
    fireEvent.mouseDown(tab(/^Failed/));
    expect(await screen.findByText("No pipeline failed.")).toBeInTheDocument();
    expect(at.path).toBe("/pipelines/ws?tab=failed");
    fireEvent.mouseDown(tab(/^Paused/));
    expect(await screen.findByText("No pipeline is paused.")).toBeInTheDocument();
  });

  it("asks for the environment and tab of the address", async () => {
    show("/pipelines/ws?env=staging&tab=failed");
    await waitFor(() => expect(fake.calls.some((c) => c.path.endsWith("/pipelines"))).toBe(true));
    const call = fake.calls.find((c) => c.path.endsWith("/pipelines"))!;
    expect([call.query.get("env_type"), call.query.get("state")]).toEqual(["staging", "failed"]);
  });

  it("says when there is no DAG at all and when the environment has no Airflow", async () => {
    fake.db.pipelines = [];
    show();
    expect(await screen.findByText("No DAGs yet. Add a file to the DAG folder of your project and deploy a release.")).toBeInTheDocument();
  });

  it("says the environment does not use Airflow", async () => {
    fake.db.environments[1].instance_id = null;
    show("/pipelines/ws?env=staging");
    expect(await screen.findByText("This environment does not use Airflow.")).toBeInTheDocument();
  });

  it("offers a project choice only when there is more than one", async () => {
    show();
    await row("daily_sales");
    expect(screen.queryByRole("combobox", { name: "Project" })).toBeNull();
  });

  it("fills a row", async () => {
    show();
    const daily = await row("daily_sales");
    const cells = within(daily);
    expect(cells.getByText("sales")).toBeInTheDocument();
    expect(cells.getByText("Every day at 06:00")).toBeInTheDocument();
    expect(cells.getByText("Failed")).toBeInTheDocument();
    expect(cells.getByText("8 hours ago")).toBeInTheDocument();
    expect(cells.getByText("Jan 3, 06:00")).toBeInTheDocument();
    expect(cells.getByText("in 16 hours")).toBeInTheDocument();
    expect(cells.getByText("Linh Tran")).toBeInTheDocument();
  });

  it("says never run, off after the current run, paused, overdue, and why a DAG cannot run", async () => {
    const [daily, finance, hourly, marketing] = fake.db.pipelines;
    Object.assign(daily, { last_run: null, recent: [], switch: "off_after_run", in_release: false });
    Object.assign(hourly, { overdue_since: fake.morning(0), broken: true });
    Object.assign(marketing, { next_run_at: null, schedule: null, owner: null });
    expect(finance.switch).toBe("off");
    show();
    const first = within(await row("daily_sales"));
    expect(first.getByText("Never run")).toBeInTheDocument();
    expect(first.getByText("Off after the current run")).toBeInTheDocument();
    expect(first.queryByText("Paused")).toBeNull();
    expect(first.getByText("Not in the current release")).toBeInTheDocument();
    expect(within(await row("finance_close")).getByText("Paused")).toBeInTheDocument();
    const third = within(await row("hourly_ingest"));
    expect(third.getByText("Should have started at 06:00")).toBeInTheDocument();
    expect(third.getByText("The file does not load")).toBeInTheDocument();
    expect(within(await row("marketing_sync")).getByText("No schedule")).toBeInTheDocument();
  });

  it("draws the recent runs as one list with one tab stop, and leaves tries out", async () => {
    const daily = fake.db.pipelines[0];
    daily.recent = [
      { id: "a", state: "success", interrupted: false, duration_s: 10, run_after: fake.morning(2) },
      { id: "try", state: "failed", interrupted: false, duration_s: 99_999, run_after: fake.morning(1), is_try: true },
      { id: "b", state: "failed", interrupted: false, duration_s: 1344, run_after: fake.morning(0) },
    ];
    show();
    const list = within(await row("daily_sales")).getByRole("list", { name: "Recent runs of daily_sales" });
    const bars = within(list).getAllByRole("link");
    expect(bars.map((b) => b.getAttribute("aria-label"))).toEqual(["Dec 31, 06:00: success, 10s", "Jan 2, 06:00: failed, 22m 24s"]);
    expect(bars[1]).toHaveAttribute("href", "/pipelines/ws/airflow/runs/b");
    expect(bars.map((b) => b.tabIndex)).toEqual([-1, 0]);
    expect((bars[0].firstChild as HTMLElement).style.height).toBe("4px");
    expect((bars[1].firstChild as HTMLElement).style.height).toBe("24px");
    act(() => bars[1].focus());
    fireEvent.keyDown(bars[1], { key: "ArrowLeft" });
    expect(bars[0]).toHaveFocus();
    expect(bars.map((b) => b.tabIndex)).toEqual([0, -1]);
    fireEvent.keyDown(bars[0], { key: "ArrowLeft" });
    expect(bars[0]).toHaveFocus();
    fireEvent.keyDown(bars[0], { key: "End" });
    expect(bars[1]).toHaveFocus();
  });

  it.each([".", "a/b", "%2e", "x".repeat(250), "báo_cáo"])("links a DAG called %s through the query", async (dag) => {
    fake.db.pipelines = [fake.pipeline(dag)];
    show();
    const link = await screen.findByText(dag, { selector: "a" });
    const url = new URL(link.getAttribute("href")!, "http://x");
    expect(url.pathname).toBe("/pipelines/ws/airflow/env-prod/pipeline");
    expect(url.searchParams.get("dag")).toBe(dag);
  });

  it("takes the data away when the right is taken away", async () => {
    const { client } = show();
    await row("daily_sales");
    fake.db.failReads = { status: 403, code: "forbidden", error: "forbidden" };
    await act(() => client.invalidateQueries({ queryKey: ["airflow-runs"] }));
    expect(await screen.findByText("You don't have access to this page.")).toBeInTheDocument();
    expect(screen.queryByText("daily_sales")).toBeNull();
  });

  it("keeps the rows and says so when a later read fails", async () => {
    const { client } = show();
    await row("daily_sales");
    fake.db.failReads = { status: 503, code: "unavailable", error: "The server is busy." };
    await act(() => client.invalidateQueries({ queryKey: ["airflow-runs"] }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The server is busy.");
    expect(screen.getByText("daily_sales")).toBeInTheDocument();
  });

  it("says how old the data is when Airflow is stopped", async () => {
    fake.db.sourceState = "stopped";
    show();
    expect(await screen.findByText("Airflow is stopped. Schedules do not run. As of 14:02.")).toBeInTheDocument();
  });

  it.each(["stopped", "blocked"] as const)("promises no next run while Airflow is %s", async (state) => {
    fake.db.sourceState = state;
    show();
    const daily = within(await row("daily_sales"));
    expect(daily.queryByText("Jan 3, 06:00")).toBeNull();
    expect(daily.queryByText("in 16 hours")).toBeNull();
    expect(daily.getByText("—")).toBeInTheDocument();
    for (const control of [daily.getByRole("button", { name: "Run now" }), daily.getByRole("switch")]) {
      expect(control).toHaveAttribute("aria-disabled", "true");
      expect(control).toHaveAttribute("title", "This environment has no running Airflow instance.");
    }
    expect(within(await row("finance_close")).getByText("Paused")).toBeInTheDocument();
  });
});
