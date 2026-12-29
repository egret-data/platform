import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import type { CellRange, WireStep } from "@/api/generated/model";
import { EDITOR_ROW_GONE_TEXT, remap, remapActive, remapEditor, remapRange, remapSelection, type CellPosition, type RangePosition } from "./positions";

type FixtureCase = { pos: CellPosition; steps: WireStep[]; expected: CellPosition | null };
// Read from disk, not imported: the frontend image is built without `crates/`, and `tsc` checks tests too.
const FIXTURE = resolve(__dirname, "../../../../../crates/egret-sheets/tests/fixtures/coedit/positions.json");
const fixture = JSON.parse(readFileSync(FIXTURE, "utf8")) as { cases: FixtureCase[] };

const range = (r0: number, c0: number, r1: number, c1: number): CellRange => ({ r0, c0, r1, c1 });
const lines = (tab: string, axis: "rows" | "cols", at: number, count: number, insert: boolean): WireStep => ({ step: "lines", tab, axis, at, count, insert });
const moved = (from: string, src: CellRange, to: string, dst: { r: number; c: number }): WireStep => ({ step: "moved", from, src, to, dst });
const cells: WireStep = { step: "cells", tab: "s1", ranges: [range(0, 0, 1, 1)] };
const sheet: WireStep = { step: "sheet", tab: "s1" };
const doc: WireStep = { step: "doc" };

describe("positions against the server's 500 cases", () => {
  it("matches coedit/position.rs for every case of positions.json", () => {
    expect(fixture.cases).toHaveLength(500);
    for (const c of fixture.cases) expect(remap(c.pos, c.steps)).toEqual(c.expected);
  });

  it("ignores cells, sheet and document steps", () => {
    const pos: CellPosition = { tab: "s1", r: 2, c: 1 };
    expect(remap(pos, [cells, sheet, doc])).toEqual(pos);
    expect(remapRange(rangeRef(range(1, 0, 2, 1)), [cells, sheet, doc])).toEqual(rangeRef(range(1, 0, 2, 1)));
  });
});

const rangeRef = (r: CellRange, tab = "s1"): RangePosition => ({ tab, range: r });

describe("lines at or before a position", () => {
  it("shifts a position and a range at the inserted line or below it, not above it", () => {
    const steps = [lines("s1", "rows", 2, 2, true)];
    expect(remap({ tab: "s1", r: 2, c: 1 }, steps)).toEqual({ tab: "s1", r: 4, c: 1 });
    expect(remap({ tab: "s1", r: 1, c: 1 }, steps)).toEqual({ tab: "s1", r: 1, c: 1 });
    expect(remapRange(rangeRef(range(2, 0, 3, 1)), steps)).toEqual(rangeRef(range(4, 0, 5, 1)));
    expect(remapRange(rangeRef(range(0, 0, 1, 1)), steps)).toEqual(rangeRef(range(0, 0, 1, 1)));

    const cols = [lines("s1", "cols", 1, 3, true)];
    expect(remap({ tab: "s1", r: 0, c: 1 }, cols)).toEqual({ tab: "s1", r: 0, c: 4 });
    expect(remap({ tab: "s1", r: 0, c: 0 }, cols)).toEqual({ tab: "s1", r: 0, c: 0 });
  });

  it("grows a range when the inserted line lands inside it", () => {
    expect(remapRange(rangeRef(range(1, 0, 2, 1)), [lines("s1", "rows", 2, 1, true)])).toEqual(rangeRef(range(1, 0, 3, 1)));
    expect(remapRange(rangeRef(range(0, 1, 2, 2)), [lines("s1", "cols", 2, 1, true)])).toEqual(rangeRef(range(0, 1, 2, 3)));
  });

  it("leaves a position on another sheet alone", () => {
    const steps = [lines("s2", "rows", 0, 5, true), lines("s1", "cols", 0, 2, false)];
    expect(remap({ tab: "s1", r: 1, c: 3 }, steps)).toEqual({ tab: "s1", r: 1, c: 1 });
    expect(remap({ tab: "s3", r: 1, c: 3 }, steps)).toEqual({ tab: "s3", r: 1, c: 3 });
  });
});

