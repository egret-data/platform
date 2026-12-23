// @vitest-environment node
import { CompactSelection } from "@glide-grid";
import { describe, expect, it } from "vitest";
import { SheetCellSource } from "../../sheet/SheetCellSource";
import type { SheetSnapshot } from "../../sheet/types";
import { copyPayload, planRange, sheetCopyGrid, sheetCopyPayload } from "../copySelection";
import { readOrigin, recallCopy, type EgretOrigin } from "../egretAttrs";
import { parseClipboard, serializeExcelHtml } from "../excelHtml";
import type { ClipboardCell } from "../tsv";

const snapshot: SheetSnapshot = {
  rows: 10,
  cols: 4,
  cells: [
    { r: 0, c: 0, i: "=SUM(B1:B2)", v: { t: "n", v: "3" }, f: "3.00", s: 1 },
    { r: 0, c: 1, i: "1", v: { t: "n", v: "1" }, f: "1", s: 0 },
    { r: 1, c: 0, i: "'=1+1", v: { t: "s", v: "=1+1" }, f: "=1+1", s: 0 },
    { r: 1, c: 1, i: "2", v: { t: "n", v: "2" }, f: "2", s: 0 },
  ],
  styles: [{ id: 1, num_fmt: "0.00", b: true, i: false, u: false, h: null }],
  col_widths: {},
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  truncated: false, merges: [],
};

const text = (v: string): ClipboardCell => ({ value: { t: "s", v }, display: v });

describe("copy out of a sheet tab", () => {
  it.each(["=cmd|' /C calc'!A0", "+1+1", "-2+3", "@SUM(1)", "\t=1", "\r=1"])("marks the text %j as text for Excel (x:str, mso-number-format \\@)", value => {
    const html = serializeExcelHtml({ cells: [[text(value)]] });
    expect(html).toMatch(/x:str="/);
    expect(html).toMatch(/mso-number-format:'\\@'/);
  });

  it("leaves real formulas and plain text unmarked", () => {
    const html = serializeExcelHtml({ cells: [[{ value: { t: "n", v: "2" }, display: "2", formula: "=1+1" }, text("plain")]] });
    expect(html).not.toMatch(/x:str/);
  });

  it("keeps the TSV flavour as S1 wrote it", () => {
    const { text: tsv } = copyPayload({ cells: [[text("=1+1"), text("a")]] });
    expect(tsv).toBe("'=1+1\ta");
  });

  it("reads values, formulas, formats and bold from the tab", () => {
    const source = new SheetCellSource(snapshot, { tab: "plan" });
    const { grid, inputs } = sheetCopyGrid(source, { r0: 0, c0: 0, r1: 1, c1: 1 })!;
    expect(inputs).toEqual([["=SUM(B1:B2)", "1"], ["'=1+1", "2"]]);
    expect(grid.cells[0]![0]).toEqual({ value: { t: "n", v: "3" }, display: "3.00", formula: "=SUM(B1:B2)", format: "0.00", bold: true });
    expect(grid.cells[1]![0]).toEqual({ value: { t: "s", v: "=1+1" }, display: "=1+1" });
  });

  it("writes the Egret origin with the inputs and the source range, and remembers the copy", () => {
    const source = new SheetCellSource(snapshot, { tab: "plan" });
    const range = { r0: 0, c0: 0, r1: 1, c1: 1 };
    const { grid, inputs } = sheetCopyGrid(source, range)!;
    const origin: EgretOrigin = { ws: "acme", workbook: "wb1", tab: "plan", kind: "sheet", range, inputs };
    const payload = sheetCopyPayload(grid, origin);
    expect(readOrigin(payload.html)).toEqual(origin);
    expect(payload.html).toMatch(/x:str="=1\+1"/);
    expect(recallCopy(payload.text)).toEqual(origin);
    expect(parseClipboard(payload).cells[1]![0]!.value).toEqual({ t: "s", v: "=1+1" });
  });

  it("returns null for a range whose rows are not loaded yet", () => {
    const source = new SheetCellSource({ ...snapshot, truncated: true, rows: 100 }, { tab: "plan" });
    expect(sheetCopyGrid(source, { r0: 50, c0: 0, r1: 51, c1: 0 })).toBeNull();
  });

  it("a data-tab copy carries its origin so a sheet tab can tell (decision O2)", () => {
    const origin: EgretOrigin = { ws: "acme", workbook: "wb1", tab: "orders", kind: "data", range: { r0: 0, c0: 0, r1: 0, c1: 0 } };
    const payload = copyPayload({ cells: [[text("EU")]] }, undefined, undefined, origin);
    expect(readOrigin(payload.html)).toEqual(origin);
  });

  it("bounds a data-tab copy plan for the origin range", () => {
    expect(planRange({ cols: [2, 0, 3], rows: { from: 5, to: 9 }, cells: 12 })).toEqual({ r0: 5, c0: 0, r1: 8, c1: 3 });
    const rows = CompactSelection.fromSingleSelection(4).add(7);
    expect(planRange({ cols: [1], rows, cells: 2 })).toEqual({ r0: 4, c0: 1, r1: 7, c1: 1 });
  });
});
