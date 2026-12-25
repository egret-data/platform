import { describe, expect, it, vi } from "vitest";
import { SheetCellSource } from "./SheetCellSource";
import type { SheetCell, SheetSnapshot } from "./types";

const cell = (r: number, c: number, text: string, s = 0): SheetCell => ({ r, c, i: text, v: { t: "s", v: text }, f: null, s });
const PLAIN = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };

function snapshot(cells: SheetCell[]): SheetSnapshot {
  return { rows: 100, cols: 3, cells, styles: [PLAIN], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, merges: [], truncated: false };
}

describe("SheetCellSource.refreshVisible (live view)", () => {
  it("does nothing before the grid has asked for a range", async () => {
    const read = vi.fn(async () => [] as SheetCell[]);
    const source = new SheetCellSource(snapshot([cell(0, 0, "a")]), { tab: "T", readCells: read });
    expect(await source.refreshVisible()).toBe(false);
    expect(read).not.toHaveBeenCalled();
  });

  it("reads the last range again, swaps changed cells in, drops one the editor emptied, and leaves rows outside alone", async () => {
    const read = vi.fn(async () => [cell(1, 0, "new")]);
    const source = new SheetCellSource(snapshot([cell(0, 0, "keep"), cell(1, 0, "old"), cell(2, 1, "gone"), cell(50, 0, "far")]), { tab: "T", readCells: read });
    await source.ensure(0, 3);
    const seen: { from: number; to: number }[] = [];
    source.subscribe(r => seen.push(r));
    await source.refreshVisible();
    expect(read).toHaveBeenCalledWith({ r0: 0, c0: 0, r1: 2, c1: 2 }, undefined);
    expect(source.display(1, 0)).toBe("new");
    expect(source.display(2, 1)).toBe("");
    expect(source.display(0, 0)).toBe(""); // the answer is the truth for the rows it covers: a reader's mask hides this cell
    expect(source.display(50, 0)).toBe("far");
    expect(seen).toEqual([{ from: 0, to: 2 }]);
  });

  it("keeps the text a person is typing and does not change anything when the read fails or is aborted", async () => {
    let fail = false;
    const read = vi.fn(async () => {
      if (fail) throw new Error("network");
      return [cell(0, 0, "server")];
    });
    const source = new SheetCellSource(snapshot([cell(0, 0, "mine")]), { tab: "T", readCells: read });
    await source.ensure(0, 2);
    source.setPending([{ r: 0, c: 0, input: "typing" }]);
    await source.refreshVisible();
    expect(source.input(0, 0)).toBe("typing");
    source.clearPending();
    expect(source.input(0, 0)).toBe("server");
    fail = true;
    await expect(source.refreshVisible()).rejects.toThrow("network");
    expect(source.input(0, 0)).toBe("server");
    const ctl = new AbortController();
    fail = false;
    ctl.abort();
    await expect(source.refreshVisible(ctl.signal)).rejects.toBeDefined();
  });

  it("says when an answered cell has a style this source does not know", async () => {
    const read = vi.fn(async () => [cell(0, 0, "x", 7)]);
    const source = new SheetCellSource(snapshot([]), { tab: "T", readCells: read });
    await source.ensure(0, 2);
    expect(await source.refreshVisible()).toBe(true);
  });

  it("two readers with different answers for the same range each show only their own", async () => {
    const full = new SheetCellSource(snapshot([]), { tab: "T", readCells: async () => [cell(0, 0, "North"), cell(1, 0, "South"), cell(1, 1, "123.45")] });
    const masked = new SheetCellSource(snapshot([]), { tab: "T", readCells: async () => [cell(0, 0, "North"), cell(1, 1, "***")] });
    await Promise.all([full.ensure(0, 3), masked.ensure(0, 3)]);
    await Promise.all([full.refreshVisible(), masked.refreshVisible()]);
    expect(full.display(1, 0)).toBe("South");
    expect(full.display(1, 1)).toBe("123.45");
    expect(masked.display(1, 0)).toBe("");
    expect(masked.display(1, 1)).toBe("***");
  });
});
