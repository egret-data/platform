import { describe, it, expect } from "vitest";
import { indexResult, buildPivot, pivotProblem, type PivotInput } from "../engine";

// 1 row dim (region) × 1 col dim (seg) × 1 metric (revenue), ROLLUP×ROLLUP result.
// columns order: region, seg, revenue, __grp_0 (region marker), __grp_1 (seg marker)
const input: PivotInput = {
  columns: ["region", "seg", "revenue", "__grp_0", "__grp_1"],
  rows: [
    ["EU", "SMB", 10, 0, 0],   // leaf
    ["EU", "ENT", 20, 0, 0],   // leaf
    ["EU", null, 30, 0, 1],    // EU row-subtotal (seg rolled)
    ["US", "SMB", 5, 0, 0],    // leaf
    ["US", null, 5, 0, 1],     // US row-subtotal
    [null, "SMB", 15, 1, 0],   // SMB col-subtotal (region rolled)
    [null, "ENT", 20, 1, 0],   // ENT col-subtotal
    [null, null, 35, 1, 1],    // grand total
  ],
  rowDims: ["region"],
  colDims: ["seg"],
  metrics: ["revenue"],
  showRowTotals: true,
  showColTotals: true,
  condense: true,
  collapsed: new Set<string>(),
};

describe("indexResult", () => {
  const ix = indexResult(input);

  it("enumerates ordered row and col leaf paths", () => {
    expect(ix.rowLeafPaths).toEqual([["EU"], ["US"]]);
    expect(ix.colLeafPaths).toEqual([["SMB"], ["ENT"]]);
  });
  it("answers leaf cells", () => {
    expect(ix.cell(["EU"], ["SMB"], "revenue")).toBe(10);
    expect(ix.cell(["US"], ["SMB"], "revenue")).toBe(5);
  });
  it("answers row subtotals (col path empty)", () => {
    expect(ix.cell(["EU"], [], "revenue")).toBe(30);
    expect(ix.cell(["US"], [], "revenue")).toBe(5);
  });
  it("answers col subtotals (row path empty)", () => {
    expect(ix.cell([], ["SMB"], "revenue")).toBe(15);
  });
  it("answers the grand total (both empty)", () => {
    expect(ix.cell([], [], "revenue")).toBe(35);
  });
  it("returns null for a missing cell", () => {
    expect(ix.cell(["EU"], ["NOPE"], "revenue")).toBeNull();
  });
});

describe("indexResult edge cases", () => {
  it("handles colDims empty (table-as-pivot)", () => {
    const ix = indexResult({
      columns: ["region", "revenue", "__grp_0"],
      rows: [["EU", 10, 0], ["US", 5, 0], [null, 15, 1]],
      rowDims: ["region"], colDims: [], metrics: ["revenue"],
      showRowTotals: true, showColTotals: true, condense: true, collapsed: new Set(),
    });
    expect(ix.rowLeafPaths).toEqual([["EU"], ["US"]]);
    expect(ix.colLeafPaths).toEqual([[]]);
    expect(ix.cell(["EU"], [], "revenue")).toBe(10);
    expect(ix.cell([], [], "revenue")).toBe(15); // grand total
  });
});

describe("buildPivot NULL group header", () => {
  it("heads a NULL row group with an empty label and a null raw value (Sheets' (blank) is a chart label only)", () => {
    const p = buildPivot({
      columns: ["region", "revenue", "__grp_0"],
      rows: [["EU", 10, 0], [null, 5, 0], [null, 15, 1]],
      rowDims: ["region"], colDims: [], metrics: ["revenue"],
      showRowTotals: true, showColTotals: true, condense: true, collapsed: new Set(),
    });
    const heads = p.bodyRows.filter((b) => b.kind === "leaf").map((b) => b.headerCells[0]);
    expect(heads.map((h) => h.label)).toEqual(["", "EU"]);
    expect(heads.map((h) => h.raw)).toEqual([null, "EU"]);
  });
});

