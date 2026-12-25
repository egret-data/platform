import type { CellOp, CellRange, CellStyle } from "./types";

/** Ctrl+Shift+1…6: number, time, date, currency, percent, scientific (spec §9, Excel's own codes). */
export const SHORTCUT_FORMATS = ["#,##0.00", "h:mm AM/PM", "d-mmm-yy", "$#,##0.00", "0%", "0.00E+00"] as const;

/** The longest custom number format, in characters: the server's MAX_NUM_FMT (crates/egret-sheets/src/sheet/ops.rs). */
export const MAX_FORMAT_CODE = 100;

/** A custom code's length as the server counts it: characters (code points, not UTF-16 units) of the trimmed code. */
export function formatCodeLength(code: string): number {
  return [...code.trim()].length;
}

export interface FormatKeyEvent {
  key: string;
  code?: string;
  ctrlKey?: boolean;
  metaKey?: boolean;
  shiftKey?: boolean;
  altKey?: boolean;
}

/** The `format` op a formatting shortcut means, or null when the key is not one. `active` is the active cell's style. */
export function formatShortcut(event: FormatKeyEvent, range: CellRange, active: CellStyle): CellOp | null {
  if (event.ctrlKey !== true && event.metaKey !== true) return null;
  if (event.altKey === true) return null;
  const code = event.code ?? "";
  if (event.shiftKey === true) {
    const digit = /^Digit([1-6])$/.exec(code);
    if (digit === null) return null;
    return { op: "format", range, style: { num_fmt: SHORTCUT_FORMATS[Number(digit[1]) - 1] } };
  }
  if (code === "KeyB") return { op: "format", range, style: { b: active.b ? null : true } };
  if (code === "KeyI") return { op: "format", range, style: { i: active.i ? null : true } };
  if (code === "KeyU") return { op: "format", range, style: { u: active.u ? null : true } };
  return null;
}

/** The Format menu's custom code: empty resets to General; a code over MAX_FORMAT_CODE characters is refused. */
export function customFormatOp(range: CellRange, code: string): CellOp | null {
  const trimmed = code.trim();
  if (formatCodeLength(trimmed) > MAX_FORMAT_CODE) return null;
  return { op: "format", range, style: { num_fmt: trimmed === "" ? null : trimmed } };
}
