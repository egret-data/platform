import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createElement } from "react";
import { pivotDescriptor, type PivotConfig } from "../pivot";
import { EMPTY_SPEC } from "@/api/charts";
import type { VizControlProps } from "../types";

const SHARED = { filters: [], rowLimit: 1000, temporalUnits: { order_date: "month" }, orderby: [] };
const d = pivotDescriptor();

describe("pivotDescriptor", () => {
  it("names the missing fields of an empty config", () => {
    expect(d.requiredFields({ rows: [], cols: [], metrics: [] })).toEqual(["a row dimension", "a value"]);
  });

  it("builds a spec with rows then cols as dimensions and each group as a rollup", () => {
    const spec = d.buildSpec({ rows: ["region"], cols: ["category"], metrics: ["total_revenue"] }, SHARED);
    expect(spec.dimensions).toEqual(["region", "category"]);
    expect(spec.metrics).toEqual(["total_revenue"]);
    expect(spec.rollup_groups).toEqual([["region"], ["category"]]);
  });

  it("omits an empty group from the rollups", () => {
    const spec = d.buildSpec({ rows: ["region"], cols: [], metrics: ["m"] }, SHARED);
    expect(spec.rollup_groups).toEqual([["region"]]);
  });

  it("keeps interactive state out of the spec so collapsing never re-queries", () => {
    const a = d.buildSpec({ rows: ["region"], cols: [], metrics: ["m"] }, SHARED);
    const b = d.buildSpec({ rows: ["region"], cols: [], metrics: ["m"], collapsedRows: ["region:North"], sort: { region: "desc" } }, SHARED);
    expect(b).toEqual(a);
  });

  it("defaults the three totals toggles to on", () => {
    expect(d.defaultConfig.showRowTotals).toBe(true);
    expect(d.defaultConfig.showColTotals).toBe(true);
    expect(d.defaultConfig.condense).toBe(true);
  });

  it("reads a v1 params object from its loose top-level keys", () => {
    const cfg = d.fromParams({
      spec: EMPTY_SPEC, rows: ["region"], cols: [], metrics: ["m"],
      showRowTotals: false, collapsedRows: ["region:North"], pivotSort: { region: "desc" },
    });
    expect(cfg.rows).toEqual(["region"]);
    expect(cfg.showRowTotals).toBe(false);
    expect(cfg.collapsedRows).toEqual(["region:North"]);
    expect(cfg.sort).toEqual({ region: "desc" });
  });

  it("round-trips config → settings → config", () => {
    const cfg = {
      rows: ["region"], cols: ["category"], metrics: ["m"],
      showRowTotals: false, showColTotals: true, condense: true,
      collapsedRows: ["x"], sort: { region: "asc" as const },
    };
    expect(d.fromParams({ version: 2, spec: EMPTY_SPEC, settings: d.toSettings(cfg) })).toEqual(cfg);
  });

  it("writes only namespaced keys", () => {
    const s = d.toSettings({ rows: ["region"], cols: [], metrics: ["m"] });
    expect(Object.keys(s).every((k) => k.startsWith("pivot."))).toBe(true);
  });
});

/**
 * THE TOTALS SWITCHES SAY WHAT THEY DO — "Show row totals", not "Row totals".
 *
 * Metabase's `pivot.show_row_totals` / `pivot.show_column_totals` are titled `Show row totals` and
 * `Show column totals` (`PivotTable/settings.ts`); egret dropped the verb. Behaviour matched on both
 * sides; this is the wording. It is not only parity: the third switch in the same group already
 * reads "Condense duplicate totals" — a verb — so two of the three named an OBJECT and one named an
 * ACTION, and next to a toggle a bare noun reads as a heading rather than as the thing the toggle
 * turns on.
 *
 * Asserted through the rendered control by the switch's ACCESSIBLE NAME, which is the string a
 * reader (and a screen reader) actually gets, and which `TotalsControl` derives from the same
 * `label` it prints — so a rename that reached only one of the two would fail here.
 */
