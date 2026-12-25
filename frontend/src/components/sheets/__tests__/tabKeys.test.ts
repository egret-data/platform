import { describe, expect, it } from "vitest";
import { isTextEntry, tabStep } from "../tabKeys";

const key = (k: string, mods: { ctrlKey?: boolean; altKey?: boolean; shiftKey?: boolean; metaKey?: boolean } = {}) =>
  new KeyboardEvent("keydown", { key: k, ...mods });

describe("tabStep", () => {
  it("Alt+Down and Ctrl+Shift+PgDn go to the next tab, Alt+Up and Ctrl+Shift+PgUp to the previous one, on both platforms", () => {
    for (const mac of [false, true]) {
      expect(tabStep(key("ArrowDown", { altKey: true }), mac)).toBe(1);
      expect(tabStep(key("PageDown", { ctrlKey: true, shiftKey: true }), mac)).toBe(1);
      expect(tabStep(key("ArrowUp", { altKey: true }), mac)).toBe(-1);
      expect(tabStep(key("PageUp", { ctrlKey: true, shiftKey: true }), mac)).toBe(-1);
    }
  });
  it("plain Ctrl+PgDn and PgUp stay with the browser; other keys and mixed modifiers are not tab steps", () => {
    expect(tabStep(key("PageDown", { ctrlKey: true }), false)).toBe(0);
    expect(tabStep(key("PageUp", { ctrlKey: true }), false)).toBe(0);
    expect(tabStep(key("PageDown"), false)).toBe(0);
    expect(tabStep(key("ArrowDown"), false)).toBe(0);
    expect(tabStep(key("ArrowDown", { ctrlKey: true }), false)).toBe(0);
    expect(tabStep(key("PageDown", { ctrlKey: true, altKey: true, shiftKey: true }), false)).toBe(0);
    expect(tabStep(key("ArrowUp", { altKey: true, ctrlKey: true }), false)).toBe(0);
    expect(tabStep(key("PageDown", { ctrlKey: true, metaKey: true, shiftKey: true }), true)).toBe(0);
  });
});

describe("isTextEntry", () => {
  it("is true inside inputs, text areas, selects and editable content", () => {
    const input = document.createElement("input");
    const area = document.createElement("textarea");
    const select = document.createElement("select");
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    const inner = document.createElement("span");
    editable.appendChild(inner);
    document.body.append(input, area, select, editable);
    for (const el of [input, area, select, editable, inner]) expect(isTextEntry(el)).toBe(true);
  });
  it("is false on the grid itself and for no target", () => {
    const grid = document.createElement("div");
    grid.tabIndex = 0;
    document.body.append(grid);
    expect(isTextEntry(grid)).toBe(false);
    expect(isTextEntry(null)).toBe(false);
  });
});
