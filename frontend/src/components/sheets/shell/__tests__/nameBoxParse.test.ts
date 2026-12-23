import { describe, expect, it } from "vitest";
import { formatAddress, parseNameBox } from "../nameBoxParse";

const limits = { rows: 100000, cols: 702 };
const tabs = ["Orders", "Sheet2", "Sheet 2 b", "It's", "Plan"];
const parse = (text: string, names = tabs) => parseNameBox(text, names, limits);
const jump = (text: string) => {
  const r = parse(text);
  if (!r.ok) throw new Error(r.error);
  return r.jump;
};

describe("parseNameBox", () => {
  it("reads a cell in any case, with or without $", () => {
    expect(jump("B5")).toEqual({ kind: "cell", r: 4, c: 1 });
    expect(jump("b5")).toEqual({ kind: "cell", r: 4, c: 1 });
    expect(jump("$B$5")).toEqual({ kind: "cell", r: 4, c: 1 });
    expect(jump("  B5  ")).toEqual({ kind: "cell", r: 4, c: 1 });
  });

  it("reads a range and puts the top-left first", () => {
    expect(jump("A1:D20")).toEqual({ kind: "range", r0: 0, c0: 0, r1: 19, c1: 3 });
    expect(jump("D20:A1")).toEqual({ kind: "range", r0: 0, c0: 0, r1: 19, c1: 3 });
  });

  it("reads a cell on another tab, quoted or not", () => {
    expect(jump("Sheet2!C3")).toEqual({ kind: "cell", tab: "Sheet2", r: 2, c: 2 });
    expect(jump("'Sheet 2 b'!C3")).toEqual({ kind: "cell", tab: "Sheet 2 b", r: 2, c: 2 });
    expect(jump("'It''s'!A1")).toEqual({ kind: "cell", tab: "It's", r: 0, c: 0 });
    expect(jump("sheet2!a1:b2")).toEqual({ kind: "range", tab: "Sheet2", r0: 0, c0: 0, r1: 1, c1: 1 });
  });

  it("reads a tab's name, ignoring case", () => {
    expect(jump("Orders")).toEqual({ kind: "tab", tab: "Orders" });
    expect(jump("orders")).toEqual({ kind: "tab", tab: "Orders" });
  });

  it("takes the last column and the last row the limits allow", () => {
    expect(jump("ZZ1")).toEqual({ kind: "cell", r: 0, c: 701 });
    expect(jump("A100000")).toEqual({ kind: "cell", r: 99999, c: 0 });
  });

  it.each([
    ["AAA1", /702 columns/],
    ["A0", /start at 1/],
    ["A100001", /100000 rows/],
    ["", /Type a cell/],
    ["   ", /Type a cell/],
    ["=A1", /not a formula/],
    ["Sheet9!A1", /no tab named "Sheet9"/],
    ["Nothing", /no cell or tab named "Nothing"/],
    ["Sheet2!zzz", /not a cell address/],
    ["A1:B2:C3", /no cell or tab/],
  ])("refuses %j", (text, message) => {
    const r = parse(text);
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.error).toMatch(message);
  });

  it("prefers a cell address over a tab that is named like one", () => {
    expect(jump("A1")).toEqual({ kind: "cell", r: 0, c: 0 });
    expect(parse("A1", ["A1"]).ok && (parse("A1", ["A1"]) as { jump: { kind: string } }).jump.kind).toBe("cell");
  });
});

describe("formatAddress", () => {
  it("writes a cell and a range, top-left first, past column Z", () => {
    expect(formatAddress(4, 1)).toBe("B5");
    expect(formatAddress(0, 0, 19, 3)).toBe("A1:D20");
    expect(formatAddress(0, 26)).toBe("AA1");
    expect(formatAddress(0, 701)).toBe("ZZ1");
    expect(formatAddress(2, 2, 2, 2)).toBe("C3");
  });
});
