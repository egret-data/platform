import type { ExtractApi } from "../extract/useExtractHost";
import type { MoveTableApi } from "../objects/moveActions";
import type { BorderPreset, BorderSide, CellStyle, CellStylePatch, MergeMode } from "../grid/sheet/types";

/**
 * What the menu bar and the toolbar can do on the sheet tab's grid: format and clear the selection, copy and cut it.
 * The grid hands it up while it is mounted and takes it back (`null`) when the tab closes.
 */
export interface SheetGridApi {
  /** The active cell's style, for the toggles' `aria-pressed`. */
  style: CellStyle;
  canWrite: boolean;
  /** The active cell; of a merged area its top-left one. */
  activeCell?: () => { r: number; c: number };
  /** The object selected over the cells (a table), or null: while one is, nothing here acts on the cells hidden under it. */
  object?: { type: string; id: string; name: string } | null;
  format: (patch: CellStylePatch) => void;
  clear: (what: "formats" | "all" | "contents") => void;
  /** Cut or copy the selection through the grid's own clipboard handlers. */
  exec: (kind: "copy" | "cut") => void;
  focus: () => void;
  /** Selects a data cell of a table on this sheet (its first one unless said) and gives the table the focus; false when it is not here. */
  enterTable?: (id: string, cell?: { row: number; col: number }) => boolean;
  /** The focus goes back to this table, on the cell it was on; false when it is not on screen here. */
  focusTable?: (id: string) => boolean;
  /** One `borders` op for the selection: a preset drawn with `side`, or `none` (no side) to remove. */
  borders: (preset: BorderPreset, side?: BorderSide) => void;
  merge: (mode: MergeMode) => void;
  unmerge: () => void;
  /** What the selection is, for the merge items: one cell (or one whole merge), whether it holds a merge, and whether merging in `mode` would drop a value. */
  selection: { single: boolean; merged: boolean; hiddenValues: (mode: MergeMode) => boolean };
  /** Paint format: off, armed for one paste, or armed until Esc. */
  paint: "off" | "once" | "sticky";
  armPaint: (sticky: boolean) => void;
  disarmPaint: () => void;
  /** Commits the open cell editor as Enter would (control is being handed over); does nothing when none is open. */
  commitEditor: () => void;
  /** A cell editor is open (its text is not sent yet). */
  editorOpen: () => boolean;
  /**
   * The pivot the selection is in. `part`: the format calls then change that part of the pivot, `hint` says which, and `why` why they
   * cannot; null when the pivot got smaller and no longer covers the selection.
   */
  pivot?: { id: string; part: { hint: string | null; why: string | null } | null } | null;
  /** Move or resize a table of this sheet (G3 F8); absent like `extract`. */
  moveTable?: MoveTableApi;
  /** Alternating colours of the selected cells (G7b F3); absent like `extract`. */
  alternating?: { open: () => void; narrow: boolean };
  /** Extract, Update extract and Explode on this sheet (G6); absent where the grid is mounted without a workbook around it. */
  extract?: ExtractApi;
}
