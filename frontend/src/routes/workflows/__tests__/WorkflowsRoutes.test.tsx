import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/api/generated/workflow/workflow");
// The flow pages mount the editor; real Monaco cannot load in jsdom.
vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));

import * as api from "@/api/generated/workflow/workflow";
import WorkflowsRoutes from "@/routes/workflows/WorkflowsRoutes";

/**
 * `WorkflowsRoutes` reaches these pages through `lazy()`, and vitest transforms a module the first
 * time it is imported. On a loaded machine that took longer than any wait here, so a test failed on
 * time alone. Importing them once up front puts them in the module cache: when a test renders, each
 * `lazy()` resolves from the cache and no wait depends on transform time. The timeouts below are only
 * a safety net.
 */
const LAZY = { timeout: 10_000 };
// Explicit hook timeout: vitest's default is 10 s, and a cold, loaded machine can need longer (ExecutionDetail pulls in @xyflow and the metrics tab).
beforeAll(async () => {
  await Promise.all([
    import("@/routes/workflows/FlowDetail"),
    import("@/routes/workflows/FlowNew"),
    import("@/routes/workflows/ExecutionDetail"),
    import("@/routes/workflows/NamespaceDetail"),
    import("@/components/workflows/executions/topology/ExecutionTopologyTab"),
    import("@/components/workflows/executions/metrics/ExecutionMetricsTab"),
  ]);
}, 120_000);

function Where() {
  const l = useLocation();
  return <output data-testid="path">{l.pathname + l.search + l.hash}</output>;
}

