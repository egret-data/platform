import type { DataEditorProps } from "@glide-grid";
import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { SheetColumnMeta } from "@/api/generated/model";
import type { ViewColumn } from "../../doc/docOps";
import { runCommentShortcut } from "../../shell/shortcuts";
import { drawCommentMarker, MARKER_COLOR } from "./commentMarkers";
import { rowMatcher } from "./rowKey";
import { RowMenu } from "./RowMenu";
import { useRowState, useRowStore, type RowSource, type TableOnScreen } from "./rowStore";

export interface RowCommentGridOptions {
  object: string;
  name: string;
  /** Null until the table's session is open. */
  source: RowSource | null;
  columns: readonly ViewColumn[];
  meta: readonly SheetColumnMeta[] | null;
  row: number | null;
  active: boolean;
  /** Where the marker goes: the row numbers (-1), or the first column of a grid without them. */
  markAt: -1 | 0;
  zoom?: number;
  /** Selects the table and this row, and brings the row into view; null: the table alone. */
  show: (row: number | null) => void;
  /** Selects the cell a menu was opened on. */
  select: (row: number, col: number) => void;
  focus: () => void;
  /** The menu of the selected cell's column, offered in the row's menu too: both are opened from a cell. */
  columnMenu?: { title: string; open: () => void } | null;
}

export interface RowCommentGrid {
  drawCell: DataEditorProps["drawCell"];
  onCellContextMenu: DataEditorProps["onCellContextMenu"];
  /** Ctrl+Alt+M and the menu keys, for a grid that keeps its keys from the screen. True when the key was used. */
  onKeyDown: (event: KeyboardEvent, cell: { x: number; y: number } | null) => boolean;
  /** To render beside the grid: the row's menu, and what a screen reader hears of the row. */
  extra: ReactNode;
}

const OFF: RowCommentGrid = { drawCell: undefined, onCellContextMenu: undefined, onKeyDown: () => false, extra: null };

/**
 * All a grid over a connected table needs for comments on its rows: it tells the screen of the table, marks the rows that have an
 * open thread, and opens the row's menu. Where there are no comments (another screen, an older server) it does nothing.
 */
export function useRowCommentGrid({ object, name, source, columns, meta, row, active, markAt, zoom = 1, show, select, focus, columnMenu }: RowCommentGridOptions): RowCommentGrid {
  const store = useRowStore();
  const calls = useRef({ show, select, focus });
  useEffect(() => {
    calls.current = { show, select, focus };
  });
  const declared = useMemo(() => new Set((meta ?? []).filter(m => m.key).map(m => m.id)), [meta]);
  const table = useMemo<TableOnScreen | null>(
    () => (source === null || meta === null ? null : { object, name, source, columns, declared, row, active, show: at => calls.current.show(at) }),
    [object, name, source, columns, declared, meta, row, active],
  );
  useEffect(() => {
    if (table !== null) store?.putTable(table);
  }, [store, table]);
  const open = table !== null;
  useEffect(() => (open ? () => store?.dropTable(object) : undefined), [store, object, open]);

  const session = useRowState(store, s => s.sessions[object] ?? null, null);
  const threads = session?.shown === true ? session.comments.open : null;
  const threadsOf = useMemo(() => (threads === null || threads.length === 0 || source === null ? null : rowMatcher(threads, columns, source)), [threads, columns, source]);
  const drawCell = useMemo<DataEditorProps["drawCell"]>(() => {
    if (threadsOf === null) return undefined;
    return ({ ctx, rect, row: r, col }, drawContent) => {
      drawContent();
      if (col === markAt && threadsOf(r).length > 0) drawCommentMarker(ctx, rect, MARKER_COLOR, zoom);
    };
  }, [threadsOf, markAt, zoom]);

  const [menu, setMenu] = useState<{ x: number; y: number; row: number; keyboard: boolean } | null>(null);
  const canComment = session?.shown === true && session.comments.canComment;
  const openMenu = useCallback((at: { x: number; y: number }, r: number, keyboard: boolean) => setMenu({ ...at, row: r, keyboard }), []);
  const onCellContextMenu = useCallback<NonNullable<DataEditorProps["onCellContextMenu"]>>(
    ([col, r], event) => {
      event.preventDefault();
      calls.current.select(r, Math.max(0, col));
      openMenu({ x: event.bounds.x, y: event.bounds.y + event.bounds.height }, r, false);
    },
    [openMenu],
  );
  const comment = useCallback(() => store?.comment(object), [store, object]);

  // Read once the cursor has rested, as in the sheet's own grid. Not role="status": other notes own it here.
  const noted = active && row !== null && threadsOf !== null && threadsOf(row).length > 0;
  if (store === null) return OFF;
  return {
    drawCell,
    onCellContextMenu: canComment ? onCellContextMenu : undefined,
    onKeyDown: (event, cell) => {
      if (!canComment || row === null) return false;
      if (runCommentShortcut(event.nativeEvent, comment)) return true;
      if (cell === null || !(event.key === "ContextMenu" || (event.shiftKey && event.key === "F10"))) return false;
      event.preventDefault();
      openMenu(cell, row, true);
      return true;
    },
    extra: (
      <>
        {menu !== null && (
          <RowMenu
            key={`${menu.row}:${menu.x}:${menu.y}`}
            at={menu}
            row={menu.row}
            keyboard={menu.keyboard}
            onComment={comment}
            column={columnMenu}
            onClose={chosen => {
              setMenu(null);
              if (!chosen) focus();
            }}
          />
        )}
        <span aria-live="polite" className="sr-only" data-name="row-comment-note">
          {noted ? `Row ${(row + 1).toLocaleString("en-US")} has a comment` : ""}
        </span>
      </>
    ),
  };
}
