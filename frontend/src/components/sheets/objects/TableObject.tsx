import { CompactSelection, DataEditor, type DataEditorProps, type DataEditorRef, type GridSelection, type Item, type Rectangle } from "@glide-grid";
import { useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type FocusEvent, type KeyboardEvent, type PointerEvent as ReactPointerEvent, type ReactNode, type Ref } from "react";
import { flushSync } from "react-dom";
import { sourceForbiddenObject } from "@/api/sheets";
import type { CondRule, CondSkip, EdgeDir, ObjectHeader, SheetColumnMeta } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { copyNotice } from "../copyNotice";
import { columnTitle, viewColumns, type ViewColumn } from "../doc/docOps";
import { footprintOf, tableTab, type TableObject as TableObjectDoc } from "../doc/objects";
import { cellDisplayText } from "../grid/cellMapping";
import type { CopyOutcome } from "../grid/clipboard/copySelection";
import { useDataCopy } from "../grid/clipboard/useDataCopy";
import { dataGridCell, dataGridColumns, drawDataHeader } from "../grid/dataGridCells";
import { drawCondLines, withCond } from "../format/tablePaint";
import { MaskedColumnsA11y } from "../grid/maskedHeader";
import { useGridRows, useSheetTokens } from "../grid/SheetGrid";
import { isMovedOn, SHEET_MOVED_ON_TEXT } from "../grid/sheet/readRetry";
import type { CellSource } from "../grid/source/CellSource";
import type { ServerWindowSource } from "../grid/source/ServerWindowSource";
import { SHEET_ROW_HEIGHT, sheetTheme, zoomTheme, type SheetThemeMode } from "../grid/theme/sheetTheme";
import { isUnsupportedEngine } from "../chrome/StatusBar";
import { NOTHING_ORDERABLE_TEXT, sheetErrorText, sortRefusal } from "../sheetErrors";
import { browserKey, isMacPlatform, match } from "../shell/keymap";
import { overlayOpen } from "../shell/overlay";
import { SourceForbidden } from "../SourceForbidden";
import { useRowCommentGrid } from "../collab/comments/useRowCommentGrid";
import type { Box } from "./geometry";
import { sourceLabel, TableCaption } from "./TableCaption";
import { tableKey } from "./tableNav";
import { TABLE_READ_ONLY, type TableBridge, type TableHandle } from "./useTableBridge";
import { useTableSource } from "./useTableSource";

export type { TableHandle } from "./useTableBridge";

/** What this table has read: its session once it is open, the columns and the time of its data, or why it could not. */
export interface TableRead {
  source: ServerWindowSource | null;
  meta: readonly SheetColumnMeta[] | null;
  asOf: string | null;
  error: unknown;
}

/** What a mounted table says of itself to the panel of its rules. */
export interface TableTold {
  skipped: readonly CondSkip[];
  columns: readonly { id: string; title: string }[];
}

export interface TableObjectProps {
  ws: string;
  workbookId: string;
  table: TableObjectDoc;
  /** What the sheet's open said of this table for this viewer; null for one added since. */
  header: ObjectHeader | null;
  /** The footprint as drawn: caption, header, then the data rows. */
  box: Box;
  /** The drawn height of the sheet rows the caption and the header sit on. */
  captionHeight: number;
  headerHeight: number;
  /** The drawn widths of the sheet columns under the table, first to last. */
  colWidths: readonly number[];
  mode: SheetThemeMode;
  canWrite: boolean;
  /** This is the selected object: its cell selection shows. */
  active: boolean;
  handleRef?: Ref<TableHandle>;
  /** The sheet around it: where the keys go when they leave, and who says what they could not do. */
  bridge?: TableBridge;
  onSelection?: (selection: GridSelection | null) => void;
  /** Makes this the selected object of its sheet (a comment's row is shown). */
  onSelect?: (id: string) => void;
  /** `at`: the header's box in the window. */
  onHeaderMenu?: (columnId: string, at: Rectangle) => void;
  /** The columns this viewer has, and why the rows cannot be read, each time either changes. Must be stable. */
  onRead?: (read: TableRead) => void;
  /** Ctrl+G: asks for a row to go to. */
  onGoToRow?: () => void;
  /** Counts up when the person asks to read an unpinned table again (Refresh now). */
  again?: number;
  gridlines?: boolean;
  /** The viewer's zoom (1 is 100 %). `box`, the heights and `colWidths` have it already; row height, own widths and fonts get it here. */
  zoom?: number;
  /** The caption is the grip that moves it (`ObjectHandles`). */
  movable?: boolean;
  /** The filters in the caption (G3 F9). */
  chips?: ReactNode;
  /** The menu in the caption (G6: Extract, Explode). */
  menu?: ReactNode;
  /** The table's conditional formats after the edits since the sheet was opened; absent: as `header` has them. */
  rules?: readonly CondRule[];
  /** Hears the table's columns by name, and which rules did not run for this viewer (G7b); must be stable. */
  onTold?: (id: string, told: TableTold) => void;
}

