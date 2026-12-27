import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, type RefObject, type SyntheticEvent } from "react";
import type { CellRange } from "@/api/generated/model";
import { footprintOf, type TableObject as TableObjectDoc } from "../doc/objects";
import type { FormulaEditorHandle } from "../formula/FormulaEditor";
import { contains } from "./pivot/pivotPlaces";
import { entryCell, type CellPos, type TableView } from "./tableNav";
import type { Covered } from "./mixedCopy";

export const TABLE_READ_ONLY = "Table cells are read-only.";

/** What a table on screen does for the sheet around it. */
export interface TableHandle {
  /** Selects this data cell, brings it into view and takes the focus; `now`: before this call returns (only from an event), so the next key is the table's. */
  enter(cell: { row: number; col: number }, now?: boolean): void;
  focus(): void;
  scrollToRow(row: number): void;
  view(): TableView;
  /** The source's name of the column whose header is at this place of the window. */
  headerAt(x: number, y: number): string | null;
}

/** What the sheet does for its tables. */
export interface TableBridge {
  register: (id: string, handle: TableHandle | null) => void;
  /** The focus goes to this cell of the sheet, or into the table that lies over it. */
  leave: (to: CellPos) => void;
  sheet: () => { rows: number; cols: number };
  /** One polite line; null takes it away. */
  say: (text: string | null) => void;
  /** An event of a press on a table. True when it was for the open editor: the table must take neither the press nor the focus. */
  hold: (event: SyntheticEvent, id: string) => boolean;
}

export interface TableBridgeOptions {
  frameRef: RefObject<HTMLElement | null>;
  tables: readonly TableObjectDoc[];
  sheet: () => { rows: number; cols: number };
  /** Selects this cell of the sheet and scrolls to it. */
  select: (row: number, col: number) => void;
  /** Brings all of a table into view, as far as it fits. */
  reveal: (range: CellRange) => void;
  focusHost: () => void;
  say: (text: string | null) => void;
  /** The editor whose text is not committed yet, in the cell or in the formula bar. */
  drafting: () => FormulaEditorHandle | null;
}

const NEW_VIEW = (t: TableObjectDoc): TableView => ({ firstRow: 0, lastRow: t.size.rows - 1, rows: null, cols: t.size.cols });

