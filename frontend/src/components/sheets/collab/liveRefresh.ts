import type { LiveEvent } from "./types";

/** What the reader's screen shows now, to compare an event with. */
export interface Shown {
  rev: number;
  layout_rev: number;
  doc_rev: number;
  /** The active tab: a sheet tab reads cells, a data tab follows the refresh point, anything else (chart) follows neither. */
  tabKind: "sheet" | "data" | "other";
  refresh_point_at: string | null;
}

export type RefreshPlan = "none" | "cells" | "reopen" | "refresh";

/** Whether time `a` is after `b`; anything is after no time. */
export function later(a: string | null, b: string | null): boolean {
  if (a === null) return false;
  if (b === null) return true;
  const x = Date.parse(a);
  const y = Date.parse(b);
  return Number.isNaN(x) || Number.isNaN(y) ? a !== b : x > y;
}

/**
 * What an event asks of the reader's screen (spec §6.2). The event never carries a value, so this only says which read to
 * make: `cells` re-reads the visible range of a sheet tab, `reopen` loads the workbook and opens the active tab again.
 * An equal or older `rev` is a state already shown and does nothing.
 */
export function planRefresh(event: LiveEvent, shown: Shown): RefreshPlan {
  switch (event.event) {
    case "hello":
    case "state":
    case "rev": {
      const { rev, layout_rev, doc_rev } = event.data;
      if (rev <= shown.rev) return "none";
      if (layout_rev > shown.layout_rev || doc_rev > shown.doc_rev)
        return "reopen";
      return shown.tabKind === "sheet" ? "cells" : "none";
    }
    case "refresh": {
      if (!later(event.data.refresh_point_at, shown.refresh_point_at))
        return "none";
      if (shown.tabKind === "data") return "reopen";
      return shown.tabKind === "sheet" ? "refresh" : "none";
    }
    default:
      return "none";
  }
}

/**
 * The tab to show when the open one is gone after a re-open (another editor deleted it): the next one that survived, else the
 * one before it. `before` is the tab keys in order as the reader had them; `after` is the document now. Null: the open tab is
 * still there (or nothing is left), so nothing changes.
 */
export function chooseActive(
  before: readonly string[],
  active: string,
  after: readonly string[],
): string | null {
  if (after.includes(active) || after.length === 0) return null;
  const at = before.indexOf(active);
  if (at < 0) return after[0] ?? null;
  for (const key of before.slice(at + 1)) if (after.includes(key)) return key;
  for (const key of [...before.slice(0, at)].reverse())
    if (after.includes(key)) return key;
  return after[0] ?? null;
}
