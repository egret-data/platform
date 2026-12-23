import { describe, expect, it } from "vitest";
import { createPointState, reducePointHeader, reducePointKey, type PointState } from "./pointMode";

function edit(buffer: string, over: Partial<Parameters<typeof createPointState>[0]> = {}): PointState {
  return createPointState({ rows: 100, cols: 26, row: 2, col: 2, buffer, mode: "edit", ...over });
}
const key = (state: PointState, ...keys: string[]) => keys.reduce((s, k) => reducePointKey(s, { key: k.replace("Shift+", ""), shiftKey: k.startsWith("Shift+") }), state);

describe("point mode: arrows insert a reference after =, an operator, ( and ,", () => {
  it.each([
    ["=", "=D3"],
    ["=1+", "=1+D3"],
    ["=SUM(", "=SUM(D3"],
    ["=IF(A1,", "=IF(A1,D3"],
  ])("%s then ArrowRight", (buffer, expected) => {
    const s = key(edit(buffer), "ArrowRight");
    expect(s.buffer).toBe(expected);
    expect(s.pointing).toBe(true);
  });

  it("not after a letter or a number", () => {
    const s = key(edit("=SUM"), "ArrowDown");
    expect(s.pointing).toBe(false);
  });

  it("Shift+Arrow extends the inserted ref to a range", () => {
    const s = key(edit("=SUM("), "ArrowDown", "Shift+ArrowDown", "Shift+ArrowDown");
    expect(s.buffer).toBe("=SUM(C4:C6");
  });

  it("F2 toggles Edit and Point", () => {
    let s = edit("=A1+");
    s = key(s, "F2");
    expect(s.mode).toBe("edit");
    expect(s.pointing).toBe(true);
    s = key(s, "F2");
    expect(s.pointing).toBe(false);
  });
});

describe("point mode on a data tab: a header click inserts a structured reference", () => {
  it("a header of the same tab inserts [@Col]", () => {
    const s = reducePointHeader(edit("=", { row: 0 }), { tab: null, column: "Revenue" });
    expect(s.buffer).toBe("=[@Revenue]");
    expect(s.caret).toBe(11);
    expect(s.pointing).toBe(true);
  });

  it("a header of another tab inserts Tab[Col]; a name with a space is quoted", () => {
    expect(reducePointHeader(edit("=SUM("), { tab: "Sales", column: "Revenue" }).buffer).toBe("=SUM(Sales[Revenue]");
    expect(reducePointHeader(edit("=SUM("), { tab: "Sales 2026", column: "Unit price" }).buffer).toBe("=SUM('Sales 2026'[Unit price]");
  });

  it("a second click replaces the first instead of appending", () => {
    let s = reducePointHeader(edit("=1+"), { tab: null, column: "A" });
    s = reducePointHeader(s, { tab: null, column: "B" });
    expect(s.buffer).toBe("=1+[@B]");
  });

  it("an arrow after a header click replaces it with a cell reference", () => {
    let s = reducePointHeader(edit("=1+"), { tab: null, column: "A" });
    s = reducePointKey(s, { key: "ArrowRight" });
    expect(s.buffer).toBe("=1+D3");
  });

  it("does nothing where a reference cannot go", () => {
    const s = edit("=SUM");
    expect(reducePointHeader(s, { tab: null, column: "A" })).toBe(s);
    const plain = edit("hello");
    expect(reducePointHeader(plain, { tab: null, column: "A" })).toBe(plain);
  });

  it("escapes ] and ' in a column name", () => {
    expect(reducePointHeader(edit("="), { tab: null, column: "a]b" }).buffer).toBe("=[@a']b]");
  });
});
