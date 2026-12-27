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
  it.each(["[amount]", "[@ amount ]", "[@[ Amount ]]", "Orders[amount]", "orders[[AMOUNT]]", "'Orders'[amount]"])("sees a column read as %s", ref => {
    const t = table({ calculated: [{ id: "c_net", name: "Net", formula: `=${ref}*2` }] });
    expect(usedColumns(t, META)).toEqual(["amount"]);
  });
  it("sees a column whose name has a bracket, and one of a table with accents in its name", () => {
    const t = table({ name: "Đơn_hàng", calculated: [{ id: "c_net", name: "Net", formula: "=SUM(Đơn_hàng[amount])+[@[net '[usd']]]" }] });
    expect(usedColumns(t, [...META, col("net [usd]")]).sort()).toEqual(["amount", "net [usd]"]);
  });
  it("a name inside a text, a longer name and another table's column are not a use", () => {
    const t = table({ calculated: [{ id: "c_net", name: "Net", formula: '="[@amount]"&"say ""[day]"""&[@[amount net]]&SUM(Targets[region])' }] });
    expect(usedColumns(t, META)).toEqual([]);
  });
  it("a setting on a column that is missing already is no loss of the new source", () => {
    const t = table({ sort: [{ column: "gone", dir: "asc" }, { column: "day", dir: "asc" }] });
    expect(usedColumns(t, META)).toEqual(["day"]);
    expect(lossText(t, META, ["day"])).toBeNull();
    // Nothing is known of the source of now: nothing can be called missing.
    expect(usedColumns(t, [])).toEqual(["gone", "day"]);
  });
  it("sees a column a conditional formatting rule colours; not a calculated one", () => {
    const rules = [{ id: "cf_1", target: { kind: "columns" as const, columns: ["note", "c_net"] }, when: { kind: "empty" as const }, style: { b: true } }];
    const t = table({ calculated: [{ id: "c_net", name: "Net", formula: "=1" }] });
    expect(usedColumns(t, META, rules)).toEqual(["note"]);
    expect(lossText(t, META, ["amount"], rules)).toMatch(/^The new source has no note\. Orders sorts, filters, formats or calculates with it/);
    expect(lossText(t, META, ["note"], rules)).toBeNull();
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
