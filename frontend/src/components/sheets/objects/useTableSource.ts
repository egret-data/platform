import { useCallback, useEffect, useMemo, useState } from "react";
import type { CondRule, ObjectHeader, SheetColumnMeta } from "@/api/generated/model";
import { sortFilterKey } from "../doc/docOps";
import { tableTab, type TableObject } from "../doc/objects";
import { ServerWindowSource } from "../grid/source/ServerWindowSource";

export interface TableSource {
  /** This table's own session; a new one replaces it when what the server must read changed. Null while nothing may be read. */
  source: ServerWindowSource | null;
  /** The session is open: rows may be asked for. */
  ready: boolean;
  /** The viewer's columns: of the open session, else what the sheet's own open said of this table. */
  meta: readonly SheetColumnMeta[] | null;
  /** When its data was read, as the server says of the open session. */
  asOf: string | null;
  /** The open failed, after the quiet retries. */
  error: unknown;
  retry: () => void;
}

interface Opened {
  source: ServerWindowSource;
  ready: boolean;
  meta: readonly SheetColumnMeta[] | null;
  asOf: string | null;
  error: unknown;
}

/** Everything of the table that changes which rows the server reads. A new name, label, format, place or size does not; a rule does: its
 * colours come with the rows. */
function sessionKey(table: TableObject, header: ObjectHeader | null, rules: readonly CondRule[] | undefined, again: number): string {
  // A refresh pins the table to newer data, which its header says. An unpinned table's time is only when it was described: it is read
  // again when the person asks (`again`).
  return JSON.stringify([table.id, table.source, sortFilterKey(tableTab(table)), header?.pinned === true ? header.data_as_of : again, rules ?? header?.cond_formats ?? []]);
}

/**
 * The rows of one connected table, read through a session of its own (the object's id takes the tab's place in the routes), so
 * two tables on one source scroll and sort apart. Opened when the table is mounted, which is when it comes near the view, and
 * let go when it is unmounted.
 */
export function useTableSource({ ws, workbookId, table, header, rules, enabled, again = 0 }: { ws: string; workbookId: string; table: TableObject; header: ObjectHeader | null; rules?: readonly CondRule[]; enabled: boolean; again?: number }): TableSource {
  const [attempt, setAttempt] = useState(0);
  const [opened, setOpened] = useState<Opened | null>(null);
  const key = sessionKey(table, header, rules, again);
  const { id } = table;
  useEffect(() => {
    if (!enabled) return;
    let live = true;
    const source: ServerWindowSource = new ServerWindowSource({
      ws,
      workbookId,
      tab: id,
      retryMovedOn: true,
      // An expired session is opened again by the source itself: the columns and their masks may have changed since.
      onOpen: reply => {
        if (live) setOpened(before => (before?.source === source && before.ready ? { ...before, meta: reply.columns, asOf: reply.data_as_of ?? null } : before));
      },
    });
    // The columns of the session before stay on screen until this one names its own.
    setOpened(before => ({ source, ready: false, meta: before?.meta ?? null, asOf: before?.asOf ?? null, error: null }));
    source.open().then(
      reply => {
        if (live) setOpened({ source, ready: true, meta: reply.columns, asOf: reply.data_as_of ?? null, error: null });
      },
      (error: unknown) => {
        if (live) setOpened(before => ({ source, ready: false, meta: before?.meta ?? null, asOf: null, error }));
      },
    );
    return () => {
      live = false;
      source.dispose();
    };
  }, [ws, workbookId, id, key, enabled, attempt]);
  const retry = useCallback(() => setAttempt(n => n + 1), []);
  const described = header !== null && header.columns.length > 0 ? header.columns : null;
  return useMemo(
    () => (enabled && opened !== null ? { ...opened, meta: opened.meta ?? described, retry } : { source: null, ready: false, meta: described, asOf: null, error: null, retry }),
    [enabled, opened, described, retry],
  );
}