describe("buildPivot single-dim (1 row × 1 col × 1 metric)", () => {
  const p = buildPivot(input);

  it("has one body row per row leaf plus a grand-total row", () => {
    expect(p.bodyRows.map((b) => b.kind)).toEqual(["leaf", "leaf", "grand"]); // EU, US, Grand total
  });
  it("col leaves are the distinct columns, each metric, plus a Total column", () => {
    expect(p.colLeaves.length).toBe(3); // ENT, SMB, + Total
    expect(p.colLeaves[2].isTotal).toBe(true);
  });
  // Columns sort ascending, so ENT precedes SMB regardless of which appeared first in the result.
  it("places leaf values and the row total", () => {
    const eu = p.bodyRows[0];
    expect(eu.kind).toBe("leaf");
    expect(eu.values).toEqual([20, 10, 30]); // ENT=20, SMB=10, Total=30
  });
  it("grand total row totals across rows", () => {
    expect(p.bodyRows[2].values).toEqual([20, 15, 35]); // ENT col=20, SMB col=15, grand=35
  });
});

describe("buildPivot nested rows (2 row × 1 col)", () => {
  const nested: PivotInput = {
    columns: ["region", "nation", "seg", "revenue", "__grp_0", "__grp_1", "__grp_2"],
    rows: [
      ["EU", "DE", "SMB", 4, 0, 0, 0],
      ["EU", "FR", "SMB", 6, 0, 0, 0],
      ["EU", "DE", null, 4, 0, 0, 1],   // DE row subtotal
      ["EU", "FR", null, 6, 0, 0, 1],   // FR row subtotal
      ["EU", null, "SMB", 10, 0, 1, 0], // EU subtotal (nation rolled), seg full
      ["EU", null, null, 10, 0, 1, 1],  // EU total across seg
      [null, null, "SMB", 10, 1, 1, 0],
      [null, null, null, 10, 1, 1, 1],  // grand total
    ],
    rowDims: ["region", "nation"], colDims: ["seg"], metrics: ["revenue"],
    showRowTotals: true, showColTotals: true, condense: true, collapsed: new Set(),
  };
  const p = buildPivot(nested);

  it("emits leaves, a region subtotal row, and a grand-total row", () => {
    expect(p.bodyRows.map((b) => b.kind)).toEqual(["leaf", "leaf", "subtotal", "grand"]);
  });
  it("the region cell rowSpans its two leaf rows", () => {
    const region = p.bodyRows[0].headerCells.find((c) => c.depth === 0)!;
    expect(region.rowSpan).toBe(2);
  });
});

describe("buildPivot 3 row dims — header cell depth order", () => {
  // region → nation → city, 1 col dim seg. Markers __grp_0..3.
  const p = buildPivot({
    columns: ["region", "nation", "city", "seg", "revenue", "__grp_0", "__grp_1", "__grp_2", "__grp_3"],
    rows: [
      ["EU", "DE", "BER", "SMB", 3, 0, 0, 0, 0],
      ["EU", "DE", "MUC", "SMB", 4, 0, 0, 0, 0],
      // DE city subtotals + region/nation rollups (only what the renderer needs for structure)
      ["EU", "DE", "BER", null, 3, 0, 0, 0, 1],
      ["EU", "DE", "MUC", null, 4, 0, 0, 0, 1],
      ["EU", "DE", null, "SMB", 7, 0, 0, 1, 0],
      ["EU", "DE", null, null, 7, 0, 0, 1, 1],
      ["EU", null, null, "SMB", 7, 0, 1, 1, 0],
      ["EU", null, null, null, 7, 0, 1, 1, 1],
      [null, null, null, "SMB", 7, 1, 1, 1, 0],
      [null, null, null, null, 7, 1, 1, 1, 1],
    ],
    rowDims: ["region", "nation", "city"], colDims: ["seg"], metrics: ["revenue"],
    showRowTotals: true, showColTotals: true, condense: true, collapsed: new Set(),
  });

  it("orders the first leaf row's header cells by depth (region, nation, city)", () => {
    const depths = p.bodyRows[0].headerCells.map((c) => c.depth);
    expect(depths).toEqual([...depths].sort((a, b) => a - b)); // ascending
    expect(depths[0]).toBe(0); // region first
  });
});

