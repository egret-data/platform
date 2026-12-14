import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fullTimestamp } from "@/lib/relativeTime";

const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn() }));
vi.mock("sonner", () => ({ toast }));

import { AFTER_RUN_FOLLOW_MS } from "@/components/workflows/executionState";
import {
  DELETE_NOT_IDLE_REASON,
  LABELS_NOT_IDLE_REASON,
  PAUSE_KILLING_REASON,
  pauseRefusal,
} from "@/components/workflows/executions/actions";
import ExecutionDetail from "@/routes/workflows/ExecutionDetail";

vi.mock("@/components/workflows/legacy", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/components/workflows/legacy")>()),
  LEGACY_FLOW_EDITING: true,
  legacyGate: <T,>(e: T) => e,
}));

const WS = "eng";
const EXEC = "5e5e5e5e-0000-4000-8000-0000000000aa";
const NEW = "5e5e5e5e-0000-4000-8000-0000000000bb";
const FLOW = "0a7c1d2e-0000-4000-8000-000000000001";
const BASE = `/api/ws/${WS}/workflows`;
const EXEC_PATH = `${BASE}/executions/${EXEC}`;

function run(task_id: string, state: string, run_ix: number, extra: Record<string, unknown> = {}) {
  return {
    id: `r-${run_ix}`,
    execution_id: EXEC,
    run_ix,
    task_ix: run_ix,
    task_id,
    state,
    history: ["CREATED", "RUNNING", state],
    attempts: [],
    outputs: {},
    started_at: null,
    ended_at: null,
    created_at: "2026-10-10T10:00:00.000001Z",
    updated_at: "2026-10-10T10:00:01.000001Z",
    ...extra,
  };
}

const LOG_SOURCE = "id: hello\nnamespace: company.team\ntasks:\n  - id: extract\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n";
const pauseSource = (props: string) =>
  `id: hello\nnamespace: company.team\ntasks:\n  - id: gate\n    type: io.kestra.plugin.core.flow.Pause\n${props}`;

function execution(state: string, extra: Record<string, unknown> = {}) {
  const terminal = !["RUNNING", "PAUSED", "CREATED"].includes(state);
  return {
    id: EXEC,
    flow_id: FLOW,
    namespace: "company.team",
    flow_key: "hello",
    state,
    history: ["CREATED", "RUNNING", ...(state === "RUNNING" ? [] : [state])],
    inputs: {},
    seq: 1,
    execution_trigger: null,
    effective_labels: [],
    attempt_number: 1,
    origin_offset_ms: 0,
    replayed_from_execution_id: null,
    parent_execution_id: null,
    trigger_execution_id: null,
    loop_index: null,
    loop_value: null,
    created_at: "2026-10-10T09:59:00.000001Z",
    started_at: "2026-10-10T10:00:00.000001Z",
    ended_at: terminal ? "2026-10-10T10:01:05.000001Z" : null,
    // Five minutes after the end: a duration taken from `updated_at` reads differently.
    updated_at: "2026-10-10T10:06:05.000001Z",
    source: LOG_SOURCE,
    runs: [run("extract", "SUCCESS", 0), run("load", state === "RUNNING" ? "RUNNING" : "SUCCESS", 1)],
    can_manage: true,
    worker_enabled: true,
    paused_by_hand: false,
    // Ended, with no live afterExecution run (package 7d S7).
    idle: terminal,
    ...extra,
  };
}

type Reply = { status: number; body: unknown };
type Call = { method: string; path: string; query: URLSearchParams };

/**
 * The execution routes from memory, through a stubbed `fetch`, so the page
 * runs its real orval hooks and mutator (FE-TEST-1).
 */
class Server {
  calls: Call[] = [];
  /** `GET …/executions/{EXEC}`, in turn; the last one for good. */
  gets: Reply[];
  /** `GET …/executions/{NEW}`. */
  newExecution: Reply = { status: 200, body: { ...execution("RUNNING"), id: NEW, replayed_from_execution_id: EXEC } };
  children: unknown[] = [];
  childTotal: number | null = null;
  resume: Reply = { status: 200, body: execution("RUNNING") };
  pause: Reply = { status: 200, body: execution("RUNNING", { paused_by_hand: true }) };
  /** `POST …/resume/validate`: the waiting Pause's `onResume` inputs, none by default. */
  resumeValidate: Reply = { status: 200, body: { id: "f", namespace: "n", inputs: [], checks: [] } };
  replay: Reply = { status: 201, body: { ...execution("RUNNING"), id: NEW } };
  kill: Reply = { status: 202, body: execution("KILLING", { ended_at: null }) };
  /** `GET …/executions/{EXEC}/graph` (W7c): a graph with no tasks. */
  graph: Reply = {
    status: 200,
    body: { graph: { nodes: [{ uid: "start:flow", node: "start" }, { uid: "end:flow", node: "end" }], edges: [], clusters: [] }, states: {} },
  };
  /** Replies for other routes, by `METHOD path`. */
  extra: Record<string, Reply> = {};
  private served = 0;

