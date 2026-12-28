import { useMutation, useQueryClient } from "@tanstack/react-query";

import { ApiError } from "./client";
import type { TabSource, WorkbookSummary } from "./generated/model";
import {
  getSheetsListWorkbooksQueryKey,
  sheetsBookmarkAdd,
  sheetsBookmarkRemove,
  sheetsCreateWorkbook,
  sheetsDeleteWorkbook,
  sheetsDuplicateWorkbook,
  sheetsRestoreWorkbook,
  sheetsTrashWorkbook,
  useSheetsGetRefresh,
  useSheetsGetSettings,
  useSheetsListWorkbooks,
} from "./generated/sheets/sheets";

/** The workbook rows of the list; `trashed` asks for the Trash instead of the live list. */
export function useWorkbooks(ws: string, opts?: { trashed?: boolean }) {
  return useSheetsListWorkbooks<WorkbookSummary[], ApiError>(ws, opts?.trashed ? { trash: true } : undefined, {
    query: { retry: false, select: (r) => (r.data as { items: WorkbookSummary[] }).items },
  });
}

/** Tabs one workbook may hold when the workspace's settings cannot be read (the server's default). */
export const DEFAULT_MAX_TABS = 20;

/** The workspace's `max_tabs`; `DEFAULT_MAX_TABS` while loading or when the settings cannot be read. */
export function useSheetsMaxTabs(ws: string): number {
  const query = useSheetsGetSettings(ws, {
    query: { retry: false, staleTime: 5 * 60_000, select: (r) => (r.status === 200 ? r.data.max_tabs : null) },
  });
  const max = query.data;
  return typeof max === "number" && Number.isInteger(max) && max >= 1 ? max : DEFAULT_MAX_TABS;
}

/** Rows one sheet may have when the workspace's settings cannot be read (the server's own limit). */
export const DEFAULT_MAX_ROWS = 100_000;

/** The workspace's `max_sheet_rows`; `DEFAULT_MAX_ROWS` while loading or when the settings cannot be read. */
export function useSheetsMaxRows(ws: string): number {
  const query = useSheetsGetSettings(ws, {
    query: { retry: false, staleTime: 5 * 60_000, select: (r) => (r.status === 200 ? r.data.max_sheet_rows : null) },
  });
  const max = query.data;
  return typeof max === "number" && Number.isInteger(max) && max >= 1 ? max : DEFAULT_MAX_ROWS;
}

/** Largest import file in MB when the workspace's settings cannot be read (the server's default). */
export const DEFAULT_IMPORT_MAX_MB = 100;

/** The workspace's `import_max_mb`; `DEFAULT_IMPORT_MAX_MB` while loading, when unreadable, or from a pre-S4 server. */
export function useSheetsImportMaxMb(ws: string): number {
  const query = useSheetsGetSettings(ws, {
    query: { retry: false, staleTime: 5 * 60_000, select: (r) => (r.status === 200 ? r.data.import_max_mb : null) },
  });
  const max = query.data;
  return typeof max === "number" && Number.isInteger(max) && max >= 1 ? max : DEFAULT_IMPORT_MAX_MB;
}

/** Rows one export may write when the workspace's settings cannot be read (the server's default). */
export const DEFAULT_EXPORT_MAX_ROWS = 1_000_000;

/** The workspace's `export_max_rows`; `DEFAULT_EXPORT_MAX_ROWS` while loading, unreadable, or from a pre-S4 server. */
export function useSheetsExportMaxRows(ws: string): number {
  const query = useSheetsGetSettings(ws, {
    query: { retry: false, staleTime: 5 * 60_000, select: (r) => (r.status === 200 ? r.data.export_max_rows : null) },
  });
  const max = query.data;
  return typeof max === "number" && Number.isInteger(max) && max >= 1 ? max : DEFAULT_EXPORT_MAX_ROWS;
}

/** Whether the server has refresh settings for this workbook: not on a 501 (not built) or a 503 (Sheets off). */
export function useHasRefreshSettings(ws: string, id: string): boolean {
  const { error } = useSheetsGetRefresh<unknown, unknown>(ws, id, { query: { retry: false, refetchOnWindowFocus: false } });
  return !(error instanceof ApiError && (error.status === 501 || error.status === 503));
}

/** Key of the one tab a new workbook starts with (`[a-z0-9]{1,16}`). */
export const FIRST_TAB_KEY = "t1";

/**
 * The workbook body for a new workbook whose only tab reads `source`. Always schema 1: the client does not know the server's
 * `sheets.doc_schema`. At 1 the server refuses a schema-2 body; at 2 it answers this one as schema 2, with the tab as a table.
 */
export function newWorkbookBody(name: string, source: TabSource, folder_id?: string | null) {
  return {
    name,
    ...(folder_id ? { folder_id } : {}),
    doc: {
      schema: 1,
      active_tab: FIRST_TAB_KEY,
      tabs: [{ key: FIRST_TAB_KEY, name, kind: "data" as const, source }],
    },
  };
}

export function useWorkbookMutations(ws: string) {
  const qc = useQueryClient();
  const invalidate = () => qc.invalidateQueries({ queryKey: getSheetsListWorkbooksQueryKey(ws) });
  const create = useMutation<{ id: string }, ApiError, { name: string; source: TabSource; folder_id?: string | null }>({
    mutationFn: async ({ name, source, folder_id }) => (await sheetsCreateWorkbook(ws, newWorkbookBody(name, source, folder_id))).data as { id: string },
    onSuccess: invalidate,
  });
  const duplicate = useMutation<{ id: string }, ApiError, { id: string; name: string }>({
    mutationFn: async ({ id, name }) => (await sheetsDuplicateWorkbook(ws, id, { name })).data as { id: string },
    onSuccess: invalidate,
  });
  const trash = useMutation<void, ApiError, string>({
    mutationFn: async (id) => { await sheetsTrashWorkbook(ws, id); },
    onSuccess: invalidate,
  });
  const restore = useMutation<void, ApiError, string>({
    mutationFn: async (id) => { await sheetsRestoreWorkbook(ws, id); },
    onSuccess: invalidate,
  });
  const remove = useMutation<void, ApiError, string>({
    mutationFn: async (id) => { await sheetsDeleteWorkbook(ws, id); },
    onSuccess: invalidate,
  });
  const addBookmark = useMutation<void, ApiError, string>({
    mutationFn: async (id) => { await sheetsBookmarkAdd(ws, id); },
    onSuccess: invalidate,
  });
  const removeBookmark = useMutation<void, ApiError, string>({
    mutationFn: async (id) => { await sheetsBookmarkRemove(ws, id); },
    onSuccess: invalidate,
  });
  return { create, duplicate, trash, restore, remove, addBookmark, removeBookmark };
}

/** The object a `403 source_forbidden` names (`{ object }` in the problem body), when this is one. */
export function sourceForbiddenObject(err: unknown): string | null {
  if (!(err instanceof ApiError) || err.status !== 403 || err.code !== "source_forbidden") return null;
  const o = (err.body as { object?: unknown } | undefined)?.object;
  return typeof o === "string" && o !== "" ? o : "this source";
}

/** `503 sheets_not_enabled`: the workspace's `sheets.enabled` switch is off. */
export function isSheetsNotEnabled(err: unknown): boolean {
  return err instanceof ApiError && err.status === 503 && err.code === "sheets_not_enabled";
}
