import { describe, expect, it } from "vitest";
import { shortcutFor, type KeyLike } from "../shortcuts";

const key = (k: string, over: Partial<KeyLike> = {}): KeyLike => ({ key: k, metaKey: false, ctrlKey: false, shiftKey: false, altKey: false, ...over });

describe("shortcutFor", () => {
  it("maps Cmd or Ctrl with S, Enter and Shift-Enter", () => {
    expect(shortcutFor(key("s", { metaKey: true }))).toBe("save");
    expect(shortcutFor(key("S", { ctrlKey: true }))).toBe("save");
    expect(shortcutFor(key("Enter", { ctrlKey: true }))).toBe("preview");
    expect(shortcutFor(key("Enter", { metaKey: true }))).toBe("preview");
    expect(shortcutFor(key("Enter", { metaKey: true, shiftKey: true }))).toBe("compile");
  });
  it("ignores the keys without a modifier, and Alt combinations", () => {
    expect(shortcutFor(key("s"))).toBeNull();
    expect(shortcutFor(key("Enter"))).toBeNull();
    expect(shortcutFor(key("Enter", { shiftKey: true }))).toBeNull();
    expect(shortcutFor(key("Enter", { ctrlKey: true, altKey: true }))).toBeNull();
  });
  it("maps Shift-Alt-F to format, by letter or by physical key (a Mac types ƒ)", () => {
    expect(shortcutFor(key("F", { shiftKey: true, altKey: true }))).toBe("format");
    expect(shortcutFor(key("Ƒ", { shiftKey: true, altKey: true, code: "KeyF" }))).toBe("format");
  });
  it("does not take Shift-Alt-F with Ctrl or Cmd, nor Alt-F or Shift-F alone", () => {
    expect(shortcutFor(key("f", { shiftKey: true, altKey: true, ctrlKey: true }))).toBeNull();
    expect(shortcutFor(key("f", { shiftKey: true, altKey: true, metaKey: true }))).toBeNull();
    expect(shortcutFor(key("f", { altKey: true }))).toBeNull();
    expect(shortcutFor(key("f", { shiftKey: true }))).toBeNull();
  });
  it("leaves Cmd-Shift-S to the browser", () => {
    expect(shortcutFor(key("s", { metaKey: true, shiftKey: true }))).toBeNull();
  });
  it("ignores other letters", () => {
    expect(shortcutFor(key("a", { metaKey: true }))).toBeNull();
  });
});