  constructor(...gets: Reply[]) {
    this.gets = gets;
    vi.stubGlobal("fetch", vi.fn(async (input: string, init?: RequestInit) => {
      const method = (init?.method ?? "GET").toUpperCase();
      const [path, qs] = String(input).split("?");
      this.calls.push({ method, path, query: new URLSearchParams(qs ?? "") });
      const { status, body } = this.route(method, path);
      return new Response(status === 204 ? null : JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
    }));
  }

  private route(method: string, path: string): Reply {
    if (method === "GET" && path === EXEC_PATH) return this.gets[Math.min(this.served++, this.gets.length - 1)];
    if (method === "GET" && path === `${BASE}/executions/${NEW}`) return this.newExecution;
    if (method === "GET" && path === `${BASE}/executions`) {
      return { status: 200, body: { rows: this.children, total: this.childTotal ?? this.children.length, limit: 50, offset: 0 } };
    }
    if (method === "GET" && path === `${EXEC_PATH}/graph`) return this.graph;
    if (method === "POST" && path === `${EXEC_PATH}/resume`) return this.resume;
    if (method === "POST" && path === `${EXEC_PATH}/resume/validate`) return this.resumeValidate;
    if (method === "POST" && path === `${EXEC_PATH}/pause`) return this.pause;
    if (method === "POST" && path === `${EXEC_PATH}/replay`) return this.replay;
    if (method === "POST" && path === `${EXEC_PATH}/kill`) return this.kill;
    const extra = this.extra[`${method} ${path}`];
    if (extra) return extra;
    return { status: 404, body: { error: `no route ${method} ${path}` } };
  }

  /** The reads of the executions list (the children query shares its key prefix). */
  listReads(): number {
    return this.calls.filter((c) => c.method === "GET" && c.path === `${BASE}/executions`).length;
  }

  /** The reads of the execution itself, not of its children. */
  executionReads(): number {
    return this.calls.filter((c) => c.method === "GET" && c.path === EXEC_PATH).length;
  }
}

const ok = (body: unknown): Reply => ({ status: 200, body });

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function renderPage(tab = "overview") {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[`${legacyWorkflowsBase(WS)}/executions/${EXEC}/${tab}`]}>
        <Routes>
          <Route path={`${legacyWorkflowsBase(":workspace")}/executions/:id/:tab`} element={<ExecutionDetail />} />
        </Routes>
        <Where />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

const summary = () => screen.getByTestId("execution-summary");
const fact = (term: string) => within(summary()).getByText(term, { selector: "dt" }).nextElementSibling as HTMLElement;

beforeEach(() => {
  toast.success.mockReset();
  toast.error.mockReset();
  toast.warning.mockReset();
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("ExecutionDetail: the worker-off notice (KI-013)", () => {
  it("says the worker is off and what to set while the execution has not ended", async () => {
    new Server(ok(execution("RUNNING", { worker_enabled: false })));
    renderPage();
    const notice = await screen.findByTestId("worker-off-notice");
    expect(notice).toHaveTextContent("executions are created but do not run");
    expect(notice).toHaveTextContent("EGRET_WORKFLOW__WORKER_ENABLED=true");
  });

  it("says nothing once the execution has ended, nor while the worker runs", async () => {
    new Server(ok(execution("SUCCESS", { worker_enabled: false })));
    const first = renderPage();
    expect(await screen.findByRole("heading", { level: 1, name: EXEC })).toBeInTheDocument();
    expect(screen.queryByTestId("worker-off-notice")).not.toBeInTheDocument();
    first.unmount();
    vi.unstubAllGlobals();

    new Server(ok(execution("RUNNING")));
    renderPage();
    expect(await screen.findByRole("heading", { level: 1, name: EXEC })).toBeInTheDocument();
    expect(screen.queryByTestId("worker-off-notice")).not.toBeInTheDocument();
  });
});

describe("ExecutionDetail: the header", () => {
  it("shows the id, the flow with its link, the namespace, the state, the recorded start and duration, and the trigger", async () => {
    new Server(ok(execution("SUCCESS", { execution_trigger: { id: "nightly", type: "io.kestra.plugin.core.trigger.Schedule", variables: {} } })));
    renderPage();
    expect(await screen.findByRole("heading", { level: 1, name: EXEC })).toBeInTheDocument();
    expect(within(summary()).getByRole("link", { name: "company.team.hello" })).toHaveAttribute(
      "href",
      `${legacyWorkflowsBase(WS)}/flows/${FLOW}/edit`,
    );
    expect(fact("Namespace")).toHaveTextContent("company.team");
    expect(screen.getByRole("banner")).toHaveTextContent("Success");
    // The recorded start, not `created_at` (a minute earlier).
    expect(fact("Started")).toHaveTextContent(fullTimestamp("2026-10-10T10:00:00.000001Z"));
    // `started_at` to `ended_at`; `updated_at` would make it 6 min 5 s.
    expect(fact("Duration")).toHaveTextContent(/^1 min 5 s$/);
    expect(fact("Trigger")).toHaveTextContent("Schedule");
    // Neither link without its field.
    expect(within(summary()).queryByText("Replayed from")).toBeNull();
    expect(within(summary()).queryByText("Child of")).toBeNull();
  });

  it("links the execution it was replayed from, and the one it is a child of", async () => {
    const REPLAYED = "11111111-0000-4000-8000-000000000001";
    const PARENT = "22222222-0000-4000-8000-000000000002";
    new Server(ok(execution("SUCCESS", { replayed_from_execution_id: REPLAYED, trigger_execution_id: PARENT })));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(within(fact("Replayed from")).getByRole("link", { name: REPLAYED })).toHaveAttribute(
      "href",
      `${legacyWorkflowsBase(WS)}/executions/${REPLAYED}/overview`,
    );
    expect(within(fact("Child of")).getByRole("link", { name: PARENT })).toHaveAttribute(
      "href",
      `${legacyWorkflowsBase(WS)}/executions/${PARENT}/overview`,
    );
  });

  it("links the parent of a loop iteration as Child of, through parent_execution_id", async () => {
    const PARENT = "44444444-0000-4000-8000-000000000004";
    new Server(ok(execution("SUCCESS", { parent_execution_id: PARENT, loop_index: 0, loop_value: "a" })));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(within(fact("Child of")).getByRole("link", { name: PARENT })).toHaveAttribute(
      "href",
      `${legacyWorkflowsBase(WS)}/executions/${PARENT}/overview`,
    );
  });

  it("marks a start and duration that were not recorded as estimated", async () => {
    new Server(ok(execution("SUCCESS", { started_at: null, ended_at: null })));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(fact("Started")).toHaveTextContent(`≈ ${fullTimestamp("2026-10-10T09:59:00.000001Z")} (estimated)`);
    // `created_at` to `updated_at`, the old recipe.
    expect(fact("Duration")).toHaveTextContent("≈ 7 min 5 s (estimated)");
  });

  it("names the tab in the URL, and a tab click moves it", async () => {
    new Server(ok(execution("SUCCESS")));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(screen.getByRole("tab", { name: "Overview" })).toHaveAttribute("aria-selected", "true");
    await userEvent.click(screen.getByRole("tab", { name: "Logs" }));
    expect(screen.getByTestId("where")).toHaveTextContent(`${legacyWorkflowsBase(WS)}/executions/${EXEC}/logs`);
    expect(screen.getByRole("tab", { name: "Logs" })).toHaveAttribute("aria-selected", "true");
  });
});

describe("ExecutionDetail: the Topology tab (W7c spec §6.3)", () => {
  it("comes second, in Kestra's order", async () => {
    new Server(ok(execution("SUCCESS")));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual(["Overview", "Topology", "Gantt", "Logs", "Outputs", "Metrics"]);
  });

  it("opens from its URL, and loads the execution's graph", async () => {
    const server = new Server(ok(execution("SUCCESS")));
    renderPage("topology");
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(screen.getByRole("tab", { name: "Topology" })).toHaveAttribute("aria-selected", "true");
    // The lazily loaded tab draws the graph's answer: a flow with no tasks.
    expect(await screen.findByText("This flow has no tasks")).toBeInTheDocument();
    expect(server.calls.filter((c) => c.path === `${EXEC_PATH}/graph`)).toHaveLength(1);
  });

  it("is reached by a tab click", async () => {
    new Server(ok(execution("SUCCESS")));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    await userEvent.click(screen.getByRole("tab", { name: "Topology" }));
    expect(screen.getByTestId("where")).toHaveTextContent(`${legacyWorkflowsBase(WS)}/executions/${EXEC}/topology`);
  });

  it("still sends an unknown tab to overview", async () => {
    new Server(ok(execution("SUCCESS")));
    renderPage("topologie");
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(screen.getByTestId("where")).toHaveTextContent(`${legacyWorkflowsBase(WS)}/executions/${EXEC}/overview`);
  });
});

describe("ExecutionDetail: polling", () => {
  it("polls every 2 s while the execution is not terminal, and stops once it is", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const server = new Server(ok(execution("RUNNING")), ok(execution("RUNNING")), ok(execution("SUCCESS")));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(server.executionReads()).toBe(1);
    await act(() => vi.advanceTimersByTimeAsync(2000));
    await waitFor(() => expect(server.executionReads()).toBe(2));
    await act(() => vi.advanceTimersByTimeAsync(2000));
    await waitFor(() => expect(server.executionReads()).toBe(3));
    expect(await within(screen.getByRole("banner")).findByText("Success")).toBeInTheDocument();
    // Terminal: no further read, however long the page stays open.
    await act(() => vi.advanceTimersByTimeAsync(10_000));
    expect(server.executionReads()).toBe(3);
  });

  it("keeps the last answer through a failed poll, says so with Retry, and clears it when a poll succeeds", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const server = new Server(
      ok(execution("RUNNING")),
      { status: 503, body: { error: "the database is unavailable" } },
      ok(execution("SUCCESS")),
    );
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    await act(() => vi.advanceTimersByTimeAsync(2000));
    await waitFor(() => expect(server.executionReads()).toBe(2));
    expect(await screen.findByText(/The execution could not be refreshed: the database is unavailable/)).toBeInTheDocument();
    expect(screen.getByText(/it keeps trying on its own/)).toBeInTheDocument();
    expect(within(screen.getByRole("banner")).getByText("Running")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
    // The next read lands within the backoff, succeeds, and clears the error.
    await act(() => vi.advanceTimersByTimeAsync(5000));
    await waitFor(() => expect(server.executionReads()).toBe(3));
    expect(await within(screen.getByRole("banner")).findByText("Success")).toBeInTheDocument();
    expect(screen.queryByText(/could not be refreshed/)).not.toBeInTheDocument();
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(server.executionReads()).toBe(3);
  });

  it("shows a skeleton while loading", () => {
    vi.stubGlobal("fetch", vi.fn(() => new Promise(() => {})));
    renderPage();
    expect(screen.getByTestId("execution-loading")).toBeInTheDocument();
    expect(screen.queryByText(/Loading/)).not.toBeInTheDocument();
  });

  it("says the execution was not found on a 404, with a way back", async () => {
    new Server({ status: 404, body: { error: "not found: execution" } });
    renderPage();
    expect(await screen.findByText("Execution not found")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Back to executions" })).toHaveAttribute("href", `${legacyWorkflowsBase(WS)}/executions`);
  });

  it("shows any other first-load error with the server's message and a Retry that reads again", async () => {
    const server = new Server({ status: 503, body: { error: "the database is unavailable" } }, ok(execution("SUCCESS")));
    renderPage();
    expect(await screen.findByText(/could not be loaded: the database is unavailable/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("heading", { level: 1, name: EXEC })).toBeInTheDocument();
    expect(server.executionReads()).toBe(2);
  });
});

describe("ExecutionDetail: permissions", () => {
  it("shows neither action without can_manage, paused or finished", async () => {
    for (const state of ["PAUSED", "FAILED"]) {
      new Server(ok(execution(state, { can_manage: false, source: pauseSource("    pauseDuration: PT1M\n") })));
      const { unmount } = renderPage();
      await screen.findByRole("heading", { level: 1, name: EXEC });
      expect(screen.queryByRole("button", { name: "Resume" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Replay" })).toBeNull();
      unmount();
    }
    // The control: the same execution with the permission shows Replay.
    new Server(ok(execution("FAILED")));
    renderPage();
    expect(await screen.findByRole("button", { name: "Replay" })).toBeEnabled();
  });
});

describe("ExecutionDetail: Resume", () => {
  // `resume_with` as the engine writes it for that pause (`executor::Resume::wire`).
  const paused = (props: string) =>
    execution("PAUSED", {
      source: pauseSource(props),
      runs: [run("gate", "PAUSED", 0, { resume_with: props ? "TERMINAL:SUCCESS" : "NEVER", not_before_ms: props ? 60_000 : null })],
    });

  it("is shown only while PAUSED", async () => {
    new Server(ok(execution("RUNNING")));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(screen.queryByRole("button", { name: "Resume" })).toBeNull();
    expect(screen.getByRole("button", { name: "Kill" })).toBeInTheDocument();
  });

  it("is enabled for every pause, an unbounded one included, and says what it does", async () => {
    new Server(ok(paused("")));
    renderPage();
    const button = await screen.findByRole("button", { name: "Resume" });
    expect(button).toBeEnabled();
    expect(screen.queryByText(/cannot be resumed/)).toBeNull();
    await userEvent.click(button);
    const dialog = await screen.findByRole("alertdialog", { name: "Resume this execution?" });
    expect(dialog).toHaveTextContent("Every paused task ends now as a success, whatever its duration or timeout");
  });

  it("is disabled, saying why in visible text, when only a LoopUntil waits", async () => {
    const loopSource =
      "id: hello\nnamespace: company.team\ntasks:\n  - id: until\n    type: io.kestra.plugin.core.flow.LoopUntil\n    condition: \"{{ false }}\"\n";
    const server = new Server(
      ok(
        execution("PAUSED", {
          source: loopSource,
          runs: [
            run("until", "PAUSED", 0, { resume_with: "ITERATE", not_before_ms: 3_600_000 }),
            run("work", "SUCCESS", 1, { parent_ix: 0 }),
          ],
        }),
      ),
    );
    renderPage();
    const button = await screen.findByRole("button", { name: "Resume" });
    expect(button).toBeDisabled();
    const reason = "Waiting on a loop condition, not a Pause task";
    expect(screen.getByText(reason)).toBeVisible();
    expect(button).toHaveAccessibleDescription(reason);
    await userEvent.click(button);
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(server.calls.some((c) => c.method === "POST")).toBe(false);
  });

  it("is enabled when a Pause waits beside a waiting LoopUntil", async () => {
    new Server(
      ok(
        execution("PAUSED", {
          runs: [
            run("until", "PAUSED", 0, { resume_with: "ITERATE", not_before_ms: 3_600_000 }),
            run("gate", "PAUSED", 1, { resume_with: "TERMINAL:FAILED", not_before_ms: 60_000 }),
          ],
        }),
      ),
    );
    renderPage();
    expect(await screen.findByRole("button", { name: "Resume" })).toBeEnabled();
    expect(screen.queryByText("Waiting on a loop condition, not a Pause task")).toBeNull();
  });

  it.each([
    ["RUNNING", "success", "Resumed the execution"],
    ["SUCCESS", "success", "Resumed the execution"],
    ["FAILED", "warning", "Resumed, but the execution then ended Failed."],
    ["PAUSED", "warning", "Resume was sent, but the execution is still paused. Refresh to see its latest state."],
  ] as const)("asks first, resumes, refetches, and on a %s answer says so (%s)", async (answered, tone, message) => {
    const server = new Server(ok(paused("    pauseDuration: PT1M\n")), ok(paused("    pauseDuration: PT1M\n")), ok(execution("RUNNING")));
    server.resume = { status: 200, body: execution(answered) };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Resume" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Resume this execution?" });
    // Nothing resumed until confirmed (the dialog only reads the inputs).
    expect(server.calls.some((c) => c.method === "POST" && c.path === `${EXEC_PATH}/resume`)).toBe(false);
    const readsBefore = server.executionReads();
    await waitFor(() => expect(within(dialog).getByRole("button", { name: "Resume" })).toBeEnabled());
    await userEvent.click(within(dialog).getByRole("button", { name: "Resume" }));
    await waitFor(() => expect(server.calls.filter((c) => c.method === "POST" && c.path === `${EXEC_PATH}/resume`)).toHaveLength(1));
    await waitFor(() => expect(server.executionReads()).toBeGreaterThan(readsBefore));
    await waitFor(() => expect(toast[tone]).toHaveBeenCalledWith(message));
    expect(toast[tone === "success" ? "warning" : "success"]).not.toHaveBeenCalled();
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
  });

  it("keeps the dialog open with the server's message when resume is refused", async () => {
    const server = new Server(ok(paused("    pauseDuration: PT1M\n")));
    server.resume = { status: 409, body: { error: "execution x is RUNNING, not PAUSED; only a paused execution can be resumed" } };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Resume" }));
    const dialog = await screen.findByRole("alertdialog");
    await waitFor(() => expect(within(dialog).getByRole("button", { name: "Resume" })).toBeEnabled());
    await userEvent.click(within(dialog).getByRole("button", { name: "Resume" }));
    expect(await within(dialog).findByText(/only a paused execution can be resumed/)).toBeInTheDocument();
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(toast.success).not.toHaveBeenCalled();
  });
});

describe("ExecutionDetail: Resume after a pause by hand (package 7c)", () => {
  it("says Paused by hand in the header and offers an enabled Resume", async () => {
    new Server(ok(execution("PAUSED", { paused_by_hand: true, runs: [] })));
    renderPage();
    expect(await screen.findByText("Paused by hand")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Resume" })).toBeEnabled();
  });

  it("does not say Paused by hand for a Pause task's wait", async () => {
    new Server(ok(execution("PAUSED", { runs: [run("gate", "PAUSED", 0, { resume_with: "NEVER" })] })));
    renderPage();
    await screen.findByRole("button", { name: "Resume" });
    expect(screen.queryByText("Paused by hand")).toBeNull();
  });
});

describe("ExecutionDetail: Pause (package 7c)", () => {
  it("is shown on a RUNNING execution, asks first, then pauses and says so", async () => {
    const server = new Server(ok(execution("RUNNING")));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Pause" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Pause this execution?" });
    expect(server.calls.some((c) => c.method === "POST")).toBe(false);
    await userEvent.click(within(dialog).getByRole("button", { name: "Pause" }));
    await waitFor(() => expect(server.calls.filter((c) => c.method === "POST" && c.path === `${EXEC_PATH}/pause`)).toHaveLength(1));
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Paused the execution"));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
  });

  it("keeps the dialog open with the refusal's sentence on a 409 not_running", async () => {
    const server = new Server(ok(execution("RUNNING")));
    server.pause = { status: 409, body: { code: "not_running", error: "execution is not running" } };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Pause" }));
    const dialog = await screen.findByRole("alertdialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Pause" }));
    expect(await within(dialog).findByText(pauseRefusal("not_running")!)).toBeInTheDocument();
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(toast.success).not.toHaveBeenCalled();
  });

  it("is disabled with its reason while the execution is being killed", async () => {
    new Server(ok(execution("KILLING", { ended_at: null })));
    renderPage();
    const button = await screen.findByRole("button", { name: "Pause" });
    expect(button).toBeDisabled();
    expect(screen.getByText(PAUSE_KILLING_REASON)).toBeVisible();
    expect(button).toHaveAccessibleDescription(PAUSE_KILLING_REASON);
  });

  it("is not shown once the execution is PAUSED", async () => {
    new Server(ok(execution("PAUSED", { paused_by_hand: true })));
    renderPage();
    await screen.findByRole("button", { name: "Resume" });
    expect(screen.queryByRole("button", { name: "Pause" })).toBeNull();
  });
});

describe("ExecutionDetail: Unqueue and Force run (package 8b)", () => {
  it("are shown on a QUEUED execution and absent on a RUNNING one", async () => {
    new Server(ok(execution("QUEUED", { ended_at: null })));
    renderPage();
    expect(await screen.findByRole("button", { name: "Unqueue" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Force run" })).toBeEnabled();
    cleanup();
    new Server(ok(execution("RUNNING")));
    renderPage();
    await screen.findByRole("button", { name: "Kill" });
    expect(screen.queryByRole("button", { name: "Unqueue" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Force run" })).toBeNull();
  });

  it("Unqueue asks first, then posts with state=CANCELLED", async () => {
    const server = new Server(ok(execution("QUEUED", { ended_at: null })));
    server.extra[`POST ${EXEC_PATH}/unqueue`] = ok(execution("CANCELLED"));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Unqueue" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Unqueue this execution?" });
    expect(server.calls.some((c) => c.method === "POST")).toBe(false);
    await userEvent.click(within(dialog).getByRole("button", { name: "Unqueue" }));
    await waitFor(() => expect(server.calls.filter((c) => c.method === "POST" && c.path === `${EXEC_PATH}/unqueue`)).toHaveLength(1));
    expect(server.calls.find((c) => c.path === `${EXEC_PATH}/unqueue`)!.query.get("state")).toBe("CANCELLED");
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Unqueued the execution"));
  });

  it("Force run asks first, then posts to force-run", async () => {
    const server = new Server(ok(execution("QUEUED", { ended_at: null })));
    server.extra[`POST ${EXEC_PATH}/force-run`] = ok(execution("RUNNING"));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Force run" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Force run this execution?" });
    expect(server.calls.some((c) => c.method === "POST")).toBe(false);
    await userEvent.click(within(dialog).getByRole("button", { name: "Force run" }));
    await waitFor(() => expect(server.calls.filter((c) => c.method === "POST" && c.path === `${EXEC_PATH}/force-run`)).toHaveLength(1));
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Started the execution"));
  });
});

describe("ExecutionDetail: Replay", () => {
  it("is not offered while the execution runs, so no reason wraps under the actions (KI-193)", async () => {
    new Server(ok(execution("RUNNING")));
    renderPage();
    expect(await screen.findByRole("button", { name: "Kill" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Replay" })).toBeNull();
    expect(screen.queryByText(/Replay is available/)).toBeNull();
  });

  it("asks first, naming the frozen source and the inputs, and on 201 opens the new execution", async () => {
    const server = new Server(ok(execution("FAILED", { inputs: { who: "world", n: 3 } })));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Replay" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Replay this execution?" });
    expect(dialog).toHaveTextContent("Replay starts a new execution from this execution's frozen YAML and inputs.");
    expect(dialog).toHaveTextContent("Inputs: who, n.");
    expect(server.calls.some((c) => c.method === "POST")).toBe(false);
    await userEvent.click(within(dialog).getByRole("button", { name: "Replay" }));
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent(`${legacyWorkflowsBase(WS)}/executions/${NEW}/overview`));
    expect(await screen.findByRole("heading", { level: 1, name: NEW })).toBeInTheDocument();
    expect(server.calls.filter((c) => c.method === "POST" && c.path === `${EXEC_PATH}/replay`)).toHaveLength(1);
    // Navigating to the result: no toast (FE-ACTION-2).
    expect(toast.success).not.toHaveBeenCalled();
  });

  it.each([
    [409, "the flow is disabled; enable it to run it"],
    [400, "execution x is iteration 2 of a Loop in execution y, not a run of the flow, and cannot be replayed on its own; replay its loop root y"],
  ])("shows the server's message on a %i and stays", async (status, message) => {
    const server = new Server(ok(execution("SUCCESS")));
    server.replay = { status, body: { error: message } };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Replay" }));
    const dialog = await screen.findByRole("alertdialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Replay" }));
    expect(await within(dialog).findByText(message)).toBeInTheDocument();
    expect(screen.getByTestId("where")).toHaveTextContent(`/executions/${EXEC}/overview`);
  });
});

// KI-297: an execution of a flow deleted for good (`flow_id: null`) offered Replay, and pressing it
// answered 404 "not found: flow". It is disabled now, and says why.
describe("ExecutionDetail: Replay of a flow deleted for good (KI-297)", () => {
  it("is disabled with the reason, and sends nothing", async () => {
    const server = new Server(ok(execution("SUCCESS", { flow_id: null })));
    renderPage();
    const button = await screen.findByRole("button", { name: "Replay" });
    expect(button).toBeDisabled();
    const reason = "The flow was deleted permanently, so this execution cannot be replayed";
    expect(screen.getByText(reason)).toBeVisible();
    expect(button).toHaveAccessibleDescription(reason);
    await userEvent.click(button);
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(server.calls.some((c) => c.method === "POST")).toBe(false);
  });
});

describe("ExecutionDetail: Kill (workflow kill spec §7)", () => {
  const killing = () => execution("KILLING", { ended_at: null });
  const killCalls = (server: Server) => server.calls.filter((c) => c.method === "POST" && c.path === `${EXEC_PATH}/kill`);

  it.each(["RUNNING", "PAUSED", "CREATED"])("is shown and enabled while %s", async (state) => {
    new Server(ok(execution(state, { ended_at: null })));
    renderPage();
    expect(await screen.findByRole("button", { name: "Kill" })).toBeEnabled();
  });

  it("is not shown once the execution has ended, nor without can_manage", async () => {
    for (const state of ["SUCCESS", "KILLED"]) {
      new Server(ok(execution(state)));
      const { unmount } = renderPage();
      // The control: Replay is there, so the actions rendered.
      expect(await screen.findByRole("button", { name: "Replay" })).toBeEnabled();
      expect(screen.queryByRole("button", { name: /^Kill/ })).toBeNull();
      unmount();
    }
    new Server(ok(execution("RUNNING", { can_manage: false })));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(screen.queryByRole("button", { name: /^Kill/ })).toBeNull();
  });

  it("reads Killing… and is disabled, saying why, while KILLING", async () => {
    const server = new Server(ok(killing()));
    renderPage();
    const button = await screen.findByRole("button", { name: "Killing…" });
    expect(button).toBeDisabled();
    const reason = "The kill was sent; a worker is stopping the running task";
    expect(screen.getByText(reason)).toBeVisible();
    expect(button).toHaveAccessibleDescription(reason);
    expect(within(screen.getByRole("banner")).getByText("Killing")).toBeInTheDocument();
    await userEvent.click(button);
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(killCalls(server)).toHaveLength(0);
  });

  it("asks first, with the cascade checkbox on, sends cascade=true, toasts, and follows KILLING to KILLED", async () => {
    const server = new Server(ok(execution("RUNNING")), ok(killing()), ok(execution("KILLED")));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Kill" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Kill this execution?" });
    const cascade = within(dialog).getByRole("checkbox", { name: "Also kill subflow executions" });
    expect(cascade).toBeChecked();
    // Nothing sent until confirmed.
    expect(killCalls(server)).toHaveLength(0);
    await userEvent.click(within(dialog).getByRole("button", { name: "Kill" }));
    await waitFor(() => expect(killCalls(server)).toHaveLength(1));
    expect(killCalls(server)[0].query.get("cascade")).toBe("true");
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Killing the execution: the running task is being stopped"));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    // The invalidation reads it again: KILLING, which is not terminal, so the page keeps polling...
    expect(await within(screen.getByRole("banner")).findByText("Killing")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Killing…" })).toBeDisabled();
    // ...until the worker has stopped the task.
    expect(await within(screen.getByRole("banner")).findByText("Killed", {}, { timeout: 4000 })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Kill/ })).toBeNull();
  });

