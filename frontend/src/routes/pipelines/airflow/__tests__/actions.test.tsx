import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { at, NOW, serve, show } from "./harness";

vi.mock("@/api/client", async (orig) => ({ ...(await orig<typeof import("@/api/client")>()), apiFetch: vi.fn() }));

let fake: ReturnType<typeof serve>;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  vi.setSystemTime(NOW);
  fake = serve();
});
afterEach(() => vi.useRealTimers());

const row = async (dag: string) => within((await screen.findByText(dag, { selector: "a" })).closest("tr")!);
/** Moves the 2 s asking of an action on, without waiting for it. */
const tick = (ms = 2000) => act(() => vi.advanceTimersByTimeAsync(ms));
const writes = () => fake.calls.filter((c) => c.method !== "GET");
const dialog = async () => within(await screen.findByRole("dialog"));

async function openRun(dag = "daily_sales") {
  fireEvent.click((await row(dag)).getByRole("button", { name: "Run now" }));
  const d = await dialog();
  await d.findByText("It really runs: it writes production tables.");
  return d;
}

describe("the switch", () => {
  it("keeps its old place until the action is done", async () => {
    fake.db.actionStates = ["sending", "done"];
    show();
    const cells = await row("daily_sales");
    const toggle = cells.getByRole("switch");
    expect(toggle).toBeChecked();
    fireEvent.click(toggle);
    expect(await cells.findByText("Switching off…")).toBeInTheDocument();
    expect(toggle).toBeChecked();
    await tick();
    expect(toggle).toBeChecked();
    await tick();
    await waitFor(() => expect(toggle).not.toBeChecked());
    expect(cells.queryByText("Switching off…")).toBeNull();
    expect(writes()).toHaveLength(1);
    expect(writes()[0].body).toMatchObject({ dag_id: "daily_sales", on: false });
    expect(writes()[0].path).toBe("/ws/ws/airflow/environments/env-prod/pipeline");
  });

  it("is off while it goes off after the current run", async () => {
    fake.db.pipelines[0].switch = "off_after_run";
    show();
    expect((await row("daily_sales")).getByRole("switch")).not.toBeChecked();
  });

  it.each([
    ["refused", "Airflow refused: the DAG is gone.", "Airflow refused: the DAG is gone."],
    ["not_done", null, "Airflow did not do it. Try again."],
  ] as const)("says under the row what a %s switch means", async (state, message, words) => {
    fake.db.actionStates = [state];
    fake.db.actionMessage = message;
    show();
    const toggle = (await row("daily_sales")).getByRole("switch");
    fireEvent.click(toggle);
    await waitFor(() => expect(writes()).toHaveLength(1));
    await tick();
    expect(await screen.findByText(words)).toBeInTheDocument();
    expect(toggle).toBeChecked();
    fireEvent.click(toggle);
    await waitFor(() => expect(writes()).toHaveLength(2));
    expect(writes()[1].body!.action_id).not.toBe(writes()[0].body!.action_id);
  });

  it("shows the server's sentence for a refused request", async () => {
    fake.db.refusals = [{ status: 409, code: "airflow_pointer_held", error: "A deployment or a try is using this Airflow instance.", details: { by: "Mai Pham", since: fake.morning(0) } }];
    show();
    fireEvent.click((await row("daily_sales")).getByRole("switch"));
    expect(await screen.findByText("A deployment or a try is using this Airflow instance. By Mai Pham since 06:00.")).toBeInTheDocument();
  });

  it("stays reachable and says why when it may not be used", async () => {
    const no = { allowed: false, refusal: { code: "airflow_dag_gone", message: "This DAG is not in the current release." } };
    fake.db.pipelines[0].actions = { run: no, switch: no };
    const none = { allowed: false, refusal: null };
    fake.db.pipelines[1].actions = { run: none, switch: none };
    show();
    const cells = await row("daily_sales");
    for (const control of [cells.getByRole("switch"), cells.getByRole("button", { name: "Run now" })]) {
      expect(control).toHaveAttribute("aria-disabled", "true");
      expect(control).not.toBeDisabled();
      expect(control).toHaveAccessibleDescription("This DAG is not in the current release.");
      fireEvent.click(control);
    }
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(writes()).toHaveLength(0);
    const other = await row("finance_close");
    expect(other.queryByRole("switch")).toBeNull();
    expect(other.queryByRole("button", { name: "Run now" })).toBeNull();
    expect(other.getByText("Off")).toBeInTheDocument();
  });
});

