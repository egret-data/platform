import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetColumnMeta, SheetTab, SheetViz, VizRunResponse } from "@/api/generated/model";
import { ChartEditor } from "../ChartEditor";
import { chartEditorFields, emptyVizParams } from "../vizTabs";

const h = vi.hoisted(() => ({ run: vi.fn(), open: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/sheets/sheets")>()),
  sheetsRunViz: (...args: unknown[]) => h.run(...args),
  sheetsOpenTab: (...args: unknown[]) => h.open(...args),
}));
// The real panel is Explore's; the stub lists what it was given and patches the config like its controls do.
vi.mock("@/components/chart/StudioPanel", async (orig) => ({
  ...(await orig<typeof import("@/components/chart/StudioPanel")>()),
  StudioPanel: ({ columns, metrics, rows, onConfigChange }: { columns: { column_name: string }[]; metrics: { metric_name: string }[]; rows: unknown[][]; onConfigChange: (p: object) => void }) => (
    <div data-testid="fields" data-rows={JSON.stringify(rows)}>
      <span data-testid="columns">{columns.map(c => c.column_name).join(",")}</span>
      <span data-testid="metrics">{metrics.map(m => m.metric_name).join(",")}</span>
      <button type="button" onClick={() => onConfigChange({ xAxis: "region" })}>stub: dimension</button>
      <button type="button" onClick={() => onConfigChange({ yMetrics: ["sum:revenue"] })}>stub: metric</button>
    </div>
  ),
}));

const fetchSpy = vi.fn();
beforeEach(() => {
  h.run.mockReset();
  h.open.mockReset();
  fetchSpy.mockReset();
  vi.stubGlobal("fetch", fetchSpy);
});
afterEach(() => {
  expect(h.run).not.toHaveBeenCalled();
  expect(h.open).not.toHaveBeenCalled();
  expect(fetchSpy).not.toHaveBeenCalled();
  vi.unstubAllGlobals();
});

const col = (id: string, type: SheetColumnMeta["type"]): SheetColumnMeta => ({ id, title: id, type, key: false, masked: false, calc: false, formula: null, error: null });
const data = { key: "t1", name: "Sales", kind: "data" } as SheetTab;
const other = { key: "t2", name: "Customers", kind: "data" } as SheetTab;
const TABS = [data, other];
const FIELDS = chartEditorFields({ kind: "tab", columns: [col("region", "s"), col("revenue", "n")], sourceTab: data });
const VIZ: SheetViz = { source: { tab: "t1" }, viz_type: "bar", params: emptyVizParams("bar"), filters: [] };

function setup(over: Partial<React.ComponentProps<typeof ChartEditor>> = {}) {
  const onChange = vi.fn();
  render(
    <div style={{ width: 320 }} data-testid="narrow">
      <ChartEditor viz={VIZ} tabs={TABS} fields={FIELDS} canWrite onChange={onChange} {...over} />
    </div>,
  );
  return { onChange, u: userEvent.setup() };
}
const last = (fn: ReturnType<typeof vi.fn>) => fn.mock.calls.at(-1)![0] as SheetViz;
type Params = { version: number; spec: { dimensions: string[]; metrics: string[]; filters: unknown[] } };

describe("ChartEditor alone at 320 px", () => {
  it("changes the chart type", async () => {
    const { u, onChange } = setup();
    await u.click(screen.getByRole("button", { name: /Chart type/ }));
    await u.click(within(await screen.findByRole("listbox", { name: "Chart type" })).getByText("Line"));
    expect(last(onChange).viz_type).toBe("line");
    expect(last(onChange).source).toEqual({ tab: "t1" });
  });

  it("a type with another config shape starts empty", async () => {
    const withFields = { ...VIZ, params: { version: 2, spec: { dimensions: ["region"], metrics: ["sum:revenue"] }, settings: {} } as unknown as SheetViz["params"] };
    const { u, onChange } = setup({ viz: withFields });
    await u.click(screen.getByRole("button", { name: /Chart type/ }));
    await u.click(within(await screen.findByRole("listbox", { name: "Chart type" })).getByText("Pie"));
    expect(last(onChange)).toEqual(expect.objectContaining({ viz_type: "pie", params: emptyVizParams("pie") }));
  });

  it("changes the source, keeping the type and clearing the fields", async () => {
    const { u, onChange } = setup();
    await u.click(screen.getByRole("combobox", { name: "Chart source" }));
    await u.click(await screen.findByRole("option", { name: "Customers" }));
    expect(last(onChange)).toEqual({ source: { tab: "t2" }, viz_type: "bar", params: emptyVizParams("bar"), filters: [] });
  });

  it("picks a dimension, then a metric, as v2 params with no spec filters", async () => {
    const { u, onChange } = setup();
    expect(screen.getByTestId("columns")).toHaveTextContent("region,revenue");
    await u.click(screen.getByRole("button", { name: "stub: dimension" }));
    expect((last(onChange).params as unknown as Params).spec.dimensions).toEqual(["region"]);
    await u.click(screen.getByRole("button", { name: "stub: metric" }));
    const p = last(onChange).params as unknown as Params;
    expect(p.version).toBe(2);
    expect(p.spec.metrics).toEqual(["sum:revenue"]);
    expect(p.spec.filters).toEqual([]);
  });

  it("hands the panel the answer's rows with blanks labelled", () => {
    const answer: VizRunResponse = {
      columns: [{ name: "region", type: "varchar" }, { name: "sum:revenue", type: "double" }],
      rows: [[null, 1]] as unknown as VizRunResponse["rows"],
      truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-23T00:00:00Z",
    };
    const withFields = { ...VIZ, params: { version: 2, spec: { dimensions: ["region"], metrics: ["sum:revenue"] }, settings: {} } as unknown as SheetViz["params"] };
    setup({ viz: withFields, answer });
    expect(JSON.parse(screen.getByTestId("fields").dataset.rows!)).toEqual([["(blank)", 1]]);
  });

  it("waits for the fields instead of offering an empty list", () => {
    setup({ fields: null });
    expect(screen.queryByTestId("fields")).toBeNull();
    expect(screen.getByRole("button", { name: /Chart type/ })).toBeInTheDocument();
  });

  it("an unsupported type keeps the chip and offers no fields", () => {
    setup({ viz: { ...VIZ, viz_type: "pivot_table" } });
    expect(screen.queryByTestId("fields")).toBeNull();
    expect(screen.getByRole("button", { name: /Chart type/ })).toBeInTheDocument();
  });

  it("draws nothing for a reader", () => {
    const { onChange } = setup({ canWrite: false });
    expect(screen.getByTestId("narrow")).toBeEmptyDOMElement();
    expect(onChange).not.toHaveBeenCalled();
  });
});
