import { describe, expect, it } from "vitest";
import { MASKED_NOTE, maskedHeaderNote } from "../grid/maskedHeader";
import { columnTitle, sortFilterKey, viewColumns } from "../doc/docOps";
import { META_WITH_NET, NET_META, dataTab } from "../calc/calcFixtures";

describe("viewColumns over calculated columns", () => {
  it("carries calc, formula and the broken-formula error from the column meta", () => {
    const broken = { ...NET_META, id: "c_bad", title: "Bad", formula: "=[@Nope]", error: { code: "#REF!", message: "There is no column Nope." } };
    const cols = viewColumns(dataTab({ order: ["region", "c_net", "revenue", "cost", "c_bad"] }), [...META_WITH_NET, broken]);
    expect(cols.map(c => c.id)).toEqual(["region", "c_net", "revenue", "cost", "c_bad"]);
    expect(cols[1]).toMatchObject({ calc: true, formula: "=[@Revenue]-[@Cost]", error: null });
    expect(cols[4]).toMatchObject({ calc: true, error: { code: "#REF!" } });
    expect(cols[0]).toMatchObject({ calc: false, formula: null, error: null });
    expect(columnTitle(cols[1]!)).toBe("Net");
  });

  it("a calc column with masked: true shows the masked header mark", () => {
    const meta = META_WITH_NET.map(m => (m.id === "c_net" ? { ...m, masked: true } : m));
    const net = viewColumns(dataTab(), meta).find(c => c.id === "c_net")!;
    expect(maskedHeaderNote(net)).toBe(MASKED_NOTE);
  });
});

describe("sortFilterKey", () => {
  it("changes when a calculated column or its formula changes, so the grid opens a new session", () => {
    const a = dataTab({ calculated: [{ id: "c_net", name: "Net", formula: "=1" }] });
    const b = dataTab({ calculated: [{ id: "c_net", name: "Net", formula: "=2" }] });
    const c = dataTab({ calculated: [{ id: "c_net", name: "Profit", formula: "=1" }] });
    expect(sortFilterKey(a)).not.toBe(sortFilterKey(b));
    expect(sortFilterKey(a)).not.toBe(sortFilterKey(c));
    expect(sortFilterKey(a)).not.toBe(sortFilterKey(dataTab()));
  });
  it("does not change with widths, labels or the order of display", () => {
    const a = dataTab({ calculated: [{ id: "c_net", name: "Net", formula: "=1" }] });
    const b = { ...a, order: ["c_net"], columns: [{ id: "c_net", width: 300 }] };
    expect(sortFilterKey(a)).toBe(sortFilterKey(b));
  });
});