/** The one path of the keyboard, the clipboard and a formula's references through a sheet's cells and the tables over them. */
export function useTableBridge(options: TableBridgeOptions): { bridge: TableBridge; footprints: readonly CellRange[]; covered: () => readonly Covered[]; enterAt: (at: CellPos) => boolean; enterTable: (id: string, cell?: { row: number; col: number }) => boolean; focusTable: (id: string) => boolean } {
  const now = useRef(options);
  useLayoutEffect(() => {
    now.current = options;
  });
  const { frameRef, tables } = options;
  const placed = useMemo(() => tables.map(table => ({ table, range: footprintOf(table)! })), [tables]);
  const placedNow = useRef(placed);
  const handles = useRef(new Map<string, TableHandle>());
  /** A table that is entered as soon as it is on screen. */
  const awaited = useRef<{ id: string; cell: { row: number; col: number } } | null>(null);
  /** The table that has the focus, or had it when it went away. */
  const inside = useRef<string | null>(null);

  const register = useCallback((id: string, handle: TableHandle | null) => {
    if (handle === null) {
      handles.current.delete(id);
      return;
    }
    handles.current.set(id, handle);
    const waits = awaited.current;
    if (waits?.id !== id) return;
    awaited.current = null;
    handle.enter(waits.cell);
  }, []);

  const enter = useCallback((id: string, range: CellRange, cell: { row: number; col: number }) => {
    const handle = handles.current.get(id);
    if (handle !== undefined) handle.enter(cell, true);
    else {
      awaited.current = { id, cell };
      now.current.select(range.r0, range.c0);
    }
  }, []);
  const enterAt = useCallback(
    (at: CellPos): boolean => {
      const hit = placedNow.current.find(p => contains(p.range, at.r, at.c));
      if (hit === undefined) return false;
      const { id } = hit.table;
      enter(id, hit.range, entryCell(at, handles.current.get(id)?.view() ?? NEW_VIEW(hit.table), hit.range));
      return true;
    },
    [enter],
  );
  const enterTable = useCallback(
    (id: string, cell = { row: 0, col: 0 }): boolean => {
      const hit = placedNow.current.find(p => p.table.id === id);
      if (hit === undefined) return false;
      enter(id, hit.range, cell);
      // Last: going in may have asked for its first cell alone.
      now.current.reveal(hit.range);
      return true;
    },
    [enter],
  );
  const focusTable = useCallback((id: string): boolean => {
    const handle = handles.current.get(id);
    handle?.focus();
    return handle !== undefined;
  }, []);
  const leave = useCallback(
    (to: CellPos) => {
      now.current.say(null);
      if (enterAt(to)) return;
      now.current.select(to.r, to.c);
      now.current.focusHost();
    },
    [enterAt],
  );

  useEffect(() => {
    const frame = frameRef.current;
    if (frame === null) return;
    const idOf = (el: Element | null | undefined) => el?.closest<HTMLElement>("[data-object-type='table']")?.dataset.objectId ?? null;
    const onFocus = (event: FocusEvent) => {
      inside.current = idOf(event.target as Element);
    };
    // Cut and paste would change cells: the table says that it has none to change.
    const refuse = (event: ClipboardEvent) => {
      const active = document.activeElement;
      if (!frame.contains(active) || idOf(active) === null) return;
      event.preventDefault();
      now.current.say(TABLE_READ_ONLY);
    };
    frame.addEventListener("focusin", onFocus);
    window.addEventListener("cut", refuse);
    window.addEventListener("paste", refuse);
    return () => {
      frame.removeEventListener("focusin", onFocus);
      window.removeEventListener("cut", refuse);
      window.removeEventListener("paste", refuse);
    };
  }, [frameRef]);

  // The table that had the focus is gone, and nothing else took it: the keys go on at the cell it began on.
  useLayoutEffect(() => {
    const before = placedNow.current.find(p => p.table.id === inside.current);
    placedNow.current = placed;
    if (before === undefined || placed.some(p => p.table.id === inside.current)) return;
    inside.current = null;
    const active = document.activeElement;
    if (active !== null && active !== document.body) return;
    now.current.select(before.range.r0, before.range.c0);
    now.current.focusHost();
  }, [placed]);

  const held = useRef(false);
  const hold = useCallback((event: SyntheticEvent, id: string): boolean => {
    if (event.type === "pointerdown") {
      const editor = now.current.drafting();
      // A button of the table (Retry, its menu) is pressed as ever.
      held.current = editor !== null && !(event.target instanceof Element && event.target.closest("button, a, input") !== null);
      if (held.current) {
        const { clientX, clientY } = event.nativeEvent as PointerEvent;
        const column = handles.current.get(id)?.headerAt(clientX, clientY) ?? null;
        const table = placedNow.current.find(p => p.table.id === id)?.table;
        if (column !== null && table !== undefined) editor!.pickHeader({ tab: table.name, column });
        editor!.focus();
      }
    }
    if (!held.current) return false;
    event.preventDefault();
    event.stopPropagation();
    if (event.type === "click") held.current = false;
    return true;
  }, []);

  const bridge = useMemo<TableBridge>(() => ({ register, leave, hold, sheet: () => now.current.sheet(), say: text => now.current.say(text) }), [register, leave, hold]);
  const footprints = useMemo(() => placed.map(p => p.range), [placed]);
  const covered = useCallback(() => placedNow.current.map(p => ({ name: p.table.name, range: p.range })), []);
  return { bridge, footprints, covered, enterAt, enterTable, focusTable };
}