describe("buildPivot 2 col dims — merged outer header", () => {
  const p = buildPivot({
    columns: ["region", "ccat", "seg", "revenue", "__grp_0", "__grp_1", "__grp_2"],
    rows: [
      ["EU", "A", "SMB", 1, 0, 0, 0],
      ["EU", "A", "ENT", 2, 0, 0, 0],
      ["EU", "B", "SMB", 3, 0, 0, 0],
      ["EU", null, null, 6, 0, 1, 1],
      [null, null, null, 6, 1, 1, 1],
    ],
    rowDims: ["region"], colDims: ["ccat", "seg"], metrics: ["revenue"],
    showRowTotals: false, showColTotals: true, condense: true, collapsed: new Set(),
  });

  it("merges the outer (ccat) header: A spans its two seg leaves", () => {
    const level0 = p.topHeader[0];
    const a = level0.find((c) => c.label === "A")!;
    expect(a.colSpan).toBe(2); // A/SMB + A/ENT, nMetric=1
    const b = level0.find((c) => c.label === "B")!;
    expect(b.colSpan).toBe(1);
  });
  it("has a second header level for the inner (seg) dim", () => {
    expect(p.topHeader.length).toBe(2);
  });
});

describe("buildPivot no column dims (grouped table)", () => {
  const p = buildPivot({
    columns: ["region", "nation", "revenue", "__grp_0", "__grp_1"],
    rows: [
      ["EU", "DE", 4, 0, 0],
      ["EU", "FR", 6, 0, 0],
      ["EU", null, 10, 0, 1],   // EU subtotal
      [null, null, 10, 1, 1],   // grand total
    ],
    rowDims: ["region", "nation"], colDims: [], metrics: ["revenue"],
    showRowTotals: true, showColTotals: true, condense: true, collapsed: new Set(),
  });

  it("has exactly one value column (no duplicate Total column)", () => {
    expect(p.colLeaves.length).toBe(1);
    expect(p.colLeaves[0].isTotal).toBe(false);
  });
  it("each body row has exactly one value", () => {
    for (const br of p.bodyRows) expect(br.values.length).toBe(1);
  });
  it("renders a header row (metric level) so columns are labeled", () => {
    expect(p.topHeader.length).toBe(1);
    expect(p.topHeader[0].some((c) => c.label === "revenue")).toBe(true);
  });
});

// 2 row dims (region, seg) × 0 col dims × 1 metric. ROLLUP(region, seg).
const rowGrouped: PivotInput = {
  columns: ["region", "seg", "revenue", "__grp_0", "__grp_1"],
  rows: [
    ["EU", "SMB", 10, 0, 0],
    ["EU", "ENT", 20, 0, 0],
    ["EU", null, 30, 0, 1],   // EU subtotal
    ["US", "SMB", 5, 0, 0],
    ["US", "ENT", 7, 0, 0],
    ["US", null, 12, 0, 1],   // US subtotal
    [null, null, 42, 1, 1],   // grand total
  ],
  rowDims: ["region", "seg"], colDims: [], metrics: ["revenue"],
  showRowTotals: false, showColTotals: true, condense: true, collapsed: new Set<string>(),
};

