import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ExecutionDto, MetricRowDto } from "@/api/generated/model";
import ExecutionMetricsTab from "@/components/workflows/executions/metrics/ExecutionMetricsTab";
import { FakeWorkflowServer, WS } from "@/routes/workflows/__tests__/fakeWorkflowServer";

const EXEC_ID = "0e000000-0000-4000-8000-000000000009";
const PATH = `${legacyWorkflowsBase(WS)}/executions/${EXEC_ID}/metrics`;

const execution = {
  id: EXEC_ID,
  state: "SUCCESS",
  runs: [
    { id: "run-a", task_id: "extract", run_ix: 0, value: null },
    { id: "run-b", task_id: "load", run_ix: 1, value: null },
  ],
} as unknown as ExecutionDto;

const row = (i: number, over: Partial<MetricRowDto> = {}): MetricRowDto => ({
  id: `m${i}`,
  executionId: EXEC_ID,
  taskRunId: "run-a",
  taskId: "extract",
  namespace: "company.team",
  flowKey: "hello",
  type: "counter",
  name: `rows.${i}`,
  value: i,
  tags: { region: "eu" },
  timestamp: "2026-11-30T10:00:00Z",
  ...over,
});

function Where() {
  const l = useLocation();
  return <output data-testid="where">{`${l.pathname}${l.search}`}</output>;
}

function mount(server: FakeWorkflowServer, at = PATH) {
  server.install();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[at]}>
        <Routes>
          <Route
            path={`${legacyWorkflowsBase(":workspace")}/executions/:id/:tab`}
            element={<ExecutionMetricsTab ws={WS} execution={execution} />}
          />
        </Routes>
        <Where />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

afterEach(() => vi.unstubAllGlobals());

describe("ExecutionMetricsTab", () => {
  it("renders the columns and the rows", async () => {
    const server = new FakeWorkflowServer();
    server.metrics = [row(1), row(2, { type: "timer", taskId: "load", taskRunId: "run-b" })];
    mount(server);

    const table = await screen.findByTestId("metrics-table");
    const heads = within(table).getAllByRole("columnheader").map((h) => h.textContent);
    expect(heads).toEqual(["Task", "Name", "Type", "Value", "Tags", "Timestamp"]);
    expect(screen.getAllByTestId("metric-row")).toHaveLength(2);
    expect(screen.getByText("rows.1")).toBeInTheDocument();
    expect(screen.getAllByText("region=eu")).toHaveLength(2);
    expect(server.calls.at(-1)?.query?.get("limit")).toBe("50");
  });

  it("shows Showing a–b of N and pages with offset", async () => {
    const server = new FakeWorkflowServer();
    server.metrics = Array.from({ length: 120 }, (_, i) => row(i));
    mount(server);

    expect(await screen.findByText("Showing 1–50 of 120")).toBeInTheDocument();
    expect(screen.getByText("Page 1 of 3")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: /next/i }));
    expect(await screen.findByText("Showing 51–100 of 120")).toBeInTheDocument();
    expect(server.calls.at(-1)?.query?.get("offset")).toBe("50");
  });

  it("filters by run from the URL into the request", async () => {
    const server = new FakeWorkflowServer();
    server.metrics = [row(1), row(2, { taskRunId: "run-b", taskId: "load" })];
    mount(server, `${PATH}?taskRunId=run-b`);

    await screen.findByTestId("metrics-table");
    expect(screen.getAllByTestId("metric-row")).toHaveLength(1);
    expect(server.calls.at(-1)?.query?.get("taskRunId")).toBe("run-b");
  });

  it("drops ?page= when a filter changes", async () => {
    const server = new FakeWorkflowServer();
    server.metrics = Array.from({ length: 120 }, (_, i) => row(i));
    mount(server, `${PATH}?page=2`);

    expect(await screen.findByText("Showing 51–100 of 120")).toBeInTheDocument();
    expect(screen.getByTestId("where")).toHaveTextContent("page=2");
    await userEvent.click(screen.getByRole("combobox", { name: "Task" }));
    await userEvent.click(await screen.findByRole("option", { name: "extract" }));

    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent("taskId=extract"));
    expect(screen.getByTestId("where")).not.toHaveTextContent("page=");
  });

  it("moves a page past the end to the last page", async () => {
    const server = new FakeWorkflowServer();
    server.metrics = Array.from({ length: 60 }, (_, i) => row(i));
    mount(server, `${PATH}?page=5`);

    expect(await screen.findByText("Showing 51–60 of 60")).toBeInTheDocument();
    expect(screen.getByTestId("where")).toHaveTextContent("page=2");
  });

  it("shows the empty state when there are no rows", async () => {
    const server = new FakeWorkflowServer();
    mount(server);
    expect(await screen.findByText("No metrics")).toBeInTheDocument();
    expect(screen.queryByTestId("metrics-table")).toBeNull();
  });

  it("shows a destructive alert with Retry on a 500", async () => {
    const server = new FakeWorkflowServer();
    server.metricsReply = { status: 500, body: { error: "the database is unavailable" } };
    mount(server);

    expect(await screen.findByRole("alert")).toHaveTextContent("The metrics could not be loaded");
    server.metricsReply = null;
    server.metrics = [row(1)];
    await userEvent.click(screen.getByRole("button", { name: /retry/i }));
    expect(await screen.findByTestId("metrics-table")).toBeInTheDocument();
  });
});
