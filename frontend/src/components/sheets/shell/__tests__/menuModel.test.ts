import { describe, expect, it, vi } from "vitest";
import { availability, stepDecimals, buildActions, MENU_ORDER, READ_ONLY_WHY, S4_WHY } from "../menuModel";
import { makeCtx, makeGrid } from "./ctx";

const actions = buildActions();
const byId = (id: string) => actions.find(a => a.id === id)!;

describe("menuModel", () => {
  it("action ids are unique", () => {
    const ids = actions.map(a => a.id);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("every bound shortcut is unique and every bound action shows it", () => {
    const bound = actions.filter(a => a.bind === true);
    expect(bound.length).toBeGreaterThan(0);
    for (const a of bound) expect(a.shortcut).toBeTruthy();
    const keys = bound.map(a => a.shortcut);
    expect(new Set(keys).size).toBe(keys.length);
  });

  it("every action sits in a known menu", () => {
    for (const a of actions) expect(MENU_ORDER).toContain(a.menu);
  });

  it("every toolbar action also has a menu entry", () => {
    const toolbar = actions.filter(a => a.toolbar !== undefined);
    expect(toolbar.length).toBeGreaterThan(8);
    for (const a of toolbar) expect(a.menu).toBeTruthy();
  });

  it("the mock's labels are there, in the mock's menus", () => {
    const labels = (menu: string) => actions.filter(a => a.menu === menu).map(a => a.label);
    expect(labels("File")).toEqual(["New workbook", "Open…", "Make a copy", "Import file…", "Export as Excel (.xlsx)", "Export current sheet as CSV", "Version history", "Move to trash"]);
    expect(labels("Edit")).toEqual(["Undo", "Redo", "Cut", "Copy", "Paste", "Delete values", "Go to row…"]);
    expect(labels("View")).toEqual(["Gridlines", "Pivot or chart editor", "Data connections panel"]);
    expect(labels("Insert")).toEqual(["Data table…", "Pivot table", "Chart", "Sheet"]);
    expect(labels("Data")).toEqual(["Refresh", "Columns…"]);
    expect(labels("Help")).toEqual(["Keyboard shortcuts", "Egret Sheets docs"]);
    expect(labels("Format")).toEqual(
      expect.arrayContaining(["Number", "Currency", "Percent", "Plain text", "Bold", "Italic", "Underline", "Align left", "Align center", "Align right", "Clear formatting"]),
    );
  });

  it("the S4 slots are off for everyone and say why", () => {
    for (const id of ["file.import", "file.export-xlsx", "file.export-csv"]) {
      expect(availability(byId(id), makeCtx())).toBe(S4_WHY);
    }
    expect(S4_WHY).toBe("Arrives with import and export (S4)");
  });

  it("a viewer is told they cannot edit on every write action", () => {
    const ctx = makeCtx({ writable: false });
    const writes = actions.filter(a => a.write === true);
    expect(writes.map(a => a.id)).toEqual(expect.arrayContaining(["edit.undo", "edit.delete", "insert.pivot", "format.bold"]));
    expect(writes.map(a => a.id)).not.toContain("file.trash");
    for (const a of writes) expect(availability(a, ctx)).toBe(READ_ONLY_WHY);
    expect(READ_ONLY_WHY).toBe("You can view this workbook but not edit it");
  });

  it("Format needs a sheet tab; Go to row and Refresh need a data tab", () => {
    expect(availability(byId("format.bold"), makeCtx({ sheetGrid: null, tab: "data" }))).toMatch(/sheet tab/);
    expect(availability(byId("edit.gotorow"), makeCtx({ tab: "sheet", canGoToRow: false }))).toMatch(/data tab/);
    expect(availability(byId("data.refresh"), makeCtx({ canRefresh: false }))).toMatch(/data tab/);
  });

  it("Bold follows the active cell and sends the toggle", () => {
    const grid = makeGrid({ style: { id: 1, num_fmt: null, b: true, i: false, u: false, h: null } });
    const ctx = makeCtx({ sheetGrid: grid });
    const bold = byId("format.bold");
    expect(bold.toolbar?.pressed?.(ctx)).toBe(true);
    bold.run(ctx);
    expect(grid.format).toHaveBeenCalledWith({ b: null });
    const plain = makeGrid();
    byId("format.bold").run(makeCtx({ sheetGrid: plain }));
    expect(plain.format).toHaveBeenCalledWith({ b: true });
  });

  it("Delete values clears contents; Clear formatting clears formats", () => {
    const grid = makeGrid();
    byId("edit.delete").run(makeCtx({ sheetGrid: grid }));
    expect(grid.clear).toHaveBeenCalledWith("contents");
    byId("format.clear").run(makeCtx({ sheetGrid: grid }));
    expect(grid.clear).toHaveBeenCalledWith("formats");
  });

  it("Gridlines flips the setting", () => {
    const ctx = makeCtx({ gridlines: true });
    byId("view.gridlines").run(ctx);
    expect(ctx.setGridlines).toHaveBeenCalledWith(false);
  });

  it("Undo and Redo follow what can be undone", () => {
    expect(availability(byId("edit.undo"), makeCtx({ canUndo: false }))).not.toBeNull();
    const ctx = makeCtx();
    expect(availability(byId("edit.undo"), ctx)).toBeNull();
    byId("edit.undo").run(ctx);
    expect(ctx.undo).toHaveBeenCalledOnce();
    vi.clearAllMocks();
  });

  it("Make a copy and New workbook need workspace write, not workbook write", () => {
    expect(availability(byId("file.copy"), makeCtx({ writable: false, canCreate: true }))).toBeNull();
    expect(availability(byId("file.new"), makeCtx({ canCreate: false }))).not.toBeNull();
  });

  it("stepDecimals adds and removes one decimal place, keeping the rest of the code", () => {
    expect(stepDecimals(null, 1)).toBe("#,##0.0");
    expect(stepDecimals("@", 1)).toBe("#,##0.0");
    expect(stepDecimals("#,##0", 1)).toBe("#,##0.0");
    expect(stepDecimals("#,##0.00", 1)).toBe("#,##0.000");
    expect(stepDecimals("#,##0.00", -1)).toBe("#,##0.0");
    expect(stepDecimals("#,##0.000", -1)).toBe("#,##0.00");
    expect(stepDecimals("#,##0.0", -1)).toBe("#,##0");
    expect(stepDecimals("#,##0", -1)).toBe("#,##0");
    expect(stepDecimals("0.00%", 1)).toBe("0.000%");
    expect(stepDecimals("0.00%", -1)).toBe("0.0%");
    expect(stepDecimals("0%", 1)).toBe("0.0%");
  });
});
