import { vi } from "vitest";
import type { CellStyle } from "@/api/generated/model";
import type { ShellContext } from "../menuModel";
import type { SheetGridApi } from "../gridApi";

export const PLAIN: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };

export function makeGrid(over: Partial<SheetGridApi> = {}): SheetGridApi {
  return {
    style: PLAIN,
    canWrite: true,
    format: vi.fn(),
    clear: vi.fn(),
    exec: vi.fn(),
    focus: vi.fn(),
    commitEditor: vi.fn(),
    editorOpen: () => false,
    borders: vi.fn(),
    merge: vi.fn(),
    unmerge: vi.fn(),
    selection: { single: false, merged: false, hiddenValues: () => false },
    paint: "off",
    armPaint: vi.fn(),
    disarmPaint: vi.fn(),
    alternating: { open: vi.fn(), narrow: false },
    ...over,
  };
}

/** A context of a writer on a sheet tab with a mounted grid; every callback is a spy. */
export function makeCtx(over: Partial<ShellContext> = {}): ShellContext {
  return {
    writable: true,
    canCreate: true,
    canTrash: true,
    trashing: false,
    tab: "sheet",
    canUndo: true,
    canRedo: true,
    undo: vi.fn(),
    redo: vi.fn(),
    sheetGrid: makeGrid(),
    panel: null,
    togglePanel: vi.fn(),
    gridlines: true,
    setGridlines: vi.fn(),
    zoom: 100,
    setZoom: vi.fn(),
    insert: { pivot: { why: null, sourceKey: "t1" }, chart: { why: null, source: { tab: "t1" } } },
    tabLimitWhy: null,
    insertPivot: vi.fn(),
    insertChart: vi.fn(),
    insertSheet: vi.fn(),
    insertDataTab: vi.fn(),
    canRefresh: true,
    refresh: vi.fn(),
    hasRefreshSettings: true,
    openRefreshSettings: vi.fn(),
    canGoToRow: true,
    goToRow: vi.fn(),
    newWorkbook: vi.fn(),
    openList: vi.fn(),
    makeCopy: vi.fn(),
    moveToTrash: vi.fn(),
    customFormat: vi.fn(),
    confirmMerge: vi.fn(),
    openShortcuts: vi.fn(),
    openDocs: vi.fn(),
    canExport: false,
    exportMaxRows: 1_000_000,
    exportSelection: null,
    exportAs: vi.fn(),
    canImport: false,
    importFile: vi.fn(),
    ...over,
  };
}
