import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { at, NOW, serve, show } from "./harness";

vi.mock("@/api/client", async (orig) => ({ ...(await orig<typeof import("@/api/client")>()), apiFetch: vi.fn() }));
// Monaco cannot load in jsdom: a textarea that honours the one option these pages care about.
vi.mock("@/components/monaco/MonacoEditor", () => ({
  default: (p: { value?: string; options?: { readOnly?: boolean } }) => (
    <textarea aria-label="Code" readOnly={p.options?.readOnly === true} value={p.value ?? ""} onChange={() => {}} />
  ),
}));

let fake: ReturnType<typeof serve>;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(NOW);
  fake = serve();
});
afterEach(() => vi.useRealTimers());

const PAGE = "/pipelines/ws/airflow/env-prod/pipeline?dag=daily_sales";
const cell = (name: string) => document.querySelector<HTMLElement>(`[aria-label="${name}"]`)!;
const grid = async () => {
  await screen.findByRole("grid", { name: /^Runs of/ });
};
const card = () => within(screen.getByRole("region", { name: "Chosen run" }));
const reread = (client: ReturnType<typeof show>["client"]) => act(() => client.invalidateQueries({ queryKey: ["airflow-runs"] }));

describe("the head", () => {
  it("names the pipeline, its facts and the way back, and has no Calendar", async () => {
    show(PAGE);
    expect(await screen.findByRole("heading", { level: 1, name: "daily_sales" })).toBeInTheDocument();
    expect(screen.getByText("Last run failed")).toBeInTheDocument();
    expect(screen.getByText("Every day at 06:00")).toBeInTheDocument();
    expect(screen.getByText("Jan 3, 06:00")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "r8 · Production" })).toHaveAttribute("href", "/pipelines/ws/deploy/proj-sales/releases/rel-8");
    expect(screen.getByRole("link", { name: "Pipelines" })).toHaveAttribute("href", "/pipelines/ws");
    expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual(["Overview", "Runs", "Tasks", "Code"]);
    expect(screen.getByRole("button", { name: "Run now" })).toBeInTheDocument();
  });

  it("says nothing about a last run that did not fail", async () => {
    show("/pipelines/ws/airflow/env-prod/pipeline?dag=hourly_ingest");
    await screen.findByRole("heading", { level: 1 });
    expect(screen.queryByText("Last run failed")).toBeNull();
  });

  it("keeps the tab in the address, and Back walks the tabs", async () => {
    show(PAGE);
    await grid();
    fireEvent.mouseDown(screen.getByRole("tab", { name: "Tasks" }));
    expect(at.path).toBe(`${PAGE}&tab=tasks`);
    fireEvent.mouseDown(screen.getByRole("tab", { name: "Code" }));
    await act(async () => void at.go(-1));
    expect(at.path).toBe(`${PAGE}&tab=tasks`);
    expect(screen.getByRole("tab", { name: "Tasks" })).toHaveAttribute("aria-selected", "true");
  });

  it.each([".", "a/b", "%2e", "x".repeat(250), "báo_cáo"])("asks for a DAG called %s in the query of every request", async (dag) => {
    fake.db.pipelines = [fake.pipeline(dag)];
    show(`/pipelines/ws/airflow/env-prod/pipeline?${new URLSearchParams({ dag })}`);
    await grid();
    for (const tab of ["Tasks", "Code", "Overview"]) fireEvent.mouseDown(screen.getByRole("tab", { name: tab }));
    await waitFor(() => expect(fake.calls.some((c) => c.path.endsWith("/code"))).toBe(true));
    const asked = fake.calls.filter((c) => c.path.includes("/environments/"));
    expect(new Set(asked.map((c) => c.query.get("dag_id")))).toEqual(new Set([dag]));
    expect(new Set(asked.map((c) => c.path.replace("/ws/ws/airflow/environments/env-prod/pipeline", "")))).toEqual(new Set(["", "/grid", "/tasks", "/code"]));
  });

  it("opens a pipeline that left the release, without its buttons", async () => {
    const none = { allowed: false, refusal: null };
    Object.assign(fake.db.pipelines[0], { in_release: false, release: null, actions: { run: none, switch: none } });
    show(PAGE);
    await grid();
    expect(screen.queryByRole("button", { name: "Run now" })).toBeNull();
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.queryByText(/not found/i)).toBeNull();
  });
});

