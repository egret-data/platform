import { describe, it, expect } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";
import { vi } from "vitest";
import { PivotTable } from "../PivotTable";
import type { PivotInput } from "../engine";

const input: PivotInput = {
  columns: ["region", "seg", "revenue", "__grp_0", "__grp_1"],
  rows: [
    ["EU", "SMB", 10, 0, 0], ["EU", "ENT", 20, 0, 0], ["EU", null, 30, 0, 1],
    ["US", "SMB", 5, 0, 0], ["US", null, 5, 0, 1],
    [null, "SMB", 15, 1, 0], [null, "ENT", 20, 1, 0], [null, null, 35, 1, 1],
  ],
  rowDims: ["region"], colDims: ["seg"], metrics: ["revenue"],
  showRowTotals: true, showColTotals: true, condense: true, collapsed: new Set(),
};

describe("PivotTable", () => {
  it("renders column headers, a leaf value, and the grand total", () => {
    render(<PivotTable input={input} />);
    expect(screen.getByText("SMB")).toBeInTheDocument();
    expect(screen.getByText("ENT")).toBeInTheDocument();
    expect(screen.getByText("Grand totals")).toBeInTheDocument();
    expect(screen.getByText("35")).toBeInTheDocument();
  });
  it("applies a column format to value cells", () => {
    render(<PivotTable input={input} metricTypes={{ revenue: "double" }} columnSettings={{ revenue: { prefix: "$" } }} />);
    expect(screen.getByText("$35")).toBeInTheDocument();
  });
});

const grouped = {
  columns: ["region", "seg", "revenue", "__grp_0", "__grp_1"],
  rows: [
    ["EU", "SMB", 10, 0, 0], ["EU", "ENT", 20, 0, 0], ["EU", null, 30, 0, 1],
    ["US", "SMB", 5, 0, 0], ["US", "ENT", 7, 0, 0], ["US", null, 12, 0, 1],
    [null, null, 42, 1, 1],
  ],
  rowDims: ["region", "seg"], colDims: [], metrics: ["revenue"],
  showRowTotals: false, showColTotals: true, condense: true, collapsed: new Set<string>(),
};

describe("PivotTable interactions", () => {
  it("renders a collapse toggle on a collapsible group and fires onToggleCollapse", () => {
    const onToggleCollapse = vi.fn();
    render(<PivotTable input={grouped} onToggleCollapse={onToggleCollapse} />);
    const btns = screen.getAllByRole("button", { name: "Collapse group" });
    fireEvent.click(btns[0]);
    expect(onToggleCollapse).toHaveBeenCalledWith('["EU"]');
  });

  it("fires onCycleSort when a row-dimension header is clicked", () => {
    const onCycleSort = vi.fn();
    render(<PivotTable input={grouped} onCycleSort={onCycleSort} />);
    fireEvent.click(screen.getByText("region"));
    expect(onCycleSort).toHaveBeenCalledWith("region");
  });
});

