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
 * server's ref. If the read fails this throws `ContentReadError` and nothing is copied: the client's ref is still a stored ref, so the
 * server would accept it and the copy would get the old content, not an empty sheet.
 */
export async function duplicateWithLatestContent(doc: WorkbookDoc, key: string, isSheetTab: boolean, deps: DuplicateDeps): Promise<WorkbookDoc> {
  return duplicateTab(doc, key, isSheetTab ? await latestContent(key, deps) : null);
}

/** The workbook could not be read again, so the copy would have taken a stale content ref. */
export class ContentReadError extends Error {
  constructor() {
    super("The tab's latest content could not be read.");
    this.name = "ContentReadError";
  }
}

/** The server's content ref of sheet tab `key` once its queued ops are answered; null when the server holds none for it. Throws `ContentReadError` when it cannot be read. */
export async function latestContent(key: string, deps: DuplicateDeps): Promise<string | null> {
  await deps.flush();
  let workbook: Workbook;
  try {
    workbook = await deps.fetchWorkbook();
  } catch {
    throw new ContentReadError();
  }
  return workbook.doc.tabs?.find(t => t.key === key)?.content ?? null;
}
