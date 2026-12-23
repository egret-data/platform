import { describe, expect, it } from "vitest";
import type { SheetColumnMeta, SheetTab } from "@/api/generated/model";
import { vizFields } from "../fields";

function col(over: Partial<SheetColumnMeta> & Pick<SheetColumnMeta, "id" | "type">): SheetColumnMeta {
  return { title: over.id, key: false, masked: false, calc: false, formula: null, error: null, ...over };
}
function tab(over: Partial<SheetTab> = {}): SheetTab {
  return { key: "t1", name: "Sales", kind: "data", ...over } as SheetTab;
}
const metricsOf = (id: string, metrics: { metric_name: string }[]) =>
  metrics.filter((m) => m.metric_name.endsWith(`:${id}`)).map((m) => m.metric_name.split(":")[0]);

describe("vizFields", () => {
  it("offers six aggregates on a number, two on text, four on a date", () => {
    const { metrics } = vizFields(
      [col({ id: "revenue", type: "n" }), col({ id: "region", type: "s" }), col({ id: "day", type: "d" })],
      tab(),
    );
    expect(metricsOf("revenue", metrics)).toEqual(["sum", "avg", "min", "max", "count", "count_distinct"]);
    expect(metricsOf("region", metrics)).toEqual(["count", "count_distinct"]);
    expect(metricsOf("day", metrics)).toEqual(["count", "count_distinct", "min", "max"]);
  });

  it("offers the same two aggregates on booleans and the date set on timestamps", () => {
    const { metrics } = vizFields([col({ id: "paid", type: "b" }), col({ id: "at", type: "ts" })], tab());
    expect(metricsOf("paid", metrics)).toEqual(["count", "count_distinct"]);
    expect(metricsOf("at", metrics)).toEqual(["count", "count_distinct", "min", "max"]);
  });

  it("always offers count:* as 'Count of rows', even with no columns", () => {
    const { metrics, columns } = vizFields([], tab());
    expect(columns).toEqual([]);
    expect(metrics.map((m) => [m.metric_name, m.verbose_name, m.expression])).toEqual([["count:*", "Count of rows", ""]]);
  });

  it("names metrics agg:id with a verbose 'Sum of Revenue' label", () => {
    const { metrics } = vizFields([col({ id: "revenue", title: "Revenue", type: "n" })], tab());
    const sum = metrics.find((m) => m.metric_name === "sum:revenue")!;
    expect(sum.verbose_name).toBe("Sum of Revenue");
    expect(sum.id).toBe("sum:revenue");
    expect(metrics.find((m) => m.metric_name === "count_distinct:revenue")!.verbose_name).toBe("Count distinct of Revenue");
    expect(metrics.some((m) => m.metric_name === "sum_revenue")).toBe(false);
  });

  it("uses the id of a calculated column and marks it calculated", () => {
    const { columns, metrics } = vizFields(
      [col({ id: "net", title: "Net", type: "n", calc: true, formula: "=A-B" })],
      tab({ calculated: [{ id: "net", name: "Net", formula: "=A-B" }] }),
    );
    expect(columns[0]).toMatchObject({ column_name: "net", verbose_name: "Net", is_calculated: true });
    expect(metrics.map((m) => m.metric_name)).toContain("sum:net");
  });

  it("lets a tab label override the column name", () => {
    const { columns, metrics } = vizFields(
      [col({ id: "rev", title: "rev", type: "n" })],
      tab({ columns: [{ id: "rev", label: "Revenue", width: 100 }] }),
    );
    expect(columns[0]!.verbose_name).toBe("Revenue");
    expect(metrics.find((m) => m.metric_name === "sum:rev")!.verbose_name).toBe("Sum of Revenue");
  });

  it("ignores an empty label and falls back to the title", () => {
    const { columns } = vizFields([col({ id: "rev", title: "Rev", type: "n" })], tab({ columns: [{ id: "rev", label: "", width: 100 }] }));
    expect(columns[0]!.verbose_name).toBe("Rev");
  });

  it("keeps a hidden column in the list, marked with the tab name", () => {
    const { columns } = vizFields(
      [col({ id: "cost", type: "n" }), col({ id: "region", type: "s" })],
      tab({ name: "Sales", columns: [{ id: "cost", hidden: true, width: 100 }] }),
    );
    expect(columns.map((c) => c.column_name)).toEqual(["cost", "region"]);
    expect(columns[0]!.description).toBe("hidden in Sales");
    expect(columns[1]!.description).toBe("");
  });

  it("keeps a masked column listed and says so, without hiding its aggregates", () => {
    const { columns, metrics } = vizFields([col({ id: "ssn", type: "s", masked: true })], tab());
    expect(columns[0]!.description).toBe("masked for you");
    expect(metricsOf("ssn", metrics)).toEqual(["count", "count_distinct"]);
  });

  it("joins the hidden and masked marks", () => {
    const { columns } = vizFields([col({ id: "ssn", type: "s", masked: true })], tab({ columns: [{ id: "ssn", hidden: true, width: 1 }] }));
    expect(columns[0]!.description).toBe("hidden in Sales · masked for you");
  });

  it("types columns for the Explore editor: temporal, numeric, groupable and never carrying SQL", () => {
    const { columns } = vizFields([col({ id: "day", type: "d" }), col({ id: "n", type: "n" }), col({ id: "s", type: "s" })], tab());
    expect(columns.map((c) => [c.is_temporal, c.type_generic, c.groupby, c.expression])).toEqual([
      [true, "temporal", true, ""],
      [false, "numeric", true, ""],
      [false, "string", true, ""],
    ]);
    expect(columns.map((c) => c.ordinal)).toEqual([0, 1, 2]);
  });

  it("types metrics: counts are bigint, sums and averages double, min/max follow the column", () => {
    const { metrics } = vizFields([col({ id: "n", type: "n" }), col({ id: "day", type: "d" })], tab());
    const type = (name: string) => metrics.find((m) => m.metric_name === name)!.data_type;
    expect(type("count:*")).toBe("bigint");
    expect(type("count_distinct:n")).toBe("bigint");
    expect(type("sum:n")).toBe("double");
    expect(type("avg:n")).toBe("double");
    expect(type("max:day")).toBe("date");
  });

  it("gives every metric a unique id and an increasing ordinal", () => {
    const { metrics } = vizFields([col({ id: "a", type: "n" }), col({ id: "b", type: "s" })], tab());
    expect(new Set(metrics.map((m) => m.id)).size).toBe(metrics.length);
    expect(metrics.map((m) => m.ordinal)).toEqual(metrics.map((_, i) => i));
  });
});
