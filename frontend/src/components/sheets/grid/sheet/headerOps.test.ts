import { describe, expect, it } from "vitest";
import { SheetCellSource } from "./SheetCellSource";
import { autofitWidths, clampSize, headerOps } from "./headerOps";
import type { SheetSnapshot } from "./types";

const frozen = { rows: 1, columns: 2 };

describe("headerOps: row and column header menus", () => {
  it("insert above/below and left/right use the selected span", () => {
    expect(headerOps("insert_before", { axis: "row", from: 4, to: 6 }, frozen)).toEqual([{ op: "insert_rows", at: 4, count: 3 }]);
    expect(headerOps("insert_after", { axis: "row", from: 4, to: 6 }, frozen)).toEqual([{ op: "insert_rows", at: 7, count: 3 }]);
    expect(headerOps("insert_before", { axis: "col", from: 2, to: 2 }, frozen)).toEqual([{ op: "insert_cols", at: 2, count: 1 }]);
    expect(headerOps("insert_after", { axis: "col", from: 2, to: 3 }, frozen)).toEqual([{ op: "insert_cols", at: 4, count: 2 }]);
  });

  it("delete removes the selected span", () => {
    expect(headerOps("delete", { axis: "row", from: 4, to: 5 }, frozen)).toEqual([{ op: "delete_rows", at: 4, count: 2 }]);
    expect(headerOps("delete", { axis: "col", from: 0, to: 0 }, frozen)).toEqual([{ op: "delete_cols", at: 0, count: 1 }]);
  });

  it("hide sets the size of every selected line to 0; unhide restores a default size", () => {
    expect(headerOps("hide", { axis: "col", from: 3, to: 5 }, frozen)).toEqual([{ op: "resize", cols: { "3": 0, "4": 0, "5": 0 } }]);
    expect(headerOps("hide", { axis: "row", from: 7, to: 7 }, frozen)).toEqual([{ op: "resize", rows: { "7": 0 } }]);
    expect(headerOps("unhide", { axis: "col", from: 3, to: 4 }, frozen)).toEqual([{ op: "resize", cols: { "3": 120, "4": 120 } }]);
    expect(headerOps("unhide", { axis: "row", from: 7, to: 7 }, frozen)).toEqual([{ op: "resize", rows: { "7": 21 } }]);
  });

  it("freeze up to a line keeps the other axis as it is; freezing nothing is 0", () => {
    expect(headerOps("freeze_to", { axis: "col", from: 4, to: 4 }, frozen)).toEqual([{ op: "freeze", rows: 1, columns: 5 }]);
    expect(headerOps("freeze_to", { axis: "row", from: 2, to: 2 }, frozen)).toEqual([{ op: "freeze", rows: 3, columns: 2 }]);
    expect(headerOps("unfreeze", { axis: "row", from: 0, to: 0 }, frozen)).toEqual([{ op: "freeze", rows: 0, columns: 0 }]);
  });
});

describe("headerOps: resizing", () => {
  it("clamps a dragged size so a drag cannot hide a line by accident", () => {
    expect(clampSize("col", 3)).toBe(24);
    expect(clampSize("col", 160)).toBe(160);
    expect(clampSize("col", 9_999)).toBe(2000);
    expect(clampSize("row", 2)).toBe(12);
  });

  const snap = (over: Partial<SheetSnapshot> = {}): SheetSnapshot => ({
    rows: 100, cols: 26, styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [],
    cells: [
      { r: 0, c: 0, i: "short", v: { t: "s", v: "short" }, f: null, s: 0 },
      { r: 1, c: 0, i: "a much longer sentence", v: { t: "s", v: "a much longer sentence" }, f: null, s: 0 },
      { r: 1, c: 1, i: "=1/3", v: { t: "n", v: "0.333" }, f: "0.33", s: 0 },
    ],
    ...over,
  });

  it("double-click autofit measures the widest displayed text of the loaded cells plus padding", () => {
    const source = new SheetCellSource(snap(), { tab: "T" });
    const measure = (text: string) => text.length * 7;
    expect(autofitWidths(source, [0, 1], measure)).toEqual({ "0": 22 * 7 + 16, "1": 4 * 7 + 16 });
  });

  it("autofit measures each text in its cell's own font", () => {
    const base = snap();
    const source = new SheetCellSource({ ...base, styles: [...base.styles, { id: 7, num_fmt: null, b: true, i: false, u: false, h: null, size: 20 }], cells: [{ r: 0, c: 0, i: "12345", v: { t: "n", v: "12345" }, f: "12,345", s: 7 }, { r: 1, c: 0, i: "1234567", v: { t: "n", v: "1234567" }, f: null, s: 0 }] }, { tab: "T" });
    expect(autofitWidths(source, [0], (text, style) => text.length * (style.b ? 20 : 7))).toEqual({ "0": 6 * 20 + 16 });
    // What a conditional formatting rule makes bold is wider too.
    expect(autofitWidths(source, [0], (text, style) => text.length * (style.b ? 20 : 7), (row, col) => ({ ...source.style(row, col), b: true }))).toEqual({ "0": 7 * 20 + 16 });
  });

  it("an empty column fits to the default width and a huge text is capped", () => {
    const source = new SheetCellSource(snap({ cells: [{ r: 0, c: 0, i: "x", v: { t: "s", v: "x".repeat(900) }, f: null, s: 0 }] }), { tab: "T" });
    expect(autofitWidths(source, [0, 5], () => 5000)).toEqual({ "0": 600, "5": 120 });
  });

  it("only loaded cells count: a truncated sheet's unread rows are ignored", () => {
    const source = new SheetCellSource(snap({ rows: 100_000, truncated: true, cells: [{ r: 0, c: 0, i: "ab", v: { t: "s", v: "ab" }, f: null, s: 0 }] }), { tab: "T" });
    expect(autofitWidths(source, [0], t => t.length * 7)).toEqual({ "0": 40 });
  });
});
