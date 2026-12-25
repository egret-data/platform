import { describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { contextTarget, cellFontStyle, drawUnderline } from "./cellPaint";
import { createReadCells } from "./readCells";
import { SHEET_TOO_LARGE_TEXT, sheetOpsErrorText } from "./sheetOpsErrors";
import { headerOps } from "./headerOps";
import { DEFAULT_COL_WIDTH, SheetCellSource } from "./SheetCellSource";
import type { ApplyOpsResponse, SheetCell, SheetSnapshot } from "./types";

const plain = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null } as const;
const snap = (over: Partial<SheetSnapshot> = {}): SheetSnapshot => ({ rows: 100, cols: 26, cells: [], styles: [plain], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [], ...over });
const reply = (over: Partial<ApplyOpsResponse> = {}): ApplyOpsResponse => ({ rev: 1, version: 1, changed: [], styles: [], inverse: [], rows: 100, cols: 26, reload: false, ...over });
const cell = (r: number, c: number, over: Partial<SheetCell> = {}): SheetCell => ({ r, c, i: "x", v: { t: "s", v: "x" }, f: null, s: 0, ...over });

describe("B6 contract: changed cells and tabs", () => {
  it("a cell without `tab` (absent or null) goes to the open tab", () => {
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    source.merge(reply({ changed: [cell(0, 0), cell(1, 0, { tab: null })] }));
    expect(source.input(0, 0)).toBe("x");
    expect(source.input(1, 0)).toBe("x");
  });
  it("a cell of another tab is skipped; one naming this tab is kept", () => {
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    source.merge(reply({ changed: [cell(0, 0, { tab: "Other" }), cell(1, 0, { tab: "Sheet 1" })] }));
    expect(source.input(0, 0)).toBe("");
    expect(source.input(1, 0)).toBe("x");
  });
});

describe("B6 contract: reload, errors, defaults", () => {
  it("reload: true empties the cache and re-reads the visible range", async () => {
    const readCells = vi.fn(async () => [cell(2, 0, { i: "fresh", v: { t: "s", v: "fresh" } })]);
    const source = new SheetCellSource(snap({ cells: [cell(2, 0, { i: "old", v: { t: "s", v: "old" } })] }), { tab: "Sheet 1", readCells });
    await source.ensure(0, 10);
    const out = source.merge(reply({ reload: true, rows: 120 }));
    expect(out.reload).toBe(true);
    expect(source.rowCount()).toBe(120);
    expect(source.peek(2, 0)).toBeUndefined();
    await source.reloadVisible();
    expect(readCells).toHaveBeenCalledWith({ r0: 0, c0: 0, r1: 9, c1: 25 }, undefined);
    expect(source.input(2, 0)).toBe("fresh");
  });
  it("an error cell exposes its message `m`", () => {
    const source = new SheetCellSource(snap({ cells: [cell(0, 0, { v: { t: "e", v: "#DIV/0!", m: "Division by zero" } }), cell(1, 0, { v: { t: "e", v: "#N/A" } })] }), { tab: "Sheet 1" });
    expect(source.errorMessage(0, 0)).toBe("Division by zero");
    expect(source.errorMessage(1, 0)).toBeNull();
    expect(source.errorMessage(5, 5)).toBeNull();
  });
  it("defaults are 120px wide columns and 21px rows", () => {
    expect(DEFAULT_COL_WIDTH).toBe(120);
    expect(new SheetCellSource(snap(), { tab: "t" }).columns[1]!.width).toBe(120);
    expect(headerOps("unhide", { axis: "row", from: 1, to: 1 }, { rows: 0, columns: 0 })).toEqual([{ op: "resize", rows: { "1": 21 } }]);
  });
  it("plain messages for 413, 503, 400 invalid_op and 410", () => {
    expect(sheetOpsErrorText(new ApiError(413, "raw", "sheet_too_large"), "f")).toMatch(/too many filled cells|too large/i);
    expect(sheetOpsErrorText(new ApiError(503, "raw", "sheet_eval_timeout"), "f")).toMatch(/took too long/i);
    expect(sheetOpsErrorText(new ApiError(400, "raw", "invalid_op", { details: { index: 2, reason: "range is outside the sheet" } }), "f")).toBe("Change 3 could not be applied: range is outside the sheet.");
    expect(sheetOpsErrorText(new ApiError(410, "raw", "session_expired"), "f")).toMatch(/expired/i);
    expect(sheetOpsErrorText(new ApiError(500, "boom"), "fallback")).toMatch(/went wrong/i);
  });
  it("a 413 says the server's limit and the count from the error body", () => {
    const touched = new ApiError(413, "One change can touch 100,000 cells; this one touches 120,000", "sheet_too_large", {
      code: "sheet_too_large",
      details: { limit: 100000, would: 120000 },
    });
    expect(sheetOpsErrorText(touched, "f")).toBe(
      "Not saved: this change touches 120,000 cells, more than the 100,000 cells one change can touch at once. Change a smaller range.",
    );
    const filled = new ApiError(413, "This workbook can hold 200,000 filled cells; this change would make 213,400", "sheet_too_large", {
      code: "sheet_too_large",
      details: { limit: 200000, would: 213400 },
    });
    expect(sheetOpsErrorText(filled, "f")).toBe(
      "Not saved: this workbook can hold 200,000 filled cells and this change would make 213,400. Remove some content, then try again.",
    );
    // `details.kind` wins over the message; the message is only the fallback when kind is absent or unknown.
    const kindTouched = new ApiError(413, "This workbook can hold 200,000 filled cells", "sheet_too_large", { details: { limit: 100000, would: 120000, kind: "touched" } });
    expect(sheetOpsErrorText(kindTouched, "f")).toMatch(/touches 120,000 cells/);
    const kindFilled = new ApiError(413, "One change can touch 100,000 cells", "sheet_too_large", { details: { limit: 200000, would: 213400, kind: "filled" } });
    expect(sheetOpsErrorText(kindFilled, "f")).toMatch(/can hold 200,000 filled cells/);
    const kindUnknown = new ApiError(413, "One change can touch 100,000 cells", "sheet_too_large", { details: { limit: 100000, would: 120000, kind: "other" } });
    expect(sheetOpsErrorText(kindUnknown, "f")).toMatch(/touches 120,000 cells/);
    // Without numbers in the body the sentence stays general.
    expect(sheetOpsErrorText(new ApiError(413, "raw", "sheet_too_large", { details: { limit: "x" } }), "f")).toBe(SHEET_TOO_LARGE_TEXT);
  });
});

