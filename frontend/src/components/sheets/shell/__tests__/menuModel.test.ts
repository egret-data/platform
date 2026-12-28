import { optionsTable } from "../../objects/optionsAction";
import { describe, expect, it, vi } from "vitest";
import { availability, isHidden, stepDecimals, buildActions, MENU_ORDER, IMPORT_BUSY_WHY, READ_ONLY_WHY, SELECTION_WHY } from "../menuModel";
import { makeCtx, makeGrid } from "./ctx";
import { actionKeys } from "../ActionItem";
import { KEYMAP, shortcutText } from "../keymap";

const actions = buildActions();
const byId = (id: string) => actions.find(a => a.id === id)!;

describe("menuModel", () => {
  it("a write action that is off because someone else has control says that, not 'view only'", () => {
    const bold = byId("format.bold");
    expect(availability(bold, makeCtx({ writable: false }))).toBe(READ_ONLY_WHY);
    expect(availability(bold, makeCtx({ writable: false, writeOffWhy: "Lan is editing this workbook." }))).toBe("Lan is editing this workbook.");
  });

  it("action ids are unique", () => {
    const ids = actions.map(a => a.id);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("every bound action has a chord in the keymap and shows it in the menu; no chord is bound twice", () => {
    const bound = actions.filter(a => a.bind === true);
    expect(bound.map(a => a.id).sort()).toEqual(
      ["format.bold", "format.italic", "format.underline", "format.clear", "help.shortcuts", ...["number", "time", "date", "currency", "percent", "scientific"].map(n => `format.num.${n}`)].sort(),
    );
    for (const mac of [false, true]) {
      for (const a of bound) expect(actionKeys(a, mac)?.text).toBe(shortcutText(a.id, mac));
      for (const a of bound) expect(actionKeys(a, mac)?.text).toBeTruthy();
      const chords = KEYMAP.flatMap(b => (mac ? b.mac : b.win).map(c => `${b.scope}:${JSON.stringify(c)}`));
      expect(new Set(chords).size).toBe(chords.length);
    }
  });

  it("the paste item names the paste keys of the platform", () => {
    const why = byId("edit.paste").why!;
    expect(why(makeCtx())).toBe("Press Ctrl+V: a browser menu cannot read the clipboard");
    const spy = vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
    expect(why(makeCtx())).toBe("Press ⌘V: a browser menu cannot read the clipboard");
    spy.mockRestore();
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
    expect(labels("File")).toEqual([
      "New workbook",
      "Open…",
      "Make a copy",
      "Import file…",
      "Export tab as Excel (.xlsx)",
      "Export tab as CSV",
      "Export selection as Excel (.xlsx)",
      "Export selection as CSV",
      "Export table as Excel (.xlsx)",
      "Export table as CSV",
      "Version history",
      "Move to trash",
    ]);
    expect(labels("Edit")).toEqual(["Undo", "Redo", "Cut", "Copy", "Paste", "Delete values", "Go to row…"]);
    expect(labels("View")).toEqual(["Gridlines", "Pivot or chart editor", "50%", "75%", "90%", "100%", "125%", "150%", "200%", "Data connections panel"]);
    expect(labels("Insert")).toEqual(["Data table…", "Pivot table", "Chart", "Sheet"]);
    expect(labels("Data")).toEqual(["Refresh", "Refresh settings…", "Columns…", "Show as a table in the sheet", "Table options…", "Extract to cells…", "Update extract…", "Explode table…", "Move or resize table…"]);
    expect(labels("Help")).toEqual(["Keyboard shortcuts", "Egret Sheets docs"]);
    expect(labels("Format")).toEqual(
      expect.arrayContaining(["Number", "Currency", "Percent", "Plain text", "Bold", "Italic", "Underline", "Align left", "Align center", "Align right", "Clear formatting"]),
    );
  });

  it("Import file… opens the file picker for a writer, says why while an import is open, and is read-only for a viewer", () => {
    const ctx = makeCtx({ canImport: true });
    expect(availability(byId("file.import"), ctx)).toBeNull();
    byId("file.import").run(ctx);
    expect(ctx.importFile).toHaveBeenCalledTimes(1);
    expect(availability(byId("file.import"), makeCtx({ canImport: false }))).toBe(IMPORT_BUSY_WHY);
    expect(IMPORT_BUSY_WHY).toBe("Finish the import that is open first");
    expect(availability(byId("file.import"), makeCtx({ canImport: false, tabLimitWhy: "This workbook already has the most tabs allowed (20)." }))).toBe(
      "This workbook already has the most tabs allowed (20).",
    );
    expect(availability(byId("file.import"), makeCtx({ writable: false, canImport: false }))).toBe(READ_ONLY_WHY);
  });

  const EXPORTS = ["file.export-xlsx", "file.export-csv", "file.export-sel-xlsx", "file.export-sel-csv"];

  it("the export items are hidden without sheet:export, and shown with it", () => {
    for (const id of EXPORTS) {
      expect(isHidden(byId(id), makeCtx({ canExport: false }))).toBe(true);
      expect(isHidden(byId(id), makeCtx({ canExport: true }))).toBe(false);
    }
    // Only where a table stands over a sheet's cells: the sheet's own file leaves it out.
    for (const id of ["file.export-table-xlsx", "file.export-table-csv"]) {
      const exportTable = { name: "Orders", start: vi.fn() };
      expect(isHidden(byId(id), makeCtx({ canExport: true }))).toBe(true);
      expect(isHidden(byId(id), makeCtx({ canExport: false, exportTable }))).toBe(true);
      expect(isHidden(byId(id), makeCtx({ canExport: true, exportTable }))).toBe(false);
    }
    // Only where one table fills the sheet is there something to show as a table.
    expect(isHidden(byId("data.unfill"), makeCtx())).toBe(true);
    expect(isHidden(byId("data.unfill"), makeCtx({ unfill: () => undefined }))).toBe(false);
    // A workbook without tables on its sheets has no such pane.
    expect(isHidden(byId("data.table-options"), makeCtx())).toBe(true);
    // Everything else is always shown.
    for (const a of actions.filter(a => !EXPORTS.includes(a.id) && !["data.unfill", "data.table-options", "file.export-table-xlsx", "file.export-table-csv"].includes(a.id))) expect(isHidden(a, makeCtx({ canExport: false }))).toBe(false);
  });

  it("Table options… is for a viewer too, and says why when no table is meant", () => {
    const open = vi.fn();
    const ctx = makeCtx({ writable: false, tableOptions: { why: null, open } });
    expect(isHidden(byId("data.table-options"), ctx)).toBe(false);
    expect(availability(byId("data.table-options"), ctx)).toBeNull();
    byId("data.table-options").run(ctx);
    expect(open).toHaveBeenCalledTimes(1);
    expect(availability(byId("data.table-options"), makeCtx({ tableOptions: { why: "Select a table first", open } }))).toBe("Select a table first");
    expect(optionsTable("o2", [{ id: "o1" }, { id: "o2" }])).toEqual({ id: "o2", why: null });
    expect(optionsTable(null, [{ id: "o1" }])).toEqual({ id: "o1", why: null });
    expect(optionsTable(null, [{ id: "o1" }, { id: "o2" }]).why).toBe("Select a table first");
    expect(optionsTable(null, []).why).toBe("This sheet has no connected table");
  });

  it("a viewer with sheet:export may still export (export is not a write)", () => {
    const ctx = makeCtx({ writable: false, canExport: true, exportSelection: { r0: 0, c0: 0, r1: 1, c1: 1 } });
    for (const id of EXPORTS) expect(availability(byId(id), ctx)).toBeNull();
  });

  it("export tab sends the format with scope tab on every tab kind", () => {
    for (const tab of ["data", "sheet", "pivot", "chart"] as const) {
      const ctx = makeCtx({ canExport: true, tab });
      byId("file.export-xlsx").run(ctx);
      byId("file.export-csv").run(ctx);
      expect(ctx.exportAs).toHaveBeenNthCalledWith(1, "xlsx", "tab");
      expect(ctx.exportAs).toHaveBeenNthCalledWith(2, "csv", "tab");
    }
  });

  it("export selection needs a selection on a data or sheet tab, and says why otherwise", () => {
    const range = { r0: 1, c0: 0, r1: 4, c1: 2 };
    expect(availability(byId("file.export-sel-csv"), makeCtx({ canExport: true, exportSelection: null }))).toBe(SELECTION_WHY);
    for (const tab of ["pivot", "chart"] as const) {
      expect(availability(byId("file.export-sel-xlsx"), makeCtx({ canExport: true, tab, exportSelection: range }))).toBe(SELECTION_WHY);
    }
    for (const tab of ["data", "sheet"] as const) {
      const ctx = makeCtx({ canExport: true, tab, exportSelection: range });
      expect(availability(byId("file.export-sel-xlsx"), ctx)).toBeNull();
      byId("file.export-sel-xlsx").run(ctx);
      byId("file.export-sel-csv").run(ctx);
      expect(ctx.exportAs).toHaveBeenNthCalledWith(1, "xlsx", "selection");
      expect(ctx.exportAs).toHaveBeenNthCalledWith(2, "csv", "selection");
    }
    expect(SELECTION_WHY).toBe("Select cells on a data or sheet tab to export them");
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