describe("the grid and the side card", () => {
  it("names every cell by task, time and state", async () => {
    show(PAGE);
    await grid();
    expect(cell("fct_sales.run, Jan 2, 06:00: failed")).not.toBeNull();
    expect(cell("fct_sales.test, Jan 2, 06:00: upstream failed")).not.toBeNull();
    expect(cell("stg_orders, Jan 2, 06:00: success")).not.toBeNull();
    expect(cell("fct_sales, Jan 1, 06:00: success")).not.toBeNull();
  });

  it("shows the newest run, its failure and the ways in", async () => {
    show(PAGE);
    await grid();
    expect(card().getByText("Jan 2, 06:00")).toBeInTheDocument();
    expect(card().getByText("Scheduled run · 22m 24s · release r8")).toBeInTheDocument();
    expect(card().getByText("fct_sales.run failed after 2 tries")).toBeInTheDocument();
    expect(card().getByText("The query ran longer than its time limit.")).toBeInTheDocument();
    expect(card().getByText("It blocks 2 tasks: fct_sales.test and send_report did not run.")).toBeInTheDocument();
    expect(card().getByRole("link", { name: "Open run" })).toHaveAttribute("href", "/pipelines/ws/airflow/runs/daily_sales-0");
    expect(card().getByRole("link", { name: "Open log" })).toHaveAttribute("href", "/pipelines/ws/airflow/runs/daily_sales-0/task?task=fct_sales.run&tab=log");
    expect(card().queryByRole("button", { name: "Stop run" })).toBeNull();
  });

  it("is one tab stop: arrows move, Space chooses the run, Enter opens the task", async () => {
    show(PAGE);
    await grid();
    const table = screen.getByRole("grid");
    const stops = () => table.querySelectorAll('button[tabindex="0"]');
    expect(stops()).toHaveLength(1);
    const start = cell("wait_for_orders, Jan 2, 06:00: success");
    act(() => start.focus());
    fireEvent.keyDown(start, { key: "ArrowLeft" });
    const left = cell("wait_for_orders, Jan 1, 06:00: success");
    expect(left).toHaveFocus();
    fireEvent.keyDown(left, { key: "ArrowDown" });
    const group = cell("stg_orders, Jan 1, 06:00: success");
    expect(group).toHaveFocus();
    expect(stops()).toHaveLength(1);
    fireEvent.keyDown(group, { key: " " });
    expect(at.path).toBe(`${PAGE}&run=daily_sales-1`);
    expect(card().getByText("Jan 1, 06:00")).toBeInTheDocument();
    fireEvent.keyDown(group, { key: "ArrowDown" });
    // Enter is a click on a button.
    fireEvent.click(cell("stg_orders.run, Jan 1, 06:00: success"));
    expect(at.path).toBe("/pipelines/ws/airflow/runs/daily_sales-1/task?task=stg_orders.run&tab=log");
  });

  it("opens and closes a group, which then shows its worst state", async () => {
    show(PAGE);
    await grid();
    const toggle = screen.getByRole("button", { name: "fct_sales" });
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(cell("fct_sales.run, Jan 2, 06:00: failed")).toBeNull();
    expect(cell("fct_sales, Jan 2, 06:00: failed")).not.toBeNull();
  });

  it("names the states that are there in the legend", async () => {
    show(PAGE);
    await grid();
    const legend = screen.getByRole("list", { name: "Legend" });
    expect(within(legend).getAllByRole("listitem").map((l) => l.textContent)).toEqual(["Success", "Failed", "Upstream failed"]);
  });

  it("asks for 25 runs and for older ones", async () => {
    show(`${PAGE}&runs=25`);
    await grid();
    const grids = () => fake.calls.filter((c) => c.path.endsWith("/grid"));
    expect(grids()[0].query.get("runs")).toBe("25");
    fireEvent.click(screen.getByRole("button", { name: "Older runs" }));
    await waitFor(() => expect(grids().at(-1)!.query.get("before")).toBe("older-1"));
    expect(await screen.findByRole("button", { name: "Newest runs" })).toBeInTheDocument();
  });

  it("lists the copies of a mapped task for the chosen run", async () => {
    const g = fake.grid("daily_sales");
    g.tasks = g.tasks.map((t, i) => (i === 0 ? { ...t, has_copies: true } : t));
    g.runs = g.runs.map((r) => ({ ...r, copies: { "0": 2 } }));
    fake.db.grids.daily_sales = g;
    fake.db.copies.wait_for_orders = [{ map_index: 0, state: "success" }, { map_index: 1, state: "failed" }];
    show(PAGE);
    await grid();
    fireEvent.click(screen.getByRole("button", { name: "wait_for_orders ×2" }));
    expect(await screen.findByRole("link", { name: "Copy 1: Failed" })).toHaveAttribute("href", "/pipelines/ws/airflow/runs/daily_sales-0/task?task=wait_for_orders&index=1&tab=log");
    const read = fake.calls.find((c) => c.path.endsWith("/runs/daily_sales-0"))!;
    expect(read.query.get("task_id")).toBe("wait_for_orders");
  });

  it("keeps a chosen run that left the window until another is chosen", async () => {
    const { client } = show(`${PAGE}&run=daily_sales-13`);
    await grid();
    expect(card().getByText("Dec 20, 06:00")).toBeInTheDocument();
    const g = fake.grid("daily_sales");
    g.runs = g.runs.slice(1);
    g.as_of = fake.db.asOf!;
    fake.db.grids.daily_sales = g;
    await reread(client);
    await waitFor(() => expect(cell("send_report, Dec 20, 06:00: success")).toBeNull());
    expect(card().getByText("Dec 20, 06:00")).toBeInTheDocument();
  });

  it("goes on when the newest of the runs is deleted between two reads", async () => {
    const { client } = show(PAGE);
    await grid();
    const g = fake.grid("daily_sales");
    g.runs = g.runs.slice(0, -1);
    fake.db.grids.daily_sales = g;
    await reread(client);
    await waitFor(() => expect(card().getByText("Jan 1, 06:00")).toBeInTheDocument());
    expect(screen.getByRole("grid").querySelectorAll('button[tabindex="0"]')).toHaveLength(1);
  });

  it("draws runs without a duration, a run from the future and a state it does not know", async () => {
    const g = fake.grid("daily_sales");
    g.runs = g.runs.map((r) => ({ ...r, states: "ZZZZZZ", run: { ...r.run, duration_s: null, state: "paused_by_moon" as never } }));
    fake.db.grids.daily_sales = g;
    fake.db.pipelines[0].last_run!.started_at = new Date(NOW.getTime() + 5 * 60_000).toISOString();
    show(PAGE);
    await grid();
    expect(cell("fct_sales.run, Jan 2, 06:00: unknown")).not.toBeNull();
    expect(card().getByText("Unknown")).toBeInTheDocument();
    expect(card().getByText("Scheduled run · release r8")).toBeInTheDocument();
    expect(document.body.textContent).not.toContain("NaN");
  });

  it("follows a cleared run: failed places move on, the last failure stays", async () => {
    const { client } = show(`${PAGE}&tab=overview`);
    const last = await screen.findByRole("region", { name: "Last failure" });
    expect(screen.getByText("Last run failed")).toBeInTheDocument();
    const p = fake.db.pipelines[0];
    const failed = p.last_run!;
    fake.db.detail = { last_failure: { run: failed, failure: fake.failure } };
    p.last_run = { ...failed, state: "running", duration_s: null };
    await reread(client);
    await waitFor(() => expect(screen.queryByText("Last run failed")).toBeNull());
    expect(within(last).getByText("fct_sales.run failed after 2 tries")).toBeInTheDocument();
  });
});

