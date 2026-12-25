import { describe, expect, it } from "vitest";
import { customFormatOp, formatCodeLength, formatShortcut, MAX_FORMAT_CODE, SHORTCUT_FORMATS } from "./formats";
import type { CellStyle } from "./types";

const range = { r0: 2, c0: 1, r1: 5, c1: 3 };
const plain: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };
const key = (code: string, over: Record<string, unknown> = {}) => ({ key: code.replace("Digit", ""), code, ctrlKey: true, shiftKey: true, ...over });

describe("formats: keyboard shortcuts", () => {
  it.each([
    ["Digit1", "#,##0.00"],
    ["Digit2", "h:mm AM/PM"],
    ["Digit3", "d-mmm-yy"],
    ["Digit4", "$#,##0.00"],
    ["Digit5", "0%"],
    ["Digit6", "0.00E+00"],
  ])("Ctrl+Shift+%s sets %s over the selection", (code, num_fmt) => {
    expect(formatShortcut(key(code), range, plain)).toEqual({ op: "format", range, style: { num_fmt } });
  });

  it("exports the six codes in order", () => {
    expect(SHORTCUT_FORMATS).toEqual(["#,##0.00", "h:mm AM/PM", "d-mmm-yy", "$#,##0.00", "0%", "0.00E+00"]);
  });

  it("works on the Mac with Cmd, and ignores Ctrl+digit without Shift", () => {
    expect(formatShortcut(key("Digit5", { ctrlKey: false, metaKey: true }), range, plain)).toMatchObject({ style: { num_fmt: "0%" } });
    expect(formatShortcut(key("Digit5", { shiftKey: false }), range, plain)).toBeNull();
    expect(formatShortcut(key("Digit5", { ctrlKey: false }), range, plain)).toBeNull();
    expect(formatShortcut(key("Digit7"), range, plain)).toBeNull();
  });

  it("Ctrl+B / I / U toggle from the active cell's style", () => {
    expect(formatShortcut({ key: "b", code: "KeyB", ctrlKey: true }, range, plain)).toEqual({ op: "format", range, style: { b: true } });
    expect(formatShortcut({ key: "b", code: "KeyB", ctrlKey: true }, range, { ...plain, b: true })).toEqual({ op: "format", range, style: { b: null } });
    expect(formatShortcut({ key: "i", code: "KeyI", ctrlKey: true }, range, plain)).toEqual({ op: "format", range, style: { i: true } });
    expect(formatShortcut({ key: "u", code: "KeyU", metaKey: true }, range, { ...plain, u: true })).toEqual({ op: "format", range, style: { u: null } });
  });

  it("Ctrl+Shift+B, Alt+B and plain B are not bold", () => {
    expect(formatShortcut({ key: "B", code: "KeyB", ctrlKey: true, shiftKey: true }, range, plain)).toBeNull();
    expect(formatShortcut({ key: "b", code: "KeyB", ctrlKey: true, altKey: true }, range, plain)).toBeNull();
    expect(formatShortcut({ key: "b", code: "KeyB" }, range, plain)).toBeNull();
  });
});

describe("formats: custom code", () => {
  it("trims the code into a format op; empty resets to General with null", () => {
    expect(customFormatOp(range, "  0.0000 ")).toEqual({ op: "format", range, style: { num_fmt: "0.0000" } });
    expect(customFormatOp(range, "   ")).toEqual({ op: "format", range, style: { num_fmt: null } });
  });

  it("allows 100 characters and refuses 101, as the server does (MAX_NUM_FMT)", () => {
    expect(MAX_FORMAT_CODE).toBe(100);
    expect(customFormatOp(range, "0".repeat(100))).toEqual({ op: "format", range, style: { num_fmt: "0".repeat(100) } });
    expect(customFormatOp(range, "0".repeat(101))).toBeNull();
  });

  it("counts characters (code points) as the server does, not UTF-16 units, and not the spaces it trims", () => {
    // "😀" is two UTF-16 units and one character.
    const emoji = `"${"😀".repeat(98)}"`;
    expect(emoji.length).toBe(198);
    expect(formatCodeLength(emoji)).toBe(100);
    expect(customFormatOp(range, emoji)).not.toBeNull();
    expect(customFormatOp(range, `"${"😀".repeat(99)}"`)).toBeNull();
    expect(formatCodeLength(`  ${"0".repeat(100)}  `)).toBe(100);
    expect(customFormatOp(range, `  ${"0".repeat(100)}  `)).not.toBeNull();
  });
});
