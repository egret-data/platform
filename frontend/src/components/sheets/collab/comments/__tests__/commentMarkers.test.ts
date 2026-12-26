import { describe, expect, it } from "vitest";
import { commentMarks, drawCommentMarker, markerLabel, NO_MARKS } from "../commentMarkers";
import { paintCommentMark } from "../../../grid/sheet/cellPaint";
import { thread } from "./fixtures";

function recorder() {
  const calls: string[] = [];
  const ctx = {
    fillStyle: "" as unknown,
    save: () => calls.push("save"),
    restore: () => calls.push("restore"),
    beginPath: () => calls.push("begin"),
    moveTo: (x: number, y: number) => calls.push(`M${x},${y}`),
    lineTo: (x: number, y: number) => calls.push(`L${x},${y}`),
    closePath: () => calls.push("close"),
    fill: () => calls.push(`fill ${String(ctx.fillStyle)}`),
  };
  return { ctx, calls };
}

describe("commentMarks", () => {
  it("marks the open, attached cell and row threads of this tab only", () => {
    const marks = commentMarks(
      [
        thread({ place: { r: 11, c: 1 } }),
        thread({ place: { kind: "row", r: 3, c: null } }),
        thread({ place: { tab: "s2", r: 0, c: 0 } }),
        thread({ place: { r: 5, c: 5, detached: "line_deleted" } }),
        thread({ place: { r: 6, c: 6 }, resolved: { by: { id: "u", name: "Lan" }, at: "2026-12-25T10:00:00Z" } }),
        thread({ place: { kind: "table_row", r: null, c: null, row: 2 } }),
      ],
      "s1",
    );
    expect(marks.has(11, 1)).toBe(true);
    expect(marks.hasRow(3)).toBe(true);
    expect(marks.has(0, 0)).toBe(false);
    expect(marks.has(5, 5)).toBe(false);
    expect(marks.has(6, 6)).toBe(false);
    expect(marks.hasRow(2)).toBe(false);
    expect(marks.count).toBe(2);
  });

  it("follows a thread that moved: the next list draws it at its new place, not the old one", () => {
    const before = commentMarks([thread({ id: "t", place: { r: 4, c: 2 } })], "s1");
    const after = commentMarks([thread({ id: "t", place: { r: 6, c: 2 } })], "s1");
    expect(before.has(4, 2)).toBe(true);
    expect(after.has(4, 2)).toBe(false);
    expect(after.has(6, 2)).toBe(true);
  });

  it("an empty list marks nothing", () => {
    expect(NO_MARKS.has(0, 0)).toBe(false);
    expect(NO_MARKS.hasRow(0)).toBe(false);
    expect(NO_MARKS.count).toBe(0);
  });
});

describe("drawCommentMarker", () => {
  it("fills a small triangle in the cell's top-right corner", () => {
    const { ctx, calls } = recorder();
    drawCommentMarker(ctx, { x: 100, y: 20, width: 80, height: 24 }, "#f59e0b");
    expect(calls).toEqual(["save", "begin", "M173,20", "L180,20", "L180,27", "close", "fill #f59e0b", "restore"]);
  });

  it("grows with the viewer's zoom, since the cell's rect is on screen", () => {
    const { ctx, calls } = recorder();
    drawCommentMarker(ctx, { x: 100, y: 20, width: 160, height: 42 }, "#f59e0b", 2);
    expect(calls).toEqual(["save", "begin", "M246,20", "L260,20", "L260,34", "close", "fill #f59e0b", "restore"]);
    const half = recorder();
    drawCommentMarker(half.ctx, { x: 0, y: 0, width: 12, height: 11 }, "#f59e0b", 0.5);
    expect(half.calls).toContain("M8.5,0");
  });

  it("draws nothing in a cell too narrow to hold it", () => {
    const { ctx, calls } = recorder();
    drawCommentMarker(ctx, { x: 0, y: 0, width: 6, height: 24 }, "#f59e0b");
    expect(calls).toEqual([]);
  });
});

describe("markerLabel", () => {
  it("names the cell or row for a screen reader", () => {
    expect(markerLabel({ kind: "cell", r: 11, c: 1 })).toBe("B12 has a comment");
    expect(markerLabel({ kind: "row", r: 3 })).toBe("Row 4 has a comment");
  });
});

describe("paintCommentMark", () => {
  const marks = { has: (r: number, c: number) => r === 2 && c === 1, hasRow: (r: number) => r === 5, count: 2 };
  const rect = { x: 0, y: 0, width: 80, height: 24 };

  it("marks a cell with a thread and leaves the others alone", () => {
    const hit = recorder();
    paintCommentMark(hit.ctx, rect, 2, 1, marks);
    expect(hit.calls).toContain("fill #f59e0b");
    const miss = recorder();
    paintCommentMark(miss.ctx, rect, 2, 2, marks);
    expect(miss.calls).toEqual([]);
  });

  it("the row header (column -1) shows a row thread, not a cell thread", () => {
    const row = recorder();
    paintCommentMark(row.ctx, rect, 5, -1, marks);
    expect(row.calls).toContain("fill #f59e0b");
    const cellRow = recorder();
    paintCommentMark(cellRow.ctx, rect, 2, -1, marks);
    expect(cellRow.calls).toEqual([]);
  });
});
