import { describe, expect, it } from "vitest";
import { MAX_CALC_COLUMNS, addCalcColumn, calcFieldTarget, calcNameError, resolveCalcRejection, canAddCalc, deleteCalcColumn, renameCalcColumn, setCalcFormula } from "./calcOps";
import { META_WITH_NET, SOURCE_META, dataTab } from "./calcFixtures";

const ID = /^c_[a-z0-9_]{1,30}$/;

describe("addCalcColumn", () => {
  it("adds { id: c_*, name, formula } and puts the id in order right after the clicked column", () => {
    const tab = dataTab({ order: ["region", "revenue", "cost"] });
    const out = addCalcColumn(tab, SOURCE_META, { name: "Net", formula: "=[@Revenue]-[@Cost]" }, "revenue");
    expect(out).not.toBeNull();
    const added = out!.tab.calculated!;
    expect(added).toHaveLength(1);
    expect(added[0]).toEqual({ id: out!.id, name: "Net", formula: "=[@Revenue]-[@Cost]" });
    expect(out!.id).toMatch(ID);
    expect(out!.tab.order).toEqual(["region", "revenue", out!.id, "cost"]);
  });

  it("writes the whole order when the tab had none, so the new column is not lost", () => {
    const out = addCalcColumn(dataTab(), SOURCE_META, { name: "Net", formula: "=1" }, "region")!;
    expect(out.tab.order).toEqual(["region", out.id, "revenue", "cost"]);
  });

  it("appends at the end when no column was clicked (Columns panel, Insert)", () => {
    const out = addCalcColumn(dataTab(), SOURCE_META, { name: "Net", formula: "=1" }, null)!;
    expect(out.tab.order).toEqual(["region", "revenue", "cost", out.id]);
  });

  it("keeps ids unique and valid for equal, spaced, accented and symbol-only names", () => {
    let tab = dataTab();
    const ids: string[] = [];
    for (const name of ["Net", "Net total (VND)", "Net-total", "Net total!", "Tổng tiền", "★★★", "x".repeat(80)]) {
      const out = addCalcColumn(tab, SOURCE_META, { name, formula: "=1" }, null);
      expect(out, name).not.toBeNull();
      expect(out!.id, name).toMatch(ID);
      ids.push(out!.id);
      tab = out!.tab;
    }
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("refuses a 51st calculated column and a name that is already taken", () => {
    let tab = dataTab();
    for (let i = 0; i < MAX_CALC_COLUMNS; i += 1) tab = addCalcColumn(tab, SOURCE_META, { name: `K${i}`, formula: "=1" }, null)!.tab;
    expect(canAddCalc(tab)).toBe(false);
    expect(addCalcColumn(tab, SOURCE_META, { name: "Extra", formula: "=1" }, null)).toBeNull();
    expect(addCalcColumn(dataTab(), SOURCE_META, { name: "revenue", formula: "=1" }, null)).toBeNull();
  });

  it("does not touch the input tab", () => {
    const tab = dataTab({ order: ["region", "revenue", "cost"] });
    const before = JSON.stringify(tab);
    addCalcColumn(tab, SOURCE_META, { name: "Net", formula: "=1" }, "cost");
    expect(JSON.stringify(tab)).toBe(before);
  });
});

describe("calcNameError", () => {
  const withNet = dataTab({ calculated: [{ id: "c_net", name: "Net", formula: "=1" }] });
  it("rejects empty and blank names", () => {
    expect(calcNameError("", withNet, SOURCE_META)).toMatch(/name/i);
    expect(calcNameError("   ", withNet, SOURCE_META)).toMatch(/name/i);
  });
  it("rejects a clash with a source or calculated name, ignoring case and outer spaces", () => {
    expect(calcNameError("REVENUE", withNet, SOURCE_META)).toMatch(/already/i);
    expect(calcNameError(" net ", withNet, SOURCE_META)).toMatch(/already/i);
  });
  it("lets a column keep its own name (change of case) when renaming", () => {
    expect(calcNameError("NET", withNet, SOURCE_META, "c_net")).toBeNull();
  });
  it("accepts a fresh name", () => {
    expect(calcNameError("Margin", withNet, SOURCE_META)).toBeNull();
  });
});

describe("edit, rename, delete", () => {
  const base = dataTab({
    order: ["region", "revenue", "c_net", "cost"],
    calculated: [
      { id: "c_net", name: "Net", formula: "=[@Revenue]-[@Cost]" },
      { id: "c_x", name: "X", formula: "=[@Net]*2" },
    ],
    columns: [{ id: "c_net", width: 120 }, { id: "cost", width: 90 }],
    sort: [{ column: "c_net", dir: "desc" }],
    filters: [{ column: "c_net", op: "gt", values: ["1"] }, { column: "cost", op: "gt", values: ["1"] }],
  });

  it("setCalcFormula replaces only that column's formula", () => {
    const out = setCalcFormula(base, "c_net", "=[@Revenue]");
    expect(out.calculated).toEqual([{ id: "c_net", name: "Net", formula: "=[@Revenue]" }, base.calculated![1]]);
    expect(setCalcFormula(base, "nope", "=1")).toBe(base);
    expect(setCalcFormula(base, "c_net", base.calculated![0]!.formula)).toBe(base);
  });

  it("renameCalcColumn changes the name only; the server rewrites the formulas that use it", () => {
    const out = renameCalcColumn(base, "c_net", "Profit");
    expect(out.calculated![0]).toEqual({ id: "c_net", name: "Profit", formula: "=[@Revenue]-[@Cost]" });
    expect(out.calculated![1]).toEqual(base.calculated![1]);
    expect(out.order).toEqual(base.order);
  });

  it("deleteCalcColumn removes it from calculated, order, stored widths, sort and filters", () => {
    const out = deleteCalcColumn(base, "c_net");
    expect(out.calculated!.map(c => c.id)).toEqual(["c_x"]);
    expect(out.order).toEqual(["region", "revenue", "cost"]);
    expect(out.columns).toEqual([{ id: "cost", width: 90 }]);
    expect(out.sort).toEqual([]);
    expect(out.filters).toEqual([{ column: "cost", op: "gt", values: ["1"] }]);
  });

  it("deleting an unknown id returns the same tab", () => {
    expect(deleteCalcColumn(base, "c_missing")).toBe(base);
    expect(META_WITH_NET).toHaveLength(4);
  });
});

describe("calcFieldTarget", () => {
  const doc = {
    tabs: [
      { key: "t1", name: "Orders", kind: "data" as const },
      { key: "t2", name: "Sales", kind: "data" as const, calculated: [{ id: "c_a", name: "A", formula: "=1" }, { id: "c_b", name: "B", formula: "=2" }] },
    ],
  };
  it("maps tabs[i].calculated[j].part onto the column", () => {
    expect(calcFieldTarget("tabs[1].calculated[1].formula", doc)).toEqual({ tab: "t2", columnId: "c_b", part: "formula" });
    expect(calcFieldTarget("tabs[1].calculated[0].name", doc)).toEqual({ tab: "t2", columnId: "c_a", part: "name" });
  });
  it("gives null for other fields and indexes that point nowhere", () => {
    expect(calcFieldTarget("tabs[1].calculated", doc)).toBeNull();
    expect(calcFieldTarget("tabs[1].calculated[5].id", doc)).toBeNull();
    expect(calcFieldTarget("name", doc)).toBeNull();
    expect(calcFieldTarget(null, doc)).toBeNull();
  });
});

describe("resolveCalcRejection: the 400 is read against the document that was sent", () => {
  const col = (id: string, name: string, formula: string) => ({ id, name, formula });
  const docOf = (calculated: { id: string; name: string; formula: string }[]) => ({ doc: { tabs: [dataTab({ calculated })] } });
  const sent = docOf([col("c_a", "Alpha", "=1"), col("c_b", "Beta", "=2")]);
  const rejection = { field: "tabs[0].calculated[1].formula", message: "Nope.", sent };

  it("names the column by id and keeps the server's sentence", () => {
    expect(resolveCalcRejection(rejection, sent)).toEqual({ columnId: "c_b", part: "formula", message: "Nope." });
  });

  it("keeps pointing at the same column after another one before it was removed", () => {
    expect(resolveCalcRejection(rejection, docOf([col("c_b", "Beta", "=2")]))?.columnId).toBe("c_b");
  });

  it("keeps pointing at the same column after one was added before it", () => {
    expect(resolveCalcRejection(rejection, docOf([col("c_n", "New", "=3"), col("c_a", "Alpha", "=1"), col("c_b", "Beta", "=2")]))?.columnId).toBe("c_b");
  });

  it("says nothing once that column was removed", () => {
    expect(resolveCalcRejection(rejection, docOf([col("c_a", "Alpha", "=1")]))).toBeNull();
  });

  it("says nothing once that column's formula or name was edited", () => {
    expect(resolveCalcRejection(rejection, docOf([col("c_a", "Alpha", "=1"), col("c_b", "Beta", "=22")]))).toBeNull();
    expect(resolveCalcRejection(rejection, docOf([col("c_a", "Alpha", "=1"), col("c_b", "Beta2", "=2")]))).toBeNull();
  });

  it("edits to another column leave the row alone; no rejection or an unmappable field gives nothing", () => {
    expect(resolveCalcRejection(rejection, docOf([col("c_a", "Alpha", "=11"), col("c_b", "Beta", "=2")]))?.columnId).toBe("c_b");
    expect(resolveCalcRejection(null, sent)).toBeNull();
    expect(resolveCalcRejection({ ...rejection, field: "name" }, sent)).toBeNull();
  });
});
