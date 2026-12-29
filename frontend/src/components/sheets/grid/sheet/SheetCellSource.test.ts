import { describe, expect, it, vi } from "vitest";
import { SheetCellSource } from "./SheetCellSource";
import type { ApplyOpsResponse, CellRange, SheetCell, SheetSnapshot } from "./types";

const cell = (r: number, c: number, i: string | null, v: SheetCell["v"], f: string | null = null, s = 0): SheetCell => ({ r, c, i, v, f, s });

function snapshot(over: Partial<SheetSnapshot> = {}): SheetSnapshot {
  return {
    rows: 1000,
    cols: 26,
    cells: [cell(0, 0, "Region", { t: "s", v: "Region" }), cell(1, 1, "=1+2", { t: "n", v: "3" }, "3.00", 3)],
    styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }, { id: 3, num_fmt: "#,##0.00", b: true, i: false, u: false, h: "right" }],
    col_widths: { "0": 140 },
    row_heights: { "4": 32 },
    frozen: { rows: 1, columns: 0 },
    truncated: false, merges: [],
    ...over,
  };
}

const response = (over: Partial<ApplyOpsResponse> = {}): ApplyOpsResponse => ({
  rev: 8,
  version: 12,
  changed: [],
  styles: [],
  inverse: [],
  rows: 1000,
  cols: 26,
  reload: false,
  ...over,
});

