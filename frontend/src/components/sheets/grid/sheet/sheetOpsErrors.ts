import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";

export const SHEET_TOO_LARGE_TEXT = "Not saved: this change would make the workbook too large. Remove some content, then try again.";
export const SHEET_EVAL_TIMEOUT_TEXT = "The calculation took too long, so the change was not saved. Simplify the formulas, then try again.";
export const SESSION_EXPIRED_TEXT = "This sheet's session expired. Reload to keep working.";

function is(error: unknown, status: number, code?: string): error is ApiError {
  return error instanceof ApiError && error.status === status && (code === undefined || error.code === code);
}

export function isSessionExpired(error: unknown): boolean {
  return is(error, 410);
}

/** The plain sentence for a failed cells call: 413 `sheet_too_large`, 503 `sheet_eval_timeout`, 400 `invalid_op {index, reason}` and 410 (session expired); anything else goes through `errorText`. */
export function sheetOpsErrorText(error: unknown, fallback: string): string {
  if (is(error, 413, "sheet_too_large")) return SHEET_TOO_LARGE_TEXT;
  if (is(error, 503, "sheet_eval_timeout")) return SHEET_EVAL_TIMEOUT_TEXT;
  if (is(error, 410)) return SESSION_EXPIRED_TEXT;
  if (is(error, 400, "invalid_op")) {
    const details = (error.body as { details?: { index?: unknown; reason?: unknown } | null } | undefined)?.details;
    const index = typeof details?.index === "number" ? details.index + 1 : null;
    const reason = typeof details?.reason === "string" ? details.reason.replace(/\.$/, "") : null;
    if (index !== null && reason !== null) return `Change ${index} could not be applied: ${reason}.`;
    return "One of the changes could not be applied.";
  }
  return errorText(error, fallback);
}
