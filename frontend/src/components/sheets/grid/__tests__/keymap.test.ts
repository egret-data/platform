import { describe, expect, it } from "vitest";
import {
  createKeymapState,
  reduceKey,
  syncActiveCell,
  updateActiveValue,
  type KeyEventLike,
  type KeymapState,
} from "../input/keymap.js";

const ROWS = 100_000_000;
const COLS = 12;

function ready(value = "", row = 3, col = 2): KeymapState {
  return createKeymapState({ rows: ROWS, cols: COLS, row, col, value });
}

function key(overrides: Partial<KeyEventLike> & { key: string }): KeyEventLike {
  return { shiftKey: false, ctrlKey: false, metaKey: false, altKey: false, ...overrides };
}

function type(value: string): KeymapState {
  let state = ready("old");
  for (const ch of value) state = reduceKey(state, key({ key: ch }));
  return state;
}

describe("keymap reducer — Ready mode", () => {
  it("moves with arrow keys in Ready mode and clamps to the sheet bounds", () => {
    let state = ready("x", 3, 2);
    state = reduceKey(state, key({ key: "ArrowDown" }));
    expect([state.row, state.col, state.mode]).toEqual([4, 2, "ready"]);
    state = reduceKey(state, key({ key: "ArrowUp" }));
    expect([state.row, state.col]).toEqual([3, 2]);
    state = reduceKey(state, key({ key: "ArrowRight" }));
    expect([state.row, state.col]).toEqual([3, 3]);
    state = reduceKey(state, key({ key: "ArrowLeft" }));
    expect([state.row, state.col]).toEqual([3, 2]);

    state = reduceKey(ready("x", 0, 0), key({ key: "ArrowUp" }));
    expect([state.row, state.col]).toEqual([0, 0]);
    state = reduceKey(state, key({ key: "ArrowLeft" }));
    expect([state.row, state.col]).toEqual([0, 0]);
    state = reduceKey(ready("x", ROWS - 1, COLS - 1), key({ key: "ArrowDown" }));
    expect([state.row, state.col]).toEqual([ROWS - 1, COLS - 1]);
    state = reduceKey(state, key({ key: "ArrowRight" }));
    expect([state.row, state.col]).toEqual([ROWS - 1, COLS - 1]);
  });

  it("enters Enter mode with the first printable character, never losing or doubling it", () => {
    let state = ready("old");
    state = reduceKey(state, key({ key: "V" }));
    expect(state.mode).toBe("enter");
    expect(state.buffer).toBe("V");
    expect(state.original).toBe("old");
    expect(state.caret).toBe(1);

    state = reduceKey(state, key({ key: "i" }));
    expect(state.buffer).toBe("Vi");
    expect(state.caret).toBe(2);

    state = reduceKey(state, key({ key: " " }));
    expect(state.buffer).toBe("Vi ");
  });

  it("ignores navigation and editing while composing or under keyCode 229", () => {
    const start = ready("old", 3, 2);
    expect(reduceKey(start, key({ key: "ArrowDown", isComposing: true }))).toBe(start);
    expect(reduceKey(start, key({ key: "ArrowRight", keyCode: 229 }))).toBe(start);
    expect(reduceKey(start, key({ key: "a", keyCode: 229 }))).toBe(start);
    expect(reduceKey(start, key({ key: "Backspace", keyCode: 229 }))).toBe(start);
    const editing = reduceKey(start, key({ key: "a" }));
    const arrowWhileComposing = reduceKey(editing, key({ key: "ArrowDown", isComposing: true }));
    expect(arrowWhileComposing).toBe(editing);
    expect(arrowWhileComposing.row).toBe(3);
  });

  it("F2 opens Edit mode with the caret at the end of the existing value", () => {
    const state = reduceKey(ready("hello"), key({ key: "F2" }));
    expect(state.mode).toBe("edit");
    expect(state.buffer).toBe("hello");
    expect(state.caret).toBe(5);
    const entered = reduceKey(ready("abc"), key({ key: "x" }));
    const edited = reduceKey(entered, key({ key: "F2" }));
    expect(edited.mode).toBe("edit");
    expect(edited.buffer).toBe("x");
    expect(edited.caret).toBe(1);
  });

  it("Backspace in Ready clears the cell", () => {
    const state = reduceKey(ready("old"), key({ key: "Backspace" }));
    expect(state.mode).toBe("ready");
    expect(state.original).toBe("");
    expect(state.buffer).toBe("");
    expect(state.commit).toEqual({ row: 3, col: 2, value: "" });
    expect(state.commitSeq).toBe(1);
  });

  it("Backspace in the same task as an IME composition or insertReplacementText does not clear", () => {
    const state = ready("old");
    expect(reduceKey(state, key({ key: "Backspace", imeReplacement: true }))).toBe(state);

    const composing = type("Vi");
    const protectedState = reduceKey(composing, key({ key: "Backspace", imeReplacement: true }));
    expect(protectedState).toBe(composing);
    expect(protectedState.buffer).toBe("Vi");
    expect(protectedState.original).toBe("old");
  });

  it("text input in Ready replaces the cell value instead of appending to it", () => {
    const state = reduceKey(ready("old"), key({ key: "", inputText: "Tiế", inputCaret: 3 }));
    expect(state.mode).toBe("enter");
    expect(state.buffer).toBe("Tiế");
    expect(state.original).toBe("old");
    expect(state.caret).toBe(3);

    const updated = reduceKey(state, key({ key: "", inputText: "Tiếng", inputCaret: 5 }));
    expect(updated.buffer).toBe("Tiếng");
    expect(updated.caret).toBe(5);
  });
});

