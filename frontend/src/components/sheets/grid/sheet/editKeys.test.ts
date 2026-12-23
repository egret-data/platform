import { describe, expect, it } from "vitest";
import { createEditState, reduceEditKey, syncCell, type EditState } from "./editKeys";
import type { KeyEventLike } from "../input/keymap";

const press = (state: EditState, ...keys: (string | KeyEventLike)[]): EditState =>
  keys.reduce<EditState>((s, k) => reduceEditKey(s, typeof k === "string" ? { key: k } : k), state);

const at = (row: number, col: number, over: Partial<Parameters<typeof createEditState>[0]> = {}) =>
  createEditState({ rows: 100, cols: 26, row, col, value: "", ...over });

describe("editKeys: type to replace", () => {
  it("keeps the first character typed on a ready cell", () => {
    const s = press(at(0, 0, { value: "old" }), "h", "i");
    expect(s.mode).toBe("enter");
    expect(s.buffer).toBe("hi");
  });

  it("Unikey sends Backspace then the accented char: the first char is replaced, not lost", () => {
    const s = press(at(0, 0), "a", "Backspace", "â", "n");
    expect(s.mode).toBe("enter");
    expect(s.buffer).toBe("ân");
  });

  it("Unikey through input events: Backspace flagged as replacement is ignored and the delivered text wins", () => {
    let s = press(at(0, 0), "v");
    s = press(s, { key: "Backspace", imeReplacement: true }, { key: "Unidentified", inputText: "ế", inputCaret: 1 });
    expect(s.buffer).toBe("ế");
    expect(s.mode).toBe("enter");
  });

  it("Backspace on a ready cell enters edit mode with an empty buffer; Esc restores the old value", () => {
    let s = press(at(2, 2, { value: "keep" }), "Backspace");
    expect(s.mode).toBe("edit");
    expect(s.buffer).toBe("");
    expect(s.intent).toBeNull();
    s = press(s, "x");
    expect(s.buffer).toBe("x");
    s = press(s, "Escape");
    expect(s.mode).toBe("ready");
    expect(s.buffer).toBe("keep");
    expect(s.intent).toBeNull();
  });

  it("Backspace then Enter commits an empty input", () => {
    const s = press(at(2, 2, { value: "keep" }), "Backspace", "Enter");
    expect(s.intent).toEqual({ kind: "set", row: 2, col: 2, value: "" });
    expect(s.row).toBe(3);
  });
});

describe("editKeys: commit keys", () => {
  it("Enter commits and moves down; Shift+Enter up; Tab right; Shift+Tab left", () => {
    expect(press(at(4, 4), "x", "Enter")).toMatchObject({ row: 5, col: 4, mode: "ready", intent: { kind: "set", row: 4, col: 4, value: "x" } });
    expect(press(at(4, 4), "x", { key: "Enter", shiftKey: true })).toMatchObject({ row: 3, col: 4 });
    expect(press(at(4, 4), "x", "Tab")).toMatchObject({ row: 4, col: 5 });
    expect(press(at(4, 4), "x", { key: "Tab", shiftKey: true })).toMatchObject({ row: 4, col: 3 });
  });

  it("stays inside the grid at the edges", () => {
    expect(press(at(0, 0), "x", { key: "Enter", shiftKey: true })).toMatchObject({ row: 0, col: 0 });
    expect(press(at(99, 25), "x", "Enter")).toMatchObject({ row: 99 });
    expect(press(at(99, 25), "x", "Tab")).toMatchObject({ col: 25 });
  });

  it("Enter or Tab on a ready cell only moves", () => {
    expect(press(at(1, 1), "Enter")).toMatchObject({ row: 2, col: 1, intent: null });
    expect(press(at(1, 1), "Tab")).toMatchObject({ row: 1, col: 2, intent: null });
  });

  it("F2 then Enter without a change moves and sends nothing", () => {
    const s = press(at(1, 1, { value: "same" }), "F2", "Enter");
    expect(s.intent).toBeNull();
    expect(s.row).toBe(2);
  });

  it("Tab, Tab, Enter returns to the column where the Tab run began, one row down", () => {
    const s = press(at(4, 2), "a", "Tab", "b", "Tab", "c", "Enter");
    expect(s).toMatchObject({ row: 5, col: 2, mode: "ready" });
    expect(s.intent).toEqual({ kind: "set", row: 4, col: 4, value: "c" });
  });

  it("Tab, Tab, Enter also works when the last cell is left empty, and the return is used once", () => {
    let s = press(at(4, 2), "a", "Tab", "b", "Tab", "Enter");
    expect(s).toMatchObject({ row: 5, col: 2 });
    s = press(s, "x", "Tab", "Enter");
    expect(s).toMatchObject({ row: 6, col: 2 });
    s = press(s, "Enter");
    expect(s).toMatchObject({ row: 7, col: 2 });
  });

  it("an arrow key ends the Tab run: Enter then only moves down", () => {
    const s = press(at(4, 2), "a", "Tab", "b", "ArrowRight", "Enter");
    expect(s.col).toBe(4);
    expect(s.row).toBe(5);
  });

  it("Shift+Enter after a Tab run goes up in the start column", () => {
    const s = press(at(4, 2), "a", "Tab", "b", { key: "Enter", shiftKey: true });
    expect(s).toMatchObject({ row: 3, col: 2 });
  });
});

