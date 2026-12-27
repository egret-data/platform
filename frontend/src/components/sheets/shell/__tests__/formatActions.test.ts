import { describe, expect, it, vi } from "vitest";
import { availability, buildActions, formatAvailability, READ_ONLY_WHY } from "../menuModel";
import { runShortcut } from "../shortcuts";
import { makeCtx, makeGrid } from "./ctx";

const actions = buildActions();
const byId = (id: string) => actions.find(a => a.id === id)!;
const run = (id: string, ctx = makeCtx()) => byId(id).run(ctx);

describe("a table is selected on the sheet", () => {
  const ctx = makeCtx({ sheetGrid: makeGrid({ object: { type: "table", id: "o1", name: "Orders" }, selection: { single: false, merged: true, hiddenValues: () => false } }) });
  it.each(["format.bold", "format.strike", "format.num.dec-more", "format.merge.all", "format.unmerge", "format.borders.all", "format.clear", "format.paint", "edit.cut", "edit.copy", "edit.delete"])("%s is off and says why: its cells are not on screen", id => {
    expect(availability(byId(id), ctx)).toBe('"Orders" is selected. Select cells of the sheet first.');
  });
  it("the colour pickers too; Undo is not about the selection", () => {
    expect(formatAvailability(ctx)).toMatch(/^"Orders" is selected/);
    expect(availability(byId("edit.undo"), ctx)).toBeNull();
  });
});

describe("Format actions: merge", () => {
  it("merges at once when no hidden cell holds a value", () => {
    const ctx = makeCtx();
    run("format.merge.all", ctx);
    expect(ctx.sheetGrid!.merge).toHaveBeenCalledWith("all");
    expect(ctx.confirmMerge).not.toHaveBeenCalled();
  });

  it("asks first when merging would drop a value, and merges nothing until it is confirmed", () => {
    const hiddenValues = vi.fn(() => true);
    const ctx = makeCtx({ sheetGrid: makeGrid({ selection: { single: false, merged: false, hiddenValues } }) });
    run("format.merge.horizontal", ctx);
    expect(hiddenValues).toHaveBeenCalledWith("horizontal");
    expect(ctx.confirmMerge).toHaveBeenCalledWith("horizontal");
    expect(ctx.sheetGrid!.merge).not.toHaveBeenCalled();
  });

  it("is off on a single cell with a reason, and Unmerge only where a merge is selected", () => {
    const single = makeCtx({ sheetGrid: makeGrid({ selection: { single: true, merged: false, hiddenValues: () => false } }) });
    for (const id of ["format.merge.all", "format.merge.horizontal", "format.merge.vertical"]) expect(availability(byId(id), single)).toBe("Select two or more cells to merge");
    expect(availability(byId("format.unmerge"), single)).toBe("The selection holds no merged cells");
    const merged = makeCtx({ sheetGrid: makeGrid({ selection: { single: true, merged: true, hiddenValues: () => false } }) });
    expect(availability(byId("format.unmerge"), merged)).toBeNull();
    run("format.unmerge", merged);
    expect(merged.sheetGrid!.unmerge).toHaveBeenCalled();
  });
});

describe("Format actions: borders, fonts, wrapping", () => {
  it("Borders > Outer is one borders call with a thin black side", () => {
    const ctx = makeCtx();
    run("format.borders.outer", ctx);
    expect(ctx.sheetGrid!.borders).toHaveBeenCalledTimes(1);
    expect(ctx.sheetGrid!.borders).toHaveBeenCalledWith("outer", { style: "thin", color: "#000000" });
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
  });

  it("Borders > None sends no side", () => {
    const ctx = makeCtx();
    run("format.borders.none", ctx);
    expect(ctx.sheetGrid!.borders).toHaveBeenCalledWith("none", undefined);
  });

  it("each style action sends its own patch", () => {
    const ctx = makeCtx();
    run("format.size.12", ctx);
    run("format.font.Arial", ctx);
    run("format.wrap.wrap", ctx);
    run("format.valign.top", ctx);
    expect((ctx.sheetGrid!.format as ReturnType<typeof vi.fn>).mock.calls.map(c => c[0])).toEqual([{ size: 12 }, { font: "Arial" }, { wrap: "wrap" }, { v: "top" }]);
  });

  it("Strikethrough toggles from the active cell", () => {
    const ctx = makeCtx({ sheetGrid: makeGrid({ style: { id: 1, num_fmt: null, b: false, i: false, u: false, h: null, strike: true } }) });
    expect(byId("format.strike").checked!(ctx)).toBe(true);
    run("format.strike", ctx);
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ strike: null });
  });
});

describe("Format actions: paint format", () => {
  it("one click arms it once and a second click disarms it; a double click arms it sticky", () => {
    const off = makeCtx();
    run("format.paint", off);
    expect(off.sheetGrid!.armPaint).toHaveBeenCalledWith(false);
    byId("format.paint").runSticky!(off);
    expect(off.sheetGrid!.armPaint).toHaveBeenLastCalledWith(true);
    const on = makeCtx({ sheetGrid: makeGrid({ paint: "once" }) });
    run("format.paint", on);
    expect(on.sheetGrid!.disarmPaint).toHaveBeenCalled();
  });
});

describe("Format actions: read-only and Ctrl+\\", () => {
  it("a viewer has every new format action off, told why", () => {
    const ctx = makeCtx({ writable: false });
    const ids = actions.filter(a => /^format\.(merge|unmerge|borders|size|font|wrap|valign|strike|paint)/.test(a.id)).map(a => a.id);
    expect(ids.length).toBeGreaterThan(30);
    for (const id of ids) expect(availability(byId(id), ctx)).toBe(READ_ONLY_WHY);
  });

  it("Ctrl+\\ clears the formats of the selection", () => {
    const ctx = makeCtx();
    const event = new KeyboardEvent("keydown", { code: "Backslash", ctrlKey: true, cancelable: true });
    expect(runShortcut(event, actions, ctx)).toBe(true);
    expect(ctx.sheetGrid!.clear).toHaveBeenCalledWith("formats");
  });
});
