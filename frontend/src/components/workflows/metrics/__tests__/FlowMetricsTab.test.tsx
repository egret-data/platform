import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { FakeWorkflowServer } from "@/routes/workflows/__tests__/fakeWorkflowServer";
import { renderMetricsTab } from "./renderMetricsTab";

vi.mock("@/components/chart/echarts/EChartsRenderer", () => ({
  EChartsRenderer: ({ option }: { option: object | ((s: { width: number; height: number }) => object) }) => (
    <div data-testid="echarts" data-option={JSON.stringify(typeof option === "function" ? option({ width: 700, height: 300 }) : option)} />
  ),
}));

afterEach(() => vi.unstubAllGlobals());

const AGG = {
  group_by: "day",
  aggregations: [
    { name: null, value: 1, date: "2026-11-01T00:00:00Z" },
    { name: null, value: 0, date: "2026-11-02T00:00:00Z" },
    { name: null, value: 5, date: "2026-11-03T00:00:00Z" },
  ],
};

function server() {
  const s = new FakeWorkflowServer();
  s.metricNames = ["duration", "rows"];
  s.metricTasks = ["load"];
  s.taskMetricNames = { load: ["loaded"] };
  s.aggregation = AGG;
  return s;
}

const optionOf = (el: HTMLElement) => JSON.parse(el.getAttribute("data-option") ?? "{}");

describe("FlowMetricsTab", () => {
  it("lists the metric names and draws the aggregation as a line", async () => {
    const s = server();
    renderMetricsTab(s);
    const chart = await screen.findByTestId("echarts");
    const option = optionOf(chart);
    expect(option.series[0].type).toBe("line");
    expect(option.series[0].data).toHaveLength(AGG.aggregations.length);
    expect(option.xAxis.type).toBe("time");

    await userEvent.click(screen.getByTestId("metric-select"));
    expect(await screen.findByRole("option", { name: "duration" })).toBeTruthy();
    await userEvent.click(screen.getByRole("option", { name: "rows" }));
    await waitFor(() =>
      expect(s.calls.some((c) => c.path.endsWith("/aggregates/company.team/hello/rows") && c.query?.get("aggregation") === "sum")).toBe(true),
    );
  });

  it("sends the default window and the sum aggregation", async () => {
    const s = server();
    renderMetricsTab(s);
    await screen.findByTestId("echarts");
    const q = s.calls.find((c) => c.path.includes("/metrics/aggregates/"))?.query;
    expect(q?.get("aggregation")).toBe("sum");
    const start = Date.parse(q?.get("startDate") ?? "");
    const end = Date.parse(q?.get("endDate") ?? "");
    expect(Number.isNaN(start) || Number.isNaN(end)).toBe(false);
    expect(Math.round((end - start) / 86_400_000)).toBe(30);
  });

  it("keeps the controls when a task's metric names fail, so it can be switched back", async () => {
    const s = server();
    s.taskNamesReply = { status: 500, body: { message: "boom" } };
    renderMetricsTab(s);
    await screen.findByTestId("echarts");
    await userEvent.click(screen.getByTestId("task-select"));
    await userEvent.click(await screen.findByRole("option", { name: "load" }));
    expect(await screen.findByRole("alert")).toBeTruthy();
    await userEvent.click(screen.getByTestId("task-select"));
    await userEvent.click(await screen.findByRole("option", { name: "All tasks" }));
    expect(await screen.findByTestId("echarts")).toBeTruthy();
  });

  it("narrows the metric names to the chosen task", async () => {
    const s = server();
    renderMetricsTab(s);
    await screen.findByTestId("echarts");
    await userEvent.click(screen.getByTestId("task-select"));
    await userEvent.click(await screen.findByRole("option", { name: "load" }));
    await waitFor(() => expect(s.calls.some((c) => c.path.endsWith("/metrics/names/company.team/hello/load"))).toBe(true));
    await userEvent.click(screen.getByTestId("metric-select"));
    const list = await screen.findByRole("listbox");
    expect(within(list).getByRole("option", { name: "loaded" })).toBeTruthy();
    expect(within(list).queryByRole("option", { name: "duration" })).toBeNull();
  });

  it("says so when the flow emitted no metrics", async () => {
    const s = server();
    s.metricNames = [];
    s.metricTasks = [];
    renderMetricsTab(s);
    expect(await screen.findByText("No metrics yet")).toBeTruthy();
    expect(screen.queryByTestId("echarts")).toBeNull();
  });

  it("shows the error with Retry when the aggregation is refused", async () => {
    const s = server();
    s.aggregateReply = { status: 400, body: { message: "bad window" } };
    renderMetricsTab(s);
    expect(await screen.findByRole("alert")).toBeTruthy();
    expect(screen.getByRole("button", { name: /retry/i })).toBeTruthy();
    expect(screen.queryByTestId("echarts")).toBeNull();
  });
});