describe("the other tabs", () => {
  it("shows the overview, without what the server left null", async () => {
    show(`${PAGE}&tab=overview`);
    expect(await screen.findByText("Last built Jan 1, 06:03")).toBeInTheDocument();
    expect(screen.queryByText("Tests that fail now")).toBeNull();
    expect(screen.queryByText("Who is told")).toBeNull();
  });

  it("lists failing tests and who is told", async () => {
    fake.db.detail = { failing_tests: [{ unique_id: "t.1", name: "not_null_id", failures: 3, since: fake.morning(1) }], alerts: [{ id: "a", name: "Data team" }] };
    show(`${PAGE}&tab=overview`);
    expect(await screen.findByText("Tests that fail now")).toBeInTheDocument();
    expect(screen.getByText("not_null_id")).toBeInTheDocument();
    expect(screen.getByText("Data team")).toBeInTheDocument();
  });

  it("lists the tasks", async () => {
    show(`${PAGE}&tab=tasks`);
    const row = within((await screen.findByText("send_report")).closest("tr")!);
    expect(row.getByText("EmailOperator")).toBeInTheDocument();
    expect(row.getByText("Success")).toBeInTheDocument();
    expect(row.getByText("3m 10s")).toBeInTheDocument();
  });

  it("shows the code read only, and says when it is cut or gone", async () => {
    fake.db.code = { release: { id: "rel-8", label: "r8" }, path: "dags/daily_sales.py", text: "print(1)", truncated: true };
    show(`${PAGE}&tab=code`);
    expect(await screen.findByDisplayValue("print(1)")).toHaveAttribute("readonly");
    expect(screen.getByText("dags/daily_sales.py · release r8")).toBeInTheDocument();
    expect(screen.getByText("The file is long. Only its first part is shown.")).toBeInTheDocument();
  });

  it.each([
    ["archive_gone", "The files of this release are no longer kept."],
    ["not_in_release", "This DAG is not in the current release."],
  ])("says why there is no code: %s", async (missing, words) => {
    fake.db.code = { release: null, path: null, text: null, truncated: false, missing };
    show(`${PAGE}&tab=code`);
    expect(await screen.findByText(words)).toBeInTheDocument();
  });
});

