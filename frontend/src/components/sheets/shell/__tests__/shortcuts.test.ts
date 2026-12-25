import { describe, expect, it } from "vitest";
import { KEYMAP } from "../keymap";
import { NOT_BOUND, runShortcut, shortcutRows } from "../shortcuts";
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
    expect(runShortcut(event, buildActions(), ctx, false)).toBe(true);
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ b: true });
    expect(event.defaultPrevented).toBe(true);
  });

  it("shortcut_does_not_fire_while_editing: a text field, a textarea or an editable element keeps its keys", () => {
    for (const el of [document.createElement("input"), document.createElement("textarea")]) {
      const ctx = makeCtx();
      const event = key({ code: "KeyB", key: "b", ctrlKey: true }, el);
      expect(runShortcut(event, buildActions(), ctx, false)).toBe(false);
      expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
      expect(event.defaultPrevented).toBe(false);
    }
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    const ctx = makeCtx();
    expect(runShortcut(key({ code: "KeyB", key: "b", ctrlKey: true }, editable), buildActions(), ctx, false)).toBe(false);
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
  });

  it("does nothing for a viewer, a handled event, or a different modifier", () => {
    const ro = makeCtx({ writable: false });
    expect(runShortcut(key({ code: "KeyB", key: "b", ctrlKey: true }), buildActions(), ro, false)).toBe(false);
    expect(ro.sheetGrid!.format).not.toHaveBeenCalled();
    const ctx = makeCtx();
    const handled = key({ code: "KeyB", key: "b", ctrlKey: true });
    handled.preventDefault();
    expect(runShortcut(handled, buildActions(), ctx, false)).toBe(false);
    expect(runShortcut(key({ code: "KeyB", key: "b", ctrlKey: true, altKey: true }), buildActions(), ctx, false)).toBe(false);
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
  });

  it("Ctrl+Shift+1 sets the number format; the Mac reads Control+Shift+1 and leaves Cmd+Shift+1 alone", () => {
    const ctx = makeCtx();
    expect(runShortcut(key({ code: "Digit1", key: "!", ctrlKey: true, shiftKey: true }), buildActions(), ctx, false)).toBe(true);
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ num_fmt: "#,##0.00" });
    const mac = makeCtx();
    expect(runShortcut(key({ code: "Digit1", key: "!", metaKey: true, shiftKey: true }), buildActions(), mac, true)).toBe(false);
    expect(runShortcut(key({ code: "Digit5", key: "%", ctrlKey: true, shiftKey: true }), buildActions(), mac, true)).toBe(true);
    expect(mac.sheetGrid!.format).toHaveBeenCalledWith({ num_fmt: "0%" });
  });

  it("Cmd+B is bold on the Mac and Ctrl+B is not", () => {
    const ctx = makeCtx();
    expect(runShortcut(key({ key: "b", code: "KeyB", ctrlKey: true }), buildActions(), ctx, true)).toBe(false);
    expect(runShortcut(key({ key: "b", code: "KeyB", metaKey: true }), buildActions(), ctx, true)).toBe(true);
    expect(ctx.sheetGrid!.format).toHaveBeenCalledTimes(1);
  });

  it("an input method's composition and AltGr never run a shortcut", () => {
    const ctx = makeCtx();
    expect(runShortcut(key({ key: "b", code: "KeyB", ctrlKey: true, isComposing: true }), buildActions(), ctx, false)).toBe(false);
    expect(runShortcut(key({ key: "b", code: "KeyB", ctrlKey: true, keyCode: 229 }), buildActions(), ctx, false)).toBe(false);
    expect(runShortcut(key({ key: "\\", code: "Backslash", ctrlKey: true, altKey: true }), buildActions(), ctx, false)).toBe(false);
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
    expect(ctx.sheetGrid!.clear).not.toHaveBeenCalled();
  });

  it("Ctrl+/ opens the shortcuts dialog, for a viewer too", () => {
    const ctx = makeCtx({ writable: false });
    expect(runShortcut(key({ key: "/", code: "Slash", ctrlKey: true }), buildActions(), ctx, false)).toBe(true);
    expect(ctx.openShortcuts).toHaveBeenCalled();
  });

  it("the shortcuts dialog lists every chord of the map once, and never a key that does nothing", () => {
    for (const mac of [false, true]) {
      const rows = shortcutRows(mac);
      const ids = rows.map(r => r.id);
      expect(new Set(ids).size).toBe(ids.length);
      expect(ids).not.toContain("comment.add");
      expect(ids).toEqual(KEYMAP.filter(b => !NOT_BOUND.has(b.id)).map(b => b.id));
      for (const r of rows) expect(r.keys.length).toBe((mac ? KEYMAP.find(b => b.id === r.id)!.mac : KEYMAP.find(b => b.id === r.id)!.win).length);
    }
    expect(shortcutRows(false).find(r => r.id === "edit.redo")!.keys).toEqual(["Ctrl+Y", "Ctrl+Shift+Z"]);
    expect(shortcutRows(true).find(r => r.id === "format.bold")!.keys).toEqual(["⌘B"]);
  });
});