describe("SheetCellSource: a CellSource over a sheet snapshot", () => {
  it("lists A..Z columns with stored widths and the snapshot's row count", () => {
    const source = new SheetCellSource(snapshot(), { tab: "Sheet 1" });
    expect(source.columns).toHaveLength(26);
    expect(source.columns[0]).toEqual({ id: "A", title: "A", width: 140 });
    expect(source.columns[25]!.id).toBe("Z");
    expect(source.columns[1]!.width).toBe(120);
    expect(source.rowCount()).toBe(1000);
    expect(source.rowHeight(4)).toBe(32);
    expect(source.rowHeight(5)).toBeUndefined();
    expect(source.frozen).toEqual({ rows: 1, columns: 0 });
  });

  it("keeps the grid's size when an answer carries none: a co-edited write of which nothing was left to apply", () => {
    const source = new SheetCellSource(snapshot(), { tab: "Sheet 1" });
    source.merge(response({ rows: 0, cols: 0, reload: true }));
    expect(source.rowCount()).toBe(1000);
    expect(source.columns).toHaveLength(26);
  });

  it("peeks values; an empty cell of a complete snapshot is null; outside the grid is undefined", () => {
    const source = new SheetCellSource(snapshot(), { tab: "Sheet 1" });
    expect(source.peek(0, 0)).toEqual({ t: "s", v: "Region" });
    expect(source.peek(1, 1)).toEqual({ t: "n", v: "3" });
    expect(source.peek(5, 5)).toEqual({ t: "null" });
    expect(source.peek(1000, 0)).toBeUndefined();
    expect(source.peek(0, 26)).toBeUndefined();
  });

  it("exposes the typed input, the formatted text and the style of a cell", () => {
    const source = new SheetCellSource(snapshot(), { tab: "Sheet 1" });
    expect(source.input(1, 1)).toBe("=1+2");
    expect(source.display(1, 1)).toBe("3.00");
    expect(source.display(0, 0)).toBe("Region");
    expect(source.display(9, 9)).toBe("");
    expect(source.style(1, 1)).toMatchObject({ id: 3, b: true, h: "right", num_fmt: "#,##0.00" });
    expect(source.style(0, 0)).toMatchObject({ id: 0, b: false });
    expect(source.style(9, 9)).toMatchObject({ id: 0 });
  });

  it("a truncated snapshot reads the rest through cells/read, only the rows not loaded yet", async () => {
    const readCells = vi.fn(async (range: CellRange): Promise<SheetCell[]> => [cell(range.r0, 0, "late", { t: "s", v: "late" })]);
    const source = new SheetCellSource(
      snapshot({ rows: 100_000, truncated: true, cells: [cell(0, 0, "a", { t: "s", v: "a" }), cell(2999, 0, "z", { t: "s", v: "z" })] }),
      { tab: "Sheet 1", readCells },
    );
    expect(source.peek(10, 0)).toEqual({ t: "null" }); // inside the rows the snapshot carried
    expect(source.peek(60_000, 0)).toBeUndefined(); // beyond them: not loaded
    const seen: { from: number; to: number }[] = [];
    source.subscribe(rows => seen.push(rows));
    await source.ensure(60_000, 200);
    expect(readCells).toHaveBeenCalledTimes(1);
    expect(readCells).toHaveBeenCalledWith({ r0: 60_000, c0: 0, r1: 60_199, c1: 25 }, undefined);
    expect(source.peek(60_000, 0)).toEqual({ t: "s", v: "late" });
    expect(source.peek(60_001, 0)).toEqual({ t: "null" });
    expect(seen).toEqual([{ from: 60_000, to: 60_199 }]);
    await source.ensure(60_050, 100);
    expect(readCells).toHaveBeenCalledTimes(1);
    await source.ensure(0, 100);
    expect(readCells).toHaveBeenCalledTimes(1);
  });

  it("ensure rejects with AbortError when its signal is already aborted, and reads nothing", async () => {
    const readCells = vi.fn(async () => []);
    const source = new SheetCellSource(snapshot({ truncated: true, rows: 100_000 }), { tab: "Sheet 1", readCells });
    const controller = new AbortController();
    controller.abort();
    await expect(source.ensure(90_000, 50, controller.signal)).rejects.toMatchObject({ name: "AbortError" });
    expect(readCells).not.toHaveBeenCalled();
  });

  it("merges ApplyOpsResponse.changed: new values, styles, grid growth; a cleared cell disappears", () => {
    const source = new SheetCellSource(snapshot(), { tab: "Sheet 1" });
    const seen: { from: number; to: number }[] = [];
    source.subscribe(rows => seen.push(rows));
    const outcome = source.merge(
      response({
        rows: 1200,
        changed: [cell(1, 1, "=1+3", { t: "n", v: "4" }, "4.00", 3), cell(0, 0, null, { t: "null" }), cell(7, 2, "x", { t: "s", v: "x" }, null, 9)],
        styles: [{ id: 9, num_fmt: null, b: false, i: true, u: false, h: "center" }],
      }),
    );
    expect(outcome).toEqual({ reload: false });
    expect(source.peek(1, 1)).toEqual({ t: "n", v: "4" });
    expect(source.input(1, 1)).toBe("=1+3");
    expect(source.peek(0, 0)).toEqual({ t: "null" });
    expect(source.input(0, 0)).toBe("");
    expect(source.style(7, 2)).toMatchObject({ id: 9, i: true, h: "center" });
    expect(source.rowCount()).toBe(1200);
    expect(seen).toEqual([{ from: 0, to: 7 }]);
  });

  it("ignores changed cells that belong to another sheet tab", () => {
    const source = new SheetCellSource(snapshot(), { tab: "Sheet 1" });
    source.merge(response({ changed: [{ ...cell(0, 0, "other", { t: "s", v: "other" }), tab: "Sheet 2" }, { ...cell(2, 2, "mine", { t: "s", v: "mine" }), tab: "Sheet 1" }] }));
    expect(source.input(0, 0)).toBe("Region");
    expect(source.input(2, 2)).toBe("mine");
  });

  it("reload: true touches nothing and tells the caller to re-open; replace() then swaps the snapshot", () => {
    const source = new SheetCellSource(snapshot(), { tab: "Sheet 1" });
    const seen: { from: number; to: number }[] = [];
    source.subscribe(rows => seen.push(rows));
    expect(source.merge(response({ reload: true, changed: [cell(0, 0, "no", { t: "s", v: "no" })] }))).toEqual({ reload: true });
    expect(source.input(0, 0)).toBe("Region");
    source.replace(snapshot({ cells: [cell(0, 0, "fresh", { t: "s", v: "fresh" })], rows: 50 }));
    expect(source.input(0, 0)).toBe("fresh");
    expect(source.rowCount()).toBe(50);
    expect(seen.at(-1)).toEqual({ from: 0, to: 49 });
  });

  it("shows typed text at once as pending, and the server value replaces it", () => {
    const source = new SheetCellSource(snapshot(), { tab: "Sheet 1" });
    source.setPending([{ r: 1, c: 1, input: "=1+9" }, { r: 3, c: 0, input: "hello" }]);
    expect(source.peek(3, 0)).toEqual({ t: "s", v: "hello" });
    expect(source.display(3, 0)).toBe("hello");
    expect(source.input(1, 1)).toBe("=1+9");
    expect(source.isPending(3, 0)).toBe(true);
    source.merge(response({ changed: [cell(3, 0, "hello", { t: "s", v: "hello" })] }));
    expect(source.isPending(3, 0)).toBe(false);
    expect(source.isPending(1, 1)).toBe(true);
    source.clearPending();
    expect(source.peek(1, 1)).toEqual({ t: "n", v: "3" });
    expect(source.input(1, 1)).toBe("=1+2");
  });
});