/** Rows asked for beyond the visible ones, so a short scroll lands on loaded rows. */
const PREFETCH_ROWS = 60;
/** Keys that would change cells, by their action. */
const EDIT_KEYS = new Set(["edit.delete", "edit.fill-down", "edit.fill-right"]);
/** Keys the grid scrolls on, which are a person's scroll while a jump waits. */
const SCROLL_KEYS = new Set([" ", "PageUp", "PageDown", "Home", "End", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Enter"]);
/** A screen reader hears of the cell once the cursor has rested, as in the sheet's own grid. */
const SPOKEN_AFTER_MS = 150;
const NOTHING: GridSelection = { columns: CompactSelection.empty(), rows: CompactSelection.empty() };
const KEYBINDINGS = { copy: false, paste: false, cut: false, delete: false, search: false } as const;
const EMPTY_SOURCE: CellSource = { columns: [], rowCount: () => null, peek: () => undefined, ensure: async () => {}, subscribe: () => () => {} };

const NO_SKIPS: readonly CondSkip[] = [];
const isAbort = (error: unknown) => (error as { name?: unknown } | null)?.name === "AbortError";
/** From the grid or the table itself, not from its caption's menu or a button. The grid gives the focus to its canvas or to the cell inside it that screen readers read. */
const fromGrid = (event: KeyboardEvent) => event.target === event.currentTarget || (event.target instanceof Element && event.target.closest("canvas") !== null);
const readText = (error: unknown, fallback: string) => (isMovedOn(error) ? SHEET_MOVED_ON_TEXT : sortRefusal(error, [])?.kind === "nothing_orderable" ? NOTHING_ORDERABLE_TEXT : sheetErrorText(error, fallback));
const OPEN_FAILED = "This table could not be read from its source.";

/**
 * A connected table over its cells: a caption, a header and a grid of its own that scrolls through all the rows of the source.
 * Its columns are as wide as the sheet's under it, so the sheet's letters line up; the ones past its last sheet column are
 * reached by scrolling sideways inside. Cells are read-only.
 */
export function TableObject({ ws, workbookId, table, header, box, captionHeight, headerHeight, colWidths, mode, canWrite, active, handleRef, bridge, onSelection, onSelect, onHeaderMenu, onRead, onGoToRow, again: readAgain = 0, gridlines = true, zoom = 1, movable, chips, menu, rules: condRules, onTold }: TableObjectProps) {
  // The server could not describe the table for this viewer. Someone without access is not asked again; after another failure
  // Retry asks; a save that got in between is simply read again.
  // What it said holds for the source the table had then: one changed since is asked itself.
  const said = JSON.stringify(header);
  const from = JSON.stringify(table.source);
  const [judged, setJudged] = useState({ said, from });
  if (judged.said !== said) setJudged({ said, from });
  const holds = judged.said !== said || judged.from === from;
  const refused = holds && header?.error === "source_forbidden";
  const [retried, setRetried] = useState(false);
  const unread = holds && header?.error === "source_error" && !retried;
  const { source, ready, meta, asOf, error: openError, retry } = useTableSource({ ws, workbookId, table, header, rules: condRules, enabled: !refused && !unread, again: readAgain });
  const [windowError, setWindowError] = useState<{ source: CellSource; error: unknown } | null>(null);
  const failedWindow = windowError !== null && windowError.source === source ? windowError.error : null;

  const tokens = useSheetTokens(mode);
  const theme = useMemo(() => {
    const base = zoomTheme(sheetTheme(mode, tokens), zoom);
    return gridlines ? base : { ...base, borderColor: "transparent", horizontalBorderColor: "transparent" };
  }, [mode, tokens, zoom, gridlines]);
  const rowHeight = Math.round(SHEET_ROW_HEIGHT * zoom);
  const height = Math.max(0, Math.round(box.h) - captionHeight);
  const width = Math.round(box.w);

  const allColumns = useMemo((): ViewColumn[] => (meta === null ? [] : viewColumns(tableTab(table), meta)), [meta, table]);
  const columns = useMemo((): ViewColumn[] => {
    // A column over a sheet column takes that one's width; text is fitted at 100 %, as the header is drawn.
    return allColumns
      .filter(c => !c.hidden)
      .map((c, i) => ({ ...c, width: (colWidths[i] ?? Math.round(c.width * zoom)) / zoom }));
  }, [allColumns, colWidths, zoom]);
  const gridColumns = useMemo(() => dataGridColumns(columns, (c, i) => colWidths[i] ?? Math.round(c.width * zoom), canWrite && onHeaderMenu !== undefined), [columns, colWidths, zoom, canWrite, onHeaderMenu]);
  const sorts = useMemo(() => new Map((table.sort ?? []).map(s => [s.column, s.dir] as const)), [table.sort]);
  const filtered = useMemo(() => new Set((table.filters ?? []).map(f => f.column)), [table.filters]);

  const gridRef = useRef<DataEditorRef | null>(null);
  const virtualScrollRef = useRef<{ scrollToVirtualPx: (px: number) => void } | null>(null);
  // The vendored grid's own scroll-to-row, exact past the browser's tallest element (PATCHES.md); untyped in its declarations.
  const virtualScroll: Record<string, unknown> = { virtualScrollRef };
  const read = source ?? EMPTY_SOURCE;
  const rows = useGridRows(read);
  const countState = useSyncExternalStore(
    useCallback(notify => read.subscribeTotal?.(notify) ?? (() => {}), [read]),
    () => read.countState?.() ?? (read.rowCount() === null ? "unavailable" : "done"),
  );
  const visible = useRef({ y: 0, height: Math.max(1, Math.ceil(height / rowHeight)) });
  const gridVisible = useRef({ y: 0, height: Math.max(1, Math.ceil(height / rowHeight)) });
  const pendingRow = useRef<{ row: number; source: CellSource } | null>(null);
  const reading = useRef<AbortController | null>(null);
  const request = useCallback(() => {
    if (source === null || !ready) return;
    reading.current?.abort();
    const mine = new AbortController();
    reading.current = mine;
    const { y, height: count } = visible.current;
    source.ensure(Math.max(0, y - PREFETCH_ROWS), count + PREFETCH_ROWS * 2, mine.signal).then(
      () => setWindowError(before => (before === null || mine.signal.aborted ? before : null)),
      (error: unknown) => {
        if (!mine.signal.aborted && !isAbort(error)) setWindowError({ source, error });
      },
    );
  }, [source, ready]);
  useEffect(() => {
    request();
    return () => reading.current?.abort();
  }, [request]);
  // The source opened an expired session again and the columns changed: it dropped its rows, so what is on screen is read again.
  const sourceColumns = read.columns.map(c => `${c.id} ${c.holds ?? ""}`).join("\n");
  const readUnder = useRef({ source, columns: sourceColumns });
  useEffect(() => {
    const before = readUnder.current;
    readUnder.current = { source, columns: sourceColumns };
    if (before.source === source && before.columns !== "" && before.columns !== sourceColumns) request();
  }, [request, source, sourceColumns]);
  useEffect(
    () =>
      read.subscribe(({ from, to }) => {
        const { y, height: count } = visible.current;
        const damage: { cell: Item }[] = [];
        for (let row = Math.max(from, y); row < Math.min(to, y + count + PREFETCH_ROWS); row++) for (let col = 0; col < columns.length; col++) damage.push({ cell: [col, row] });
        if (damage.length === 0) return;
        gridRef.current?.updateCells(damage);
        setArrived(n => n + 1);
      }),
    [read, columns.length],
  );

  // `updateCells` paints the rows; the cells that screen readers read are written when the grid is given anew what its cells hold.
  const [arrived, setArrived] = useState(0);
  const skipped = useSyncExternalStore(useCallback(notify => read.subscribe(notify), [read]), () => (source === null ? NO_SKIPS : source.condSkipped()));
  useEffect(() => onTold?.(table.id, { skipped, columns: allColumns.map(c => ({ id: c.id, title: columnTitle(c) })) }), [onTold, table.id, skipped, allColumns]);
  const condAt = (col: number, row: number) => {
    const column = columns[col];
    return column === undefined ? undefined : source?.condAt(row, column.index);
  };

  const [selection, setSelection] = useState<GridSelection>(NOTHING);
  useEffect(() => onSelection?.(active ? selection : null), [active, selection, onSelection]);
  const scrollGridTo = useCallback(
    (row: number) => {
      const body = Math.max(rowHeight, height - headerHeight);
      virtualScrollRef.current?.scrollToVirtualPx(row * rowHeight + rowHeight / 2 - body / 2);
    },
    [rowHeight, height, headerHeight],
  );
  const releaseJump = useCallback(() => {
    pendingRow.current = null;
    visible.current = gridVisible.current;
    request();
  }, [request]);
  const revealRow = useCallback(
    (row: number) => {
      visible.current = { ...visible.current, y: Math.max(0, row - Math.floor(visible.current.height / 2)) };
      request();
      scrollGridTo(row);
    },
    [request, scrollGridTo],
  );
  // Without a row count the grid ends at an estimate: a jump past it asks for the target's rows itself, and ends with their answer.
  const following = useRef<AbortController | null>(null);
  const [answer, setAnswer] = useState<{ row: number; asked: AbortController } | null>(null);
  useEffect(() => () => following.current?.abort(), [read]);
  const reach = useCallback(
    (row: number) => {
      releaseJump();
      if (rows > 0) scrollGridTo(rows - 1);
      const asked = new AbortController();
      following.current = asked;
      const settled = () => {
        if (!asked.signal.aborted) setAnswer({ row, asked });
      };
      // Its own signal: what the grid reads as it scrolls must not cancel this.
      read.ensure(Math.max(0, row - PREFETCH_ROWS), visible.current.height + 2 * PREFETCH_ROWS, asked.signal).then(settled, settled);
    },
    [read, releaseJump, rows, scrollGridTo],
  );
  const say = bridge?.say;
  useLayoutEffect(() => {
    if (answer === null || answer.asked.signal.aborted) return;
    answer.asked.abort();
    const { row } = answer;
    const total = read.rowCount();
    const name = (row + 1).toLocaleString("en-US");
    if (total !== null && row >= total) {
      if (total > 0) revealRow(total - 1);
      say?.(`The table has ${total.toLocaleString("en-US")} rows, so row ${name} could not be reached.`);
    } else if (total !== null || read.peek(row, 0) !== undefined) revealRow(row);
    else say?.(`Row ${name} could not be reached.`);
  }, [answer, read, revealRow, say]);
  const scrollToRow = useCallback(
    (row: number) => {
      following.current?.abort();
      if (rows <= row && read.rowCount() === null && countState === "unavailable") {
        reach(row);
        return;
      }
      visible.current = { ...visible.current, y: Math.max(0, row - Math.floor(visible.current.height / 2)) };
      request();
      pendingRow.current = null;
      if (rows > row) scrollGridTo(row);
      else pendingRow.current = { row, source: read };
    },
    [countState, reach, read, request, rows, scrollGridTo],
  );
  // A person's own scroll wins over a jump still waiting: theirs replaces it instead of being swallowed as the grid's clamped report.
  const letScrollWin = useCallback(() => {
    following.current?.abort();
    if (pendingRow.current !== null) releaseJump();
  }, [releaseJump]);
  useLayoutEffect(() => {
    const jump = pendingRow.current;
    if (jump === null) return;
    if (jump.source !== read) {
      releaseJump();
      return;
    }
    const total = read.rowCount();
    if (total === null && countState === "unavailable" && rows <= jump.row) {
      reach(jump.row);
      return;
    }
    if (total !== null && jump.row >= total) {
      pendingRow.current = null;
      if (total > 0) revealRow(total - 1);
      else releaseJump();
      return;
    }
    if (rows <= jump.row) return;
    pendingRow.current = null;
    scrollGridTo(jump.row);
  }, [read, rows, countState, reach, revealRow, releaseJump, scrollGridTo]);
  const select = useCallback((row: number, col: number) => setSelection({ ...NOTHING, current: { cell: [col, row], range: { x: col, y: row, width: 1, height: 1 }, rangeStack: [] } }), []);
  const root = useRef<HTMLDivElement | null>(null);
  const focusTable = useCallback(() => (gridRef.current === null ? root.current?.focus() : gridRef.current.focus()), []);
  // Asked for together with a selection, and given once that one is drawn: a grid focused without a selection picks its first cell.
  const [focusAsked, setFocusAsked] = useState(0);
  useEffect(() => {
    if (focusAsked === 0) return;
    const frame = requestAnimationFrame(focusTable);
    return () => cancelAnimationFrame(frame);
  }, [focusAsked, focusTable]);
  const enter = useCallback(
    ({ row, col }: { row: number; col: number }, now = false) => {
      const { y, height: count } = visible.current;
      // Focused without a selection the grid picks its first cell, so React gives it the selection first.
      if (now) {
        flushSync(() => {
          onSelect?.(table.id);
          select(row, col);
        });
        focusTable();
      } else {
        onSelect?.(table.id);
        select(row, col);
        setFocusAsked(n => n + 1);
      }
      if (row < y || row >= y + count) scrollToRow(row);
    },
    [select, scrollToRow, focusTable, onSelect, table.id],
  );
  const view = useCallback(() => {
    const total = read.rowCount();
    const firstRow = visible.current.y;
    return { firstRow, lastRow: Math.max(firstRow, Math.min(firstRow + table.size.rows, total ?? Infinity) - 1), rows: total, cols: Math.max(1, columns.length) };
  }, [read, table.size.rows, columns.length]);
  const headerAt = useCallback(
    (x: number, y: number) => {
      // From the left: a frozen column covers the ones that are scrolled under it. A formula names a column as its source does.
      const hit = columns.find((_, i) => {
        const b = gridRef.current?.getBounds(i, -1);
        return b !== undefined && x >= b.x && x < b.x + b.width && y >= b.y && y < b.y + b.height;
      });
      return hit?.title ?? null;
    },
    [columns],
  );
  const handle = useMemo<TableHandle>(() => ({ enter, focus: focusTable, scrollToRow, view, headerAt }), [enter, focusTable, scrollToRow, view, headerAt]);
  useImperativeHandle(handleRef, () => handle, [handle]);
  const register = bridge?.register;
  useEffect(() => {
    register?.(table.id, handle);
  }, [register, table.id, handle]);
  useEffect(() => () => register?.(table.id, null), [register, table.id]);
  const at = selection.current?.cell;
  const column = columns[at?.[0] ?? 0];
  const openColumn = () => {
    const header = gridRef.current?.getBounds(at?.[0] ?? 0, -1);
    if (column !== undefined && canWrite) onHeaderMenu?.(column.id, header ?? { x: 0, y: 0, width: 0, height: 0 });
  };
  const rowComments = useRowCommentGrid({
    object: table.id,
    name: table.name,
    source: ready ? source : null,
    columns: allColumns,
    meta,
    row: at?.[1] ?? null,
    active,
    markAt: 0,
    zoom,
    show: row => {
      if (row === null) onSelect?.(table.id);
      else enter({ row, col: 0 });
    },
    select,
    focus: () => gridRef.current?.focus(),
    columnMenu: column === undefined || !canWrite || onHeaderMenu === undefined ? null : { title: columnTitle(column), open: openColumn },
  });

  // A new painter (comment marks that came) needs a new function too: the grid repaints for one, not for the other.
  // `condAt` reads the same source, which says that rows and the colours of rules came by one notice; new rules are a new source.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const getCellContent = useCallback((item: Item) => withCond(dataGridCell(read, columns, item), condAt(item[0], item[1]), theme, zoom), [read, columns, arrived, theme, zoom, rowComments.drawCell]);

  const drawHeader = useCallback<NonNullable<DataEditorProps["drawHeader"]>>(
    (args, drawContent) => {
      const view = columns[args.columnIndex];
      if (view === undefined) return drawContent();
      drawDataHeader(args, view, { letter: null, dir: sorts.get(view.id), filtered: filtered.has(view.id), menu: args.column.hasMenu === true, zoom });
    },
    [columns, sorts, filtered, zoom],
  );
  const openMenu = (col: number, bounds: Rectangle) => {
    const column = columns[col];
    if (column !== undefined && canWrite) onHeaderMenu?.(column.id, bounds);
  };
  useEffect(() => say?.(null), [say, selection]);
  const origin = useMemo(() => ({ ws, workbook: workbookId, tab: table.id, kind: "data" as const }), [ws, workbookId, table.id]);
  const onCopy = useCallback((outcome: CopyOutcome) => say?.(copyNotice(outcome)?.text ?? null), [say]);
  useDataCopy({ frameRef: root, selection: active ? selection : undefined, columns, source: read, origin, onCopy });

  const edge = useRef<AbortController | null>(null);
  useEffect(() => () => edge.current?.abort(), [source]);
  const goToEdge = (row: number, col: number, dir: EdgeDir) => {
    const column = columns[col];
    if (source === null || column === undefined) return;
    const mine = new AbortController();
    edge.current = mine;
    source.edge(column.id, row, dir, mine.signal).then(
      to => {
        // The person has left meanwhile: the answer must not bring the focus back.
        if (!mine.signal.aborted && root.current?.contains(document.activeElement) === true) enter({ row: to, col });
      },
      (error: unknown) => {
        if (!mine.signal.aborted && !isAbort(error)) say?.(isUnsupportedEngine(error) ? "Jumping to the edge of the data works on Trino sources only." : sheetErrorText(error, "Failed to find the edge of the data."));
      },
    );
  };
  /** The row in view with as little scrolling as it takes, exact however many rows there are. */
  const reveal = (row: number) => {
    const { firstRow, lastRow } = view();
    if (row >= firstRow && row <= lastRow) return;
    virtualScrollRef.current?.scrollToVirtualPx(row < firstRow ? row * rowHeight : (row + 1) * rowHeight - Math.max(rowHeight, height - headerHeight));
  };
  // Before the grid: the keys that leave the table, the ones it has another way for, and the ones that would change a cell.
  const onKeyDownCapture = (event: KeyboardEvent) => {
    if (fromGrid(event) && SCROLL_KEYS.has(event.key)) letScrollWin();
    if (bridge === undefined || !fromGrid(event) || overlayOpen()) return;
    const native = browserKey({ key: event.key, ctrlKey: event.ctrlKey, metaKey: event.metaKey, shiftKey: event.shiftKey, altKey: event.altKey, rawEvent: event });
    if (native.isComposing || native.keyCode === 229) return;
    const taken = () => {
      event.preventDefault();
      event.stopPropagation();
    };
    edge.current?.abort();
    const mod = event.ctrlKey || event.metaKey;
    const id = match(native, "grid", isMacPlatform());
    const [col, row] = at ?? [0, visible.current.y];
    if (id === "grid.edge-down" || id === "grid.edge-up") {
      taken();
      goToEdge(row, col, id === "grid.edge-down" ? "down" : "up");
      return;
    }
    const plain = !mod && !event.altKey;
    if ((id !== null && EDIT_KEYS.has(id)) || (plain && (event.key === "Backspace" || event.key === "F2" || (event.key.length === 1 && !(event.key === " " && event.shiftKey))))) {
      taken();
      bridge.say(TABLE_READ_ONLY);
      return;
    }
    // Nothing is drawn but a message: Tab goes to its button.
    if (failed && event.key === "Tab") return;
    const to = tableKey(native, { row, col }, view(), footprintOf(table)!, bridge.sheet());
    if (to === null) return;
    if (to.to === "host") {
      taken();
      bridge.leave({ r: to.r, c: to.c });
    } else if (to.to === "stay") taken();
    // The arrows inside are the grid's own.
    else if (!event.key.startsWith("Arrow")) {
      taken();
      const next = to.to === "table" ? to : { row: row + 1, col };
      select(next.row, next.col);
      reveal(next.row);
    }
  };
  // What a screen reader hears of the cell, and of which table it is in.
  const atColumn = at === undefined ? undefined : columns[at[0]];
  // Its value may come later than the cursor: a jump goes to rows that are not read yet.
  const atCell = useSyncExternalStore(useCallback(notify => read.subscribe(notify), [read]), () => (at === undefined || atColumn === undefined ? undefined : read.peek(at[1], atColumn.index)));
  const spoken = !active || at === undefined || atColumn === undefined ? "" : `Table ${table.name}, ${columnTitle(atColumn)}, row ${(at[1] + 1).toLocaleString("en-US")}${atCell === undefined ? "" : `, ${cellDisplayText(atCell, atColumn)}`}`;
  const [announced, setAnnounced] = useState("");
  useEffect(() => {
    const timer = window.setTimeout(() => setAnnounced(spoken), SPOKEN_AFTER_MS);
    return () => window.clearTimeout(timer);
  }, [spoken]);

  // Keys pressed in the table are the table's: Delete, typing or Ctrl+B must not reach the sheet cells selected under it. Undo and
  // redo are the sheet's own, wherever the focus is.
  // The caption's menu answers its own keys; what it opens lies elsewhere on the page, and React hands its keys on to here.
  const onKeyDown = (event: KeyboardEvent) => {
    const inGrid = fromGrid(event);
    const cell = at === undefined ? undefined : gridRef.current?.getBounds(at[0], at[1]);
    if (inGrid && rowComments.onKeyDown(event, cell === undefined ? null : { x: cell.x, y: cell.y + cell.height })) return event.stopPropagation();
    // Without comments the menu keys open the column's menu, as on a data tab.
    if (inGrid && canWrite && onHeaderMenu !== undefined && match(browserKey(event.nativeEvent), "grid", isMacPlatform()) === "grid.context-menu") {
      event.preventDefault();
      openColumn();
    }
    const key = event.key.toLowerCase();
    if (inGrid && onGoToRow !== undefined && (event.ctrlKey || event.metaKey) && !event.shiftKey && !event.altKey && key === "g") {
      event.preventDefault();
      onGoToRow();
    }
    // Nor are the ones that leave the grid or the sheet: F6, the menus' letters, Alt+↓.
    const leaves = match(event.nativeEvent, "shell", isMacPlatform()) !== null || match(event.nativeEvent, "tabs", isMacPlatform()) !== null;
    if (!leaves && !((event.ctrlKey || event.metaKey) && (key === "z" || key === "y"))) event.stopPropagation();
  };

  // In the press itself: the grid takes the focus only after the click, and a key pressed before that would go to the sheet, whose
  // cell editor then keeps everything typed.
  const takeFocus = () => gridRef.current?.focus();
  const onPointerDown = (event: ReactPointerEvent) => {
    const target = event.target instanceof Element ? event.target : null;
    // On the scrollbar, or on the canvas where a drag selects and a middle click scrolls.
    if (target !== null && target.closest(".dvn-scroller, canvas") !== null) letScrollWin();
    takeFocus();
  };
  // A press on the caption, or on a message in place of the grid, lands on the table itself (`tabIndex`), not on the page behind:
  // there the sheet would take the next key. The grid gets it when there is one.
  const onFocus = (event: FocusEvent) => {
    if (event.target === event.currentTarget) takeFocus();
  };

  // Access can also end while the table is read: the rows read before go too.
  const refusal = openError ?? failedWindow;
  useEffect(() => onRead?.({ source: ready ? source : null, meta, asOf, error: refusal }), [asOf, meta, onRead, ready, refusal, source]);
  const forbidden = refused ? sourceLabel(table.source) : refusal === null ? null : sourceForbiddenObject(refusal);
  const failed = forbidden !== null || unread || openError !== null;
  // It was gone into before its grid was there, and holds the focus itself: the grid takes it over as it comes.
  const drawn = !failed && columns.length > 0 && width > 0 && height > 0;
  useEffect(() => {
    if (!drawn) return;
    let frame = 0;
    // Its canvas comes some frames after the grid. A focus that is somewhere else is left there.
    const hand = (left: number) => {
      if (root.current === null || document.activeElement !== root.current) return;
      gridRef.current?.focus();
      if (left > 0) frame = requestAnimationFrame(() => hand(left - 1));
    };
    hand(120);
    return () => cancelAnimationFrame(frame);
  }, [drawn]);
  const again = () => {
    setRetried(true);
    if (!unread) retry();
  };
  return (
    // The grid inside carries the keyboard; this only keeps its keys from the sheet behind.
    // eslint-disable-next-line jsx-a11y/no-static-element-interactions
    <div ref={root} data-name="table-object" tabIndex={-1} className="relative flex size-full flex-col overflow-hidden outline-none" style={{ background: theme.bgCell, letterSpacing: 0 }} onPointerDown={onPointerDown} onWheel={letScrollWin} onTouchStart={letScrollWin} onTouchMove={letScrollWin} onFocus={onFocus} onKeyDownCapture={onKeyDownCapture} onKeyDown={onKeyDown}>
      <TableCaption name={table.name} from={table.source} source={source} failed={failed} height={captionHeight} theme={theme} movable={movable} chips={chips} menu={menu} />
      <div className="relative min-h-0 flex-1 overflow-hidden">
        {forbidden !== null ? (
          <div className="h-full overflow-auto p-2">
            <SourceForbidden ws={ws} object={forbidden} />
          </div>
        ) : failed ? (
          <Failure text={unread ? OPEN_FAILED : readText(openError, OPEN_FAILED)} movedOn={isMovedOn(openError)} onRetry={again} />
        ) : columns.length === 0 ? (
          <p role="status" className="p-2 text-sm text-muted-foreground">
            {meta === null ? "Opening…" : "No columns to show"}
          </p>
        ) : (
          width > 0 &&
          height > 0 && (
            // Columns no wider than the box never scroll sideways: the scroll bar's own width must not start one.
            <div className={columns.length <= colWidths.length ? "[&_.dvn-scroller]:![overflow-x:hidden] [&_.dvn-scroller]:[scrollbar-width:thin]" : "[&_.dvn-scroller]:[scrollbar-width:thin]"}>
              <DataEditor
                ref={gridRef}
                {...virtualScroll}
                width={width}
                height={height}
                columns={gridColumns}
                rows={rows}
                getCellContent={getCellContent}
                theme={theme}
                rowHeight={rowHeight}
                headerHeight={headerHeight}
                rowMarkers="none"
                freezeColumns={Math.min(table.frozen?.columns ?? 0, columns.length)}
                smoothScrollX
                smoothScrollY
                drawHeader={drawHeader}
                drawCell={(args, drawContent) => {
                  const draw = () => {
                    drawContent();
                    const cond = condAt(args.col, args.row);
                    if (cond !== undefined) drawCondLines(args.ctx, args.rect, args.cell, cond, args.theme.textDark, zoom);
                  };
                  if (rowComments.drawCell === undefined) draw();
                  else rowComments.drawCell(args, draw);
                }}
                onCellContextMenu={rowComments.onCellContextMenu}
                getCellsForSelection
                spanRangeBehavior="allowPartial"
                gridSelection={active ? selection : NOTHING}
                onGridSelectionChange={setSelection}
                keybindings={KEYBINDINGS}
                onVisibleRegionChanged={range => {
                  gridVisible.current = { y: range.y, height: range.height };
                  if (pendingRow.current !== null) return;
                  visible.current = { y: range.y, height: range.height };
                  request();
                }}
                onHeaderMenuClick={openMenu}
                onHeaderContextMenu={(col, event) => {
                  event.preventDefault();
                  openMenu(col, event.bounds);
                }}
              />
              {source?.rowCount() === 0 && (
                <p role="status" className="pointer-events-none absolute inset-x-0 p-2 text-sm text-muted-foreground" style={{ top: headerHeight }}>
                  No rows
                </p>
              )}
              {failedWindow !== null && (
                <div className="absolute inset-x-0 bottom-0 border-t bg-background">
                  <Failure text={readText(failedWindow, "The rows could not be read.")} movedOn={isMovedOn(failedWindow)} onRetry={request} />
                </div>
              )}
            </div>
          )
        )}
      </div>
      {forbidden === null && <MaskedColumnsA11y columns={columns} />}
      {rowComments.extra}
      {bridge !== undefined && (
        <div aria-live="polite" data-name="table-cell-live" className="sr-only">
          {announced}
        </div>
      )}
      <div aria-hidden className="pointer-events-none absolute inset-0 border" style={{ borderColor: active ? theme.accentColor : theme.headerBottomBorderColor }} />
    </div>
  );
}

function Failure({ text, movedOn, onRetry }: { text: string; movedOn: boolean; onRetry: () => void }) {
  return (
    <div role="alert" className="flex flex-wrap items-center gap-2 p-2 text-sm">
      <span className="min-w-0 flex-1 text-destructive">{text}</span>
      <Button type="button" size="sm" variant="outline" onClick={onRetry}>
        {movedOn ? "Try again" : "Retry"}
      </Button>
    </div>
  );
}
