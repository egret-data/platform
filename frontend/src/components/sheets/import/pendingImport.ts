import type { SheetTab } from "@/api/generated/model";

/**
 * Whether the saved workbook holds the imported tab still pending (S4 F4), so a later conflict no longer appends it.
 * Told by the key it got in this workbook, never by its content: the same file imported twice shares one content.
 */
export function isSaved(pending: { key: string }, saved: readonly SheetTab[]): boolean {
  return saved.some(t => t.key === pending.key && t.kind === "sheet");
}
