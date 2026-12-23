import { describe, expect, it } from "vitest";
import type { AnyChartParams } from "@/api/charts";
import { buildCartesianOption } from "@/components/chart/echarts/options/cartesian";
import { BLANK_LABEL, NULL_LABEL_WHEN_BLANK_TAKEN, labelBlankDimensions } from "../blank";

const params = (dimensions: string[]) =>
  ({ version: 2, spec: { dimensions, metrics: ["sum:amount"] }, settings: {} }) as unknown as AnyChartParams;
const COLUMNS = [{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }];
// t3's s3_west / admin answer: four named regions and the NULL one.
const ROWS = [["EU", "1"], ["US", "2"], ["APAC", "3"], ["LATAM", "4"], [null, "29475.88"]];

describe("labelBlankDimensions", () => {
  it("names a NULL text dimension (blank), the pivot's word, and leaves metrics alone", () => {
    const out = labelBlankDimensions(params(["region"]), COLUMNS, ROWS);
    expect(out[4]).toEqual([BLANK_LABEL, "29475.88"]);
    expect(BLANK_LABEL).toBe("(blank)");
    expect(labelBlankDimensions(params(["region"]), COLUMNS, [["EU", null]])).toEqual([["EU", null]]);
  });

  it("labels the breakout dimension too, and never a date or number column (their axes cannot hold a word)", () => {
    const cols = [{ name: "region", type: "varchar" }, { name: "owner", type: "varchar" }, { name: "day", type: "date" }, { name: "n", type: "bigint" }, { name: "m", type: "double" }];
    const out = labelBlankDimensions(params(["region", "owner", "day", "n"]), cols, [[null, null, null, null, 1]]);
    expect(out).toEqual([[BLANK_LABEL, BLANK_LABEL, null, null, 1]]);
  });

  it("leaves a NULL in a text column that is not a dimension (a text metric such as min:owner) as NULL", () => {
    const cols = [{ name: "region", type: "varchar" }, { name: "min:owner", type: "varchar" }, { name: "sum:amount", type: "double" }];
    const out = labelBlankDimensions(params(["region"]), cols, [[null, null, 1], ["EU", null, 2]]);
    expect(out).toEqual([[BLANK_LABEL, null, 1], ["EU", null, 2]]);
  });

  it("returns the same rows when nothing is blank, so a memo downstream holds", () => {
    const rows = [["EU", "1"]];
    expect(labelBlankDimensions(params(["region"]), COLUMNS, rows)).toBe(rows);
  });

  it("the bar builder draws all five bars, (blank) among them (bug J: it dropped the NULL row)", () => {
    const cfg = { kind: "bar", xAxis: "region", yMetrics: ["sum:amount"] } as Parameters<typeof buildCartesianOption>[2];
    const drawn = (rows: unknown[][]) => (buildCartesianOption(COLUMNS, rows, cfg) as { xAxis: { data: unknown[] } | { data: unknown[] }[] }).xAxis;
    const cats = (rows: unknown[][]) => { const x = drawn(rows); return (Array.isArray(x) ? x[0]! : x).data; };
    expect(cats(ROWS)).toHaveLength(4);
    const labelled = cats(labelBlankDimensions(params(["region"]), COLUMNS, ROWS));
    expect(labelled).toHaveLength(5);
    expect(labelled).toContain(BLANK_LABEL);
  });

  it("keeps a real NULL and the text (blank) apart: the NULL gets another label (issue #1316)", () => {
    const rows = [["EU", "1"], ["(blank)", "2"], [null, "3"]];
    const out = labelBlankDimensions(params(["region"]), COLUMNS, rows);
    const labels = out.map((r) => r[0]);
    expect(new Set(labels).size).toBe(3);
    expect(out[1]).toEqual(["(blank)", "2"]);
    expect(out[2]![0]).not.toBe("(blank)");
    expect(out[2]![0]).toBe(NULL_LABEL_WHEN_BLANK_TAKEN);
  });

  it("picks a free label even when the text (NULL) is taken too, and decides per column", () => {
    const cols = [{ name: "region", type: "varchar" }, { name: "owner", type: "varchar" }, { name: "m", type: "double" }];
    const out = labelBlankDimensions(params(["region", "owner"]), cols, [["(blank)", null, 1], ["(NULL)", null, 2], [null, "x", 3]]);
    expect(new Set(out.map((r) => r[0])).size).toBe(3);
    expect(out.map((r) => r[1])).toEqual([BLANK_LABEL, BLANK_LABEL, "x"]);
  });

  it("the bar builder draws the NULL bar and the (blank) bar as two categories", () => {
    const cfg = { kind: "bar", xAxis: "region", yMetrics: ["sum:amount"] } as Parameters<typeof buildCartesianOption>[2];
    const rows = labelBlankDimensions(params(["region"]), COLUMNS, [["(blank)", "2"], [null, "3"]]);
    const x = (buildCartesianOption(COLUMNS, rows, cfg) as { xAxis: { data: unknown[] } | { data: unknown[] }[] }).xAxis;
    expect((Array.isArray(x) ? x[0]! : x).data).toHaveLength(2);
  });
});
