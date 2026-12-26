import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { TableObject } from "../doc/objects";
import type { CellOp } from "../grid/sheet/types";
import type { SheetGridApi } from "../shell/gridApi";
import { NARROW_WHY, NEEDS_TABLE_WHY } from "../extract/extractActions";
import type { MoveTableApi } from "./moveActions";
import { MoveTableDialog } from "./MoveTableDialog";

/** The dialog that moves and resizes a table, opened from the table's own menu or from the menu bar. */
export function useMoveTable({ tables, selectedId, canWrite, narrow, change, onApi }: { tables: readonly TableObject[]; selectedId: string | null; canWrite: boolean; narrow: boolean; change: (ops: CellOp[]) => Promise<string | null>; onApi?: (api: SheetGridApi | null) => void }): {
  dialog: ReactNode;
  onApi: (api: SheetGridApi | null) => void;
  open: (id: string) => void;
} {
  const [asked, setAsked] = useState<{ id: string | null } | null>(null);
  const now = useRef({ tables, selectedId });
  useEffect(() => {
    now.current = { tables, selectedId };
  }, [tables, selectedId]);
  const grid = useRef<SheetGridApi | null>(null);
  const api = useMemo<MoveTableApi>(() => ({ why: () => (narrow ? NARROW_WHY : now.current.tables.length === 0 ? NEEDS_TABLE_WHY : null), open: () => setAsked({ id: now.current.selectedId }) }), [narrow]);
  const passApi = useCallback(
    (next: SheetGridApi | null) => {
      grid.current = next;
      onApi?.(next === null ? null : { ...next, moveTable: api });
    },
    [api, onApi],
  );
  const close = useCallback(() => setAsked(null), []);
  const focusTable = useCallback((id: string) => {
    const table = document.querySelector<HTMLElement>(`[data-object-id="${CSS.escape(id)}"] [data-name="table-object"]`);
    if (table === null) grid.current?.focus();
    else table.focus({ preventScroll: true });
  }, []);
  const dialog = asked === null || !canWrite || tables.length === 0 ? null : <MoveTableDialog tables={tables} tableId={tables.some(t => t.id === asked.id) ? asked.id : null} change={change} onClose={close} focusTable={focusTable} />;
  return { dialog, onApi: passApi, open: useCallback((id: string) => setAsked({ id }), []) };
}