describe("SheetCellSource.selectionStats: what the status bar sums", () => {
  const n = (r: number, c: number, v: string) => cell(r, c, v, { t: "n", v });
  const s = (r: number, c: number, v: string) => cell(r, c, v, { t: "s", v });
  const make = (cells: SheetCell[], over: Partial<SheetSnapshot> = {}) => new SheetCellSource(snapshot({ cells, ...over }), { tab: "Sheet 1" });

  it("a 2x2 of 1, 2, 'x' and an empty cell: sum 3, 2 numeric, count 3", () => {
    const source = make([n(0, 0, "1"), n(0, 1, "2"), s(1, 0, "x")]);
    expect(source.selectionStats({ r0: 0, c0: 0, r1: 1, c1: 1 })).toEqual({ count: 3, numeric: 2, sum: "3", complete: true });
  });

  it("text that looks numeric ('1,200', '5') is counted but never summed", () => {
    const source = make([s(0, 0, "1,200"), s(0, 1, "5"), n(1, 0, "7")]);
    const stats = source.selectionStats({ r0: 0, c0: 0, r1: 1, c1: 1 });
    expect(stats).toMatchObject({ count: 3, numeric: 1, sum: "7" });
  });

  it("-0 and 1e21 are numbers; a sum of negative zeros is 0, not -0", () => {
    const source = make([n(0, 0, "-0"), n(0, 1, "-0"), n(1, 0, "1e21")]);
    const stats = source.selectionStats({ r0: 0, c0: 0, r1: 0, c1: 1 });
    expect(stats.sum).toBe("0");
    expect(source.selectionStats({ r0: 1, c0: 0, r1: 1, c1: 0 }).sum).toBe("1000000000000000000000");
  });

  it("sums decimal strings exactly: 0.1 + 0.2 is 0.3", () => {
    const source = make([n(0, 0, "0.1"), n(0, 1, "0.2")]);
    expect(source.selectionStats({ r0: 0, c0: 0, r1: 0, c1: 1 })).toEqual({ count: 2, numeric: 2, sum: "0.3", complete: true });
  });

  it("sums 20-digit decimals without rounding them to a double", () => {
    const source = make([n(0, 0, "12345678901234567890.12"), n(1, 0, "0.01"), n(2, 0, "-0.13")]);
    expect(source.selectionStats({ r0: 0, c0: 0, r1: 2, c1: 0 }).sum).toBe("12345678901234567890");
    expect(source.selectionStats({ r0: 0, c0: 0, r1: 1, c1: 0 }).sum).toBe("12345678901234567890.13");
  });

  it("a number cell that is not a finite decimal is counted, not summed", () => {
    const source = make([n(0, 0, "1"), n(0, 1, "NaN"), n(1, 0, "2")]);
    expect(source.selectionStats({ r0: 0, c0: 0, r1: 1, c1: 1 })).toMatchObject({ count: 3, numeric: 2, sum: "3" });
  });

  it("a selection reaching rows a truncated snapshot did not load is not complete", () => {
    const source = make([n(0, 0, "1"), n(1, 0, "2"), n(2, 0, "3")], { rows: 100000, truncated: true });
    expect(source.selectionStats({ r0: 0, c0: 0, r1: 1, c1: 0 }).complete).toBe(true);
    const wide = source.selectionStats({ r0: 0, c0: 0, r1: 99999, c1: 0 });
    expect(wide.complete).toBe(false);
    expect(wide.count).toBeGreaterThan(0);
  });

  it("a whole-sheet selection reads the stored cells, not every cell address", () => {
    const source = make([n(5, 5, "4"), n(900, 20, "6")]);
    expect(source.selectionStats({ r0: 0, c0: 0, r1: 999, c1: 25 })).toEqual({ count: 2, numeric: 2, sum: "10", complete: true });
  });

  it("typed text still pending counts as a cell and is not summed", () => {
    const source = make([n(0, 0, "1")]);
    source.setPending([{ r: 0, c: 1, input: "9" }]);
    const stats = source.selectionStats({ r0: 0, c0: 0, r1: 0, c1: 1 });
    expect(stats).toMatchObject({ count: 2, numeric: 1, sum: "1" });
  });
});

describe("SheetCellSource: sizes go with inserted and deleted lines", () => {
  const sized = () => new SheetCellSource(snapshot({ row_heights: { "0": 30, "1": 30, "4": 32 }, col_widths: { "0": 140, "2": 50 } }), { tab: "Sheet 1" });

  it("a new row has the default height and those below keep theirs", () => {
    const source = sized();
    source.applyLayout([{ op: "insert_rows", at: 1, count: 2 }]);
    expect(source.sizedRows()).toEqual({ "0": 30, "3": 30, "6": 32 });
    source.applyLayout([{ op: "delete_rows", at: 1, count: 2 }]);
    expect(source.sizedRows()).toEqual({ "0": 30, "1": 30, "4": 32 });
  });

  it("a deleted row takes its height along, in the order of the ops", () => {
    const source = sized();
    source.applyLayout([{ op: "delete_rows", at: 0, count: 2 }, { op: "resize", rows: { "2": 40 } }]);
    expect(source.sizedRows()).toEqual({ "2": 40 });
  });

  it("columns do the same, and the grid's own list follows", () => {
    const source = sized();
    source.applyLayout([{ op: "insert_cols", at: 1, count: 1 }]);
    expect(source.columns.slice(0, 4).map(c => c.width)).toEqual([140, 120, 120, 50]);
    source.applyLayout([{ op: "delete_cols", at: 0, count: 1 }]);
    expect(source.columns.slice(0, 3).map(c => c.width)).toEqual([120, 120, 50]);
  });

  it("an edit of another sheet moves nothing here", () => {
    const source = sized();
    source.applyLayout([{ op: "insert_rows", tab: "Sheet 2", at: 0, count: 1 }]);
    expect(source.sizedRows()).toEqual({ "0": 30, "1": 30, "4": 32 });
  });
});