describe("editKeys: cancel, newline, set_all, delete", () => {
  it("Esc cancels the edit and sends nothing", () => {
    const s = press(at(1, 1, { value: "old" }), "n", "e", "w", "Escape");
    expect(s).toMatchObject({ mode: "ready", buffer: "old", row: 1, col: 1, intent: null });
  });

  it("Alt+Enter inserts a newline at the caret instead of committing", () => {
    const s = press(at(0, 0), "a", { key: "Enter", altKey: true }, "b");
    expect(s.buffer).toBe("a\nb");
    expect(s.mode).toBe("enter");
    expect(s.intent).toBeNull();
  });

  it("Ctrl+Enter commits the buffer into every selected cell as set_all and stays on the cell", () => {
    const selection = { r0: 2, c0: 1, r1: 4, c1: 3 };
    const s = press(at(2, 1, { selection }), "=", "A", "1", { key: "Enter", ctrlKey: true });
    expect(s.intent).toEqual({ kind: "set_all", range: selection, value: "=A1" });
    expect(s).toMatchObject({ mode: "ready", row: 2, col: 1 });
  });

  it("Cmd+Enter does the same", () => {
    const s = press(at(0, 0), "x", { key: "Enter", metaKey: true });
    expect(s.intent).toMatchObject({ kind: "set_all", value: "x" });
  });

  it("Delete on a ready cell clears the contents of the whole selection", () => {
    const selection = { r0: 0, c0: 0, r1: 9, c1: 1 };
    const s = press(at(0, 0, { selection }), "Delete");
    expect(s.intent).toEqual({ kind: "clear", range: selection });
    expect(s.mode).toBe("ready");
  });

  it("Delete inside an edit removes the next character instead", () => {
    let s = press(at(0, 0, { value: "abc" }), "F2");
    s = press(s, "Home", "Delete");
    expect(s.buffer).toBe("bc");
    expect(s.intent).toBeNull();
  });

  it("every intent bumps intentSeq so the grid acts on it once", () => {
    let s = at(0, 0);
    const before = s.intentSeq;
    s = press(s, "x", "Enter");
    expect(s.intentSeq).toBe(before + 1);
    s = press(s, "y", "Enter");
    expect(s.intentSeq).toBe(before + 2);
    s = press(s, "ArrowDown");
    expect(s.intentSeq).toBe(before + 2);
  });

  it("ignores keys while an IME composition is open", () => {
    const s = press(at(0, 0), "a", { key: "Enter", isComposing: true });
    expect(s.mode).toBe("enter");
    expect(s.intent).toBeNull();
  });
});

describe("editKeys: syncCell between typing starts", () => {
  it("keeps the Tab run when the grid syncs the cell the run landed on", () => {
    const landed = press(at(4, 2), "a", "Tab");
    expect(landed.tabStartCol).toBe(2);
    expect(syncCell(landed, 4, 3, "").tabStartCol).toBe(2);
  });

  it("forgets the Tab run when the active cell is somewhere else", () => {
    const landed = press(at(4, 2), "a", "Tab");
    expect(syncCell(landed, 9, 3, "").tabStartCol).toBeNull();
    expect(syncCell(landed, 4, 7, "").tabStartCol).toBeNull();
  });
});