  it("sends cascade=false when the checkbox is cleared", async () => {
    const server = new Server(ok(execution("RUNNING")));
    server.kill = { status: 202, body: execution("KILLED") };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Kill" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Kill this execution?" });
    await userEvent.click(within(dialog).getByRole("checkbox", { name: "Also kill subflow executions" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Kill" }));
    await waitFor(() => expect(killCalls(server)).toHaveLength(1));
    expect(killCalls(server)[0].query.get("cascade")).toBe("false");
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Killed the execution"));
  });

  it("starts the checkbox on again each time the dialog opens", async () => {
    new Server(ok(execution("RUNNING")));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Kill" }));
    let dialog = await screen.findByRole("alertdialog", { name: "Kill this execution?" });
    await userEvent.click(within(dialog).getByRole("checkbox", { name: "Also kill subflow executions" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    await userEvent.click(screen.getByRole("button", { name: "Kill" }));
    dialog = await screen.findByRole("alertdialog", { name: "Kill this execution?" });
    expect(within(dialog).getByRole("checkbox", { name: "Also kill subflow executions" })).toBeChecked();
  });

  it("on a 409 execution_terminated, says so inline in the dialog, not in a toast, reads the execution again, and turns the confirm off", async () => {
    const server = new Server(ok(execution("RUNNING")), ok(execution("SUCCESS")));
    server.kill = {
      status: 409,
      body: { error: `conflict: execution ${EXEC} is SUCCESS and has already ended; there is nothing to kill`, code: "execution_terminated" },
    };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Kill" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Kill this execution?" });
    const readsBefore = server.executionReads();
    await userEvent.click(within(dialog).getByRole("button", { name: "Kill" }));
    expect(
      await within(dialog).findByText("The execution has already ended, so there is nothing to kill. The page now shows its final state."),
    ).toBeInTheDocument();
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    await waitFor(() => expect(server.executionReads()).toBeGreaterThan(readsBefore));
    expect(toast.success).not.toHaveBeenCalled();
    expect(toast.error).not.toHaveBeenCalled();
    expect(toast.warning).not.toHaveBeenCalled();
    // Nothing is left to kill: the confirm is off, a second click sends nothing, and Cancel still closes.
    const confirm = within(dialog).getByRole("button", { name: "Kill" });
    expect(confirm).toBeDisabled();
    await userEvent.click(confirm);
    expect(killCalls(server)).toHaveLength(1);
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
  });

  describe("while an afterExecution run is live on an ended execution", () => {
    // Ended a moment ago, so the page is still following it.
    const afterRun = (runState: string) =>
      execution("SUCCESS", { ended_at: new Date().toISOString(), runs: [run("extract", "SUCCESS", 0), run("after", runState, 1)] });

    it("words the dialog for stopping the afterExecution tasks, not for killing the execution", async () => {
      new Server(ok(afterRun("RUNNING")));
      renderPage();
      await userEvent.click(await screen.findByRole("button", { name: "Kill" }));
      const dialog = await screen.findByRole("alertdialog", { name: "Stop the afterExecution tasks?" });
      expect(within(dialog).getByText(/keeps its state/)).toBeInTheDocument();
      expect(within(dialog).queryByText(/cannot be resumed/)).toBeNull();
    });

    it("shows Kill, enabled, and says the afterExecution tasks are being stopped after the 202 (not that the execution is killed)", async () => {
      const server = new Server(ok(afterRun("RUNNING")));
      server.kill = { status: 202, body: afterRun("RUNNING") };
      renderPage();
      await userEvent.click(await screen.findByRole("button", { name: "Kill" }));
      const dialog = await screen.findByRole("alertdialog", { name: "Stop the afterExecution tasks?" });
      await userEvent.click(within(dialog).getByRole("button", { name: "Kill" }));
      await waitFor(() => expect(killCalls(server)).toHaveLength(1));
      await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Stopping the afterExecution tasks"));
    });

    it("reads Killing… and is disabled once the run is being killed", async () => {
      new Server(ok(afterRun("KILLING")));
      renderPage();
      expect(await screen.findByRole("button", { name: "Killing…" })).toBeDisabled();
    });

    it("hides Kill again once every run has ended", async () => {
      new Server(ok(afterRun("SUCCESS")));
      renderPage();
      expect(await screen.findByRole("button", { name: "Replay" })).toBeEnabled();
      expect(screen.queryByRole("button", { name: /^Kill/ })).toBeNull();
    });

    it("on a 409 kill_not_applied, says to try again inline, keeps the confirm on, and is not the execution_terminated message", async () => {
      const server = new Server(ok(afterRun("RUNNING")));
      server.kill = { status: 409, body: { error: "conflict: the kill did not reach the afterExecution tasks", code: "kill_not_applied" } };
      renderPage();
      await userEvent.click(await screen.findByRole("button", { name: "Kill" }));
      const dialog = await screen.findByRole("alertdialog", { name: "Stop the afterExecution tasks?" });
      await userEvent.click(within(dialog).getByRole("button", { name: "Kill" }));
      expect(await within(dialog).findByText("The kill did not take effect. Try again.")).toBeInTheDocument();
      expect(within(dialog).queryByText(/already ended/)).toBeNull();
      expect(within(dialog).getByRole("button", { name: "Kill" })).toBeEnabled();
      expect(toast.success).not.toHaveBeenCalled();
    });
  });

  it("shows the cascade help in plain words", async () => {
    new Server(ok(execution("RUNNING")));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Kill" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Kill this execution?" });
    expect(within(dialog).getByRole("checkbox", { name: "Also kill subflow executions" })).toHaveAccessibleDescription(
      "Its loop iterations and subflow executions, and theirs. Unchecked, they keep running.",
    );
  });