describe("Run now", () => {
  it("asks, sends one request for two clicks, and opens the run", async () => {
    show();
    const d = await openRun();
    expect(d.getByRole("heading", { name: "Run daily_sales now?" })).toBeInTheDocument();
    expect(d.getByText("Production · Release r8")).toBeInTheDocument();
    expect(d.queryByText(/The pipeline is off/)).toBeNull();
    const go = d.getByRole("button", { name: "Run now" });
    fireEvent.click(go);
    fireEvent.click(go);
    await waitFor(() => expect(writes()).toHaveLength(1));
    expect(writes()[0].body).toMatchObject({ dag_id: "daily_sales", version: "rel-8", also_if_running: false });
    await tick();
    await waitFor(() => expect(at.path).toBe("/pipelines/ws/airflow/runs/run-new"));
    expect(writes()).toHaveLength(1);
  });

  it("says what an off pipeline does with the runs that wait", async () => {
    fake.db.standingRuns = 2;
    show();
    const d = await openRun("finance_close");
    expect(d.getByText("The pipeline is off. It runs once and stays off.")).toBeInTheDocument();
    expect(await d.findByText("2 runs that were waiting go on as well.")).toBeInTheDocument();
  });

  it("offers to open the run that is going, or to run anyway with a new action", async () => {
    fake.db.refusals = [{ status: 409, code: "airflow_run_active", error: "This DAG has a run in progress.", details: { run: "run-live", since: fake.morning(0), started_by: "Linh Tran" } }];
    show();
    const d = await openRun();
    fireEvent.click(d.getByRole("button", { name: "Run now" }));
    expect(await d.findByText("daily_sales is running since 06:00, started by Linh Tran.")).toBeInTheDocument();
    expect(d.getByRole("link", { name: "Open the run" })).toHaveAttribute("href", "/pipelines/ws/airflow/runs/run-live");
    expect(d.queryByRole("button", { name: "Run now" })).toBeNull();
    fireEvent.click(d.getByRole("button", { name: "Run anyway" }));
    await waitFor(() => expect(writes()).toHaveLength(2));
    expect(writes()[1].body).toMatchObject({ also_if_running: true, version: "rel-8" });
    expect(writes()[1].body!.action_id).not.toBe(writes()[0].body!.action_id);
  });

  it("offers the release the environment runs now", async () => {
    fake.db.refusals = [{ status: 409, code: "airflow_release_changed", error: "The environment runs another release now.", details: { release: { id: "rel-9", label: "r9" } } }];
    show();
    const d = await openRun();
    fireEvent.click(d.getByRole("button", { name: "Run now" }));
    expect(await d.findByText("Production runs r9 now.")).toBeInTheDocument();
    fireEvent.click(d.getByRole("button", { name: "Run with r9" }));
    await waitFor(() => expect(writes()).toHaveLength(2));
    expect(writes()[1].body).toMatchObject({ version: "rel-9" });
  });

  it("keeps the dialog and shows the sentence when the instance stops meanwhile", async () => {
    show();
    const d = await openRun();
    fake.db.sourceState = "stopped";
    fake.db.refusals = [{ status: 422, code: "airflow_not_ready", error: "This environment has no running Airflow instance." }];
    fireEvent.click(d.getByRole("button", { name: "Run now" }));
    expect(await d.findByText("This environment has no running Airflow instance.")).toBeInTheDocument();
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(d.getByRole("button", { name: "Run now" })).toBeEnabled();
  });

  it("keeps one action id for a second try in the same dialog", async () => {
    fake.db.refusals = [{ status: 422, code: "airflow_not_ready", error: "This environment has no running Airflow instance." }];
    show();
    const d = await openRun();
    fireEvent.click(d.getByRole("button", { name: "Run now" }));
    await d.findByText("This environment has no running Airflow instance.");
    fireEvent.click(d.getByRole("button", { name: "Run now" }));
    await waitFor(() => expect(writes()).toHaveLength(2));
    expect(writes()[1].body!.action_id).toBe(writes()[0].body!.action_id);
  });

  it("says the start is coming when there is no run yet", async () => {
    fake.db.actionRun = null;
    show();
    const d = await openRun();
    fireEvent.click(d.getByRole("button", { name: "Run now" }));
    await waitFor(() => expect(writes()).toHaveLength(1));
    await tick();
    expect(await d.findByText("Started. It appears in the list in a few seconds.")).toBeInTheDocument();
    expect(d.queryByRole("button", { name: "Run now" })).toBeNull();
  });

  it("says after 90 seconds that Airflow did not confirm", async () => {
    fake.db.actionStates = ["unsure"];
    show();
    const d = await openRun();
    fireEvent.click(d.getByRole("button", { name: "Run now" }));
    await waitFor(() => expect(writes()).toHaveLength(1));
    await tick(0);
    await tick(92_000);
    expect(await d.findByText("Airflow did not confirm the start. Look at the runs before you start it again.")).toBeInTheDocument();
    expect(d.queryByRole("button", { name: "Run now" })).toBeNull();
  });

  it("closes with the data when the right is taken away", async () => {
    const { client } = show();
    await openRun();
    fake.db.failReads = { status: 403, code: "forbidden", error: "forbidden" };
    await act(() => client.invalidateQueries({ queryKey: ["airflow-runs"] }));
    expect(await screen.findByText("You don't have access to this page.")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
