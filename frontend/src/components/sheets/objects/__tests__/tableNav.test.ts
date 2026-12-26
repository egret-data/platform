import { describe, expect, it } from "vitest";
import type { CellRange } from "@/api/generated/model";
import { clampHostRange, entryCell, hostRowOf, stopBefore, tableKey, type TableView } from "../tableNav";
import { crossedBy, notCopiedText, withoutTables } from "../mixedCopy";

/** A table at C3 of five rows and three columns: caption row 2, header row 3, data rows 4 to 8, columns 2 to 4. */
const F: CellRange = { r0: 2, c0: 2, r1: 8, c1: 4 };
const V: TableView = { firstRow: 0, lastRow: 4, rows: 1000, cols: 3 };
const DEEP: TableView = { firstRow: 100, lastRow: 104, rows: 1000, cols: 3 };
const SHEET = { rows: 100, cols: 26 };
const key = (k: string, at: [number, number], view = V, more: object = {}, f = F, sheet = SHEET) => tableKey({ key: k, ...more }, { row: at[0], col: at[1] }, view, f, sheet);

describe("the keyboard contract, in the table", () => {
  it.each([
    ["ArrowDown", [1, 1], { to: "table", row: 2, col: 1 }],
    ["ArrowUp", [1, 1], { to: "table", row: 0, col: 1 }],
    ["ArrowLeft", [1, 1], { to: "table", row: 1, col: 0 }],
    ["ArrowRight", [1, 1], { to: "table", row: 1, col: 2 }],
    ["ArrowUp", [0, 1], { to: "host", r: 1, c: 3 }],
    ["ArrowLeft", [2, 0], { to: "host", r: 6, c: 1 }],
    ["ArrowRight", [2, 2], { to: "host", r: 6, c: 5 }],
    ["ArrowDown", [4, 1], { to: "scroll" }],
    ["Enter", [1, 1], { to: "table", row: 2, col: 1 }],
    ["Enter", [4, 1], { to: "scroll" }],
    ["Escape", [3, 2], { to: "host", r: 9, c: 2 }],
    ["Tab", [2, 0], { to: "host", r: 6, c: 5 }],
  ] as const)("%s at %j", (k, at, to) => {
    expect(key(k, [...at])).toEqual(to);
  });

  it("Shift+Tab leaves on the left, Shift+Enter goes up and stays in", () => {
    expect(key("Tab", [2, 2], V, { shiftKey: true })).toEqual({ to: "host", r: 6, c: 1 });
    expect(key("Enter", [2, 2], V, { shiftKey: true })).toEqual({ to: "table", row: 1, col: 2 });
    expect(key("Enter", [0, 2], V, { shiftKey: true })).toEqual({ to: "table", row: 0, col: 2 });
  });

  it("↓ and Enter on the source's last row stay there; while the rows are not counted the table scrolls on", () => {
    const end: TableView = { firstRow: 995, lastRow: 999, rows: 1000, cols: 3 };
    expect(key("ArrowDown", [999, 0], end)).toEqual({ to: "stay" });
    expect(key("Enter", [999, 0], end)).toEqual({ to: "stay" });
    expect(key("ArrowDown", [999, 0], { ...end, rows: null })).toEqual({ to: "scroll" });
    expect(key("ArrowDown", [0, 0], { firstRow: 0, lastRow: 0, rows: 0, cols: 1 })).toEqual({ to: "stay" });
  });

  it("↑ in a scrolled table goes on up through the rows; only the source's first row leads out", () => {
    expect(key("ArrowUp", [100, 0], DEEP)).toEqual({ to: "table", row: 99, col: 0 });
  });

  it("left and right leave at the row the cell is drawn on, also when it was scrolled out of the box", () => {
    expect(key("ArrowLeft", [103, 0], DEEP)).toEqual({ to: "host", r: 7, c: 1 });
    expect(hostRowOf(5, DEEP, F)).toBe(4);
    expect(hostRowOf(500, DEEP, F)).toBe(8);
  });

  it("with more columns than the box: → goes through them all, ↑ from a far one leads to the box's last column", () => {
    const wide = { ...V, cols: 9 };
    expect(key("ArrowRight", [0, 2], wide)).toEqual({ to: "table", row: 0, col: 3 });
    expect(key("ArrowRight", [0, 8], wide)).toEqual({ to: "host", r: 4, c: 5 });
    expect(key("ArrowUp", [0, 8], wide)).toEqual({ to: "host", r: 1, c: 4 });
  });

  it("a table at A1 has nothing above it or on its left; one at the end of the sheet nothing below or on its right", () => {
    const first: CellRange = { r0: 0, c0: 0, r1: 6, c1: 2 };
    expect(key("ArrowUp", [0, 0], V, {}, first)).toEqual({ to: "stay" });
    expect(key("ArrowLeft", [0, 0], V, {}, first)).toEqual({ to: "stay" });
    expect(key("Tab", [3, 2], V, { shiftKey: true }, first)).toEqual({ to: "table", row: 3, col: 0 });
    const last: CellRange = { r0: 93, c0: 23, r1: 99, c1: 25 };
    expect(key("ArrowRight", [1, 2], V, {}, last)).toEqual({ to: "stay" });
    expect(key("Tab", [1, 0], V, {}, last)).toEqual({ to: "table", row: 1, col: 2 });
    expect(key("Escape", [1, 1], V, {}, last)).toEqual({ to: "table", row: 4, col: 0 });
  });

  it("everything else is not the contract's: Shift+arrows, modifiers, letters, and a word being composed", () => {
    expect(key("ArrowUp", [0, 0], V, { shiftKey: true })).toBeNull();
    for (const m of ["ctrlKey", "metaKey", "altKey"]) expect(key("ArrowUp", [0, 0], V, { [m]: true })).toBeNull();
    expect(key("a", [0, 0])).toBeNull();
    expect(key("Enter", [0, 0], V, { isComposing: true })).toBeNull();
  });
});

