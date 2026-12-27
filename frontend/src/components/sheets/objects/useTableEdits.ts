import { useCallback, useEffect, useRef, useState } from "react";
import type { WorkbookDoc } from "@/api/generated/model";
import type { LeaseGate } from "../collab/gate";
import { findObject, type TableObject } from "../doc/objects";
import { objectRefusal, type ObjectRefusal } from "../grid/sheet/sheetOpsErrors";
import type { SheetOps } from "../grid/sheet/useSheetOps";

export interface TableEditsOptions {
  docNow: () => WorkbookDoc;
  ops: () => SheetOps | null;
  gate: LeaseGate;
}

export type ChangeTable = (table: TableObject) => TableObject;

/** The table as the document holds it this moment. */
export function tableNow(doc: WorkbookDoc, id: string): { host: string; table: TableObject } | null {
  const found = findObject(doc, id);
  return found?.object.type === "table" ? { host: found.host.key, table: found.object } : null;
}

export interface TableEdits {
  /**
   * One change of one table, as one `object_update` and one undo step. It is made on the newest table when its turn comes, so two
   * quick changes add up. Answers null when it is made (or changes nothing), else why not.
   * `sql`: it brings a SQL query, which needs a permission of its own.
   */
  change: (id: string, fn: ChangeTable, options?: { sql?: boolean }) => Promise<ObjectRefusal | null>;
  /** The table as it will be once the changes on their way are made; `table` itself while there are none. */
  shown: (table: TableObject) => TableObject;
}

export function useTableEdits(options: TableEditsOptions): TableEdits {
  const now = useRef(options);
  useEffect(() => {
    now.current = options;
  });
  const [waiting, setWaiting] = useState<readonly { id: string; fn: ChangeTable }[]>([]);
  const change = useCallback(async (id: string, fn: ChangeTable, { sql = false }: { sql?: boolean } = {}): Promise<ObjectRefusal | null> => {
    const { gate, ops } = now.current;
    const sender = ops();
    if (sender === null) return { text: "The sheet is still opening, so nothing was changed. Try again in a moment.", forbidden: null, unsure: false, stale: false };
    const mine = { id, fn };
    setWaiting(list => [...list, mine]);
    try {
      await sender.ask(
        () => {
          const at = tableNow(now.current.docNow(), id);
          const next = at === null ? null : fn(at.table);
          return at === null || next === null || next === at.table ? [] : [{ op: "object_update", tab: at.host, object: next }];
        },
        { addressed: false },
      );
      return null;
    } catch (error) {
      const refusal = objectRefusal(error, { control: gate.refusal(), sql, fallback: "The table was not changed." });
      if (refusal.stale) sender.reload();
      return refusal;
    } finally {
      setWaiting(list => list.filter(x => x !== mine));
    }
  }, []);
  const shown = useCallback((table: TableObject) => waiting.reduce((t, x) => (x.id === t.id ? x.fn(t) : t), table), [waiting]);
  return { change, shown };
}