describe("collapse", () => {
  it("marks subtotal-bearing groups collapsible when expanded", () => {
    const p = buildPivot(rowGrouped);
    const euCell = p.bodyRows.flatMap((r) => r.headerCells).find((h) => h.label === "EU");
    expect(euCell?.collapsible).toBe(true);
    expect(euCell?.collapsed).toBe(false);
    expect(euCell?.path).toEqual(["EU"]);
    expect(p.bodyRows.some((r) => JSON.stringify(r.rowPath) === JSON.stringify(["EU", "SMB"]))).toBe(true);
  });

  it("collapsing a group hides its children and shows a collapsed subtotal row", () => {
    const p = buildPivot({ ...rowGrouped, collapsed: new Set(['["EU"]']) });
    expect(p.bodyRows.some((r) => JSON.stringify(r.rowPath) === JSON.stringify(["EU", "SMB"]))).toBe(false);
    const euRow = p.bodyRows.find((r) => JSON.stringify(r.rowPath) === JSON.stringify(["EU"]) && r.kind === "subtotal");
    expect(euRow).toBeTruthy();
    expect(euRow!.values[0]).toBe(30);
    const euCell = euRow!.headerCells.find((h) => h.label === "EU");
    expect(euCell?.collapsible).toBe(true);
    expect(euCell?.collapsed).toBe(true);
    expect(p.bodyRows.some((r) => JSON.stringify(r.rowPath) === JSON.stringify(["US", "SMB"]))).toBe(true);
  });
});

describe("dimension sort", () => {
  it("sorts a row dimension descending when requested", () => {
    const p = buildPivot({ ...rowGrouped, sortDims: { region: "desc" } });
    const firstGroupLabel = p.bodyRows.flatMap((r) => r.headerCells).find((h) => h.depth === 0)?.label;
    expect(firstGroupLabel).toBe("US");
  });

  it("sorts ascending when no sort is set", () => {
    const p = buildPivot(rowGrouped);
    const firstGroupLabel = p.bodyRows.flatMap((r) => r.headerCells).find((h) => h.depth === 0)?.label;
    expect(firstGroupLabel).toBe("EU");
  });
});

/* ── Column ordering, per-dimension subtotals ──────────────────────────────────────────────── */

/** Column values supplied deliberately OUT of order — the shape a month-bucketed axis arrives in,
 * because the pivot's query sets `orderby: []` and takes whatever the engine returned. Row values
 * are out of order too, and reverse-alphabetical, so "sorted" and "as it arrived" cannot agree by
 * accident the way the case above does. */
const unordered: PivotInput = {
  columns: ["region", "cat", "d", "revenue", "__grp_0", "__grp_1", "__grp_2"],
  rows: [
    ["US", "SMB", "2026-02", 10, 0, 0, 0],
    ["US", "SMB", "2026-01", 11, 0, 0, 0],
    ["US", "ENT", "2026-03", 12, 0, 0, 0],
    ["EU", "SMB", "2026-01", 13, 0, 0, 0],
    ["US", null, "2026-01", 33, 0, 1, 0],
    ["EU", null, "2026-01", 13, 0, 1, 0],
    [null, null, null, 46, 1, 1, 1],
  ],
  rowDims: ["region", "cat"],
  colDims: ["d"],
  metrics: ["revenue"],
  showRowTotals: false,
  showColTotals: true,
  condense: false,
  collapsed: new Set(),
};

describe("column ordering", () => {
  it("sorts column values ascending rather than keeping arrival order", () => {
    // Arrival order is 2026-02, 2026-01, 2026-03. A time axis rendered out of sequence is wrong in
    // a way the reader cannot recover from, and the order was not even stable between runs.
    expect(buildPivot(unordered).topHeader[0].map((c) => c.label))
      .toEqual(["2026-01", "2026-02", "2026-03"]);
  });

  it("sorts row groups ascending even when they arrived reversed", () => {
    const labels = buildPivot(unordered).bodyRows
      .flatMap((r) => r.headerCells)
      .filter((h) => h.depth === 0 && !/^(Totals|Grand)/.test(h.label))
      .map((h) => h.label);
    expect(labels).toEqual(["EU", "US"]);
  });
});

