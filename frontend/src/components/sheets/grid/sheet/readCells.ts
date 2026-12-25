import { retryMovedOn } from "./readRetry";
import { isSessionExpired } from "./sheetOpsErrors";
import type { CellRange, ReadCellsRequest, SheetCell } from "./types";

export interface ReadCellsOptions {
  /** `POST …/tabs/{tab}/cells/read`; resolves with the cells of the reply. */
  post: (body: ReadCellsRequest, signal?: AbortSignal) => Promise<{ cells: SheetCell[] } | SheetCell[]>;
  getSession: () => string | null;
  /** Opens the tab again and returns the new session (null for a live view). */
  reopen: () => Promise<string | null>;
}

/** The `readCells` a `SheetCellSource` needs: reads a range with the session and, on a 410, re-opens the session once and retries once; a 409 `version_conflict` is retried quietly a few times first. */
export function createReadCells({ post, getSession, reopen }: ReadCellsOptions): (range: CellRange, signal?: AbortSignal) => Promise<SheetCell[]> {
  const run = async (range: CellRange, signal: AbortSignal | undefined): Promise<SheetCell[]> => {
    // A 409 (a save moved the workbook on under the read) is asked again quietly a few times before it is shown.
    const reply = await retryMovedOn(() => post({ session: getSession(), range }, signal), signal);
    return Array.isArray(reply) ? reply : reply.cells;
  };
  return async (range, signal) => {
    try {
      return await run(range, signal);
    } catch (error) {
      if (!isSessionExpired(error)) throw error;
      await reopen();
      return run(range, signal);
    }
  };
}
