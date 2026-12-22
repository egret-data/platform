import type { Workbook, WorkbookDoc } from "@/api/generated/model";
import { duplicateTab } from "./docOps";

export interface DuplicateDeps {
  /** Waits for the open sheet tab's queued cell ops to be answered (nothing when no sheet tab is open). */
  flush: () => Promise<void>;
  /** The workbook as the server holds it now. */
  fetchWorkbook: () => Promise<Workbook>;
}

/**
 * The document with `key` duplicated. For a sheet tab, the cell ops each move the server's `content` ref for the tab and their reply
 * does not carry it, so the client's own ref can be stale: wait for the ops, read the workbook again, and give the copy the
 * server's ref. If the read fails the copy keeps the client's ref (the server then gives it an empty sheet, never another tab's data).
 */
export async function duplicateWithLatestContent(doc: WorkbookDoc, key: string, isSheetTab: boolean, deps: DuplicateDeps): Promise<WorkbookDoc> {
  return duplicateTab(doc, key, isSheetTab ? await latestContent(key, deps) : null);
}

/** The server's content ref of sheet tab `key` once its queued ops are answered; null when it cannot be read. */
export async function latestContent(key: string, deps: DuplicateDeps): Promise<string | null> {
  await deps.flush();
  try {
    return (await deps.fetchWorkbook()).doc.tabs?.find(t => t.key === key)?.content ?? null;
  } catch {
    return null;
  }
}
