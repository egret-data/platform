import { describe, expect, it } from "vitest";
import type { ColumnType, SheetViz } from "@/api/generated/model";
import {
  PIVOT_LIMITS, addFilterTo, addToZone, emptyPivot, pivotConfigOf, removeFilterFrom, removeFromZone, setAggregate,
  setDateUnit, setShowAs, type PivotField,
} from "../pivotOps";

const f = (id: string, type: ColumnType, extra: Partial<PivotField> = {}): PivotField => ({
  id, label: id, type, hidden: false, masked: false, ...extra,
});
const REGION = f("region", "s", { label: "Region" });
const AMOUNT = f("amount", "n");
const DAY = f("order_date", "d");
const STATUS = f("status", "s");

const ok = (r: { viz: SheetViz } | { problem: string }): SheetViz => {
  if ("problem" in r) throw new Error(`unexpected problem: ${r.problem}`);
  return r.viz;
};
const settings = (v: SheetViz) => (v.params as { settings: Record<string, unknown> }).settings;
const spec = (v: SheetViz) => (v.params as { spec: Record<string, unknown> }).spec;

describe("emptyPivot", () => {
  it("is a v2 pivot_table on the data tab with an empty spec and no filters", () => {
    const v = emptyPivot("t1");
    expect(v.source).toEqual({ tab: "t1" });
    expect(v.viz_type).toBe("pivot_table");
    expect((v.params as { version: number }).version).toBe(2);
    expect(spec(v).filters).toEqual([]);
  });
});

describe("addToZone", () => {
  it("writes pivot.rows and the spec built by the pivot descriptor, never spec.filters", () => {
    const v = ok(addToZone(emptyPivot("t1"), REGION, "rows"));
    expect(settings(v)["pivot.rows"]).toEqual(["region"]);
    expect(spec(v).dimensions).toEqual(["region"]);
    expect(spec(v).rollup_groups).toEqual([["region"]]);
    expect(spec(v).filters).toEqual([]);
  });

  it("puts a text field dropped on Values as Count, a number as Sum, a date as Count", () => {
    let v = emptyPivot("t1");
    v = ok(addToZone(v, STATUS, "values"));
    v = ok(addToZone(v, AMOUNT, "values"));
    v = ok(addToZone(v, DAY, "values"));
    expect(pivotConfigOf(v).metrics).toEqual(["count:status", "sum:amount", "count:order_date"]);
    expect(spec(v).metrics).toEqual(["count:status", "sum:amount", "count:order_date"]);
  });

  it("gives a date field in Rows or Columns the month unit", () => {
    const rows = ok(addToZone(emptyPivot("t1"), DAY, "rows"));
    expect(spec(rows).temporal_units).toEqual({ order_date: "month" });
    const cols = ok(addToZone(emptyPivot("t1"), DAY, "cols"));
    expect(spec(cols).temporal_units).toEqual({ order_date: "month" });
  });

  it("moves a field between Rows and Columns instead of using it in both", () => {
    let v = ok(addToZone(emptyPivot("t1"), REGION, "rows"));
    v = ok(addToZone(v, REGION, "cols"));
    expect(pivotConfigOf(v).rows).toEqual([]);
    expect(pivotConfigOf(v).cols).toEqual(["region"]);
  });

  it("ignores the same field dropped on the same zone twice (same object back)", () => {
    const once = ok(addToZone(emptyPivot("t1"), REGION, "rows"));
    expect(ok(addToZone(once, REGION, "rows"))).toBe(once);
  });

  it("enforces 4 / 3 / 10 / 10 with a plain message", () => {
    expect(PIVOT_LIMITS).toEqual({ rows: 4, cols: 3, values: 10, filters: 10 });
    let v = emptyPivot("t1");
    for (let i = 0; i < 4; i++) v = ok(addToZone(v, f(`r${i}`, "s"), "rows"));
    expect(addToZone(v, f("r4", "s"), "rows")).toEqual({ problem: "A pivot can have at most 4 fields in Rows. Remove one first." });
    let c = emptyPivot("t1");
    for (let i = 0; i < 3; i++) c = ok(addToZone(c, f(`c${i}`, "s"), "cols"));
    expect(addToZone(c, f("c3", "s"), "cols")).toEqual({ problem: "A pivot can have at most 3 fields in Columns. Remove one first." });
    let m = emptyPivot("t1");
    for (let i = 0; i < 10; i++) m = ok(addToZone(m, f(`n${i}`, "n"), "values"));
    expect(addToZone(m, f("n10", "n"), "values")).toEqual({ problem: "A pivot can have at most 10 fields in Values. Remove one first." });
  });

  it("a move into a full Columns zone is refused and leaves the field in Rows", () => {
    let v = emptyPivot("t1");
    for (let i = 0; i < 3; i++) v = ok(addToZone(v, f(`c${i}`, "s"), "cols"));
    v = ok(addToZone(v, REGION, "rows"));
    expect("problem" in addToZone(v, REGION, "cols")).toBe(true);
    expect(pivotConfigOf(v).rows).toEqual(["region"]);
  });

  it("adds Count of rows as count:*", () => {
    const v = ok(addToZone(emptyPivot("t1"), null, "values"));
    expect(pivotConfigOf(v).metrics).toEqual(["count:*"]);
  });
});