  it("keeps the dialog open with the server's message on any other refusal", async () => {
    const server = new Server(ok(execution("RUNNING")));
    server.kill = { status: 403, body: { error: "missing permission workflow:manage" } };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Kill" }));
    const dialog = await screen.findByRole("alertdialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Kill" }));
    expect(await within(dialog).findByText(/missing permission workflow:manage/)).toBeInTheDocument();
    expect(toast.success).not.toHaveBeenCalled();
  });
});

describe("ExecutionDetail: Overview", () => {
  it("lists the inputs, a kestra:/// value as a file row", async () => {
    new Server(
      ok(execution("SUCCESS", { inputs: { who: "world", data: `kestra:///company/team/hello/executions/${EXEC}/inputs/data/orders.csv` } })),
    );
    renderPage();
    const inputs = await screen.findByRole("region", { name: "Inputs" });
    const rows = within(inputs).getAllByRole("row").slice(1);
    expect(rows[0].textContent).toBe("whoworld");
    // The file row (Task 6); this server has no file routes, so the file reads as gone.
    const file = within(rows[1]).getByTestId("file-row");
    expect(within(file).getByText("orders.csv")).toHaveAttribute("title", expect.stringContaining("kestra:///company/team"));
    expect(await within(file).findByText("This file is no longer available")).toBeInTheDocument();
  });

  it("shows the trigger's variables, a structured one as collapsed JSON", async () => {
    new Server(
      ok(
        execution("SUCCESS", {
          execution_trigger: {
            id: "hook",
            type: "io.kestra.plugin.core.trigger.Webhook",
            variables: { body: { order: 42 }, method: "POST" },
          },
        }),
      ),
    );
    renderPage();
    const trigger = await screen.findByRole("region", { name: "Trigger" });
    expect(trigger).toHaveTextContent("Webhook");
    expect(trigger).toHaveTextContent("hook");
    expect(within(trigger).getByText("POST")).toBeInTheDocument();
    expect(within(trigger).queryByText(/"order": 42/)).toBeNull();
    await userEvent.click(within(trigger).getByRole("button", { name: "Show body" }));
    expect(within(trigger).getByText(/"order": 42/)).toBeInTheDocument();
  });

  it("says when no trigger started the execution", async () => {
    new Server(ok(execution("SUCCESS")));
    renderPage();
    const trigger = await screen.findByRole("region", { name: "Trigger" });
    expect(trigger).toHaveTextContent("API");
    expect(trigger).toHaveTextContent("No trigger started this execution");
  });

  it("reads the children with parent=, showing each one's loop index and value, linked", async () => {
    const CHILD = "33333333-0000-4000-8000-000000000003";
    const server = new Server(ok(execution("SUCCESS")));
    server.children = [
      { ...execution("SUCCESS"), id: CHILD, parent_execution_id: EXEC, loop_index: 2, loop_value: "eu-west" },
    ];
    server.childTotal = 120;
    renderPage();
    const children = await screen.findByRole("region", { name: "Child executions" });
    const link = await within(children).findByRole("link", { name: CHILD.slice(0, 8) });
    expect(link).toHaveAttribute("href", `${legacyWorkflowsBase(WS)}/executions/${CHILD}/overview`);
    const row = link.closest("tr")!;
    expect(row).toHaveTextContent("#2");
    expect(row).toHaveTextContent("eu-west");
    expect(row).toHaveTextContent("Loop iteration");
    expect(children).toHaveTextContent("Showing the first 1 of 120 child executions.");
    const list = server.calls.find((c) => c.method === "GET" && c.path === `${BASE}/executions`)!;
    expect(list.query.get("parent")).toBe(EXEC);
    expect(list.query.get("root_only")).toBeNull();
  });

  it("says when there are no child executions", async () => {
    new Server(ok(execution("SUCCESS")));
    renderPage();
    const children = await screen.findByRole("region", { name: "Child executions" });
    expect(await within(children).findByText("No child executions")).toBeInTheDocument();
  });

  describe("child executions of an ended execution with a live afterExecution run", () => {
    const CHILD = "33333333-0000-4000-8000-000000000004";
    const listReads = (server: Server) => server.calls.filter((c) => c.method === "GET" && c.path === `${BASE}/executions`).length;
    const ended = (msAgo: number) =>
      execution("SUCCESS", { ended_at: new Date(Date.now() - msAgo).toISOString(), runs: [run("after", "RUNNING", 0)] });

    it("keeps reading the list, so a child the after-run starts appears", async () => {
      vi.useFakeTimers({ shouldAdvanceTime: true });
      const server = new Server(ok(ended(1000)));
      renderPage();
      const children = await screen.findByRole("region", { name: "Child executions" });
      expect(await within(children).findByText("No child executions")).toBeInTheDocument();
      server.children = [{ ...execution("RUNNING"), id: CHILD, parent_execution_id: EXEC, loop_index: null, loop_value: null }];
      await act(() => vi.advanceTimersByTimeAsync(2500));
      expect(await within(children).findByRole("link", { name: CHILD.slice(0, 8) })).toBeInTheDocument();
    });

    it("stops reading once the execution has been terminal past the follow window", async () => {
      vi.useFakeTimers({ shouldAdvanceTime: true });
      const server = new Server(ok(ended(AFTER_RUN_FOLLOW_MS + 60_000)));
      renderPage();
      const children = await screen.findByRole("region", { name: "Child executions" });
      await within(children).findByText("No child executions");
      const before = listReads(server);
      await act(() => vi.advanceTimersByTimeAsync(10_000));
      expect(listReads(server)).toBe(before);
    });
  });

  it("lists the task runs in run order, each opening the Gantt with that run selected", async () => {
    new Server(
      ok(
        execution("SUCCESS", {
          runs: [
            run("extract", "SUCCESS", 0, { started_at: "2026-10-10T10:00:00Z", ended_at: "2026-10-10T10:00:45Z" }),
            run("each", "SUCCESS", 1, { value: "eu-west", started_at: "2026-10-10T10:00:45Z", ended_at: "2026-10-10T10:01:00Z" }),
          ],
        }),
      ),
    );
    renderPage();
    const runs = await screen.findByRole("region", { name: "Task runs" });
    const rows = within(runs).getAllByRole("row").slice(1);
    expect(rows.map((r) => r.textContent)).toEqual(["extract—Success45 s", "eacheu-westSuccess15 s"]);
    await userEvent.click(within(runs).getByRole("link", { name: "each" }));
    expect(screen.getByTestId("where")).toHaveTextContent(`${legacyWorkflowsBase(WS)}/executions/${EXEC}/gantt?run=1`);
    // The link lands on the Gantt with that run's panel open (Task 4).
    const grid = await screen.findByRole("treegrid", { name: "Task runs over time" });
    expect(within(grid).getAllByRole("row").slice(1).map((r) => r.getAttribute("aria-selected"))).toEqual(["false", "true"]);
    expect(within(screen.getByTestId("gantt-run-panel")).getByRole("heading", { name: "each eu-west" })).toBeInTheDocument();
  });

  it("says a running task run's duration is so far", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    vi.setSystemTime(new Date("2026-10-10T10:00:30Z"));
    new Server(ok(execution("RUNNING", { runs: [run("slow", "RUNNING", 0, { started_at: "2026-10-10T10:00:00Z" })] })));
    renderPage();
    const runs = await screen.findByRole("region", { name: "Task runs" });
    const row = within(runs).getAllByRole("row")[1];
    expect(row).toHaveTextContent(/slow—Running\d+ s so far/);
  });

  it("says when the execution has no task runs yet", async () => {
    new Server(ok(execution("SUCCESS", { runs: [] })));
    renderPage();
    expect(await screen.findByText("No task runs yet")).toBeInTheDocument();
  });
});

