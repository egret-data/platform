import { ApiError } from "@/api/client";
import { sheetOpsErrorText } from "./sheetOpsErrors";

/**
 * A read of a sheet (open, refresh, cells/read) can meet a workbook that a save moved on while the request was being served,
 * and the server, which already ran it once more on the fresh row, then answers 409 `version_conflict`. It almost always
 * clears at once, so the screen asks again quietly: three more tries, spaced out, and then one plain sentence.
 */
export const MOVED_ON_RETRY_MS: readonly number[] = [300, 700, 1500];

export const SHEET_MOVED_ON_TEXT = "The workbook changed while it was being read, so this part could not be shown. Try again.";

/** The read-path 409: the workbook moved on under the request. (A write's 409 is a different thing and is not this.) */
export function isMovedOn(error: unknown): boolean {
  return error instanceof ApiError && error.status === 409 && error.code === "version_conflict";
}

function abortError(): DOMException {
  return new DOMException("The read was cancelled.", "AbortError");
}

function pause(ms: number, signal: AbortSignal | undefined): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted === true) return reject(abortError());
    const onAbort = () => {
      clearTimeout(timer);
      reject(abortError());
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

/** Runs a read and, while it answers the moved-on 409, runs it again after each delay; any other error, or the last 409, is thrown as it came. */
export async function retryMovedOn<T>(run: () => Promise<T>, signal?: AbortSignal, delays: readonly number[] = MOVED_ON_RETRY_MS): Promise<T> {
  for (let attempt = 0; ; attempt++) {
    try {
      return await run();
    } catch (error) {
      const delay = delays[attempt];
      if (!isMovedOn(error) || delay === undefined) throw error;
      await pause(delay, signal);
    }
  }
}

/** The sentence for a failed read: the moved-on 409 gets its own words, everything else the usual ones. */
export function readErrorText(error: unknown, fallback: string): string {
  return isMovedOn(error) ? SHEET_MOVED_ON_TEXT : sheetOpsErrorText(error, fallback);
}
