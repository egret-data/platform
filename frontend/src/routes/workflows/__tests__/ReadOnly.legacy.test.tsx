import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { LEGACY_READONLY_REASON } from "@/components/workflows/legacy";
import { MANAGE_REASON } from "@/components/workflows/namespaces/kv/kvCopy";
import { FILES_MANAGE_REASON } from "@/components/workflows/namespaces/files/nsFilesApi";
import { FlowsTrash } from "@/components/workflows/FlowsTrash";
import * as api from "@/api/generated/workflow/workflow";
import ExecutionDetail from "@/routes/workflows/ExecutionDetail";
import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";

// R1.5 PR8: legacy workflows are read-only: execution, Trash, KV and file writes are closed
// with one sentence; only the actions that stop work stay.

vi.mock("@/api/generated/workflow/workflow", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/generated/workflow/workflow")>()),
  useWorkflowListFlows: vi.fn(),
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

function renderPage(tab = "overview") {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[`${legacyWorkflowsBase(WS)}/executions/${EXEC}/${tab}`]}>
        <Routes>
          <Route path={`${legacyWorkflowsBase(":workspace")}/executions/:id/:tab`} element={<ExecutionDetail />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.mocked(api.useWorkflowListFlows).mockReset();
});

const gated = (name: string) => {
  const b = screen.getByRole("button", { name });
  expect(b).toBeDisabled();
  expect(b).toHaveAccessibleDescription(LEGACY_READONLY_REASON);
  const describedBy = b.getAttribute("aria-describedby");
  expect(describedBy).toBeTruthy();
  expect(document.getElementById(describedBy!)?.textContent).toBe(LEGACY_READONLY_REASON);
};

describe("legacy workflows are read-only (R1.5 PR8)", () => {
  it("KV and namespace files give the read-only sentence as the reason their writes are closed", () => {
    expect(MANAGE_REASON).toBe(LEGACY_READONLY_REASON);
    expect(FILES_MANAGE_REASON).toBe(LEGACY_READONLY_REASON);
  });

  it("an ended execution: Restart, Replay, Edit labels and Delete are disabled with the read-only reason", async () => {
    new Server(ok(execution("FAILED")));
    renderPage();
    expect(await screen.findByRole("button", { name: "Restart" })).toBeDisabled();
    for (const name of ["Restart", "Replay", "Edit labels", "Delete"]) gated(name);
    expect(screen.getAllByText(LEGACY_READONLY_REASON)).toHaveLength(1);
    expect(screen.queryByRole("button", { name: "Kill" })).toBeNull();
  });

  it("a running execution keeps Kill (it only stops work), and closes Pause", async () => {
    new Server(ok(execution("RUNNING")));
    renderPage();
    expect(await screen.findByRole("button", { name: "Kill" })).toBeEnabled();
    gated("Pause");
    gated("Edit labels");
  });

  it("a queued execution keeps Unqueue but has no Force run", async () => {
    new Server(ok(execution("QUEUED")));
    renderPage();
    expect(await screen.findByRole("button", { name: "Unqueue" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Force run" })).toBeNull();
  });

  it("the Trash lists flows but Restore and Delete permanently are disabled, with a tooltip", () => {
    vi.mocked(api.useWorkflowListFlows).mockReturnValue({
      data: {
        status: 200,
        data: [{ id: "f1", namespace: "company", flow_id: "old-job", state: "draft", created_by: "u", created_by_name: "A", created_at: "2026-10-01T00:00:00Z", updated_at: "2026-10-02T00:00:00Z", deleted_at: "2026-10-20T00:00:00Z" }],
      },
      isLoading: false,
      isError: false,
      error: null,
    } as unknown as ReturnType<typeof api.useWorkflowListFlows>);
    render(
      <QueryClientProvider client={new QueryClient()}>
        <FlowsTrash ws="eng" />
      </QueryClientProvider>,
    );
    for (const name of ["Restore company.old-job", "Delete company.old-job permanently"]) {
      const b = screen.getByRole("button", { name });
      expect(b).toBeDisabled();
      expect(b).toHaveAttribute("title", LEGACY_READONLY_REASON);
      expect(b).toHaveAccessibleDescription(LEGACY_READONLY_REASON);
      const describedBy = b.getAttribute("aria-describedby");
      expect(describedBy).toBeTruthy();
      expect(document.getElementById(describedBy!)?.textContent).toBe(LEGACY_READONLY_REASON);
    }
  });

  it("offers no enabled edit, save, delete or create control on an execution page", async () => {
    new Server(ok(execution("FAILED")));
    renderPage();
    await screen.findByRole("button", { name: "Restart" });
    for (const name of ["Restart", "Replay", "Edit labels", "Delete", "Change status", "Pause", "Resume", "Force run"]) {
      const b = screen.queryByRole("button", { name });
      if (b) expect(b).toBeDisabled();
    }
  });
});