describe("keymap reducer — Enter and Edit modes", () => {
  it("Enter commits and moves down; Shift+Enter commits and moves up", () => {
    const typing = type("abc");
    const committed = reduceKey(typing, key({ key: "Enter" }));
    expect(committed.mode).toBe("ready");
    expect(committed.commit).toEqual({ row: 3, col: 2, value: "abc" });
    expect(committed.commitSeq).toBe(1);
    expect([committed.row, committed.col]).toEqual([4, 2]);
    expect(committed.buffer).toBe("");

    const up = reduceKey(typing, key({ key: "Enter", shiftKey: true }));
    expect(up.commit).toEqual({ row: 3, col: 2, value: "abc" });
    expect([up.row, up.col]).toEqual([2, 2]);
  });

  it("Tab commits and moves right; Shift+Tab moves left", () => {
    const typing = type("abc");
    const right = reduceKey(typing, key({ key: "Tab" }));
    expect(right.mode).toBe("ready");
    expect(right.commit).toEqual({ row: 3, col: 2, value: "abc" });
    expect([right.row, right.col]).toEqual([3, 3]);

    const left = reduceKey(typing, key({ key: "Tab", shiftKey: true }));
    expect(left.commit).toEqual({ row: 3, col: 2, value: "abc" });
    expect([left.row, left.col]).toEqual([3, 1]);
  });

  it("Esc in Edit (and Enter) mode returns to Ready with the old value and no commit", () => {
    let state = ready("old");
    state = reduceKey(state, key({ key: "F2" }));
    state = reduceKey(state, key({ key: "x" }));
    state = reduceKey(state, key({ key: "y" }));
    expect(state.buffer).toBe("oldxy");
    const cancelled = reduceKey(state, key({ key: "Escape" }));
    expect(cancelled.mode).toBe("ready");
    expect(cancelled.original).toBe("old");
    expect(cancelled.buffer).toBe("old");
    expect(cancelled.commit).toBeNull();
    expect(cancelled.commitSeq).toBe(0);

    const cancelledEnter = reduceKey(type("abc"), key({ key: "Escape" }));
    expect(cancelledEnter.mode).toBe("ready");
    expect(cancelledEnter.buffer).toBe("old");
    expect(cancelledEnter.commit).toBeNull();
  });

  it("inserts printable characters at the caret and Backspace deletes the previous character", () => {
    let state = reduceKey(ready("hello"), key({ key: "F2" }));
    state = reduceKey(state, key({ key: "ArrowLeft" }));
    state = reduceKey(state, key({ key: "ArrowLeft" }));
    expect(state.caret).toBe(3);
    state = reduceKey(state, key({ key: "X" }));
    expect(state.buffer).toBe("helXlo");
    expect(state.caret).toBe(4);
    state = reduceKey(state, key({ key: "Backspace" }));
    expect(state.buffer).toBe("hello");
    expect(state.caret).toBe(3);

    const protectedDelete = reduceKey(state, key({ key: "Backspace", imeReplacement: true }));
    expect(protectedDelete).toBe(state);
  });

  it("arrows commit Enter mode and move, while Edit mode arrows move the caret", () => {
    const entered = type("ab");
    const moved = reduceKey(entered, key({ key: "ArrowDown" }));
    expect(moved.mode).toBe("ready");
    expect(moved.commit).toEqual({ row: 3, col: 2, value: "ab" });
    expect([moved.row, moved.col]).toEqual([4, 2]);

    let editing = reduceKey(ready("abc"), key({ key: "F2" }));
    editing = reduceKey(editing, key({ key: "ArrowLeft" }));
    expect(editing.mode).toBe("edit");
    expect(editing.caret).toBe(2);
    editing = reduceKey(editing, key({ key: "ArrowRight" }));
    expect(editing.caret).toBe(3);
    editing = reduceKey(editing, key({ key: "ArrowUp" }));
    expect(editing.mode).toBe("ready");
    expect(editing.commit).toEqual({ row: 3, col: 2, value: "abc" });
  });

  it("raw IME input syncs the edit buffer without duplicating the first character", () => {
    let state = type("Vi");
    state = reduceKey(state, key({ key: "", inputText: "Việ", inputCaret: 3 }));
    expect(state.mode).toBe("enter");
    expect(state.buffer).toBe("Việ");
    expect(state.caret).toBe(3);
    state = reduceKey(state, key({ key: "", inputText: "Việt Nam", inputCaret: 8 }));
    expect(state.buffer).toBe("Việt Nam");
  });

  it("ignores ctrl/meta shortcuts so browser and app shortcuts are not swallowed", () => {
    const state = ready("old");
    expect(reduceKey(state, key({ key: "g", ctrlKey: true }))).toBe(state);
    expect(reduceKey(state, key({ key: "a", metaKey: true }))).toBe(state);
    expect(reduceKey(state, key({ key: "ArrowDown", altKey: true }))).toBe(state);
  });
});

describe("keymap state helpers", () => {
  it("syncs the active cell value when the selection changes", () => {
    const state = syncActiveCell(ready("old", 3, 2), 5, 4, "fresh");
    expect(state.mode).toBe("ready");
    expect([state.row, state.col]).toEqual([5, 4]);
    expect(state.original).toBe("fresh");
    expect(state.buffer).toBe("fresh");
    expect(state.caret).toBe(0);
  });

  it("updates the active value only when Ready, keeping an edit buffer intact", () => {
    const readyState = updateActiveValue(ready("old"), "loaded");
    expect(readyState.original).toBe("loaded");
    expect(readyState.buffer).toBe("loaded");
    const entering = type("Vi");
    expect(updateActiveValue(entering, "loaded")).toBe(entering);
  });
});
