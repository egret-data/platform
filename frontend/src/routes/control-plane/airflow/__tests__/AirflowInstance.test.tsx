import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, test, vi } from "vitest";

import type { AirflowComponentName, AirflowCreationStep, AirflowPhase, AirflowTier } from "@/api/generated/model";
import { AirflowReason } from "@/api/generated/model/airflowReason";
import AirflowInstance from "../AirflowInstance";
import { REASON_TEXT, reasonText } from "../airflowTexts";
import { refreshInterval } from "../airflowQueries";
import { detail } from "./airflowMock";
import { ALL, fail, fakeApi, renderAt } from "./harness";

const GET = "GET /control-plane/airflow/instances/i1";
const post = (what: string) => `POST /control-plane/airflow/instances/i1/${what}`;
const DEL = "DELETE /control-plane/airflow/instances/i1";
const show = (perms = ALL, url = "/control-plane/airflow/i1") => renderAt(url, "/control-plane/airflow/:id", <AirflowInstance />, perms);
const title = () => screen.findByRole("heading", { level: 1 });

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("phases", () => {
  test.each(["waiting", "checking", "installing", "migrating", "starting"] as const)("%s shows as being created, with the step", async (phase) => {
    fakeApi({ [GET]: detail({ phase }, { creation_step: phase }) });
    show();
    await title();
    expect(screen.getByText("Being created")).toBeInTheDocument();
    const current = within(screen.getByRole("list", { name: "Creation steps" })).getByRole("listitem", { current: "step" });
    expect(current).toHaveTextContent("In progress");
  });

  test.each([
    ["stopping", "Stopping"],
    ["deleting", "Being deleted"],
    ["stopped", "Stopped"],
  ] as const)("%s shows as %s", async (phase, word) => {
    fakeApi({ [GET]: detail({ phase }) });
    show();
    await title();
    expect(screen.getByText(word)).toBeInTheDocument();
  });

  test("stopped says schedules do not run, and offers Start", async () => {
    const api = fakeApi({ [GET]: detail({ phase: "stopped" }), [post("start")]: detail().instance });
    show();
    expect(await screen.findByText("Schedules do not run while the instance is stopped.")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Start" }));
    await waitFor(() => expect(api.count(post("start"))).toBe(1));
    expect(screen.queryByRole("button", { name: "Stop" })).not.toBeInTheDocument();
  });

  test("degraded names the component that is not ready", async () => {
    const d = detail({ phase: "degraded" });
    d.components[1].ready = false;
    fakeApi({ [GET]: d });
    show();
    expect(await screen.findByText("Not ready for a while: Scheduler.")).toBeInTheDocument();
  });

  test("Stop is disabled while its request runs", async () => {
    let release = () => {};
    const api = fakeApi({ [GET]: detail(), [post("stop")]: () => new Promise((r) => (release = () => r(detail().instance))) });
    show();
    const stop = await screen.findByRole("button", { name: "Stop" });
    await userEvent.click(stop);
    await waitFor(() => expect(stop).toBeDisabled());
    await userEvent.click(stop);
    expect(api.count(post("stop"))).toBe(1);
    act(() => release());
  });

  test("409 airflow_busy is said in the server's words", async () => {
    fakeApi({ [GET]: detail(), [post("stop")]: fail(409, "airflow_busy", "A delete is running.") });
    show();
    await userEvent.click(await screen.findByRole("button", { name: "Stop" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("A delete is running.");
  });

  test("without airflow:manage or airflow:delete there are no actions", async () => {
    fakeApi({ [GET]: detail() });
    show(["airflow:read"]);
    await title();
    for (const name of ["Stop", "Check now", "Delete"]) expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
  });

  test("rights taken away while the page is open show the refusal", async () => {
    const api = fakeApi({ [GET]: detail(), [post("check")]: fail(403, "forbidden", "forbidden") });
    show();
    const check = await screen.findByRole("button", { name: "Check now" });
    api.routes[GET] = fail(403, "forbidden", "forbidden");
    await userEvent.click(check);
    await waitFor(() => expect(screen.queryByRole("button", { name: "Check now" })).not.toBeInTheDocument());
  });
});

describe("blocked", () => {
  test("one box: what failed, why, the command with Copy, Try again", async () => {
    const api = fakeApi({
      [GET]: detail({ phase: "blocked", reason: "database_access", detail: "The database refused the instance" }, { fix: { command: "GRANT CONNECT ON DATABASE a TO a;" }, creation_step: "installing" }),
      [post("check")]: detail().instance,
    });
    const user = userEvent.setup();
    const write = vi.spyOn(navigator.clipboard, "writeText");
    show();
    const box = await screen.findByRole("region", { name: "The database refused the instance" });
    expect(box).toHaveTextContent(REASON_TEXT.database_access.why);
    expect(within(box).getByText("GRANT CONNECT ON DATABASE a TO a;")).toBeInTheDocument();
    await user.click(within(box).getByRole("button", { name: "Copy" }));
    expect(write).toHaveBeenCalledWith("GRANT CONNECT ON DATABASE a TO a;");
    expect(await within(box).findByRole("button", { name: "Copied" })).toBeInTheDocument();
    await user.click(within(box).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(api.count(post("check"))).toBe(1));
  });

  test("a value to set is shown and copied the same way", async () => {
    fakeApi({ [GET]: detail({ phase: "blocked", reason: "image" }, { fix: { value: "airflow.image" } }) });
    show();
    expect(await screen.findByText("airflow.image")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Copy" })).toBeInTheDocument();
  });

  test("every reason of the contract has its own text, and an unknown one a general text", () => {
    for (const reason of Object.values(AirflowReason)) expect(reasonText(reason).title).not.toBe(reasonText("nonsense").title);
    expect(reasonText("constructor").title).toBe(reasonText("nonsense").title);
  });

  test("markup from the server is plain text", async () => {
    fakeApi({ [GET]: detail({ phase: "blocked", reason: "quota" }, { fix: { command: "<img src=x>" }, events: [{ at: "2027-01-02T00:00:00Z", phase: "blocked", message: "<b>bold</b>" }] }) });
    show(ALL, "/control-plane/airflow/i1?tab=events");
    expect(await screen.findByText("<b>bold</b>")).toBeInTheDocument();
    expect(screen.getByText("<img src=x>")).toBeInTheDocument();
    expect(document.querySelector("img[src=x]")).toBeNull();
  });

  test("a phase that jumps back from blocked to creating drops the box", async () => {
    const api = fakeApi({ [GET]: detail({ phase: "blocked", reason: "quota" }), [post("check")]: detail().instance });
    show();
    const again = await screen.findByRole("button", { name: "Try again" });
    api.routes[GET] = detail({ phase: "checking" }, { creation_step: "checking" });
    await userEvent.click(again);
    expect(await screen.findByText("Being created")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
  });
});

describe("checks", () => {
  test("passed, failed and not checked differ by word and icon", async () => {
    const d = detail();
    d.checks = [
      { check: "network", state: "passed", checked_at: "2027-01-02T00:00:00Z" },
      { check: "database", state: "failed", checked_at: "2027-01-02T00:00:00Z" },
      { check: "logs", state: "not_checked", checked_at: "2027-01-02T00:00:00Z" },
    ];
    fakeApi({ [GET]: d });
    show();
    const rows = within(await screen.findByRole("list", { name: "Isolation checks" })).getAllByRole("listitem");
    expect(rows[0]).toHaveTextContent(/passed/i);
    expect(rows[1]).toHaveTextContent(/failed/i);
    expect(rows[2]).toHaveTextContent(/not checked/i);
    expect(rows[2]).not.toHaveTextContent(/passed/i);
    const icons = rows.map((r) => r.querySelector("svg")!.getAttribute("data-check-icon"));
    expect(new Set(icons).size).toBe(3);
  });
});

describe("counts", () => {
  const replicas = (ready_replicas: number | null, replicas: number | null) =>
    detail().components.map((c) => ({ ...c, replicas, ready_replicas }));

  test.each([3, 0])("says that %i of the task pods run now, and how many pods of each component are ready", async (running) => {
    fakeApi({ [GET]: detail({}, { running_task_pods: running, components: replicas(2, 2) }) });
    show();
    await title();
    expect(screen.getByText(`Tasks running now: ${running} of 20`)).toBeInTheDocument();
    expect(screen.getAllByText("2 of 2 ready")).toHaveLength(4);
    expect(screen.queryByText(/Tasks at the same time/)).not.toBeInTheDocument();
  });

  test.each([
    ["null", null, null],
    ["half known", null, 2],
  ])("a value that is %s is not shown as a number", async (_, ready, wanted) => {
    fakeApi({ [GET]: detail({}, { running_task_pods: null, components: replicas(ready, wanted) }) });
    show();
    await title();
    expect(screen.getByText("Tasks at the same time: up to 20")).toBeInTheDocument();
    expect(screen.getAllByText("Ready")).toHaveLength(4);
    expect(screen.queryByText(/of \d+ ready|running now/)).not.toBeInTheDocument();
  });

  test("a stopped instance still says not running", async () => {
    fakeApi({ [GET]: detail({ phase: "stopped" }, { components: replicas(0, 0) }) });
    show();
    await title();
    expect(screen.getAllByText("Not running")).toHaveLength(4);
  });
});

describe("delete", () => {
  const open = async () => {
    await userEvent.click(await screen.findByRole("button", { name: "Delete" }));
    return screen.findByRole("dialog");
  };

  test("names the mapped environments and keeps history unless ticked", async () => {
    const api = fakeApi({ [GET]: detail(), [DEL]: detail().instance });
    show();
    const dialog = await open();
    expect(dialog).toHaveTextContent("shop / production");
    expect(within(dialog).queryByRole("checkbox", { name: /cluster objects/i })).not.toBeInTheDocument();
    await userEvent.click(within(dialog).getByRole("button", { name: "Delete instance" }));
    await waitFor(() => expect(api.count(DEL)).toBe(1));
    expect(api.calls.find((c) => c.key === DEL)!.body).toEqual({ delete_data: false });
  });

  test("deleting history needs the name typed exactly", async () => {
    const api = fakeApi({ [GET]: detail(), [DEL]: detail().instance });
    show();
    const dialog = await open();
    await userEvent.click(within(dialog).getByRole("checkbox", { name: /Also delete run history and logs/ }));
    const button = within(dialog).getByRole("button", { name: "Delete instance" });
    const input = within(dialog).getByRole("textbox", { name: "Type sales-prod to confirm" });
    await userEvent.type(input, "Sales-Prod");
    expect(button).toBeDisabled();
    await userEvent.clear(input);
    await userEvent.type(input, "sales-prod ");
    expect(button).toBeDisabled();
    await userEvent.type(input, "{Backspace}");
    await userEvent.click(button);
    await waitFor(() => expect(api.count(DEL)).toBe(1));
    expect(api.calls.find((c) => c.key === DEL)!.body).toEqual({ confirm_name: "sales-prod", delete_data: true });
  });

  test("asks about the cluster only when the server says the namespace is gone", async () => {
    const api = fakeApi({ [GET]: detail({ phase: "stopped" }, { namespace_gone: true }), [DEL]: detail().instance });
    show();
    const dialog = await open();
    await userEvent.click(within(dialog).getByRole("checkbox", { name: /cluster objects/i }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Delete instance" }));
    await waitFor(() => expect(api.count(DEL)).toBe(1));
    expect(api.calls.find((c) => c.key === DEL)!.body).toEqual({ delete_data: false, cluster_already_removed: true });
  });

  test("another tab deleted it: the page says it is gone", async () => {
    const api = fakeApi({ [GET]: detail(), [DEL]: fail(404, "not_found", "not found: airflow instance") });
    show();
    const dialog = await open();
    api.routes[GET] = fail(404, "not_found", "not found: airflow instance");
    await userEvent.click(within(dialog).getByRole("button", { name: "Delete instance" }));
    expect(await screen.findByText("This instance no longer exists")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Stop" })).not.toBeInTheDocument();
  });
});

describe("reading again", () => {
  test("every 3 s while something changes, 30 s otherwise, never after a 404", () => {
    const running = detail().instance;
    expect(refreshInterval([running])).toBe(30_000);
    for (const phase of ["waiting", "checking", "installing", "migrating", "starting", "stopping", "deleting"] as const)
      expect(refreshInterval([{ ...running, phase }])).toBe(3_000);
    expect(refreshInterval([{ ...running, generation: 2 }])).toBe(3_000);
    expect(refreshInterval([running, { ...running, phase: "deleting" }])).toBe(3_000);
    expect(refreshInterval([running], { status: 404 })).toBe(false);
    expect(refreshInterval([running], { status: 500 })).toBe(30_000);
  });

  test("the page reads again, and not while the tab is hidden", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const api = fakeApi({ [GET]: detail({ phase: "starting" }) });
    const { focusManager } = await import("@tanstack/react-query");
    show();
    await title();
    await act(() => vi.advanceTimersByTimeAsync(3_100));
    expect(api.count(GET)).toBe(2);
    act(() => focusManager.setFocused(false));
    await act(() => vi.advanceTimersByTimeAsync(10_000));
    expect(api.count(GET)).toBe(2);
    act(() => focusManager.setFocused(undefined));
  });
});

describe("a newer server", () => {
  const PAUSED = "paused" as AirflowPhase;

  test("an unknown phase shows as Unknown and offers no action", async () => {
    fakeApi({ [GET]: detail({ phase: PAUSED }) });
    show();
    await title();
    expect(screen.getByText("Unknown")).toBeInTheDocument();
    for (const name of ["Stop", "Start", "Delete", "Check now", "Try again"]) expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
  });

  test("an unknown tier, component and creation step do not leave holes", async () => {
    const d = detail({ phase: "installing", tier: "sandbox" as AirflowTier }, { creation_step: "warming" as AirflowCreationStep });
    d.components = [{ component: "worker" as AirflowComponentName, ready: true }];
    fakeApi({ [GET]: d });
    show();
    await title();
    expect(screen.getByText(/Sales · Unknown/)).toBeInTheDocument();
    expect(screen.getByText("worker")).toBeInTheDocument();
    const current = within(screen.getByRole("list", { name: "Creation steps" })).getByRole("listitem", { current: "step" });
    expect(current).toHaveTextContent("Creating keys and the database");
  });

  test("blocked at an unknown step shows no steps rather than none started", async () => {
    fakeApi({ [GET]: detail({ phase: "blocked" }, { creation_step: "warming" as AirflowCreationStep }) });
    show();
    await title();
    expect(screen.queryByRole("list", { name: "Creation steps" })).not.toBeInTheDocument();
  });
});

test("a delete dialog left open does not come back after the instance was deleting", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const api = fakeApi({ [GET]: detail({ phase: "degraded" }) });
  show();
  fireEvent.click(await screen.findByRole("button", { name: "Delete" }));
  expect(screen.getByRole("dialog")).toBeInTheDocument();
  api.routes[GET] = detail({ phase: "deleting" });
  await act(() => vi.advanceTimersByTimeAsync(3_100));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  api.routes[GET] = detail({ phase: "blocked", reason: "database_access" });
  await act(() => vi.advanceTimersByTimeAsync(3_100));
  expect(screen.getByText("Blocked")).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

test("blocked for the namespace does not offer to skip the clean-up while the namespace is there", async () => {
  fakeApi({ [GET]: detail({ phase: "blocked", reason: "namespace" }) });
  show();
  await userEvent.click(await screen.findByRole("button", { name: "Delete" }));
  expect(screen.queryByRole("checkbox", { name: "The cluster objects are already removed" })).not.toBeInTheDocument();
});

test.each([
  ["database_access", "Run this on the PostgreSQL server, then try again:"],
  ["database_unreachable", "Run this on the PostgreSQL server, then try again:"],
  ["migration", "Run this on the PostgreSQL server, then try again:"],
  ["admission_policy", "Run this against the Kubernetes cluster, then try again:"],
  ["log_store", "Run this on the log store, then try again:"],
  ["something_new", "Run this, then try again:"],
])("blocked by %s says where to run the command", async (reason, words) => {
  fakeApi({ [GET]: detail({ phase: "blocked", reason: reason as AirflowReason }, { fix: { command: "do-it" } }) });
  show();
  expect(await screen.findByText(words)).toBeInTheDocument();
});
