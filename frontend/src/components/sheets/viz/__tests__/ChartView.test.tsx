import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetViz, VizRunResponse } from "@/api/generated/model";
import { CANCEL_AFTER_MS, CHART_VIEW_TEXT, ChartView, type ChartViewStatus } from "../ChartView";
import { WAITING_FOR_SAVE_TEXT } from "../useSheetViz";
import { emptyVizParams } from "../vizTabs";

const h = vi.hoisted(() => ({ run: vi.fn(), draws: 0 }));
vi.mock("@/api/generated/sheets/sheets", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/sheets/sheets")>()),
  sheetsRunViz: (...args: unknown[]) => h.run(...args),
}));
vi.mock("@/components/chart/ChartRenderer", () => ({
  ChartRenderer: ({ rows, params }: { rows: unknown[][]; params: { settings?: { column_settings?: unknown } } }) => {
    h.draws += 1;
    return <div data-testid="chart" data-rows={JSON.stringify(rows)} data-titles={JSON.stringify(params.settings?.column_settings ?? null)} />;
  },
}));

const fetchSpy = vi.fn();
beforeEach(() => {
  h.run.mockReset();
  h.draws = 0;
  fetchSpy.mockReset();
  vi.stubGlobal("fetch", fetchSpy);
});
afterEach(() => {
  expect(h.run).not.toHaveBeenCalled();
  expect(fetchSpy).not.toHaveBeenCalled();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const VIZ: SheetViz = {
  source: { tab: "t1" }, viz_type: "bar", filters: [],
  params: { ...emptyVizParams("bar"), spec: { dimensions: ["region"], metrics: ["sum:revenue"] } } as unknown as SheetViz["params"],
};
const ANSWER: VizRunResponse = {
  columns: [{ name: "region", type: "varchar" }, { name: "sum:revenue", type: "double" }],
  rows: [["EMEA", 10], [null, 7]] as unknown as VizRunResponse["rows"],
  truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-23T00:00:00Z",
};
const EMPTY: VizRunResponse = { ...ANSWER, rows: [] };
const SIZES = [[120, 80], [480, 300], [4000, 4000]] as const;

function view(over: { status?: ChartViewStatus; running?: boolean; answer?: VizRunResponse; size?: readonly [number, number] } = {}) {
  const onRetry = vi.fn();
  const onCancel = vi.fn();
  const [width, height] = over.size ?? [480, 300];
  const ui = (w: number, hh: number) => (
    <ChartView viz={VIZ} answer={over.answer} status={over.status ?? { kind: "ok" }} running={over.running ?? false}
      metrics={[]} width={w} height={hh} onRetry={onRetry} onCancel={onCancel} />
  );
  const r = render(ui(width, height));
  return { onRetry, onCancel, resize: (w: number, hh: number) => r.rerender(ui(w, hh)) };
}

describe.each(SIZES)("a chart object at %i × %i", (w, hgt) => {
  const size = [w, hgt] as const;

  it("takes exactly its box", () => {
    view({ answer: ANSWER, size });
    const box = screen.getByTestId("chart-view");
    expect(box.style.width).toBe(`${w}px`);
    expect(box.style.height).toBe(`${hgt}px`);
  });

  it("draws the answer, with blanks labelled", () => {
    view({ answer: ANSWER, size });
    expect(JSON.parse(screen.getByTestId("chart").dataset.rows!)).toEqual([["EMEA", 10], ["(blank)", 7]]);
  });

  it("says Calculating… and offers Cancel only after a second", async () => {
    vi.useFakeTimers();
    const { onCancel } = view({ running: true, size });
    expect(screen.getByText(CHART_VIEW_TEXT.loading)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
    act(() => { vi.advanceTimersByTime(CANCEL_AFTER_MS - 1); });
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
    act(() => { vi.advanceTimersByTime(1); });
    screen.getByRole("button", { name: "Cancel" }).click();
    expect(onCancel).toHaveBeenCalledOnce();
  });

  it("says no access and drops the cached rows", () => {
    view({ status: { kind: "no_access" }, answer: ANSWER, size });
    expect(screen.getByText(CHART_VIEW_TEXT.noAccess)).toBeInTheDocument();
    expect(screen.queryByTestId("chart")).toBeNull();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("says the source was deleted", () => {
    view({ status: { kind: "source_deleted" }, size });
    expect(screen.getByText(CHART_VIEW_TEXT.sourceDeleted)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("says there is no data for an empty answer", () => {
    view({ answer: EMPTY, size });
    expect(screen.getByText(CHART_VIEW_TEXT.noRows)).toBeInTheDocument();
    expect(screen.queryByTestId("chart")).toBeNull();
  });

  it("says it is busy, with Retry", async () => {
    const { onRetry } = view({ status: { kind: "busy" }, size });
    expect(screen.getByText(CHART_VIEW_TEXT.busy)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(onRetry).toHaveBeenCalledOnce();
  });

  it("shows the server's sentence, with Retry", async () => {
    const { onRetry } = view({ status: { kind: "error", message: "The engine timed out." }, answer: ANSWER, size });
    // The chart object tells a screen reader, and only of the chart the person is on.
    expect(screen.getByText("The engine timed out.")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByText(CHART_VIEW_TEXT.noAccess)).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(onRetry).toHaveBeenCalledOnce();
  });

  it("waits for the workbook to save", () => {
    view({ status: { kind: "waiting" }, size });
    expect(screen.getByText(WAITING_FOR_SAVE_TEXT)).toBeInTheDocument();
  });
});

describe("resizing a chart object", () => {
  it("redraws without a new run", () => {
    const { onRetry, resize } = view({ answer: ANSWER, size: [480, 300] });
    const before = h.draws;
    resize(1200, 800);
    expect(h.draws).toBeGreaterThan(before);
    expect(screen.getByTestId("chart-view").style.width).toBe("1200px");
    resize(120, 80);
    expect(screen.getByTestId("chart")).toBeInTheDocument();
    expect(onRetry).not.toHaveBeenCalled();
  });

  it("keeps the last answer, dimmed, while the next run is on its way", () => {
    view({ answer: ANSWER, running: true });
    expect(screen.getByTestId("chart")).toBeInTheDocument();
    expect(screen.queryByText(CHART_VIEW_TEXT.loading)).toBeNull();
    expect(screen.getByTestId("chart-view")).toHaveAttribute("data-running", "true");
  });
});

describe("a chart tab (no size)", () => {
  it("keeps Explore's preview states", () => {
    const { rerender } = render(<ChartView viz={VIZ} status={{ kind: "ok" }} running metrics={[]} onRetry={() => undefined} />);
    expect(screen.getByRole("status", { name: "Loading chart" })).toBeInTheDocument();
    expect(screen.queryByTestId("chart-view")).toBeNull();
    rerender(<ChartView viz={VIZ} status={{ kind: "error", message: "Boom." }} running={false} metrics={[]} onRetry={() => undefined} />);
    expect(screen.getByText("Boom.")).toBeInTheDocument();
    rerender(<ChartView viz={VIZ} status={{ kind: "ok" }} running={false} metrics={[]} onRetry={() => undefined} emptyHint="Pick fields." />);
    expect(screen.getByText("No chart yet")).toBeInTheDocument();
    expect(screen.getByText("Pick fields.")).toBeInTheDocument();
  });

  it("titles metrics from the editor's labels", () => {
    render(<ChartView viz={VIZ} answer={ANSWER} status={{ kind: "ok" }} running={false}
      metrics={[{ metric_name: "sum:revenue", verbose_name: "Total revenue" } as never]} onRetry={() => undefined} />);
    expect(screen.getByTestId("chart").dataset.titles).toContain("Total revenue");
  });
});