describe("the keyboard contract, into the table", () => {
  it("the nearest cell on screen: from above, the sides and below", () => {
    expect(entryCell({ r: 2, c: 3 }, V, F)).toEqual({ row: 0, col: 1 });
    expect(entryCell({ r: 3, c: 2 }, V, F)).toEqual({ row: 0, col: 0 });
    expect(entryCell({ r: 6, c: 4 }, V, F)).toEqual({ row: 2, col: 2 });
    expect(entryCell({ r: 8, c: 2 }, V, F)).toEqual({ row: 4, col: 0 });
    expect(entryCell({ r: 6, c: 4 }, DEEP, F)).toEqual({ row: 102, col: 2 });
  });
  it("a source with fewer rows or columns than the box: its last ones", () => {
    expect(entryCell({ r: 8, c: 4 }, { firstRow: 0, lastRow: 1, rows: 2, cols: 1 }, F)).toEqual({ row: 1, col: 0 });
    expect(entryCell({ r: 8, c: 4 }, { firstRow: 0, lastRow: 0, rows: 0, cols: 1 }, F)).toEqual({ row: 0, col: 0 });
  });
});

describe("a selection stops at a table", () => {
  const range = (r0: number, c0: number, r1: number, c1: number): CellRange => ({ r0, c0, r1, c1 });
  it("from each side, at its edge", () => {
    expect(clampHostRange({ r: 0, c: 3 }, range(0, 3, 12, 3), [F])).toEqual(range(0, 3, 1, 3));
    expect(clampHostRange({ r: 12, c: 3 }, range(0, 3, 12, 3), [F])).toEqual(range(9, 3, 12, 3));
    expect(clampHostRange({ r: 5, c: 0 }, range(5, 0, 5, 9), [F])).toEqual(range(5, 0, 5, 1));
    expect(clampHostRange({ r: 5, c: 9 }, range(5, 0, 5, 9), [F])).toEqual(range(5, 5, 5, 9));
  });
  it("across a corner it keeps the larger part", () => {
    expect(clampHostRange({ r: 0, c: 0 }, range(0, 0, 20, 4), [F])).toEqual(range(0, 0, 20, 1));
    expect(clampHostRange({ r: 0, c: 0 }, range(0, 0, 8, 20), [F])).toEqual(range(0, 0, 1, 20));
  });
  it("two tables side by side, one after the other; a range that meets none is left alone", () => {
    const G = range(2, 5, 8, 7);
    expect(clampHostRange({ r: 5, c: 9 }, range(5, 0, 5, 9), [F, G])).toEqual(range(5, 8, 5, 9));
    expect(clampHostRange({ r: 0, c: 0 }, range(0, 0, 1, 9), [F, G])).toEqual(range(0, 0, 1, 9));
  });
  it("begun under the table (named in the name box), that table does not cut it", () => {
    expect(clampHostRange({ r: 4, c: 3 }, range(4, 3, 12, 3), [F])).toEqual(range(4, 3, 12, 3));
  });
  it("a jump to the data's edge ends on the last cell before it, in every direction", () => {
    expect(stopBefore({ r: 0, c: 3 }, { r: 99, c: 3 }, [F])).toEqual({ r: 1, c: 3 });
    expect(stopBefore({ r: 50, c: 3 }, { r: 0, c: 3 }, [F])).toEqual({ r: 9, c: 3 });
    expect(stopBefore({ r: 5, c: 0 }, { r: 5, c: 25 }, [F])).toEqual({ r: 5, c: 1 });
    expect(stopBefore({ r: 5, c: 20 }, { r: 5, c: 0 }, [F])).toEqual({ r: 5, c: 5 });
    expect(stopBefore({ r: 0, c: 0 }, { r: 99, c: 0 }, [F])).toEqual({ r: 99, c: 0 });
  });
});

describe("a copy across tables", () => {
  const style = { id: 1, num_fmt: "0", b: true, i: false, u: false, h: null };
  const source = { peek: () => ({ t: "n" as const, v: "1" }), input: () => "=1", display: () => "1", style: () => style };
  const T = { name: "Orders", range: F };
  it("nothing under the table is read, everything beside it is", () => {
    const read = withoutTables(source, [T]);
    expect([read.peek(8, 4), read.input(8, 4), read.display(8, 4), read.style(8, 4).b]).toEqual([{ t: "null" }, "", "", false]);
    expect([read.peek(9, 4), read.input(9, 4), read.display(9, 4), read.style(9, 4).b]).toEqual([{ t: "n", v: "1" }, "=1", "1", true]);
    expect(withoutTables(source, [])).toBe(source);
  });
  it("names the tables that were crossed", () => {
    expect(crossedBy({ r0: 0, c0: 0, r1: 1, c1: 9 }, [T])).toEqual([]);
    expect(notCopiedText(crossedBy({ r0: 0, c0: 0, r1: 2, c1: 9 }, [T]))).toBe('Table "Orders" was not copied. Select inside it to copy its rows.');
    expect(notCopiedText([T, { ...T, name: "Items" }])).toBe('Tables "Orders" and "Items" were not copied. Select inside one to copy its rows.');
    expect(notCopiedText([])).toBeNull();
  });
});
