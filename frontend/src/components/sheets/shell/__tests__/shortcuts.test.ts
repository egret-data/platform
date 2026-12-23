import { describe, expect, it, vi } from "vitest";
import { SHORTCUT_TABLE, runShortcut } from "../shortcuts";
import { buildActions } from "../menuModel";
import { makeCtx } from "./ctx";

function key(init: KeyboardEventInit, target?: Element): KeyboardEvent {
  const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init });
  if (target !== undefined) Object.defineProperty(event, "target", { value: target });
  return event;
}

describe("shortcuts", () => {
  it("Ctrl+B outside any editor toggles bold", () => {
    const ctx = makeCtx();
    const event = key({ code: "KeyB", key: "b", ctrlKey: true });
    expect(runShortcut(event, buildActions(), ctx)).toBe(true);
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ b: true });
    expect(event.defaultPrevented).toBe(true);
  });

  it("shortcut_does_not_fire_while_editing: a text field, a textarea or an editable element keeps its keys", () => {
    for (const el of [document.createElement("input"), document.createElement("textarea")]) {
      const ctx = makeCtx();
      const event = key({ code: "KeyB", key: "b", ctrlKey: true }, el);
      expect(runShortcut(event, buildActions(), ctx)).toBe(false);
      expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
      expect(event.defaultPrevented).toBe(false);
    }
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    const ctx = makeCtx();
    expect(runShortcut(key({ code: "KeyB", key: "b", ctrlKey: true }, editable), buildActions(), ctx)).toBe(false);
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
  });

  it("does nothing for a viewer, a handled event, or a different modifier", () => {
    const ro = makeCtx({ writable: false });
    expect(runShortcut(key({ code: "KeyB", key: "b", ctrlKey: true }), buildActions(), ro)).toBe(false);
    expect(ro.sheetGrid!.format).not.toHaveBeenCalled();
    const ctx = makeCtx();
    const handled = key({ code: "KeyB", key: "b", ctrlKey: true });
    handled.preventDefault();
    expect(runShortcut(handled, buildActions(), ctx)).toBe(false);
    expect(runShortcut(key({ code: "KeyB", key: "b", ctrlKey: true, altKey: true }), buildActions(), ctx)).toBe(false);
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
  });

  it("the shortcuts dialog table lists every action that shows a shortcut, once", () => {
    const shown = buildActions().filter(a => a.shortcut !== undefined);
    expect(SHORTCUT_TABLE.map(r => r.keys).sort()).toEqual(shown.map(a => a.shortcut!).sort());
    vi.fn();
  });
});
