import { describe, expect, it } from "vitest";
import type { SheetColumnMeta } from "@/api/generated/model";
import { table } from "../../grid/__tests__/fakeObjectsServer";
import { lossText, usedColumns } from "../sourceChange";

const col = (id: string, over: Partial<SheetColumnMeta> = {}): SheetColumnMeta => ({ id, title: id, type: "n", key: false, masked: false, calc: false, formula: null, error: null, ...over });
const META = [col("amount"), col("unit price"), col("day"), col("status"), col("region"), col("note"), col("c_net", { title: "Net", calc: true, formula: "=[@Amount]*[@[Unit price]]" })];
const T = table({
  sort: [{ column: "day", dir: "asc" }],
  filters: [{ column: "status", op: "eq", values: ["open"] }],
  columns: [{ id: "region", width: 100, label: "Area" }, { id: "note", width: 200 }],
  calculated: [{ id: "c_net", name: "Net", formula: "=[@Amount]*[@[Unit price]]" }],
});

describe("what a table loses with another source", () => {
  it("uses what it sorts, filters, labels and calculates with; not a width, nor its own calculated column", () => {
    expect(usedColumns(T, META).sort()).toEqual(["amount", "day", "region", "status", "unit price"]);
    expect(usedColumns({ ...T, sort: [{ column: "c_net", dir: "asc" }] }, META)).not.toContain("c_net");
  });
  it("names the used columns the new source has not, and says nothing when it has them all", () => {
    expect(lossText(T, META, ["day", "status", "amount", "unit price", "region"])).toBeNull();
    expect(lossText(T, META, ["day", "status", "amount", "unit price"])).toBe("The new source has no region. Orders sorts, filters, formats or calculates with it, and that stops working.");
    expect(lossText(T, META, ["day", "status", "region"])).toMatch(/^The new source has no amount and unit price\. .* with them,/);
  });
  it("a source whose columns are not known: says what is at stake, or nothing when nothing is", () => {
    expect(lossText(T, META, null)).toMatch(/^The columns of the new source are not known until it is read\. Orders has settings on day, status, region, amount and unit price:/);
    expect(lossText(table(), META, null)).toBeNull();
  });
});