describe("PivotTable — column_title header rename", () => {
  it("shows column_title as the metric header instead of the raw name", () => {
    // metric sub-header only renders with >1 metric or no column dims; `grouped` has colDims: []
    // so its single-metric sub-header row is present and shows the raw metric name "revenue".
    render(<PivotTable input={grouped} columnSettings={{ revenue: { column_title: "Revenue" } }} />);
    expect(screen.getByText("Revenue")).toBeInTheDocument();
    expect(screen.queryByText("revenue")).not.toBeInTheDocument();
  });

  it("shows column_title as a row-dimension header instead of the raw name", () => {
    render(<PivotTable input={grouped} columnSettings={{ region: { column_title: "Region" } }} />);
    expect(screen.getByText("Region")).toBeInTheDocument();
    expect(screen.queryByText("region")).not.toBeInTheDocument();
  });

  it("still sorts by the raw row-dimension name when its header is renamed", () => {
    const onCycleSort = vi.fn();
    render(
      <PivotTable
        input={grouped}
        columnSettings={{ region: { column_title: "Region" } }}
        onCycleSort={onCycleSort}
      />,
    );
    fireEvent.click(screen.getByText("Region"));
    expect(onCycleSort).toHaveBeenCalledWith("region");
  });

  it("keeps the row-dimension and metric column_title lookups independent", () => {
    // Both a metric entry and a same-key-space dimension entry are set; each header must read
    // only its own key — a shared/merged lookup would leak one title into the other's header.
    render(
      <PivotTable
        input={grouped}
        columnSettings={{ revenue: { column_title: "Metric Title" }, region: { column_title: "Dim Title" } }}
      />,
    );
    expect(screen.getByText("Dim Title")).toBeInTheDocument();
    expect(screen.getByText("Metric Title")).toBeInTheDocument();
    expect(screen.queryByText("region")).not.toBeInTheDocument();
    expect(screen.queryByText("revenue")).not.toBeInTheDocument();
  });

  it("falls back to the raw name for unset columns", () => {
    render(<PivotTable input={grouped} columnSettings={{}} />);
    expect(screen.getByText("region")).toBeInTheDocument();
  });
});

describe("PivotTable — dimension labels are formatted", () => {
  // A month bucket arrives as the raw `2026-01-01`. Metabase's sample pivot reads "Q2 2025";
  // egret rendered the raw value because only measures were formattable, and the dimension label
  // never went through `formatValue` at all.
  const dated: PivotInput = {
    columns: ["region", "d", "revenue", "__grp_0", "__grp_1"],
    rows: [
      ["EU", "2026-01-01", 10, 0, 0],
      ["EU", null, 10, 0, 1],
      [null, null, 10, 1, 1],
    ],
    rowDims: ["region"], colDims: ["d"], metrics: ["revenue"],
    showRowTotals: false, showColTotals: true, condense: false, collapsed: new Set(),
  };

  it("formats a column-dimension header with its date format", () => {
    render(<PivotTable input={dated}
      columnTypes={{ d: "date" }}
      columnSettings={{ d: { date_style: "MMMM YYYY" } }} />);
    expect(screen.getByText("January 2026")).toBeInTheDocument();
    expect(screen.queryByText("2026-01-01")).not.toBeInTheDocument();
  });

  it("formats a row-dimension header too", () => {
    const rowDated: PivotInput = { ...dated, rowDims: ["d"], colDims: [], 
      columns: ["d", "revenue", "__grp_0"],
      rows: [["2026-01-01", 10, 0], [null, 10, 1]] };
    render(<PivotTable input={rowDated}
      columnTypes={{ d: "date" }}
      columnSettings={{ d: { date_style: "MMMM YYYY" } }} />);
    expect(screen.getByText("January 2026")).toBeInTheDocument();
  });

  it("leaves the label alone when the column has no format set", () => {
    render(<PivotTable input={dated} columnTypes={{ d: "date" }} />);
    expect(screen.getByText("2026-01-01")).toBeInTheDocument();
  });

  it("does not touch subtotal captions, which are prose not values", () => {
    render(<PivotTable input={dated} columnTypes={{ d: "date" }}
      columnSettings={{ d: { date_style: "MMMM YYYY" } }} />);
    expect(screen.getByText("Grand totals")).toBeInTheDocument();
  });
});