describe("removeFromZone / setAggregate / setShowAs / setDateUnit", () => {
  const base = () => {
    let v = emptyPivot("t1");
    v = ok(addToZone(v, DAY, "rows"));
    v = ok(addToZone(v, REGION, "cols"));
    v = ok(addToZone(v, AMOUNT, "values"));
    return v;
  };

  it("removing a value drops its show-as; removing a date field drops its unit", () => {
    let v = ok(setShowAs(base(), "sum:amount", "pct_total"));
    expect(settings(v)["pivot.showValuesAs"]).toEqual({ "sum:amount": "pct_total" });
    v = removeFromZone(v, "values", "sum:amount");
    expect(settings(v)["pivot.showValuesAs"]).toEqual({});
    v = removeFromZone(v, "rows", "order_date");
    expect(spec(v).temporal_units).toEqual({});
  });

  it("changes the aggregate in place and keeps its show-as", () => {
    let v = ok(setShowAs(base(), "sum:amount", "pct_row"));
    v = ok(setAggregate(v, "sum:amount", "avg", [AMOUNT]));
    expect(pivotConfigOf(v).metrics).toEqual(["avg:amount"]);
    expect(settings(v)["pivot.showValuesAs"]).toEqual({ "avg:amount": "pct_row" });
  });

  it("refuses an aggregate the field type does not allow", () => {
    const v = ok(addToZone(emptyPivot("t1"), REGION, "values"));
    expect(setAggregate(v, "count:region", "sum", [REGION])).toEqual({
      problem: "Region cannot be summed. Pick Count or Count distinct.",
    });
  });

  it("refuses an aggregate that is already in Values", () => {
    let v = ok(addToZone(emptyPivot("t1"), AMOUNT, "values"));
    v = ok(addToZone(v, AMOUNT, "values", "avg"));
    expect(pivotConfigOf(v).metrics).toEqual(["sum:amount", "avg:amount"]);
    expect(setAggregate(v, "sum:amount", "avg", [AMOUNT])).toEqual({
      problem: "Average of amount is already in Values.",
    });
  });

  it("show-as value drops the key; any other mode is stored under pivot.showValuesAs", () => {
    let v = ok(setShowAs(base(), "sum:amount", "pct_col"));
    expect(settings(v)["pivot.showValuesAs"]).toEqual({ "sum:amount": "pct_col" });
    v = ok(setShowAs(v, "sum:amount", "value"));
    expect(settings(v)["pivot.showValuesAs"]).toEqual({});
  });

  it("sets a date unit among day..year only, and only on a date field in Rows or Columns", () => {
    expect(spec(ok(setDateUnit(base(), "order_date", "quarter"))).temporal_units).toEqual({ order_date: "quarter" });
    expect("problem" in setDateUnit(base(), "order_date", "hour_of_day")).toBe(true);
    expect("problem" in setDateUnit(base(), "region", "month")).toBe(true);
  });
});

describe("filters live in viz.filters", () => {
  it("adds one filter per column (replace), never touches spec.filters, limit 10", () => {
    let v = emptyPivot("t1");
    v = ok(addFilterTo(v, { column: "status", op: "eq", values: ["paid"] }));
    v = ok(addFilterTo(v, { column: "status", op: "ne", values: ["void"] }));
    expect(v.filters).toEqual([{ column: "status", op: "ne", values: ["void"] }]);
    expect(spec(v).filters).toEqual([]);
    for (let i = 0; i < 9; i++) v = ok(addFilterTo(v, { column: `c${i}`, op: "not_null", values: null }));
    expect(addFilterTo(v, { column: "c9", op: "not_null", values: null })).toEqual({
      problem: "A pivot can have at most 10 fields in Filters. Remove one first.",
    });
    expect(removeFilterFrom(v, "status").filters?.length).toBe(9);
    expect(spec(removeFilterFrom(v, "status")).filters).toEqual([]);
  });
});