describe("deleted lines", () => {
  it("drops a cell inside and shifts one below, for rows and columns", () => {
    const rows = [lines("s1", "rows", 2, 3, false)];
    expect(remap({ tab: "s1", r: 1, c: 0 }, rows)).toEqual({ tab: "s1", r: 1, c: 0 });
    expect(remap({ tab: "s1", r: 2, c: 0 }, rows)).toBeNull();
    expect(remap({ tab: "s1", r: 4, c: 0 }, rows)).toBeNull();
    expect(remap({ tab: "s1", r: 5, c: 0 }, rows)).toEqual({ tab: "s1", r: 2, c: 0 });

    const cols = [lines("s1", "cols", 1, 2, false)];
    expect(remap({ tab: "s1", r: 0, c: 1 }, cols)).toBeNull();
    expect(remap({ tab: "s1", r: 0, c: 3 }, cols)).toEqual({ tab: "s1", r: 0, c: 1 });
  });

  it("shrinks a range, dropping only the deleted lines and never the whole range when part is left", () => {
    expect(remapRange(rangeRef(range(2, 0, 5, 1)), [lines("s1", "rows", 4, 3, false)])).toEqual(rangeRef(range(2, 0, 3, 1)));
    expect(remapRange(rangeRef(range(2, 0, 5, 1)), [lines("s1", "rows", 3, 1, false)])).toEqual(rangeRef(range(2, 0, 4, 1)));
    expect(remapRange(rangeRef(range(2, 0, 5, 1)), [lines("s1", "rows", 5, 1, false)])).toEqual(rangeRef(range(2, 0, 4, 1)));
    expect(remapRange(rangeRef(range(2, 0, 5, 1)), [lines("s1", "rows", 2, 4, false)])).toBeNull();
    // A range wholly below the delete shifts up.
    expect(remapRange(rangeRef(range(6, 0, 8, 1)), [lines("s1", "rows", 2, 3, false)])).toEqual(rangeRef(range(3, 0, 5, 1)));
  });

  it("keeps a range whole across columns too", () => {
    expect(remapRange(rangeRef(range(0, 2, 1, 5)), [lines("s1", "cols", 4, 2, false)])).toEqual(rangeRef(range(0, 2, 1, 3)));
    expect(remapRange(rangeRef(range(0, 2, 1, 3)), [lines("s1", "cols", 2, 2, false)])).toBeNull();
  });

  it("moves the selection to the next line when its row or column is gone", () => {
    const steps = [lines("s1", "rows", 3, 2, false)];
    expect(remapActive({ tab: "s1", r: 3, c: 1 }, steps)).toEqual({ tab: "s1", r: 3, c: 1 });
    expect(remapActive({ tab: "s1", r: 4, c: 1 }, steps)).toEqual({ tab: "s1", r: 3, c: 1 });
    expect(remapActive({ tab: "s1", r: 6, c: 1 }, steps)).toEqual({ tab: "s1", r: 4, c: 1 });

    const sel = remapSelection({ tab: "s1", active: { r: 3, c: 1 }, ranges: [range(3, 1, 3, 1)] }, steps);
    expect(sel).toEqual({ tab: "s1", active: { r: 3, c: 1 }, ranges: [range(3, 1, 3, 1)] });

    const colSteps = [lines("s1", "cols", 0, 1, false)];
    expect(remapActive({ tab: "s1", r: 2, c: 0 }, colSteps)).toEqual({ tab: "s1", r: 2, c: 0 });
    expect(remapActive({ tab: "s1", r: 2, c: 1 }, colSteps)).toEqual({ tab: "s1", r: 2, c: 0 });
  });
});

describe("a cut block moves its cells", () => {
  const cut = [moved("s1", range(0, 0, 1, 1), "s2", { r: 3, c: 2 })];

  it("follows a cell inside the cut block to the other sheet and then its inserted rows", () => {
    const steps = [...cut, lines("s2", "rows", 3, 1, true)];
    expect(remap({ tab: "s1", r: 0, c: 0 }, steps)).toEqual({ tab: "s2", r: 4, c: 2 });
    expect(remap({ tab: "s1", r: 0, c: 1 }, steps)).toEqual({ tab: "s2", r: 4, c: 3 });
    expect(remap({ tab: "s1", r: 2, c: 0 }, steps)).toEqual({ tab: "s1", r: 2, c: 0 });
  });

  it("moves a range wholly inside the cut block and leaves a range that only overlaps it", () => {
    expect(remapRange(rangeRef(range(0, 0, 0, 1)), cut)).toEqual(rangeRef(range(3, 2, 3, 3), "s2"));
    expect(remapRange(rangeRef(range(0, 0, 1, 1)), cut)).toEqual(rangeRef(range(3, 2, 4, 3), "s2"));
    expect(remapRange(rangeRef(range(0, 0, 1, 2)), cut)).toEqual(rangeRef(range(0, 0, 1, 2)));
  });
});

