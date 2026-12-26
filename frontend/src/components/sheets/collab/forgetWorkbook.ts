import type { QueryClient } from "@tanstack/react-query";
import { getSheetsGetSettingsQueryKey } from "@/api/generated/sheets/sheets";
import { getSharesGrantListQueryKey } from "@/api/generated/shares/shares";

/** The query keys that carry a workbook id in second and third place, next to the generated `/api/v1/ws/…/sheets/{id}` keys. */
const SCOPED = new Set(["sheetsRunViz", "sheetsVizSource", "sheetsWorkbookDashboards"]);

/**
 * Access to a workbook was taken away (or it was trashed): drop everything React Query holds of it, so nothing of it can be
 * read from the cache or shown again: the workbook itself, its versions, dashboards, exports, refresh state, viz sessions and
 * runs, who it is shared with, and the workspace's sheet settings. In-flight reads are cancelled first, so a late answer cannot fill the cache again.
 */
export function forgetWorkbook(client: QueryClient, ws: string, id: string): void {
  const base = `/api/v1/ws/${encodeURIComponent(ws)}/sheets/${encodeURIComponent(id)}`;
  const settings = getSheetsGetSettingsQueryKey(ws)[0];
  const grants = getSharesGrantListQueryKey(ws, "sheet", id)[0];
  const mine = (key: readonly unknown[]): boolean => {
    const head = key[0];
    if (typeof head !== "string") return false;
    if (head === base || head.startsWith(`${base}/`) || head === settings || head === grants) return true;
    return SCOPED.has(head) && key[1] === ws && key[2] === id;
  };
  void client.cancelQueries({ predicate: q => mine(q.queryKey) });
  client.removeQueries({ predicate: q => mine(q.queryKey) });
}