describe("S3: cells/read, ensure, hide/show, context menu, paint", () => {
  it("readCells posts the range with the session and reopens once on 410", async () => {
    const post = vi.fn();
    post.mockRejectedValueOnce(new ApiError(410, "gone", "session_expired")).mockResolvedValueOnce({ cells: [cell(3, 0)] });
    const reopen = vi.fn(async () => "s2");
    let session: string | null = "s1";
    const read = createReadCells({ post: async (body, signal) => post(body, signal), getSession: () => session, reopen: async () => { session = await reopen(); return session; } });
    const cells = await read({ r0: 3, c0: 0, r1: 4, c1: 1 });
    expect(cells).toHaveLength(1);
    expect(post.mock.calls[0]![0]).toEqual({ session: "s1", range: { r0: 3, c0: 0, r1: 4, c1: 1 } });
    expect(post.mock.calls[1]![0]).toEqual({ session: "s2", range: { r0: 3, c0: 0, r1: 4, c1: 1 } });
    expect(reopen).toHaveBeenCalledTimes(1);
  });
  it("readCells does not loop on a second 410", async () => {
    const post = vi.fn().mockRejectedValue(new ApiError(410, "gone", "session_expired"));
    const read = createReadCells({ post, getSession: () => null, reopen: async () => "s2" });
    await expect(read({ r0: 0, c0: 0, r1: 1, c1: 1 })).rejects.toMatchObject({ status: 410 });
    expect(post).toHaveBeenCalledTimes(2);
  });
  it("ensure on a sheet with 0 columns reads nothing (never c1 = -1)", async () => {
    const readCells = vi.fn(async () => []);
    const source = new SheetCellSource(snap({ cols: 0, rows: 100_000, truncated: true }), { tab: "t", readCells });
    await source.ensure(60_000, 50);
    expect(readCells).not.toHaveBeenCalled();
  });
  it("hide then show restores the previous size", () => {
    const source = new SheetCellSource(snap({ col_widths: { "2": 200 } }), { tab: "t" });
    const span = { axis: "col", from: 2, to: 3 } as const;
    const frozen = { rows: 0, columns: 0 };
    expect(headerOps("hide", span, frozen, source)).toEqual([{ op: "resize", cols: { "2": 0, "3": 0 } }]);
    source.merge(reply({}));
    expect(headerOps("unhide", span, frozen, source)).toEqual([{ op: "resize", cols: { "2": 200, "3": 120 } }]);
  });
  it("a cell context menu on the row marker is a row menu, on a cell a column menu", () => {
    expect(contextTarget([-1, 7])).toEqual({ axis: "row", index: 7 });
    expect(contextTarget([3, 7])).toEqual({ axis: "col", index: 3 });
  });
  it("renders italic, and underline as a line under the text", () => {
    expect(cellFontStyle({ ...plain, i: true }, "13px Inter")).toBe("italic 13px Inter");
    expect(cellFontStyle({ ...plain, b: true, i: true }, "13px Inter")).toBe("italic bold 13px Inter");
    expect(cellFontStyle(plain, "13px Inter")).toBeNull();
    const ctx = { measureText: () => ({ width: 40 }), beginPath: vi.fn(), moveTo: vi.fn(), lineTo: vi.fn(), stroke: vi.fn(), save: vi.fn(), restore: vi.fn(), strokeStyle: "", lineWidth: 0 };
    drawUnderline(ctx as never, { x: 10, y: 0, width: 100, height: 21 }, "hello", "left", "#000");
    expect(ctx.moveTo).toHaveBeenCalledWith(18, expect.any(Number));
    expect(ctx.lineTo).toHaveBeenCalledWith(58, expect.any(Number));
    expect(ctx.stroke).toHaveBeenCalledTimes(1);
    expect(ctx.strokeStyle).toBe("#000");
  });
});