describe("what the person sees move with inserted rows", () => {
  it("keeps the selection, the copied outline, the editor and the name box at their cells", () => {
    const steps = [lines("s1", "rows", 2, 2, true)];
    // Selection with an active cell and its range.
    const sel = remapSelection({ tab: "s1", active: { r: 3, c: 1 }, ranges: [range(3, 1, 3, 2)] }, steps);
    expect(sel).toEqual({ tab: "s1", active: { r: 5, c: 1 }, ranges: [range(5, 1, 5, 2)] });
    // The name box shows the active cell's address.
    expect(`B${sel.active.r + 1}`).toBe("B6");
    // The dashed outline of the copied range.
    expect(remapRange(rangeRef(range(3, 1, 4, 2)), steps)).toEqual(rangeRef(range(5, 1, 6, 2)));
    // The open cell editor follows with its text.
    const editor = remapEditor({ tab: "s1", r: 3, c: 1, text: "hello" }, steps);
    expect(editor).toEqual({ tab: "s1", r: 5, c: 1, text: "hello", notice: null });
  });

  it("keeps an open editor's text and says so when its row is gone", () => {
    const steps = [lines("s1", "rows", 3, 1, false)];
    const editor = remapEditor({ tab: "s1", r: 3, c: 1, text: "kept text" }, steps);
    expect(editor).toEqual({ tab: "s1", r: 3, c: 1, text: "kept text", notice: EDITOR_ROW_GONE_TEXT });
    expect(EDITOR_ROW_GONE_TEXT).toMatch(/deleted/i);
    expect(EDITOR_ROW_GONE_TEXT).toMatch(/kept/i);
  });

  it("moves find results with the same rules, dropping those in deleted rows", () => {
    const steps = [lines("s1", "rows", 2, 2, true), lines("s1", "rows", 6, 1, false)];
    const results: CellPosition[] = [
      { tab: "s1", r: 1, c: 0 },
      { tab: "s1", r: 4, c: 2 },
      { tab: "s1", r: 7, c: 1 },
    ];
    const after = results.flatMap(p => {
      const mapped = remap(p, steps);
      return mapped === null ? [] : [mapped];
    });
    expect(after).toEqual([
      { tab: "s1", r: 1, c: 0 },
      { tab: "s1", r: 8, c: 1 },
    ]);
  });
});

describe("edge cases: several ranges, whole rows and columns, frozen panes", () => {
  it("keeps the ranges that survive a selection over several ranges and drops a deleted one", () => {
    const steps = [lines("s1", "rows", 5, 2, true)];
    const sel = remapSelection(
      { tab: "s1", active: { r: 1, c: 0 }, ranges: [range(1, 0, 1, 1), range(5, 0, 5, 2)] },
      steps,
    );
    expect(sel.ranges).toEqual([range(1, 0, 1, 1), range(7, 0, 7, 2)]);

    const gone = remapSelection(
      { tab: "s1", active: { r: 5, c: 0 }, ranges: [range(1, 0, 1, 1), range(5, 0, 5, 2)] },
      [lines("s1", "rows", 5, 1, false)],
    );
    expect(gone.ranges).toEqual([range(1, 0, 1, 1)]);
  });

  it("remaps whole rows and whole columns", () => {
    const wholeRow = rangeRef(range(4, 0, 4, 100));
    expect(remapRange(wholeRow, [lines("s1", "cols", 5, 2, true)])).toEqual(rangeRef(range(4, 0, 4, 102)));
    expect(remapRange(wholeRow, [lines("s1", "cols", 5, 2, false)])).toEqual(rangeRef(range(4, 0, 4, 98)));
    const wholeCol = rangeRef(range(0, 3, 100, 3));
    expect(remapRange(wholeCol, [lines("s1", "rows", 4, 2, true)])).toEqual(rangeRef(range(0, 3, 102, 3)));
    expect(remapRange(wholeCol, [lines("s1", "rows", 4, 2, false)])).toEqual(rangeRef(range(0, 3, 98, 3)));
  });

  it("does not depend on frozen panes: a layout step changes no position", () => {
    const freeze: WireStep = { step: "sheet", tab: "s1" };
    expect(remap({ tab: "s1", r: 2, c: 2 }, [freeze])).toEqual({ tab: "s1", r: 2, c: 2 });
    expect(remapSelection({ tab: "s1", active: { r: 1, c: 1 }, ranges: [range(1, 1, 2, 2)] }, [freeze])).toEqual({
      tab: "s1",
      active: { r: 1, c: 1 },
      ranges: [range(1, 1, 2, 2)],
    });
  });
});
