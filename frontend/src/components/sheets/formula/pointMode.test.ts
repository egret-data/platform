import { describe, expect, it } from "vitest";
import { canPoint, createPointState, reducePointCells, reducePointKey, type PointState } from "./pointMode";
import { completionContext } from "./editorState";
import {
  CASES,
  parseCell,
  toKeyEvent,
  type PointCase,
} from "./pointModeCases";

const ROWS = 100;
const COLS = 26;

function startState(testCase: PointCase): PointState {
  const { row, col } = parseCell(testCase.cell);
  return createPointState({
    rows: ROWS,
    cols: COLS,
    row,
    col,
    original: testCase.original ?? "",
    buffer: testCase.buffer,
    caret: testCase.caret,
    mode: testCase.mode ?? "edit",
  });
}

function runCase(testCase: PointCase): PointState {
  let state = startState(testCase);
  for (const step of testCase.keys) state = reducePointKey(state, toKeyEvent(step));
  return state;
}

describe("point mode reducer — 56 cases derived from FE research § 2.2", () => {
  it("has exactly 56 table cases", () => {
    expect(CASES).toHaveLength(56);
  });

  it("a bare Shift keydown keeps Point state after an arrow inserted a reference", () => {
    let state = createPointState({
      rows: ROWS,
      cols: COLS,
      row: 1,
      col: 0,
      original: "",
      buffer: "=SUM(",
      mode: "edit",
    });
    state = reducePointKey(state, { key: "ArrowDown" });
    expect(state.buffer).toBe("=SUM(A3");
    expect(state.pointing).toBe(true);
    const refBefore = state.ref;
    expect(refBefore).not.toBeNull();
    const afterShift = reducePointKey(state, { key: "Shift", shiftKey: true });
    expect(afterShift.mode).toBe("edit");
    expect(afterShift.buffer).toBe("=SUM(A3");
    expect(afterShift.pointing).toBe(true);
    expect(afterShift.ref).toEqual(refBefore);
  });

  for (const testCase of CASES) {
    it(testCase.name, () => {
      const state = runCase(testCase);
      if (testCase.expect.mode !== undefined) expect(state.mode).toBe(testCase.expect.mode);
      if (testCase.expect.buffer !== undefined) expect(state.buffer).toBe(testCase.expect.buffer);
      if (testCase.expect.caret !== undefined) expect(state.caret).toBe(testCase.expect.caret);
      if (testCase.expect.commit !== undefined) expect(state.commit).toEqual(testCase.expect.commit);
      if (testCase.expect.row !== undefined) expect(state.row).toBe(testCase.expect.row);
      if (testCase.expect.col !== undefined) expect(state.col).toBe(testCase.expect.col);
      expect(state.pointing).toBe(testCase.expect.pointing);
    });
  }
});

describe("canPoint: brackets escape quotes", () => {
  it.each([
    ["=SUM(Sales[Bob'[s],"],
    ["=SUM(Sales[Order '#],"],
    ["=SUM(Sales[Bob''s],"],
    ["=SUM([@[Unit '] price]],"],
  ])("%s accepts a reference after the trailing comma", (buffer) => {
    expect(canPoint(buffer, buffer.length)).toBe(true);
  });

  it("still refuses inside an unclosed string", () => {
    expect(canPoint('=SUM("a,', 8)).toBe(false);
  });
});

describe("`;` is not a separator (the tokenizer reads it as unknown)", () => {
  it("canPoint is false after `;`, true after `,`", () => {
    expect(canPoint("=SUM(A1;", 8)).toBe(false);
    expect(canPoint("=SUM(A1,", 8)).toBe(true);
  });

  it("a function name is not completed after `;`, as after any other character that is not a separator", () => {
    expect(completionContext("=SUM(A1;vl", 10)).toBeNull();
    expect(completionContext("=SUM(A1,vl", 10)).not.toBeNull();
  });

  it("ArrowDown after `;` does not insert a reference", () => {
    const next = reducePointKey(createPointState({ rows: 100, cols: 26, row: 1, col: 0, buffer: "=SUM(A1;", caret: 8, mode: "edit" }), { key: "ArrowDown" });
    expect(next.buffer).not.toContain("A3");
    expect(next.pointing).toBe(false);
  });
});

describe("reducePointCells: a press on cells while a formula is edited", () => {
  const at = (row: number, col: number) => ({ row, col });
  const typing = (buffer: string, caret = buffer.length) => createPointState({ rows: 100, cols: 26, row: 6, col: 0, buffer, caret, mode: "enter" });

  it("puts the address where a reference may go, and a second press replaces it", () => {
    const one = reducePointCells(typing("=SUM()", 5), at(2, 2), at(2, 2));
    expect([one.buffer, one.caret, one.pointing]).toEqual(["=SUM(C3)", 7, true]);
    expect(reducePointCells(one, at(3, 1), at(3, 1)).buffer).toBe("=SUM(B4)");
  });
  it("a drag gives the range, from whichever corner it began", () => {
    expect(reducePointCells(typing("="), at(3, 2), at(1, 1)).buffer).toBe("=B2:C4");
  });
  it("the $ signs F4 gave are kept by the next press; an arrow goes on from it", () => {
    const fixed = reducePointKey(reducePointCells(typing("="), at(1, 1), at(1, 1)), { key: "F4" });
    expect(fixed.buffer).toBe("=$B$2");
    expect(reducePointCells(fixed, at(4, 4), at(4, 4)).buffer).toBe("=$E$5");
    expect(reducePointKey(reducePointCells(typing("="), at(1, 1), at(1, 1)), { key: "ArrowDown" }).buffer).toBe("=B3");
  });
  it("after a value, in text or in a cell that is no formula it changes nothing", () => {
    for (const buffer of ["=1", "note", '="a+', "=A1"]) {
      const state = typing(buffer);
      expect(reducePointCells(state, at(1, 1), at(1, 1))).toBe(state);
    }
  });
});
