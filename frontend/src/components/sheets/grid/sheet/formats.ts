import type { CellOp, CellRange } from "./types";

/** The codes of the Number format shortcuts (keymap.ts format.num.*): number, time, date, currency, percent, scientific (spec §9, Excel's own codes). */
export const SHORTCUT_FORMATS = ["#,##0.00", "h:mm AM/PM", "d-mmm-yy", "$#,##0.00", "0%", "0.00E+00"] as const;

/** The longest custom number format, in characters: the server's MAX_NUM_FMT (crates/egret-sheets/src/sheet/ops.rs). */
export const MAX_FORMAT_CODE = 100;

/** A custom code's length as the server counts it: characters (code points, not UTF-16 units) of the trimmed code. */
export function formatCodeLength(code: string): number {
  return [...code.trim()].length;
}

/** The Format menu's custom code: empty resets to General; a code over MAX_FORMAT_CODE characters is refused. */
export function customFormatOp(range: CellRange, code: string): CellOp | null {
  const trimmed = code.trim();
  if (formatCodeLength(trimmed) > MAX_FORMAT_CODE) return null;
  return { op: "format", range, style: { num_fmt: trimmed === "" ? null : trimmed } };
}