describe("ExecutionDetail: Restart, Change status and Change state (execution ops spec D14)", () => {
  const posts = (server: Server, suffix: string) => server.calls.filter((c) => c.method === "POST" && c.path === `${EXEC_PATH}${suffix}`);
  const bodyOf = (path: string) => {
    const call = vi.mocked(fetch).mock.calls.find(([u, i]) => String(u) === path && i?.method === "POST");
    return JSON.parse(String(call?.[1]?.body));
  };

  it("offers Restart on FAILED, not on SUCCESS, and Change status on SUCCESS, not on KILLED", async () => {
    new Server(ok(execution("FAILED")));
    const first = renderPage();
    expect(await screen.findByRole("button", { name: "Restart" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Change status" })).toBeEnabled();
    first.unmount();
    vi.unstubAllGlobals();

    new Server(ok(execution("SUCCESS")));
    const second = renderPage();
    expect(await screen.findByRole("button", { name: "Change status" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Restart" })).toBeNull();
    second.unmount();
    vi.unstubAllGlobals();

    new Server(ok(execution("KILLED")));
    renderPage();
    await screen.findByRole("button", { name: "Replay" });
    expect(screen.queryByRole("button", { name: "Change status" })).toBeNull();
    // A killed execution can be replayed from a task, but no state can be changed.
    await userEvent.click(screen.getByRole("button", { name: "Actions for extract" }));
    expect(await screen.findByRole("menuitem", { name: "Replay from this task" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Change state" })).toBeNull();
  });

  it("hides all three without can_manage", async () => {
    new Server(ok(execution("FAILED", { can_manage: false })));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    for (const name of ["Restart", "Change status", "Actions for extract"]) expect(screen.queryByRole("button", { name })).toBeNull();
  });

  it("disables them on a loop iteration, saying the loop's execution", async () => {
    new Server(ok(execution("FAILED", { parent_execution_id: NEW, loop_index: 1 })));
    renderPage();
    const restart = await screen.findByRole("button", { name: "Restart" });
    expect(restart).toBeDisabled();
    expect(restart).toHaveAccessibleDescription(new RegExp(NEW));
    expect(screen.getByRole("button", { name: "Change status" })).toBeDisabled();
    // The row menu keeps Delete logs (package 7d), and offers no state change.
    await userEvent.click(screen.getByRole("button", { name: "Actions for extract" }));
    expect(await screen.findByRole("menuitem", { name: "Delete logs" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Change state" })).toBeNull();
  });

  it("restarts after a confirm, re-reads the execution and the list, and toasts", async () => {
    const server = new Server(ok(execution("FAILED")), ok(execution("RUNNING")));
    server.extra[`POST ${EXEC_PATH}/restart`] = ok(execution("RUNNING"));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Restart" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Restart this execution?" });
    expect(posts(server, "/restart")).toHaveLength(0);
    await waitFor(() => expect(server.listReads()).toBeGreaterThan(0));
    const listBefore = server.listReads();
    await userEvent.click(within(dialog).getByRole("button", { name: "Restart" }));
    await waitFor(() => expect(posts(server, "/restart")).toHaveLength(1));
    await waitFor(() => expect(server.executionReads()).toBeGreaterThanOrEqual(2));
    await waitFor(() => expect(server.listReads()).toBeGreaterThan(listBefore));
    expect(toast.success).toHaveBeenCalledWith("Restarted the execution");
  });

  it("says in one sentence why a coded 409 refused the restart, and keeps the dialog", async () => {
    const server = new Server(ok(execution("FAILED")));
    server.extra[`POST ${EXEC_PATH}/restart`] = { status: 409, body: { error: "conflict: raw", code: "files_pruned" } };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Restart" }));
    const dialog = await screen.findByRole("alertdialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Restart" }));
    expect(await within(dialog).findByText("The execution's files were deleted, so it cannot be re-run. Replay it instead.")).toBeInTheDocument();
    expect(toast.success).not.toHaveBeenCalled();
  });

  it("changes the status: the select never offers the current state, the body carries the pick, and both queries are re-read", async () => {
    const server = new Server(ok(execution("FAILED")), ok(execution("SUCCESS")));
    server.extra[`POST ${EXEC_PATH}/status`] = ok(execution("SUCCESS"));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Change status" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Change the status of this execution?" });
    await waitFor(() => expect(server.listReads()).toBeGreaterThan(0));
    const listBefore = server.listReads();
    await userEvent.click(within(dialog).getByRole("combobox", { name: "New state" }));
    const options = (await screen.findAllByRole("option")).map((o) => o.textContent);
    expect(options).toEqual(["Success", "Warning", "Cancelled"]);
    await userEvent.click(screen.getByRole("option", { name: "Success" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Change state" }));
    await waitFor(() => expect(posts(server, "/status")).toHaveLength(1));
    expect(bodyOf(`${EXEC_PATH}/status`)).toEqual({ state: "SUCCESS" });
    await waitFor(() => expect(server.executionReads()).toBeGreaterThanOrEqual(2));
    await waitFor(() => expect(server.listReads()).toBeGreaterThan(listBefore));
    expect(toast.success).toHaveBeenCalledWith("Changed the status to Success");
  });

  it("shows the sentence of a state_unchanged 409 on the status dialog", async () => {
    const server = new Server(ok(execution("FAILED")));
    server.extra[`POST ${EXEC_PATH}/status`] = { status: 409, body: { error: "conflict", code: "state_unchanged" } };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Change status" }));
    const dialog = await screen.findByRole("alertdialog");
    await userEvent.click(within(dialog).getByRole("combobox", { name: "New state" }));
    await userEvent.click(await screen.findByRole("option", { name: "Warning" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Change state" }));
    expect(await within(dialog).findByText("The execution is already in that state. Pick another.")).toBeInTheDocument();
  });

  it("changes a task run's state from its row, sends the run id, and says it edits the last attempt", async () => {
    const server = new Server(ok(execution("FAILED")), ok(execution("FAILED")));
    server.extra[`POST ${EXEC_PATH}/task-runs/r-1/state`] = ok(execution("SUCCESS"));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Actions for load" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Change state" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Change the state of load?" });
    await waitFor(() => expect(server.listReads()).toBeGreaterThan(0));
    const listBefore = server.listReads();
    expect(dialog).toHaveTextContent("last attempt only");
    await userEvent.click(within(dialog).getByRole("combobox", { name: "New state" }));
    // The run is SUCCESS: the select never offers it.
    expect((await screen.findAllByRole("option")).map((o) => o.textContent)).toEqual(["Warning", "Failed", "Cancelled"]);
    await userEvent.click(screen.getByRole("option", { name: "Failed" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Change state" }));
    await waitFor(() => expect(posts(server, "/task-runs/r-1/state")).toHaveLength(1));
    expect(bodyOf(`${EXEC_PATH}/task-runs/r-1/state`)).toEqual({ state: "FAILED" });
    await waitFor(() => expect(server.executionReads()).toBeGreaterThanOrEqual(2));
    await waitFor(() => expect(server.listReads()).toBeGreaterThan(listBefore));
    expect(toast.success).toHaveBeenCalledWith("Changed load to Failed");
  });

  it("tells to restart the execution when the run is inside a WorkingDirectory", async () => {
    const server = new Server(ok(execution("FAILED")));
    server.extra[`POST ${EXEC_PATH}/task-runs/r-0/state`] = { status: 409, body: { error: "x", code: "inside_working_directory" } };
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Actions for extract" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Change state" }));
    const dialog = await screen.findByRole("alertdialog");
    await userEvent.click(within(dialog).getByRole("combobox", { name: "New state" }));
    await userEvent.click(await screen.findByRole("option", { name: "Failed" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Change state" }));
    expect(await within(dialog).findByText(/Restart the execution instead/)).toBeInTheDocument();
  });
});

describe("ExecutionDetail: Replay from a task (package 7b)", () => {
  const REPLAY_PATH = `${EXEC_PATH}/replay`;

  it("offers Replay from this task on a finished execution, and the dialog sends the task run", async () => {
    const server = new Server(ok(execution("SUCCESS")));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Actions for load" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Replay from this task" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Replay from load?" });
    await userEvent.click(within(dialog).getByRole("button", { name: "Replay" }));
    await waitFor(() => expect(server.calls.filter((c) => c.method === "POST" && c.path === REPLAY_PATH)).toHaveLength(1));
    const call = server.calls.find((c) => c.method === "POST" && c.path === REPLAY_PATH);
    expect(call?.query.get("taskRunId")).toBe("r-1");
    expect(call?.query.get("source")).toBe("frozen");
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent(`/executions/${NEW}/overview`));
  });

  it("shows it disabled, saying why, on a run inside a WorkingDirectory (the server refuses it)", async () => {
    const source =
      "id: hello\nnamespace: company.team\ntasks:\n  - id: block\n    type: io.kestra.plugin.core.flow.WorkingDirectory\n    tasks:\n" +
      "      - id: extract\n        type: io.kestra.plugin.core.log.Log\n        message: hi\n";
    const server = new Server(
      ok(execution("SUCCESS", { source, runs: [run("block", "SUCCESS", 0, { type_id: null }), run("extract", "SUCCESS", 1, { parent_ix: 0 })] })),
    );
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Actions for extract" }));
    const item = await screen.findByRole("menuitem", { name: /Replay from this task/ });
    expect(item).toHaveAttribute("aria-disabled", "true");
    expect(item).toHaveTextContent(/inside a WorkingDirectory block/);
    await userEvent.click(item);
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(server.calls.filter((c) => c.method === "POST" && c.path === REPLAY_PATH)).toHaveLength(0);
    // The block itself can be replayed from.
    await userEvent.keyboard("{Escape}");
    await userEvent.click(screen.getByRole("button", { name: "Actions for block" }));
    expect(await screen.findByRole("menuitem", { name: "Replay from this task" })).not.toHaveAttribute("aria-disabled");
  });

  it("does not offer it while the execution runs", async () => {
    new Server(ok(execution("RUNNING")));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Actions for extract" }));
    expect(await screen.findByRole("menuitem", { name: "Delete logs" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Replay from this task" })).toBeNull();
  });

  it("does not offer it on a loop iteration", async () => {
    new Server(ok(execution("SUCCESS", { parent_execution_id: NEW, loop_index: 1 })));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Actions for extract" }));
    expect(await screen.findByRole("menuitem", { name: "Delete logs" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Replay from this task" })).toBeNull();
  });

  it("does not offer it without can_manage, nor once the flow was deleted for good (KI-297)", async () => {
    new Server(ok(execution("SUCCESS", { can_manage: false })));
    const first = renderPage();
    await screen.findByRole("region", { name: "Task runs" });
    expect(screen.queryByRole("button", { name: /^Actions for / })).toBeNull();
    first.unmount();
    vi.unstubAllGlobals();
    new Server(ok(execution("SUCCESS", { flow_id: null })));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Actions for extract" }));
    // The menu keeps Change state, and offers no replay.
    expect(await screen.findByRole("menuitem", { name: "Change state" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Replay from this task" })).toBeNull();
  });
});

describe("ExecutionDetail: Edit labels and Delete (package 7d D10)", () => {
  it("offers both, enabled, on an idle execution", async () => {
    new Server(ok(execution("SUCCESS")));
    renderPage();
    expect(await screen.findByRole("button", { name: "Edit labels" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Delete" })).toBeEnabled();
  });

  it("disables both, saying why, while the execution runs", async () => {
    new Server(ok(execution("RUNNING")));
    renderPage();
    const labels = await screen.findByRole("button", { name: "Edit labels" });
    expect(labels).toBeDisabled();
    expect(labels).toHaveAccessibleDescription(LABELS_NOT_IDLE_REASON);
    const del = screen.getByRole("button", { name: "Delete" });
    expect(del).toBeDisabled();
    expect(del).toHaveAccessibleDescription(DELETE_NOT_IDLE_REASON);
  });

  it("disables both while an ended execution's afterExecution tasks still run", async () => {
    new Server(ok(execution("SUCCESS", { idle: false })));
    renderPage();
    expect(await screen.findByRole("button", { name: "Edit labels" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Delete" })).toBeDisabled();
  });

  it("disables Delete on a loop iteration, pointing at the run's first execution", async () => {
    new Server(ok(execution("SUCCESS", { parent_execution_id: NEW, loop_index: 1 })));
    renderPage();
    const del = await screen.findByRole("button", { name: "Delete" });
    expect(del).toBeDisabled();
    expect(del).toHaveAccessibleDescription(/belongs to another execution's run\. Delete the run's first execution instead/);
    expect(screen.getByRole("button", { name: "Edit labels" })).toBeEnabled();
  });

  it("shows neither without can_manage", async () => {
    new Server(ok(execution("SUCCESS", { can_manage: false })));
    renderPage();
    await screen.findByRole("heading", { level: 1, name: EXEC });
    expect(screen.queryByRole("button", { name: "Edit labels" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Delete" })).toBeNull();
  });

  it("opens each dialog from its button", async () => {
    new Server(ok(execution("SUCCESS", { effective_labels: [{ key: "team", value: "data" }] })));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Edit labels" }));
    const labels = await screen.findByRole("dialog", { name: "Edit labels" });
    expect(within(labels).getByRole("textbox", { name: "Key of label 1" })).toHaveValue("team");
    await userEvent.click(within(labels).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await userEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(await screen.findByRole("alertdialog", { name: "Delete this execution?" })).toBeInTheDocument();
  });
});

describe("ExecutionDetail: Delete logs of a task run (package 7d D8)", () => {
  it("is in a task run's menu for a manager, and the dialog names the run", async () => {
    const server = new Server(ok(execution("SUCCESS")));
    renderPage();
    await userEvent.click(await screen.findByRole("button", { name: "Actions for load" }));
    await userEvent.click(await screen.findByRole("menuitem", { name: "Delete logs" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Delete these logs?" });
    expect(dialog).toHaveTextContent("Deletes the logs of load #1.");
    server.extra[`DELETE ${EXEC_PATH}/logs`] = { status: 204, body: null };
    await userEvent.click(within(dialog).getByRole("button", { name: "Delete logs" }));
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Deleted the logs of load #1"));
    const call = server.calls.find((c) => c.method === "DELETE" && c.path === `${EXEC_PATH}/logs`);
    expect(call?.query.get("task_run_id")).toBe("r-1");
  });
});