describe("PivotTable — a result with no rollup markers says so", () => {
  // The shape a chart persisted with `rollup_groups: []` returns. Rendering it silently produced
  // a header with one blank leaf and a single "Grand totals" row holding the LAST row's value —
  // a plausible-looking table that is simply wrong.
  const unmarked: PivotInput = {
    columns: ["order_month", "category", "revenue"],
    rows: [
      ["2026-01-01", "Doohickey", 1939.99],
      ["2026-01-01", "Widget", 2997.83],
      ["2026-02-01", "Doohickey", 1200.5],
    ],
    rowDims: ["order_month"], colDims: ["category"], metrics: ["revenue"],
    showRowTotals: true, showColTotals: true, condense: true, collapsed: new Set(),
  };

  it("renders the message instead of a table", () => {
    const { container } = render(<PivotTable input={unmarked} />);
    expect(screen.getByText(/grouping columns/i)).toBeInTheDocument();
    expect(container.querySelector("table")).toBeNull();
  });

  it("does not invent a grand total out of the last row", () => {
    render(<PivotTable input={unmarked} />);
    expect(screen.queryByText("Grand totals")).not.toBeInTheDocument();
    expect(screen.queryByText("1200.5")).not.toBeInTheDocument();
  });

  it("leaves a well-formed result rendering exactly as before", () => {
    const { container } = render(<PivotTable input={input} />);
    expect(screen.queryByText(/grouping columns/i)).not.toBeInTheDocument();
    expect(container.querySelector("table")).not.toBeNull();
    expect(screen.getByText("Grand totals")).toBeInTheDocument();
    expect(screen.getByText("35")).toBeInTheDocument();
  });
});

describe("PivotTable show values as", () => {
  const zeroEnt: PivotInput = {
    ...input,
    rows: [
      ["EU", "SMB", 10, 0, 0], ["EU", "ENT", 0, 0, 0], ["EU", null, 10, 0, 1],
      ["US", "SMB", 30, 0, 0], ["US", null, 30, 0, 1],
      [null, "SMB", 40, 1, 0], [null, "ENT", 0, 1, 0], [null, null, 40, 1, 1],
    ],
  };
  const cells = () => screen.getAllByRole("row").map((r) =>
    Array.from(r.querySelectorAll("td")).map((td) => td.textContent));

  it("formats a percent with one decimal and shows — for a zero denominator", () => {
    render(<PivotTable input={{ ...zeroEnt, showValuesAs: { revenue: "pct_col" } }}
      metricTypes={{ revenue: "double" }} columnSettings={{ revenue: { prefix: "$" } }} />);
    const body = cells().filter((r) => r.length > 0);
    // columns sort ascending: ENT, SMB, Total
    expect(body).toEqual([
      ["—", "25.0%", "25.0%"],
      ["", "75.0%", "75.0%"],
      ["—", "100.0%", "100.0%"],
    ]);
  });

  it("keeps the column's own format on raw values (regression)", () => {
    render(<PivotTable input={zeroEnt} metricTypes={{ revenue: "double" }} columnSettings={{ revenue: { prefix: "$" } }} />);
    expect(cells().filter((r) => r.length > 0)[0]).toEqual(["$0", "$10", "$10"]);
  });
});