function renderAt(path: string) {
  vi.mocked(api.useWorkflowListFlows).mockReturnValue({
    data: { status: 200, data: [] },
    isLoading: false,
    isError: false,
    error: null,
  } as unknown as ReturnType<typeof api.useWorkflowListFlows>);
  // The flow pages' reads, held loading: this file checks which page a URL reaches.
  const loading = { data: undefined, isLoading: true, isError: false, error: null, refetch: vi.fn() };
  vi.mocked(api.useWorkflowGetFlow).mockReturnValue(loading as unknown as ReturnType<typeof api.useWorkflowGetFlow>);
  vi.mocked(api.useWorkflowGetFlowSchema).mockReturnValue(loading as unknown as ReturnType<typeof api.useWorkflowGetFlowSchema>);
  vi.mocked(api.workflowValidateUnsavedFlow).mockReturnValue(new Promise(() => {}));
  const empty = { data: { status: 200, data: [] }, isLoading: false, isError: false, error: null };
  vi.mocked(api.useWorkflowListExecutionNamespaces).mockReturnValue(empty as unknown as ReturnType<typeof api.useWorkflowListExecutionNamespaces>);
  vi.mocked(api.useWorkflowListExecutionNamespaceFlows).mockReturnValue(empty as unknown as ReturnType<typeof api.useWorkflowListExecutionNamespaceFlows>);
  vi.mocked(api.getWorkflowExportExecutionsCsvUrl).mockReturnValue("/export.csv");
  vi.mocked(api.workflowListExecutions).mockReturnValue(new Promise(() => {}));
  vi.mocked(api.useWorkflowGetExecution).mockReturnValue(loading as unknown as ReturnType<typeof api.useWorkflowGetExecution>);
  vi.mocked(api.useWorkflowListTriggers).mockReturnValue(loading as unknown as ReturnType<typeof api.useWorkflowListTriggers>);
  vi.mocked(api.useWorkflowListNamespaces).mockReturnValue(loading as unknown as ReturnType<typeof api.useWorkflowListNamespaces>);
  render(
    <QueryClientProvider client={new QueryClient()}>
      <TooltipProvider>
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route
            path={`${legacyWorkflowsBase(":workspace")}/*`}
            element={
              <>
                <WorkflowsRoutes />
                <Where />
              </>
            }
          />
        </Routes>
      </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("WorkflowsRoutes", () => {
  it("sends the area's root to the flow list", () => {
    renderAt(`${legacyWorkflowsBase("eng")}`);
    expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/flows`);
    expect(screen.getByRole("heading", { level: 1, name: "Flows" })).toBeInTheDocument();
  });

  it("keeps query and hash when the root lands on the flow list", () => {
    renderAt(`${legacyWorkflowsBase("eng")}?x=1#top`);
    expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/flows?x=1#top`);
  });

  it("keeps query and hash when an unknown path is caught by the catch-all", () => {
    renderAt(`${legacyWorkflowsBase("eng")}/nonsense?x=1#top`);
    expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/flows?x=1#top`);
  });

  it("sends a bare flow to its edit tab, keeping query and hash", async () => {
    renderAt(`${legacyWorkflowsBase("eng")}/flows/f-1?tab=revisions#hook`);
    await waitFor(() => expect(api.useWorkflowGetFlow).toHaveBeenCalledWith("eng", "f-1", expect.anything()), LAZY);
    expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/flows/f-1/edit?tab=revisions#hook`);
  });

  it("keeps a known tab, and opens the flow page there", async () => {
    renderAt(`${legacyWorkflowsBase("eng")}/flows/f-1/revisions`);
    await waitFor(() => expect(api.useWorkflowGetFlow).toHaveBeenCalledWith("eng", "f-1", expect.anything()), LAZY);
    expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/flows/f-1/revisions`);
  });

  it("sends an unknown tab to edit", async () => {
    renderAt(`${legacyWorkflowsBase("eng")}/flows/f-1/nonsense`);
    await waitFor(() => expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/flows/f-1/edit`));
  });

  it("matches flows/new as the create page, not as a flow id", async () => {
    renderAt(`${legacyWorkflowsBase("eng")}/flows/new`);
    expect(await screen.findByRole("heading", { level: 1, name: "New flow" })).toBeInTheDocument();
    expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/flows/new`);
    expect(api.useWorkflowGetFlow).not.toHaveBeenCalledWith("eng", "new", expect.anything());
  });

  it("opens the executions list at executions, root executions only", async () => {
    renderAt(`${legacyWorkflowsBase("eng")}/executions`);
    expect(screen.getByRole("heading", { level: 1, name: "Executions" })).toBeInTheDocument();
    await waitFor(() =>
      expect(api.workflowListExecutions).toHaveBeenCalledWith("eng", expect.objectContaining({ root_only: true }), expect.anything()),
    );
    expect(screen.queryByText("The executions list is not here yet")).toBeNull();
  });

  it("sends a bare execution to its overview tab", async () => {
    renderAt(`${legacyWorkflowsBase("eng")}/executions/e-1`);
    expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/executions/e-1/overview`);
    await waitFor(() => expect(api.useWorkflowGetExecution).toHaveBeenCalledWith("eng", "e-1", expect.anything()), LAZY);
  });

  it.each(["gantt", "logs", "outputs", "metrics"])("keeps the execution's %s tab", async (tab) => {
    renderAt(`${legacyWorkflowsBase("eng")}/executions/e-1/${tab}`);
    await waitFor(() => expect(api.useWorkflowGetExecution).toHaveBeenCalledWith("eng", "e-1", expect.anything()), LAZY);
    expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/executions/e-1/${tab}`);
  });

  it("sends an unknown execution tab to overview", async () => {
    renderAt(`${legacyWorkflowsBase("eng")}/executions/e-1/nonsense`);
    await waitFor(() => expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/executions/e-1/overview`), LAZY);
  });

  it("keeps the flow's Executions tab", async () => {
    renderAt(`${legacyWorkflowsBase("eng")}/flows/f-1/executions`);
    await waitFor(() => expect(api.useWorkflowGetFlow).toHaveBeenCalledWith("eng", "f-1", expect.anything()), LAZY);
    expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/flows/f-1/executions`);
  });

  it("opens the workspace's Triggers page at triggers (W7e)", async () => {
    renderAt(`${legacyWorkflowsBase("eng")}/triggers`);
    expect(screen.getByRole("heading", { level: 1, name: "Triggers" })).toBeInTheDocument();
    expect(screen.getByTestId("path")).toHaveTextContent(`${legacyWorkflowsBase("eng")}/triggers`);
    await waitFor(() =>
      expect(api.useWorkflowListTriggers).toHaveBeenCalledWith("eng", expect.objectContaining({ limit: 50, offset: 0 }), expect.anything()),
    );
  });
});