describe("per-dimension subtotals", () => {
  const subtotals = (i: PivotInput) =>
    buildPivot(i).bodyRows
      .filter((r) => r.kind === "subtotal")
      .flatMap((r) => r.headerCells.map((h) => h.label));

  it("shows a band for an outer dimension by default", () => {
    expect(subtotals(unordered)).toEqual(["Totals for EU", "Totals for US"]);
  });

  it("drops the band when that dimension is switched off, leaving leaves and the grand total", () => {
    const p = buildPivot({ ...unordered, dimTotals: { region: false } });
    expect(p.bodyRows.filter((r) => r.kind === "subtotal")).toHaveLength(0);
    expect(p.bodyRows.some((r) => r.kind === "grand")).toBe(true);
    // three distinct leaf row PATHS — (US,SMB) occurs twice in the data, once per date column
    expect(p.bodyRows.filter((r) => r.kind === "leaf")).toHaveLength(3);
  });

  it("an explicit true matches the default", () => {
    expect(subtotals({ ...unordered, dimTotals: { region: true } }))
      .toEqual(["Totals for EU", "Totals for US"]);
  });

  it("the global switch still overrides a per-dimension true", () => {
    const p = buildPivot({ ...unordered, showColTotals: false, dimTotals: { region: true } });
    expect(p.bodyRows.filter((r) => r.kind === "subtotal")).toHaveLength(0);
    expect(p.bodyRows.some((r) => r.kind === "grand")).toBe(false);
  });
});

describe("metric sub-header", () => {
  const oneMetric: PivotInput = {
    columns: ["region", "d", "revenue", "__grp_0", "__grp_1"],
    rows: [["EU", "2026-01", 10, 0, 0], ["EU", null, 10, 0, 1], [null, null, 10, 1, 1]],
    rowDims: ["region"], colDims: ["d"], metrics: ["revenue"],
    showRowTotals: false, showColTotals: true, condense: false, collapsed: new Set(),
  };

  it("is omitted for a single unnamed metric under a column dimension", () => {
    const p = buildPivot(oneMetric);
    expect(p.topHeader).toHaveLength(1);
    expect(p.topHeader[0].some((c) => c.metric)).toBe(false);
  });

  it("appears when that metric is renamed, so the title has somewhere to show", () => {
    // Without this, typing a Column title for the only metric changed nothing on screen.
    const p = buildPivot({ ...oneMetric, metricTitles: { revenue: "Doanh thu" } });
    expect(p.topHeader).toHaveLength(2);
    expect(p.topHeader[1].every((c) => c.metric === "revenue")).toBe(true);
  });

  it("an empty title is not a rename", () => {
    expect(buildPivot({ ...oneMetric, metricTitles: { revenue: "" } }).topHeader).toHaveLength(1);
  });
});

describe("pivotProblem — a result with no rollup markers", () => {
  // Exactly the shape a chart saved with `rollup_groups: []` produces: the dimensions and the
  // metric come back, the `__grp_i` marker columns do not.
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

  it("is reported, naming the missing grouping columns", () => {
    const problem = pivotProblem(unmarked);
    expect(problem).toBeDefined();
    expect(problem).toMatch(/grouping columns/i);
  });

  it("is what stands between the user and a table built from the last row alone", () => {
    // Documents the silent failure the guard exists to stop. Without markers `idx("__grp_0")` is
    // -1, `Number(undefined)` is NaN, every row classifies into the ([], []) cell, and the last
    // row overwrites all the others: three rows become one cell holding 1200.5.
    const p = buildPivot(unmarked);
    expect(p.bodyRows).toHaveLength(1);
    expect(p.bodyRows[0].kind).toBe("grand");
    expect(p.bodyRows[0].values).toContain(1200.5);
    expect(p.bodyRows[0].values).not.toContain(1939.99);
  });

  it("is not reported when the markers are there", () => {
    expect(pivotProblem(input)).toBeUndefined();
  });

  it("is not reported for a marker-free result with no dimensions to place", () => {
    // Nothing to roll up, so nothing to mark — a metric-only result is laid out correctly.
    expect(pivotProblem({
      columns: ["revenue"], rows: [[35]],
      rowDims: [], colDims: [], metrics: ["revenue"],
      showRowTotals: false, showColTotals: false, condense: false, collapsed: new Set(),
    })).toBeUndefined();
  });

  it("is reported from the column dimension alone", () => {
    expect(pivotProblem({ ...unmarked, rowDims: [] })).toBeDefined();
  });
});