describe("the pivot's totals switches, as the panel spells them", () => {
  const totals = d.controls.find((c) => c.id === "totals")!;
  const renderTotals = (config: Record<string, unknown> = {}) =>
    render(createElement(totals.render, {
      config: { rows: ["region"], cols: [], metrics: ["m"], ...config },
      onChange: () => {},
      columns: [], metrics: [], resultColumns: [], rows: [],
      temporalUnits: {}, unitRow: () => null,
    } as unknown as VizControlProps<PivotConfig>));

  it("names both totals switches after the action, the way the third one already did", () => {
    renderTotals();
    expect(screen.getByLabelText("Show row totals")).toBeInTheDocument();
    expect(screen.getByLabelText("Show column totals")).toBeInTheDocument();
    expect(screen.getByLabelText("Condense duplicate totals")).toBeInTheDocument();
  });

  it("leaves nothing behind under the old names", () => {
    renderTotals();
    expect(screen.queryByLabelText("Row totals")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Column totals")).not.toBeInTheDocument();
  });

  // The switches still drive the same stored keys — the rename is a label, not a key.
  it("still reads the stored flags it always did", () => {
    renderTotals({ showRowTotals: false, showColTotals: false });
    expect(screen.getByLabelText("Show row totals")).toHaveAttribute("data-state", "unchecked");
    expect(screen.getByLabelText("Show column totals")).toHaveAttribute("data-state", "unchecked");
  });
});

describe("show values as (R5 S3 F2)", () => {
  it("persists the mode map as pivot.showValuesAs and reads it back", () => {
    const cfg: PivotConfig = { rows: ["region"], cols: ["seg"], metrics: ["sum:revenue"], showValuesAs: { "sum:revenue": "pct_total" } };
    const s = d.toSettings(cfg);
    expect(s["pivot.showValuesAs"]).toEqual({ "sum:revenue": "pct_total" });
    expect(d.fromParams({ version: 2, spec: EMPTY_SPEC, settings: s })).toEqual(cfg);
  });

  it("leaves a v1 params object without a mode, so it renders raw values as before", () => {
    const cfg = d.fromParams({ spec: EMPTY_SPEC, rows: ["region"], cols: [], metrics: ["m"] });
    expect(cfg.showValuesAs).toBeUndefined();
  });

  it("keeps the mode out of the spec so switching it never re-queries", () => {
    const a = d.buildSpec({ rows: ["region"], cols: ["seg"], metrics: ["m"] }, SHARED);
    const b = d.buildSpec({ rows: ["region"], cols: ["seg"], metrics: ["m"], showValuesAs: { m: "pct_row" } }, SHARED);
    expect(b).toEqual(a);
  });

  const control = () => d.controls.find((c) => c.id === "showValuesAs")!;
  const renderControl = (config: Partial<PivotConfig>, onChange = vi.fn()) => {
    render(createElement(control().render, {
      config: { rows: ["region"], cols: [], metrics: [], ...config },
      onChange,
      columns: [], metrics: [{ metric_name: "sum:revenue", verbose_name: "Revenue" }, { metric_name: "count:*" }],
      resultColumns: [], rows: [], temporalUnits: {}, unitRow: () => null,
    } as unknown as VizControlProps<PivotConfig>));
    return onChange;
  };

  it("offers one picker per value field, named after it, defaulting to Value", () => {
    renderControl({ metrics: ["sum:revenue", "count:*"] });
    expect(screen.getByRole("combobox", { name: "Show Revenue as" })).toHaveTextContent("Value");
    expect(screen.getByRole("combobox", { name: "Show count:* as" })).toHaveTextContent("Value");
  });

  it("renders nothing until there is a value field", () => {
    renderControl({ metrics: [] });
    expect(screen.queryByText("Show values as")).not.toBeInTheDocument();
  });

  it("offers the four modes and writes the picked one for that field only", async () => {
    const onChange = renderControl({ metrics: ["sum:revenue", "count:*"], showValuesAs: { "count:*": "pct_col" } });
    expect(screen.getByRole("combobox", { name: "Show count:* as" })).toHaveTextContent("% of column total");
    await userEvent.click(screen.getByRole("combobox", { name: "Show Revenue as" }));
    expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual(
      ["Value", "% of grand total", "% of row total", "% of column total"],
    );
    await userEvent.click(screen.getByRole("option", { name: "% of row total" }));
    expect(onChange).toHaveBeenLastCalledWith({ showValuesAs: { "count:*": "pct_col", "sum:revenue": "pct_row" } });
  });

  // QA S4 on F2: a share of an average, minimum or maximum adds up to nothing, so those fields offer Value only.
  const renderWith = (metrics: object[], config: Partial<PivotConfig>) => {
    render(createElement(control().render, {
      config: { rows: ["region"], cols: [], metrics: [], ...config },
      onChange: vi.fn(), columns: [], metrics, resultColumns: [], rows: [], temporalUnits: {}, unitRow: () => null,
    } as unknown as VizControlProps<PivotConfig>));
  };

  it.each([
    ["avg:price", ""], ["min:price", ""], ["max:price", ""], ["avg_price", "AVG(price)"], ["top", " max (price) "],
  ])("offers only Value for %s, saying why", async (name, expression) => {
    renderWith([{ metric_name: name, expression }], { metrics: [name] });
    await userEvent.click(screen.getByRole("combobox", { name: `Show ${name} as` }));
    expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual(["Value"]);
    expect(screen.getByText("Percents are not offered for an average, minimum or maximum.")).toBeInTheDocument();
  });

  it("still offers percents for sum, count and count distinct", async () => {
    renderWith([{ metric_name: "count_distinct:user", expression: "" }, { metric_name: "rev", expression: "SUM(amount)" }], { metrics: ["count_distinct:user", "rev"] });
    await userEvent.click(screen.getByRole("combobox", { name: "Show count_distinct:user as" }));
    expect(screen.getAllByRole("option")).toHaveLength(4);
    expect(screen.queryByText(/Percents are not offered/)).toBeNull();
  });

  it("marks a percent already saved on an average instead of hiding it", () => {
    renderWith([{ metric_name: "avg:price", expression: "" }], { metrics: ["avg:price"], showValuesAs: { "avg:price": "pct_total" } });
    expect(screen.getByRole("combobox", { name: "Show avg:price as" })).toHaveTextContent("% of grand total (not meaningful here)");
  });

  it("drops the key when a field goes back to Value", async () => {
    const onChange = renderControl({ metrics: ["sum:revenue"], showValuesAs: { "sum:revenue": "pct_total" } });
    await userEvent.click(screen.getByRole("combobox", { name: "Show Revenue as" }));
    await userEvent.click(screen.getByRole("option", { name: "Value" }));
    expect(onChange).toHaveBeenLastCalledWith({ showValuesAs: {} });
  });
});
