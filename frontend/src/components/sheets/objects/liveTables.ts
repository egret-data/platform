import type { GridSelection } from "@glide-grid";
import { useCallback, useSyncExternalStore } from "react";
import type { CondRule, SheetColumnMeta } from "@/api/generated/model";
import type { ViewColumn } from "../doc/docOps";
import type { ServerWindowSource } from "../grid/source/ServerWindowSource";

/** What a connected table on screen has read, for what stands outside it: the side pane and the status bar. */
export interface LiveTable {
  /** Its session; null while it has none (not opened, or scrolled far away). */
  source: ServerWindowSource | null;
  meta: readonly SheetColumnMeta[] | null;
  /** The columns shown, in their order: a column of `selection` counts in these. */
  columns: readonly ViewColumn[];
  /** Its conditional formatting rules, as far as this viewer is told. */
  rules?: readonly CondRule[];
  asOf: string | null;
  /** The cells selected in it, while it is the selected object. */
  selection: GridSelection | null;
}

/** Kept outside React's state: a step of the cursor in a table must not draw the whole workbook screen again. */
export class LiveTables {
  private readonly tables = new Map<string, LiveTable>();
  private readonly listeners = new Set<() => void>();

  get(id: string): LiveTable | null {
    return this.tables.get(id) ?? null;
  }
  set(id: string, live: LiveTable): void {
    this.tables.set(id, live);
    for (const tell of this.listeners) tell();
  }
  /** The table is off the screen: its columns are still known, its session is closed. */
  rest(id: string): void {
    const last = this.tables.get(id);
    if (last !== undefined) this.set(id, { ...last, source: null, selection: null });
  }
  subscribe = (tell: () => void): (() => void) => {
    this.listeners.add(tell);
    return () => this.listeners.delete(tell);
  };
}

export function useLiveTable(tables: LiveTables, id: string | null): LiveTable | null {
  return useSyncExternalStore(tables.subscribe, useCallback(() => (id === null ? null : tables.get(id)), [tables, id]));
}
