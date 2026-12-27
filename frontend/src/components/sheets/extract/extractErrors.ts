import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import { leaseCode } from "../collab/leaseErrors";
import { isMovedOn } from "../grid/sheet/readRetry";
import { isSessionExpired, sheetOpsErrorText } from "../grid/sheet/sheetOpsErrors";

/** Said on the menu items to a person without `sheet:export`: the server's own sentence for `extract_forbidden`. */
export const EXTRACT_FORBIDDEN_WHY = "You can edit this workbook but not copy its data into cells. Ask a workspace admin for export access.";
/** No answer came: the server may have written the cells. The dialog never sends them again by itself. */
export const NO_ANSWER_TEXT = "No answer came back, so the cells may already be on the sheet. Close this and look at the sheet before you try again.";
export const REOPENED_TEXT = "The table was opened again because its session had expired. Check the numbers, then try again.";
export const MOVED_ON_TEXT = "The workbook was changed by someone else, so nothing was written. Close this, press Reload above the sheet, then try again.";
export const EARLIER_CHANGE_TEXT = "An earlier change on this sheet is not saved yet. Close this and deal with it first.";

const NOT_READ = "The table could not be read. Try again.";
const NO_CONTROL = "You no longer have control of this workbook, so nothing was written. Ask for control, then try again.";

export class EarlierChange extends Error {}

const code = (error: unknown) => (error instanceof ApiError ? error.code : undefined);

/** What was read is no longer true: the numbers and the masked columns must be read and reviewed again. */
export function isReviewChanged(error: unknown): boolean {
  return code(error) === "extract_review_changed";
}

/** A request that ended without the server saying yes or no. A 503 is a "no" with a reason. */
export function isUnanswered(error: unknown): boolean {
  if (error instanceof EarlierChange) return false;
  return !(error instanceof ApiError) || (error.status >= 500 && error.status !== 503);
}

/** Why an op cannot apply, in the server's words (400 `invalid_op`). */
function reasonOf(error: unknown): string | null {
  const reason = (error as { body?: { details?: { reason?: unknown } | null } } | null)?.body?.details?.reason;
  return code(error) === "invalid_op" && typeof reason === "string" ? reason.replace(/\.?$/, ".") : null;
}

/** The refusal is about where the cells would go: its sentence stands beside the target field. */
export function isAboutTarget(error: unknown): boolean {
  return code(error) === "extract_target_not_empty" || /does not fit on this sheet/.test(reasonOf(error) ?? "");
}

/** The sentence for a refused preview: the server's own for each `extract_…` code. */
export function previewErrorText(error: unknown): string {
  if (error instanceof ApiError && error.code?.startsWith("extract_") === true) return errorText(error, NOT_READ);
  return reasonOf(error) ?? sheetOpsErrorText(error, NOT_READ);
}

/** The sentence for a refused write. */
export function applyErrorText(error: unknown): string {
  if (error instanceof EarlierChange) return EARLIER_CHANGE_TEXT;
  if (isUnanswered(error)) return NO_ANSWER_TEXT;
  if (isSessionExpired(error)) return REOPENED_TEXT;
  if (leaseCode(error) !== null) return errorText(error, NO_CONTROL);
  if (isMovedOn(error)) return MOVED_ON_TEXT;
  return previewErrorText(error);
}
