import { describe, expect, it, vi } from "vitest";
import { KEYMAP } from "../keymap";
import { runCommentShortcut, runShortcut, shortcutRows } from "../shortcuts";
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

  it("the shortcuts dialog lists every chord of the map once, and Add comment only for a person who can comment", () => {
    for (const mac of [false, true]) {
      const rows = shortcutRows(mac, true);
      const ids = rows.map(r => r.id);
      expect(new Set(ids).size).toBe(ids.length);
      expect(ids).toEqual(KEYMAP.map(b => b.id));
      expect(shortcutRows(mac).map(r => r.id)).toEqual(ids.filter(id => id !== "comment.add"));
      for (const r of rows) expect(r.keys.length).toBe((mac ? KEYMAP.find(b => b.id === r.id)!.mac : KEYMAP.find(b => b.id === r.id)!.win).length);
    }
    expect(shortcutRows(false).find(r => r.id === "edit.redo")!.keys).toEqual(["Ctrl+Y", "Ctrl+Shift+Z"]);
    expect(shortcutRows(true).find(r => r.id === "format.bold")!.keys).toEqual(["⌘B"]);
  });
});

describe("comment shortcut (Ctrl+Alt+M, Cmd+Option+M)", () => {
  const altGraph = (init: KeyboardEventInit) => {
    const event = key(init);
    Object.defineProperty(event, "getModifierState", { value: (k: string) => k === "AltGraph" });
    return event;
  };

  it("Ctrl+Alt+M opens the box on Windows and Linux", () => {
    const run = vi.fn();
    const event = key({ code: "KeyM", key: "m", ctrlKey: true, altKey: true });
    expect(runCommentShortcut(event, run, false)).toBe(true);
    expect(run).toHaveBeenCalledTimes(1);
    expect(event.defaultPrevented).toBe(true);
  });

  it("AltGr never does: a named AltGraph, or Ctrl+Alt that typed another character", () => {
    const run = vi.fn();
    expect(runCommentShortcut(altGraph({ code: "KeyM", key: "m", ctrlKey: true, altKey: true }), run, false)).toBe(false);
    expect(runCommentShortcut(key({ code: "KeyM", key: "µ", ctrlKey: true, altKey: true }), run, false)).toBe(false);
    expect(runCommentShortcut(key({ code: "KeyM", key: "M", ctrlKey: true, altKey: true, shiftKey: true }), run, false)).toBe(false);
    expect(run).not.toHaveBeenCalled();
  });

  it("Cmd+Option+M on a Mac reads the key's place, since Option changes the character", () => {
    const run = vi.fn();
    expect(runCommentShortcut(key({ code: "KeyM", key: "µ", metaKey: true, altKey: true }), run, true)).toBe(true);
    expect(runCommentShortcut(key({ code: "KeyM", key: "m", ctrlKey: true, altKey: true }), run, true)).toBe(false);
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("does nothing while typing in a field, the comment box included, or when already handled", () => {
    const run = vi.fn();
    const box = document.createElement("textarea");
    expect(runCommentShortcut(key({ code: "KeyM", key: "m", ctrlKey: true, altKey: true }, box), run, false)).toBe(false);
    const handled = key({ code: "KeyM", key: "m", ctrlKey: true, altKey: true });
    handled.preventDefault();
    expect(runCommentShortcut(handled, run, false)).toBe(false);
    expect(run).not.toHaveBeenCalled();
  });

  it("does nothing behind an open dialog or menu", () => {
    const run = vi.fn();
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.append(dialog);
    try {
      expect(runCommentShortcut(key({ code: "KeyM", key: "m", ctrlKey: true, altKey: true }), run, false)).toBe(false);
    } finally {
      dialog.remove();
    }
    expect(run).not.toHaveBeenCalled();
    expect(runCommentShortcut(key({ code: "KeyM", key: "m", ctrlKey: true, altKey: true }), run, false)).toBe(true);
  });

  it("the grid's own shortcuts do nothing while typing in the comment box", () => {
    const box = document.createElement("textarea");
    box.setAttribute("aria-label", "Comment on B12");
    const ctx = makeCtx();
    expect(runShortcut(key({ code: "KeyB", key: "b", ctrlKey: true }, box), buildActions(), ctx)).toBe(false);
    expect(runShortcut(key({ code: "KeyZ", key: "z", ctrlKey: true }, box), buildActions(), ctx)).toBe(false);
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
    expect(ctx.undo).not.toHaveBeenCalled();
  });
});
