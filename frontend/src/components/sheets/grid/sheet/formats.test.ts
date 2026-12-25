import { describe, expect, it } from "vitest";
import { customFormatOp, formatCodeLength, MAX_FORMAT_CODE, SHORTCUT_FORMATS } from "./formats";

const range = { r0: 2, c0: 1, r1: 5, c1: 3 };

describe("formats: the shortcut codes", () => {
  it("lists the six codes Ctrl+Shift+1…6 set, in order (keymap.ts holds the keys)", () => {
    expect(SHORTCUT_FORMATS).toEqual(["#,##0.00", "h:mm AM/PM", "d-mmm-yy", "$#,##0.00", "0%", "0.00E+00"]);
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