// QA S3 on F2: a rule is written against the numbers the column holds (`> 1000`), so it must be tested on the raw
// value even while the cell shows a percent; testing the fraction (0.25) never matched.
describe("PivotTable conditional formatting with show values as", () => {
  const big: PivotInput = {
    ...input,
    rows: [
      ["EU", "SMB", 2000, 0, 0], ["EU", "ENT", 500, 0, 0], ["EU", null, 2500, 0, 1],
      ["US", "SMB", 400, 0, 0], ["US", null, 400, 0, 1],
      [null, "SMB", 2400, 1, 0], [null, "ENT", 500, 1, 0], [null, null, 2900, 1, 1],
    ],
  };
  const rule = { columns: ["revenue"], type: "single" as const, operator: ">" as const, value: "1000", color: "#ef4444" };
  const cell = (text: string) => screen.getAllByText(text).find((el) => el.tagName === "TD")!;

  it("tests the rule on the raw value and keeps showing the percent", () => {
    render(<PivotTable input={{ ...big, showValuesAs: { revenue: "pct_total" } }} metricTypes={{ revenue: "double" }}
      conditionalFormatting={[rule]} />);
    // EU/SMB = 2000 of 2900 → 69.0%, coloured; EU/ENT = 500 → 17.2%, not coloured.
    expect(cell("69.0%").style.backgroundColor).not.toBe("");
    expect(cell("17.2%").style.backgroundColor).toBe("");
    expect(screen.queryByText("2,000")).toBeNull();
  });

  it("colours the same cells as with raw values shown", () => {
    const { unmount } = render(<PivotTable input={big} metricTypes={{ revenue: "double" }} conditionalFormatting={[rule]} />);
    const raw = Array.from(document.querySelectorAll("td")).map((td) => td.style.backgroundColor !== "");
    unmount();
    render(<PivotTable input={{ ...big, showValuesAs: { revenue: "pct_row" } }} metricTypes={{ revenue: "double" }} conditionalFormatting={[rule]} />);
    const pct = Array.from(document.querySelectorAll("td")).map((td) => td.style.backgroundColor !== "");
    expect(pct).toEqual(raw);
    expect(pct.some(Boolean)).toBe(true);
  });
  it("spreads a colour range over the raw values, so each cell keeps its raw colour", () => {
    const range = { columns: ["revenue"], type: "range" as const, colors: ["#ffffff", "#ef4444"], min_type: "all" as const, max_type: "all" as const };
    const colours = () => Array.from(document.querySelectorAll("td")).map((td) => td.style.backgroundColor);
    const { unmount } = render(<PivotTable input={big} metricTypes={{ revenue: "double" }} conditionalFormatting={[range]} />);
    const raw = colours();
    unmount();
    render(<PivotTable input={{ ...big, showValuesAs: { revenue: "pct_row" } }} metricTypes={{ revenue: "double" }} conditionalFormatting={[range]} />);
    expect(colours()).toEqual(raw);
    expect(new Set(raw.filter((c) => c !== "")).size).toBeGreaterThan(1);
  });
});

describe("PivotTable drill-through by keyboard", () => {
  it("makes a value cell focusable and opens it on Enter, as double-click does", async () => {
    const onCellOpen = vi.fn();
    render(<PivotTable input={grouped} onCellOpen={onCellOpen} />);
    const cell = screen.getByText("10");
    cell.focus();
    expect(cell).toHaveFocus();
    fireEvent.keyDown(cell, { key: "Enter" });
    expect(onCellOpen).toHaveBeenCalledTimes(1);
  });
  it("leaves cells out of the tab order when there is no drill", () => {
    render(<PivotTable input={grouped} />);
    expect(document.querySelectorAll("td[tabindex]")).toHaveLength(0);
  });
});

describe("PivotTable names a grouped date by its period", () => {
  const byMonth: PivotInput = {
    columns: ["order_date", "revenue", "__grp_0"],
    rows: [["2026-01-01", 10, 0], ["2026-02-01", 20, 0], [null, 30, 1]],
    rowDims: ["order_date"], colDims: [], metrics: ["revenue"],
    showRowTotals: false, showColTotals: true, condense: false, collapsed: new Set<string>(),
  };
  it("reads a month bucket as the month, not as its first day", () => {
    render(<PivotTable input={byMonth} temporalUnits={{ order_date: "month" }} columnTypes={{ order_date: "date" }}
      columnSettings={{ order_date: { column_title: "Order date" } }} />);
    expect(screen.getByText("January 2026")).toBeInTheDocument();
    expect(screen.getByText("February 2026")).toBeInTheDocument();
    expect(screen.queryByText(/January 1, 2026/)).toBeNull();
  });
  it("lets a date format the column sets outrank the period name", () => {
    render(<PivotTable input={byMonth} temporalUnits={{ order_date: "month" }} columnTypes={{ order_date: "date" }}
      columnSettings={{ order_date: { column_title: "Order date", date_style: "YYYY/MM/DD" } as never }} />);
    expect(screen.queryByText("January 2026")).toBeNull();
  });
});
