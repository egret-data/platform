import { useCallback } from "react";
import { useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useParams } from "react-router-dom";

import type { OpenTabResponse, SheetTab, WorkbookDashboard } from "@/api/generated/model";
import { sheetsOpenTab } from "@/api/generated/sheets/sheets";

/**
 * The one session per data tab (spec S3-7, §8): every pivot and chart that reads data tab `tabKey`, and the tab's own
 * grid, hold the answer stored under this key. Replacing it (a refresh, or the grid re-opening after a sort or filter
 * edit) changes `session`, which is part of every viz run's key, so each of them re-runs and an answer computed for
 * the old session is never shown.
 */
export function sourceSessionKey(ws: string, workbookId: string, tabKey: string) {
  return ["sheetsVizSource", ws, workbookId, tabKey] as const;
}

export interface SourceSession {
  data?: OpenTabResponse;
  /** The open failed (403 `source_forbidden`, 503 …); the raw error for `sourceForbiddenObject` / `sheetsProblem`. */
  error: unknown;
  /** When it was opened; changes with each open, also when nothing in the answer did. */
  openedAt: number;
  /** Re-opens the tab: a new session replaces this one for every subscriber. */
  refresh(): Promise<void>;
}

/** The shared session of data tab `tabKey` (or the sheet tab a range chart reads); nothing is opened for `null`. */
export function useSourceSession(workbookId: string, tabKey: string | null): SourceSession {
  const ws = useParams().workspace ?? "";
  const queryClient = useQueryClient();
  const query = useQuery({
    queryKey: sourceSessionKey(ws, workbookId, tabKey ?? ""),
    enabled: tabKey !== null && ws !== "",
    retry: false,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
    staleTime: Infinity,
    queryFn: async ({ signal }) => {
      const response = await sheetsOpenTab(ws, workbookId, tabKey!, { signal });
      return response.data as OpenTabResponse;
    },
  });
  const refresh = useCallback(
    () => (tabKey === null ? Promise.resolve() : refreshSource(queryClient, ws, workbookId, tabKey)),
    [queryClient, ws, workbookId, tabKey],
  );
  return { data: query.data, error: query.error ?? undefined, openedAt: query.dataUpdatedAt, refresh };
}

/** Refresh of a data tab: opens it again; the new session replaces the old one for every pivot and chart on it. */
export async function refreshSource(queryClient: QueryClient, ws: string, workbookId: string, tabKey: string): Promise<void> {
  await queryClient.refetchQueries({ queryKey: sourceSessionKey(ws, workbookId, tabKey), exact: true });
}

/**
 * Refresh of the named data tabs (the Reload banner): each opens again, and only those. Every open writes a `sheet.open`
 * audit, so a Reload re-opens what the open pivot or chart reads, not every source the workbook holds.
 */
export async function refreshSources(queryClient: QueryClient, ws: string, workbookId: string, tabKeys: readonly string[]): Promise<void> {
  await Promise.all([...new Set(tabKeys)].map(key => refreshSource(queryClient, ws, workbookId, key)));
}

/** Forgets the sessions no pivot or chart on screen is using, so the next one to need a data tab opens it at the new refresh point. */
export function dropIdleSources(queryClient: QueryClient, ws: string, workbookId: string): void {
  queryClient.removeQueries({ queryKey: ["sheetsVizSource", ws, workbookId], type: "inactive" });
}

/** A session the data tab's grid just opened becomes the one its pivots and charts use, with no second open. */
export function seedSource(queryClient: QueryClient, ws: string, workbookId: string, tabKey: string, opened: OpenTabResponse): void {
  queryClient.setQueryData(sourceSessionKey(ws, workbookId, tabKey), opened);
}

/**
 * The cell a double-click on a pivot value or total names, for `viz/drill`: row and column dimensions by field id with the
 * raw value (`null` for a blank). A subtotal or total omits the dimensions it rolls up (spec §4.5).
 */
export function pivotCellKeys(
  rowDims: readonly string[], rowPath: readonly (string | null)[], colDims: readonly string[], colPath: readonly (string | null)[],
): Record<string, string | null> {
  const cell: Record<string, string | null> = {};
  rowPath.forEach((value, i) => { if (rowDims[i] !== undefined) cell[rowDims[i]!] = value; });
  colPath.forEach((value, i) => { if (colDims[i] !== undefined) cell[colDims[i]!] = value; });
  return cell;
}

/** "Board A, Board B, Board C and 4 more": enough to know them by, and never a wall of names. */
function boards(names: readonly string[]): string {
  if (names.length === 1) return names[0]!;
  const shown = names.length <= 4 ? names.slice(0, -1) : names.slice(0, 3);
  return `${shown.join(", ")} and ${names.length <= 4 ? names.at(-1) : `${names.length - shown.length} more`}`;
}

/** "Revenue chart is on 2 dashboards: Board A and Board B" for each chart in `going` (a tab, or by its id an object on a sheet) that dashboards show (`GET /{id}/dashboards`). */
export function dashboardWarnings(items: readonly WorkbookDashboard[], going: readonly Pick<SheetTab, "key" | "name" | "kind">[]): string[] {
  const out: string[] = [];
  for (const tab of going) {
    if (tab.kind !== "chart") continue;
    const on = items.filter(d => d.tab_keys.includes(tab.key)).map(d => d.name);
    if (on.length > 0) out.push(`${tab.name} is on ${on.length} ${on.length === 1 ? "dashboard" : "dashboards"}: ${boards(on)}`);
  }
  return out;
}

/** "Also delete Revenue by region and Revenue chart?" — the tabs that go with the one being deleted. */
export function alsoDeleteText(names: readonly string[]): string {
  const list = names.length <= 1 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;
  return `Also delete ${list}?`;
}