describe("what goes away", () => {
  it.each([
    [403, "You don't have access to this page."],
    [404, "This page doesn't exist."],
  ])("takes the data away on %i and stays there", async (status, words) => {
    const { client } = show(PAGE);
    await grid();
    fake.db.failReads = { status, code: "x", error: "x" };
    await reread(client);
    expect(await screen.findByText(words)).toBeInTheDocument();
    expect(screen.queryByRole("grid")).toBeNull();
    expect(screen.queryByText("daily_sales")).toBeNull();
  });

  it("says this Airflow was deleted and keeps the history", async () => {
    fake.db.sourceState = "deleted";
    show(PAGE);
    await grid();
    expect(screen.getByText("This Airflow was deleted. Its history stays. As of 14:02.")).toBeInTheDocument();
  });
});

describe("the head while Airflow does not run", () => {
  it.each(["stopped", "blocked"] as const)("promises no next run while Airflow is %s", async (state) => {
    fake.db.sourceState = state;
    show(PAGE);
    await grid();
    expect(screen.getByText("Next run").parentElement).toHaveTextContent(/^Next run:?\s*—$/);
    expect(screen.getByRole("button", { name: "Run now" })).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("switch")).toHaveAttribute("aria-disabled", "true");
  });

  it("keeps Paused", async () => {
    fake.db.sourceState = "stopped";
    fake.db.pipelines[0].switch = "off";
    show(PAGE);
    await grid();
    expect(screen.getByText("Next run").parentElement).toHaveTextContent("Paused");
  });
});
