import { ApiError } from "@/api/client";
import type { SortSpec } from "@/api/generated/model";
import { errorText } from "@/lib/errorText";

/** Said when the engine cannot build the row index for this sort and filter (503 `window_build_too_large`). */
export const TOO_LARGE_TEXT = "This view is too large to sort or scroll deeply. Add a filter or pick fewer columns.";

/** Said when the row index could not be built this time (503 `window_build_unavailable`); a Retry sits next to it. */
export const UNAVAILABLE_TEXT = "The rows could not be prepared right now. Try again in a moment.";

/** Said when the source has no column the server can order rows by (400 `invalid_input` on `sort`). */
export const NOTHING_ORDERABLE_TEXT = "This source has no column that can be sorted, so its rows cannot be paged.";

function isCode(error: unknown, status: number, code: string): boolean {
  return error instanceof ApiError && error.status === status && error.code === code;
}

export function isWindowTooLarge(error: unknown): boolean {
  return isCode(error, 503, "window_build_too_large");
}

export function isWindowUnavailable(error: unknown): boolean {
  return isCode(error, 503, "window_build_unavailable");
}

/** The `details.field` of a 400 `invalid_input`, or `null`. */
function invalidField(error: unknown): string | null {
  if (!isCode(error, 400, "invalid_input")) return null;
  const details = (error as ApiError).body as { details?: { field?: unknown } | null } | undefined;
  const field = details?.details?.field;
  return typeof field === "string" ? field : null;
}

export type SortRefusal = { kind: "column"; column: string | null } | { kind: "nothing_orderable" };

/**
 * A 400 `invalid_input` on the session's sort: `sort[i].column` names a column whose type has no order (or that
 * is gone), read from the sort the session was opened over; `sort` means the source has nothing orderable at all.
 */
export function sortRefusal(error: unknown, sort: readonly SortSpec[]): SortRefusal | null {
  const field = invalidField(error);
  if (field === null) return null;
  if (field === "sort") return { kind: "nothing_orderable" };
  const match = /^sort\[(\d+)\]\.column$/.exec(field);
  if (match === null) return null;
  return { kind: "column", column: sort[Number(match[1])]?.column ?? null };
}

/** The sentence a failed window, summary or edge read shows: the index codes in plain words, else `errorText`. */
export function sheetErrorText(error: unknown, fallback: string): string {
  if (isWindowTooLarge(error)) return TOO_LARGE_TEXT;
  if (isWindowUnavailable(error)) return UNAVAILABLE_TEXT;
  return errorText(error, fallback);
}

/** The inline sentence at the column menu after the server refused to sort by `title`. */
export function unsortableText(title: string): string {
  return `“${title}” can't be sorted: its type has no order. The sort was undone.`;
}
