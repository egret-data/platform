import type { WorkbookDoc } from "@/api/generated/model";
import { tabByKey } from "./docOps";
import { findObject } from "./objects";

/**
 * The sheet each person has open is their own: it is not part of the workbook, so looking at one saves nothing and takes no control.
 * The last one looked at is kept in this browser, for the workbooks opened last.
 */
export const VIEWED_TABS_KEY = "egret.sheets.viewed-tabs";
const MOST = 50;

type Store = Pick<Storage, "getItem" | "setItem">;

function readAll(storage: Store | undefined): [string, string][] {
  try {
    const kept: unknown = JSON.parse(storage?.getItem(VIEWED_TABS_KEY) ?? "[]");
    return Array.isArray(kept) ? kept.filter((e): e is [string, string] => Array.isArray(e) && typeof e[0] === "string" && typeof e[1] === "string") : [];
  } catch {
    return [];
  }
}

export function readViewedTab(workbook: string, storage: Store | undefined = globalThis.localStorage): string | null {
  return readAll(storage).find(([id]) => id === workbook)?.[1] ?? null;
}

export function writeViewedTab(workbook: string, tab: string, storage: Store | undefined = globalThis.localStorage): void {
  try {
    storage?.setItem(VIEWED_TABS_KEY, JSON.stringify([[workbook, tab], ...readAll(storage).filter(([id]) => id !== workbook)].slice(0, MOST)));
  } catch {
    // Storage full or blocked: the sheet is open for this visit all the same.
  }
}

/** The key of the sheet `key` names now: a tab, or the sheet of the object a schema-1 tab became. Null when the document has neither. */
export function hostKey(doc: WorkbookDoc, key: string): string | null {
  return tabByKey(doc, key)?.key ?? findObject(doc, key)?.host.key ?? null;
}

/** The document with the sheet this person has open as its `active_tab`. A sheet that is gone stays named: the screen says so. */
export function asViewed(doc: WorkbookDoc, viewed: string): WorkbookDoc {
  const key = hostKey(doc, viewed) ?? viewed;
  return doc.active_tab === key ? doc : { ...doc, active_tab: key };
}

/**
 * What the workbook keeps of a document changed as this person sees it: its own `active_tab`, unless the change itself went to another
 * sheet (one added, copied, deleted) or the sheet it named is gone.
 */
export function asStored(next: WorkbookDoc, before: WorkbookDoc, own: string | undefined): WorkbookDoc {
  if (next.active_tab !== before.active_tab || own === undefined || tabByKey(next, own) === undefined) {
    // Never a sheet that is not there: the server refuses such a document.
    const named = tabByKey(next, next.active_tab ?? "") ?? next.tabs?.[0];
    return named === undefined || named.key === next.active_tab ? next : { ...next, active_tab: named.key };
  }
  return next.active_tab === own ? next : { ...next, active_tab: own };
}
