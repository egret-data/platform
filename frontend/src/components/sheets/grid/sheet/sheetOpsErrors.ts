import { ApiError } from "@/api/client";
import { sourceForbiddenObject } from "@/api/sheets";
import { errorText } from "@/lib/errorText";
import { leaseCode } from "../../collab/leaseErrors";

/** Rows or columns moved between the typing and the request: "B7" is another cell now, so the batch is never sent. */
export class LayoutMoved extends Error {}

/** An earlier change is still refused, or the sheet closed: this one was not sent. */
export class NotSent extends Error {}

export const SHEET_TOO_LARGE_TEXT = "Not saved: this change would make the workbook too large. Remove some content, then try again.";
export const SHEET_EVAL_TIMEOUT_TEXT = "The calculation took too long, so the change was not saved. Simplify the formulas, then try again.";
export const SESSION_EXPIRED_TEXT = "This sheet's session expired. Reload to keep working.";

const count = (n: number) => n.toLocaleString("en-US");

/**
 * 413 `sheet_too_large` with the server's numbers (`details.limit`, `details.would`). The server sends one code for two
 * limits; `details.kind` says which (`"touched"`: cells per request, `"filled"`: cells in the workbook). A server that
 * does not send `kind` yet is read from its message: "One change can touch …" or "This workbook can hold …".
 */
function tooLargeText(error: ApiError): string {
  const details = (error.body as { details?: { limit?: unknown; would?: unknown; kind?: unknown } | null } | undefined)?.details;
  const limit = details?.limit;
  const would = details?.would;
  if (typeof limit !== "number" || typeof would !== "number") return SHEET_TOO_LARGE_TEXT;
  const kind = details?.kind;
  const touched = kind === "touched" || (kind !== "filled" && /\btouch/i.test(error.message));
  if (touched) {
    return `Not saved: this change touches ${count(would)} cells, more than the ${count(limit)} cells one change can touch at once. Change a smaller range.`;
  }
  return `Not saved: this workbook can hold ${count(limit)} filled cells and this change would make ${count(would)}. Remove some content, then try again.`;
}

function is(error: unknown, status: number, code?: string): error is ApiError {
  return error instanceof ApiError && error.status === status && (code === undefined || error.code === code);
}

export function isSessionExpired(error: unknown): boolean {
  return is(error, 410);
}

/** The plain sentence for a failed cells call: 413 `sheet_too_large`, 503 `sheet_eval_timeout`, 400 `invalid_op {index, reason}` and 410 (session expired); anything else goes through `errorText`. */
export function sheetOpsErrorText(error: unknown, fallback: string): string {
  if (is(error, 413, "sheet_too_large")) return tooLargeText(error);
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

export const INSERT_SQL_FORBIDDEN_TEXT = "You need permission to run queries to add a SQL table.";
export const CONNECTION_LOST_TEXT = "The connection was lost before the server answered. Try again: the change is made only once.";
export const NOT_SENT_TEXT = "An earlier change on this sheet was not saved. Close this and deal with the message above the sheet, then try again.";
export const CELLS_MOVED_TEXT = "Rows or columns moved while this was waiting, so nothing was changed. Try again.";
export const DOC_TOO_LARGE_TEXT = "This workbook is too large to save, so nothing was changed. Remove some content, then try again.";
export const CHANGED_ELSEWHERE_TEXT = "The workbook was changed elsewhere, so nothing was changed. The latest version is loaded now: check the sheet, then try again.";

/** Why the server (or the edit control) refused an object op, for the dialog or the table that asked. */
export interface ObjectRefusal {
  text: string;
  /** The source this person may not read: shown with the way to ask for access. */
  forbidden: string | null;
  /** No answer came: the server may have made the change. Only the very same ops may be sent again. */
  unsure: boolean;
  /** Another write got there first: the workbook must be read again before the next try. */
  stale: boolean;
}

/** `control`: the edit control's own sentence, when somebody else has it. `sql`: the op brings a SQL query, which needs a permission of its own. */
export function objectRefusal(error: unknown, { control = null, sql = false, fallback }: { control?: string | null; sql?: boolean; fallback: string }): ObjectRefusal {
  const say = (text: string, more: Partial<ObjectRefusal> = {}): ObjectRefusal => ({ text, forbidden: null, unsure: false, stale: false, ...more });
  if (error instanceof LayoutMoved) return say(CELLS_MOVED_TEXT);
  if (error instanceof NotSent) return say(NOT_SENT_TEXT);
  if (!(error instanceof ApiError)) return say(CONNECTION_LOST_TEXT, { unsure: true });
  const lease = leaseCode(error);
  if (lease !== null) return say(control ?? errorText(error, fallback));
  const forbidden = sourceForbiddenObject(error);
  if (forbidden !== null) return say(errorText(error, fallback), { forbidden });
  if (error.status === 403 && sql) return say(INSERT_SQL_FORBIDDEN_TEXT);
  if (error.status === 409 && error.code === "version_conflict") return say(CHANGED_ELSEWHERE_TEXT, { stale: true });
  if (error.status === 413 && error.code === "payload_too_large") return say(DOC_TOO_LARGE_TEXT);
  const reason = (error.body as { details?: { reason?: unknown } | null } | undefined)?.details?.reason;
  // One op was asked for, so "Change 1" would only puzzle.
  if ((error.code === "invalid_op" || error.code === "object_overlap") && typeof reason === "string") return say(/[.!?]$/.test(reason) ? reason : `${reason}.`);
  return say(sheetOpsErrorText(error, fallback), { unsure: error.status >= 500 });
}
