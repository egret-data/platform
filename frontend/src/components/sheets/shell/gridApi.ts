import type { CellStyle, CellStylePatch } from "../grid/sheet/types";

/**
 * What the menu bar and the toolbar can do on the sheet tab's grid: format and clear the selection, copy and cut it.
 * The grid hands it up while it is mounted and takes it back (`null`) when the tab closes.
 */
export interface SheetGridApi {
  /** The active cell's style, for the toggles' `aria-pressed`. */
  style: CellStyle;
  canWrite: boolean;
  format: (patch: CellStylePatch) => void;
  clear: (what: "formats" | "all" | "contents") => void;
  /** Cut or copy the selection through the grid's own clipboard handlers. */
  exec: (kind: "copy" | "cut") => void;
  focus: () => void;
}
