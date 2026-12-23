import { describe, expect, it } from "vitest";
import { isTextEntry, tabStep } from "../tabKeys";

const key = (k: string, mods: { ctrlKey?: boolean; altKey?: boolean; shiftKey?: boolean; metaKey?: boolean } = {}) => ({
  key: k,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  metaKey: false,
  ...mods,
});

describe("tabStep", () => {
  it("Ctrl+PgDn and Alt+Down go to the next tab, Ctrl+PgUp and Alt+Up to the previous one", () => {
    expect(tabStep(key("PageDown", { ctrlKey: true }))).toBe(1);
    expect(tabStep(key("PageDown", { ctrlKey: true, shiftKey: true }))).toBe(1);
    expect(tabStep(key("ArrowDown", { altKey: true }))).toBe(1);
    expect(tabStep(key("PageUp", { ctrlKey: true }))).toBe(-1);
    expect(tabStep(key("PageUp", { ctrlKey: true, shiftKey: true }))).toBe(-1);
    expect(tabStep(key("ArrowUp", { altKey: true }))).toBe(-1);
  });
  it("other keys and mixed modifiers are not tab steps", () => {
    expect(tabStep(key("PageDown"))).toBe(0);
    expect(tabStep(key("ArrowDown"))).toBe(0);
    expect(tabStep(key("ArrowDown", { ctrlKey: true }))).toBe(0);
    expect(tabStep(key("PageDown", { ctrlKey: true, altKey: true }))).toBe(0);
    expect(tabStep(key("ArrowUp", { altKey: true, ctrlKey: true }))).toBe(0);
    expect(tabStep(key("PageDown", { ctrlKey: true, metaKey: true }))).toBe(0);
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