// ---------------------------------------------------------------------------------------------
// Show values as (R5 S3 F2). 2×2 fixture with every rollup row, two metrics; only `revenue`
// is re-expressed, `orders` stays raw.
//              P    Q | Total
//   EU        10   30 |  40
//   US        20   40 |  60
//   Grand     30   70 | 100
// ---------------------------------------------------------------------------------------------
describe("buildPivot showValuesAs", () => {
  const base: PivotInput = {
    columns: ["region", "seg", "revenue", "orders", "__grp_0", "__grp_1"],
    rows: [
      ["EU", "P", 10, 1, 0, 0], ["EU", "Q", 30, 2, 0, 0], ["EU", null, 40, 3, 0, 1],
      ["US", "P", 20, 4, 0, 0], ["US", "Q", 40, 5, 0, 0], ["US", null, 60, 9, 0, 1],
      [null, "P", 30, 5, 1, 0], [null, "Q", 70, 7, 1, 0], [null, null, 100, 12, 1, 1],
    ],
    rowDims: ["region"], colDims: ["seg"], metrics: ["revenue", "orders"],
    showRowTotals: true, showColTotals: true, condense: true, collapsed: new Set<string>(),
  };
  // colLeaves: P.revenue, P.orders, Q.revenue, Q.orders, Total.revenue, Total.orders
  const rev = (vals: unknown[]) => [vals[0], vals[2], vals[4]];
  const ord = (vals: unknown[]) => [vals[1], vals[3], vals[5]];
  const close = (got: unknown[], want: (number | string | null)[]) => {
    expect(got).toHaveLength(want.length);
    want.forEach((w, i) => {
      if (typeof w === "number") expect(got[i] as number).toBeCloseTo(w, 10);
      else expect(got[i]).toBe(w);
    });
  };
  const byKind = (p: ReturnType<typeof buildPivot>) => p.bodyRows.map((b) => b.values);

  it("leaves values raw by default and for an explicit `value` mode (regression)", () => {
    const plain = buildPivot(base);
    expect(byKind(plain)[0]).toEqual([10, 1, 30, 2, 40, 3]);
    expect(buildPivot({ ...base, showValuesAs: { revenue: "value" } })).toEqual(plain);
    expect(plain.colLeaves.every((c) => c.showAs === undefined)).toBe(true);
  });

  it("pct_total divides every cell by the grand total; the grand cell is 100%", () => {
    const rows = byKind(buildPivot({ ...base, showValuesAs: { revenue: "pct_total" } }));
    close(rev(rows[0]), [0.1, 0.3, 0.4]);
    close(rev(rows[1]), [0.2, 0.4, 0.6]);
    close(rev(rows[2]), [0.3, 0.7, 1]);
    expect(ord(rows[0])).toEqual([1, 2, 3]); // the other value field is untouched
  });

  it("pct_row divides by the row's own total, not the grand total", () => {
    const rows = byKind(buildPivot({ ...base, showValuesAs: { revenue: "pct_row" } }));
    close(rev(rows[0]), [0.25, 0.75, 1]);
    close(rev(rows[1]), [1 / 3, 2 / 3, 1]);
    close(rev(rows[2]), [0.3, 0.7, 1]);
  });

  it("pct_col divides by the column's total; the grand row is 100%", () => {
    const rows = byKind(buildPivot({ ...base, showValuesAs: { revenue: "pct_col" } }));
    close(rev(rows[0]), [1 / 3, 3 / 7, 0.4]);
    close(rev(rows[1]), [2 / 3, 4 / 7, 0.6]);
    close(rev(rows[2]), [1, 1, 1]);
  });

  it("marks re-expressed column leaves so the renderer formats them as percents", () => {
    const p = buildPivot({ ...base, showValuesAs: { revenue: "pct_col", orders: "value" } });
    expect(p.colLeaves.map((c) => c.showAs)).toEqual(["pct_col", undefined, "pct_col", undefined, "pct_col", undefined]);
  });

  it("each value field can carry its own mode", () => {
    const rows = byKind(buildPivot({ ...base, showValuesAs: { revenue: "pct_row", orders: "pct_total" } }));
    close(rev(rows[0]), [0.25, 0.75, 1]);
    close(ord(rows[0]), [1 / 12, 2 / 12, 3 / 12]);
  });

  it("a zero grand total shows — rather than NaN or Infinity", () => {
    const zero = { ...base, rows: base.rows.map((r) => (r[4] === 1 && r[5] === 1 ? [null, null, 0, 12, 1, 1] : r)) };
    const rows = byKind(buildPivot({ ...zero, showValuesAs: { revenue: "pct_total" } }));
    for (const r of rows) expect(rev(r)).toEqual(["—", "—", "—"]);
  });

  it("a NULL denominator shows —; a NULL numerator stays blank", () => {
    const holes = {
      ...base,
      rows: base.rows.map((r) => {
        if (r[0] === "EU" && r[1] === null) return ["EU", null, null, 3, 0, 1]; // EU row total NULL
        if (r[0] === "US" && r[1] === "P") return ["US", "P", null, 4, 0, 0]; // a NULL cell
        return r;
      }),
    };
    const rows = byKind(buildPivot({ ...holes, showValuesAs: { revenue: "pct_row" } }));
    expect(rev(rows[0])).toEqual(["—", "—", null]); // the Total cell IS the NULL row total
    close(rev(rows[1]), [null, 40 / 60, 1]);
  });

  it("a NULL numerator is blank even when the denominator is zero", () => {
    const rows = byKind(buildPivot({
      ...base,
      rows: [["EU", "P", null, 1, 0, 0], ["EU", null, 0, 1, 0, 1], [null, "P", 0, 1, 1, 0], [null, null, 0, 1, 1, 1]],
      showValuesAs: { revenue: "pct_row" },
    }));
    expect(rows[0][0]).toBeNull();
  });

  // Two row dims, condense off so every subtotal band shows. Q sums to zero across a negative.
  //                   P    Q | Total
  //   EU  A          10   30 |  40
  //       B          20  -30 | -10
  //   Totals for EU  30    0 |  30
  //   US  C          40    0 |  40
  //   Totals for US  40    0 |  40
  //   Grand          70    0 |  70
  const nested: PivotInput = {
    columns: ["region", "city", "seg", "revenue", "__grp_0", "__grp_1", "__grp_2"],
    rows: [
      ["EU", "A", "P", 10, 0, 0, 0], ["EU", "A", "Q", 30, 0, 0, 0], ["EU", "A", null, 40, 0, 0, 1],
      ["EU", "B", "P", 20, 0, 0, 0], ["EU", "B", "Q", -30, 0, 0, 0], ["EU", "B", null, -10, 0, 0, 1],
      ["EU", null, "P", 30, 0, 1, 0], ["EU", null, "Q", 0, 0, 1, 0], ["EU", null, null, 30, 0, 1, 1],
      ["US", "C", "P", 40, 0, 0, 0], ["US", "C", "Q", 0, 0, 0, 0], ["US", "C", null, 40, 0, 0, 1],
      ["US", null, "P", 40, 0, 1, 0], ["US", null, "Q", 0, 0, 1, 0], ["US", null, null, 40, 0, 1, 1],
      [null, null, "P", 70, 1, 1, 0], [null, null, "Q", 0, 1, 1, 0], [null, null, null, 70, 1, 1, 1],
    ],
    rowDims: ["region", "city"], colDims: ["seg"], metrics: ["revenue"],
    showRowTotals: true, showColTotals: true, condense: false, collapsed: new Set<string>(),
  };
  const kinds = (p: ReturnType<typeof buildPivot>) => p.bodyRows.map((b) => `${b.kind}:${JSON.stringify(b.rowPath)}`);

  it("a subtotal row under pct_col divides by the column total, not by itself", () => {
    const p = buildPivot({ ...nested, showValuesAs: { revenue: "pct_col" } });
    expect(kinds(p)).toEqual([
      'leaf:["EU","A"]', 'leaf:["EU","B"]', 'subtotal:["EU"]', 'leaf:["US","C"]', 'subtotal:["US"]', "grand:[]",
    ]);
    const v = p.bodyRows.map((b) => b.values);
    close(v[2], [30 / 70, "—", 30 / 70]);          // Totals for EU
    close(v[1], [20 / 70, "—", -10 / 70]);         // negative cell; Q column total is 0
    close(v[5], [1, "—", 1]);                      // grand row
  });

  it("a subtotal row under pct_row divides by its own row total; negatives keep their sign", () => {
    const v = buildPivot({ ...nested, showValuesAs: { revenue: "pct_row" } }).bodyRows.map((b) => b.values);
    close(v[1], [-2, 3, 1]);                       // B: 20/-10, -30/-10, -10/-10
    close(v[2], [1, 0, 1]);                        // Totals for EU: 30/30, 0/30
  });

  it("pct_total keeps negatives and a zero cell over a non-zero total is 0%", () => {
    const v = buildPivot({ ...nested, showValuesAs: { revenue: "pct_total" } }).bodyRows.map((b) => b.values);
    close(v[1], [20 / 70, -30 / 70, -10 / 70]);
    close(v[3], [40 / 70, 0, 40 / 70]);
  });

  it("without column dimensions pct_row is 100% and pct_col is the share of the grand total", () => {
    const flat: PivotInput = {
      columns: ["region", "revenue", "__grp_0"],
      rows: [["EU", 10, 0], ["US", 30, 0], [null, 40, 1]],
      rowDims: ["region"], colDims: [], metrics: ["revenue"],
      showRowTotals: true, showColTotals: true, condense: true, collapsed: new Set(),
    };
    const row = buildPivot({ ...flat, showValuesAs: { revenue: "pct_row" } }).bodyRows.map((b) => b.values[0]);
    expect(row).toEqual([1, 1, 1]);
    const col = buildPivot({ ...flat, showValuesAs: { revenue: "pct_col" } }).bodyRows.map((b) => b.values[0]);
    close(col, [0.25, 0.75, 1]);
  });

  it("reads numeric strings (DECIMAL arrives as text) as numbers", () => {
    const str = { ...base, rows: base.rows.map((r) => [r[0], r[1], r[2] == null ? null : String(r[2]), r[3], r[4], r[5]]) };
    const v = buildPivot({ ...str, showValuesAs: { revenue: "pct_total" } }).bodyRows.map((b) => b.values);
    close(rev(v[0]), [0.1, 0.3, 0.4]);
  });
});

describe("a NULL group and the text (blank) (issue #1316)", () => {
  const blankInput: PivotInput = {
    ...input,
    columns: ["region", "revenue", "__grp_0"],
    rows: [["EU", 10, 0], ["(blank)", 20, 0], [null, 30, 0], [null, 60, 1]],
    colDims: [],
  };
  it("keeps the real NULL group and the (blank) text as two row groups, not the grand total", () => {
    const ix = indexResult(blankInput);
    expect(ix.rowLeafPaths).toHaveLength(3);
    expect(ix.cell(["(blank)"], [], "revenue")).toBe(20);
    expect(ix.cell([null as unknown as string], [], "revenue")).toBe(30);
  });
  it("labels the NULL header differently from the (blank) text header", () => {
    const labels = buildPivot(blankInput).bodyRows.flatMap((r) => r.headerCells.map((c) => c.label));
    expect(labels.filter((l) => l === "(blank)")).toHaveLength(1);
  });
});
