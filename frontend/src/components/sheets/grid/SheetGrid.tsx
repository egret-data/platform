import {
  DataEditor,
  type DataEditorRef,
  type GridCell,
  type GridColumn,
  type GridKeyEventArgs,
  type GridSelection,
  type Item,
  type Rectangle,
} from "@glide-grid";
import { useCallback, useEffect, useId, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type MouseEvent, type Ref } from "react";
import type { FilterSpec, SortSpec } from "@/api/generated/model";
import { columnTitle, type ViewColumn } from "../doc/docOps";
import { fitColumnWidth, measureHeaderText, FIT_SAMPLE_ROWS } from "./autoFit";
import { cellDisplayText, toGridCell } from "./cellMapping";
import {
  copyPayload,
  planRange,
  CopyPayloadTooLarge,
  loadCopyGrid,
  peekCopyGrid,
  planCopy,
  COPY_MAX_CELLS,
  type CopyOutcome,
} from "./clipboard/copySelection";
import { errorTipText } from "./errorTip";
import { drawMaskMark, MASK_MARK_WIDTH, MaskedColumnsA11y, MaskedHeaderTip } from "./maskedHeader";
import { ROW_GUTTER_WIDTH, rowGutterOptions } from "./RowGutter";
import type { CellSource } from "./source/CellSource";
import { drawTypeIcon, TYPE_ICON_WIDTH } from "./typeIcons";
import type { EgretOrigin } from "./clipboard/egretAttrs";
import { readSheetTokens } from "./theme/cssTokens";
import {
  columnLetter,
  measureSheetTextToFit,
  SHEET_HEADER_HEIGHT,
  SHEET_ROW_HEIGHT,
  sheetTheme,
  zoomedSize,
  zoomTheme,
  type SheetThemeMode,
} from "./theme/sheetTheme";
import { useFontRevision } from "./theme/textCanvas";
import { MAX_DRAG_WIDTH, MIN_DRAG_WIDTH, useColumnDrag } from "./columnDrag";

/** A copy that did not land: over the byte cap, or anything else as "failed". */
function copyRefusal(error: unknown): CopyOutcome {
  if (error instanceof CopyPayloadTooLarge) return { kind: "too_many_bytes", bytes: error.bytes, max: error.max };
  return { kind: "failed", error };
}

/** Rows asked for beyond the visible window, so a short scroll lands on cached data. */
const PREFETCH_ROWS = 60;

/** The grid's copy is ours (capped, `copySelection`); Glide's reads every selected cell first. */
const KEYBINDINGS = { copy: false } as const;

export interface SheetGridProps {
  /** False hides the grid lines (View > Gridlines). */
  gridlines?: boolean;
  /** The viewer's zoom (1 is 100 %): the grid is handed every size scaled; a resized width is reported at 100 %. */
  zoom?: number;
  source: CellSource;
  /** Visible columns, in display order. */
  columns: readonly ViewColumn[];
  frozen: number;
  sort: readonly SortSpec[];
  filters: readonly FilterSpec[];
  mode: SheetThemeMode;
  onColumnWidth: (id: string, width: number) => void;
  onColumnMove: (id: string, toVisibleIndex: number) => void;
  onHeaderMenu: (id: string, bounds: Rectangle) => void;
  onLoadError: (error: unknown) => void;
  /** The grid's selection, held by the screen so the status bar can summarise it. */
  selection?: GridSelection;
  onSelectionChange?: (selection: GridSelection) => void;
  /** Ctrl/Cmd+Down or Up on a cell: the screen asks `/edge` (visible column index, row, direction). */
  onEdgeKey?: (col: number, row: number, dir: "down" | "up") => void;
  /** Ctrl/Cmd+G: open Go to row. */
  onGoToRowKey?: () => void;
  /** Scroll to a row (go to row, an edge answer); a new `seq` repeats a jump to the same cell. */
  jump?: { row: number; col: number; seq: number } | null;
  /** Lets a menu or dialog that closed hand focus back to the grid's active cell. */
  handleRef?: Ref<SheetGridHandle>;
  /** What a Ctrl+C on the grid did: copied, refused over `copy_max_cells`, or failed. */
  onCopy?: (outcome: CopyOutcome) => void;
  /** Where a copy comes from (S2 F5): the HTML carries it so a sheet tab's paste knows it came from a data tab. */
  copyOrigin?: Omit<EgretOrigin, "range" | "inputs">;
}

export interface SheetGridHandle {
  focus: () => void;
}

/** The app's theme tokens, read again when the page's theme class flips (the provider applies it after children render). */
function useSheetTokens(mode: SheetThemeMode) {
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    const observer = new MutationObserver(() => setRevision(r => r + 1));
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["class", "style"] });
    return () => observer.disconnect();
  }, []);
  // `mode` and the revision are the cache key: the tokens live in the DOM, not in React.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  return useMemo(() => readSheetTokens(), [mode, revision]);
}

/** The rows the grid draws: the real total once counted, else the source's provisional estimate (never 0 after open). */
export function useGridRows(source: CellSource): number {
  return useSyncExternalStore(
    useCallback(notify => source.subscribeTotal?.(notify) ?? (() => {}), [source]),
    () => source.rowCount() ?? source.rowEstimate?.() ?? 0,
  );
}

/**
 * The vendored fork's exact go-to-row handle (vendor/glide-data-grid/PATCHES.md). The fork patches the source, not
 * the shipped `dist/dts`, so the prop is passed untyped through `virtualScrollProps`.
 */
interface VirtualScrollHandle {
  readonly scrollToVirtualPx: (virtualPx: number) => void;
}

/** By name: an `AbortError` DOMException need not be an `Error` of this realm (jsdom's is not). */
function isAbort(error: unknown): boolean {
  return typeof error === "object" && error !== null && (error as { name?: unknown }).name === "AbortError";
}

/**
 * The canvas grid over one tab: a frozen row-number gutter, A/B/C + field-name headers with a type
 * icon, a sort arrow and a filter dot, and rows read through `source` as the viewport moves.
 */
export function SheetGrid({
  source,
  gridlines,
  zoom = 1,
  columns,
  frozen,
  sort,
  filters,
  mode,
  onColumnWidth,
  onColumnMove,
  onHeaderMenu,
  onLoadError,
  selection,
  onSelectionChange,
  onEdgeKey,
  onGoToRowKey,
  jump,
  handleRef,
  onCopy,
  copyOrigin,
}: SheetGridProps) {
  const gridRef = useRef<DataEditorRef | null>(null);
  useImperativeHandle(handleRef, () => ({ focus: () => gridRef.current?.focus() }), []);
  const virtualScrollRef = useRef<VirtualScrollHandle | null>(null);
  const virtualScrollProps: Record<string, unknown> = { virtualScrollRef };
  const frameRef = useRef<HTMLDivElement | null>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [, setTick] = useState(0);
  const visibleRef = useRef({ y: 0, height: 40 });
  const abortRef = useRef<AbortController | null>(null);
  const [resizing, setResizing] = useState<Record<string, number>>({});
  // Widths fitted to the first rows for columns the document has no width for; never written to the document.
  const [fitted, setFitted] = useState<Record<string, number>>({});
  const columnDrag = useColumnDrag();
  // The header the pointer rests on, for the masked tooltip (the canvas draws the mark, the DOM explains it).
  const [hoverHeader, setHoverHeader] = useState<{ id: string; x: number; y: number } | null>(null);
  // The error cell the pointer rests on: the server's sentence and the row, as a DOM tooltip (the canvas has none).
  const [hoverError, setHoverError] = useState<{ text: string; x: number; y: number } | null>(null);

  // The selection Ctrl+C copies: the controlled one, or the grid's own when the screen does not hold it.
  const [ownSelection, setOwnSelection] = useState<GridSelection | undefined>(undefined);
  const copySource = selection ?? ownSelection;
  const onGridSelectionChange = useCallback(
    (next: GridSelection) => {
      if (selection === undefined) setOwnSelection(next);
      onSelectionChange?.(next);
    },
    [onSelectionChange, selection],
  );

  // Ctrl+C on the grid: count first and refuse over the cap at once; cached rows go straight into the event's
  // clipboard, anything else is fetched a window at a time and written through the async clipboard. That write
  // starts inside the event with Promise values, so Firefox and Safari still see the user's keypress; where a
  // ClipboardItem takes no Promise, the rows load first and the write may be refused ("failed").
  const copyAbortRef = useRef<AbortController | null>(null);
  useEffect(() => {
    const handler = (event: ClipboardEvent) => {
      const frame = frameRef.current;
      if (frame === null || !frame.contains(document.activeElement)) return;
      const current = copySource;
      if (current === undefined) return;
      const total = source.rowCount();
      if (total === null) {
        if (current.current === undefined && current.rows.length === 0 && current.columns.length === 0) return;
        event.preventDefault();
        onCopy?.({ kind: "no_row_count" });
        return;
      }
      const plan = planCopy(current, columns.length, total);
      if (plan === null || plan.cells === 0) return;
      event.preventDefault();
      if (plan.cells > COPY_MAX_CELLS) {
        onCopy?.({ kind: "too_large", cells: plan.cells, max: COPY_MAX_CELLS });
        return;
      }
      const origin = copyOrigin === undefined ? undefined : { ...copyOrigin, range: planRange(plan) };
      const cached = peekCopyGrid(plan, source, columns);
      if (cached !== null && event.clipboardData != null) {
        let payload: { text: string; html: string };
        try {
          payload = copyPayload(cached, undefined, undefined, origin);
        } catch (error) {
          onCopy?.(copyRefusal(error));
          return;
        }
        event.clipboardData.setData("text/plain", payload.text);
        event.clipboardData.setData("text/html", payload.html);
        onCopy?.({ kind: "copied", cells: plan.cells });
        return;
      }
      // A newer Ctrl+C replaces a running one: its loading stops and it never reports.
      copyAbortRef.current?.abort();
      const controller = new AbortController();
      copyAbortRef.current = controller;
      const live = () => copyAbortRef.current === controller && !controller.signal.aborted;
      onCopy?.({ kind: "copying", cells: plan.cells });
      const payloadP = (cached !== null ? Promise.resolve(cached) : loadCopyGrid(plan, source, columns, controller.signal)).then(grid =>
        copyPayload(grid, undefined, undefined, origin),
      );
      payloadP.catch(() => {});
      let writeP: Promise<void> | null = null;
      if (typeof ClipboardItem !== "undefined" && typeof navigator.clipboard?.write === "function") {
        const blob = (type: "text/plain" | "text/html") => {
          const p = payloadP.then(payload => new Blob([type === "text/plain" ? payload.text : payload.html], { type }));
          p.catch(() => {});
          return p;
        };
        let item: ClipboardItem | null;
        try {
          item = new ClipboardItem({ "text/plain": blob("text/plain"), "text/html": blob("text/html") });
        } catch {
          item = null; // no Promise values here: load first, write after
        }
        if (item !== null) writeP = navigator.clipboard.write([item]);
      }
      const written =
        writeP ??
        payloadP.then(async payload => {
          if (!live()) return;
          if (typeof ClipboardItem !== "undefined" && typeof navigator.clipboard?.write === "function") {
            await navigator.clipboard.write([
              new ClipboardItem({
                "text/plain": new Blob([payload.text], { type: "text/plain" }),
                "text/html": new Blob([payload.html], { type: "text/html" }),
              }),
            ]);
          } else {
            await navigator.clipboard.writeText(payload.text);
          }
        });
      Promise.all([payloadP, written]).then(
        () => {
          if (live()) onCopy?.({ kind: "copied", cells: plan.cells });
        },
        (error: unknown) => {
          if (live()) onCopy?.(copyRefusal(error));
        },
      );
    };
    window.addEventListener("copy", handler);
    return () => window.removeEventListener("copy", handler);
  }, [columns, copyOrigin, copySource, onCopy, source]);
  // A copy still loading stops when the session changes or the grid goes away.
  useEffect(
    () => () => {
      copyAbortRef.current?.abort();
      copyAbortRef.current = null;
    },
    [source],
  );

  const tokens = useSheetTokens(mode);
  const fontRevision = useFontRevision();
  const theme = useMemo(() => {
    const base = zoomTheme(sheetTheme(mode, tokens), zoom);
    return gridlines === false ? { ...base, borderColor: "transparent", horizontalBorderColor: "transparent" } : base;
    // A new theme object repaints the grid: a font that arrived is not something the theme can show.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mode, tokens, gridlines, zoom, fontRevision]);
  const rowMarkers = useMemo(() => ({ ...rowGutterOptions(theme), width: Math.round(ROW_GUTTER_WIDTH * zoom) }), [theme, zoom]);
  const rowHeight = Math.round(SHEET_ROW_HEIGHT * zoom);
  const headerHeight = Math.round(SHEET_HEADER_HEIGHT * zoom);

  useLayoutEffect(() => {
    const el = frameRef.current;
    if (el === null) return;
    const measure = () => {
      const rect = el.getBoundingClientRect();
      const width = Math.floor(rect.width);
      const height = Math.floor(rect.height);
      setSize(prev => (prev.width === width && prev.height === height ? prev : { width, height }));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const request = useCallback(
    (y: number, height: number) => {
      abortRef.current?.abort();
      const controller = new AbortController();
      abortRef.current = controller;
      const from = Math.max(0, y - PREFETCH_ROWS);
      void source.ensure(from, height + PREFETCH_ROWS * 2, controller.signal).catch((error: unknown) => {
        if (!isAbort(error)) onLoadError(error);
      });
    },
    [onLoadError, source],
  );

  // First screen, and again whenever the source (a new session) changes.
  useEffect(() => {
    request(visibleRef.current.y, visibleRef.current.height);
    return () => abortRef.current?.abort();
  }, [request]);

  // The source opened an expired session again and the columns changed: it dropped its rows, so what is on screen is read again.
  const sourceColumns = source.columns.map(c => c.id).join("\n");
  const readUnder = useRef({ source, columns: sourceColumns });
  useEffect(() => {
    const before = readUnder.current;
    readUnder.current = { source, columns: sourceColumns };
    if (before.source === source && before.columns !== "" && before.columns !== sourceColumns) request(visibleRef.current.y, visibleRef.current.height);
  }, [request, source, sourceColumns]);

  useEffect(
    () =>
      source.subscribe(({ from, to }) => {
        const { y, height } = visibleRef.current;
        const start = Math.max(from, y);
        const end = Math.min(to, y + height + PREFETCH_ROWS);
        const damage: { cell: Item }[] = [];
        for (let row = start; row < end; row += 1) {
          for (let col = 0; col < columns.length; col += 1) damage.push({ cell: [col, row] });
        }
        if (damage.length > 0) gridRef.current?.updateCells(damage);
        setTick(t => t + 1);
      }),
    [columns.length, source],
  );

  // A jump scrolls the target row into the middle and loads it straight away, before the scroll settles.
  // Vertically it goes through the virtual scroller: past the browser's tallest div the DOM scroll is scaled and
  // Glide's scrollTo (a DOM delta) lands far from the row. Horizontally Glide's scrollTo is exact.
  useEffect(() => {
    if (jump == null) return;
    const height = visibleRef.current.height;
    const y = Math.max(0, jump.row - Math.floor(height / 2));
    visibleRef.current = { y, height };
    request(y, height);
    const body = Math.max(rowHeight, size.height - headerHeight);
    virtualScrollRef.current?.scrollToVirtualPx(jump.row * rowHeight + rowHeight / 2 - body / 2);
    gridRef.current?.scrollTo(jump.col, 0, "horizontal");
    // `seq` is the trigger; `request` changing (a new session) must not replay an old jump.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [jump?.seq]);

  // Ctrl/Cmd+Down/Up jump to the data's edge through the server (the grid's own version only sees loaded rows);
  // Ctrl/Cmd+Shift+Arrow keeps the grid's selection extension.
  const onKeyDown = useCallback(
    (event: GridKeyEventArgs) => {
      // Shift+F10 and the context-menu key open the active column's header menu, as a right-click does.
      if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
        const column = columns[Math.min(event.location?.[0] ?? 0, columns.length - 1)];
        if (column === undefined) return;
        event.preventDefault();
        event.cancel();
        const col = columns.indexOf(column);
        const bounds = gridRef.current?.getBounds(col, -1) ?? event.bounds ?? frameRef.current?.getBoundingClientRect();
        onHeaderMenu(column.id, bounds ?? { x: 0, y: 0, width: 0, height: 0 });
        return;
      }
      if (!(event.ctrlKey || event.metaKey) || event.altKey) return;
      if ((event.key === "ArrowDown" || event.key === "ArrowUp") && !event.shiftKey) {
        if (onEdgeKey === undefined || event.location === undefined) return;
        event.cancel();
        event.preventDefault();
        onEdgeKey(event.location[0], event.location[1], event.key === "ArrowDown" ? "down" : "up");
        return;
      }
      if (event.key.toLowerCase() === "g" && !event.shiftKey && onGoToRowKey !== undefined) {
        event.cancel();
        event.preventDefault();
        onGoToRowKey();
      }
    },
    [columns, onEdgeKey, onGoToRowKey, onHeaderMenu],
  );

  // What the grid lays out: the stored width, else the one fitted to the data, else the type's default.
  const shown = useMemo(
    () => columns.map(c => (c.widthStored ? c : { ...c, width: fitted[c.id] ?? c.width })),
    [columns, fitted],
  );

  // The active cell's error sentence, said in the DOM as well as on hover: the keyboard reaches it (aria-describedby on the frame).
  const errorLineId = useId();
  const [, bumpErrorLine] = useState(0);
  const activeCell = copySource?.current?.cell;
  const activeError = (() => {
    if (activeCell === undefined) return null;
    const view = shown[activeCell[0]];
    return view === undefined ? null : errorTipText(source.peek(activeCell[1], view.index), activeCell[1], undefined);
  })();
  const activeRowForError = activeCell?.[1];
  useEffect(
    () =>
      source.subscribe(({ from, to }) => {
        if (activeRowForError !== undefined && activeRowForError >= from && activeRowForError < to) bumpErrorLine(n => n + 1);
      }),
    [source, activeRowForError],
  );

  const fitOf = useCallback(
    (view: ViewColumn): number | null => {
      const samples: string[] = [];
      const rowCount = Math.min(source.rowCount() ?? FIT_SAMPLE_ROWS, FIT_SAMPLE_ROWS);
      for (let row = 0; row < rowCount; row += 1) {
        const cell = source.peek(row, view.index);
        if (cell !== undefined) samples.push(cellDisplayText(cell, view));
      }
      if (samples.length === 0) return null;
      return fitColumnWidth({ title: columnTitle(view), type: view.type, samples, measure: measureSheetTextToFit, measureHeader: measureHeaderText });
    },
    [source],
  );

  // First rows in: fit each column that has no stored width, once.
  useEffect(() => {
    const fit = () => {
      setFitted(prev => {
        let next: Record<string, number> | null = null;
        for (const c of columns) {
          if (c.widthStored || prev[c.id] !== undefined) continue;
          const width = fitOf(c);
          if (width !== null) (next ??= { ...prev })[c.id] = width;
        }
        return next ?? prev;
      });
    };
    fit();
    return source.subscribe(fit);
  }, [columns, fitOf, source]);

  // A font that arrives after that changes the widths: fit those columns again.
  const fittedAt = useRef(fontRevision);
  useEffect(() => {
    if (fittedAt.current === fontRevision) return;
    fittedAt.current = fontRevision;
    setFitted(prev => Object.fromEntries(columns.filter(c => prev[c.id] !== undefined).map(c => [c.id, fitOf(c) ?? prev[c.id]!])));
  }, [columns, fitOf, fontRevision]);

  const sortByColumn = useMemo(() => new Map(sort.map(s => [s.column, s.dir] as const)), [sort]);
  const filtered = useMemo(() => new Set(filters.map(f => f.column)), [filters]);

  const gridColumns = useMemo<GridColumn[]>(
    () =>
      shown.map(c => ({
        id: c.id,
        title: columnTitle(c),
        // Widths (and `resizing`) are at 100 %.
        width: zoomedSize(resizing[c.id] ?? c.width, zoom),
        hasMenu: true,
      })),
    [shown, resizing, zoom],
  );

  const getCellContent = useCallback(
    ([col, row]: Item): GridCell => {
      const column = shown[col];
      if (column === undefined) return toGridCell({ t: "null" }, shown[0]!);
      return toGridCell(source.peek(row, column.index), column, zoom);
    },
    [shown, source, zoom],
  );

  // The total arrives after the first window on a real stack: size by the provisional count meanwhile (never 0).
  const rows = useGridRows(source);

  const onVisibleRegionChanged = useCallback(
    (range: Rectangle) => {
      visibleRef.current = { y: range.y, height: range.height };
      request(range.y, range.height);
    },
    [request],
  );

  const drawHeader = useCallback<NonNullable<React.ComponentProps<typeof DataEditor>["drawHeader"]>>(
    ({ ctx, column, columnIndex, rect: onScreen, theme: t, isSelected, hasSelectedCell, isHovered }, drawContent) => {
      const id = column.id;
      const dataIndex = columns.findIndex(c => c.id === id);
      if (dataIndex < 0 || columnIndex < 0) {
        drawContent();
        return;
      }
      const view = columns[dataIndex]!;
      const active = isSelected || hasSelectedCell;
      const dir = sortByColumn.get(view.id);
      ctx.save();
      // The header is laid out at 100 % below; at a zoom the canvas is scaled around it, so every offset and font scales.
      ctx.translate(onScreen.x, onScreen.y);
      ctx.scale(zoom, zoom);
      const rect = { x: 0, y: 0, width: onScreen.width / zoom, height: onScreen.height / zoom };
      ctx.beginPath();
      ctx.rect(rect.x, rect.y, rect.width, rect.height);
      ctx.clip();
      ctx.fillStyle = isSelected ? t.accentColor : active ? t.bgHeaderHasFocus : isHovered ? t.bgHeaderHovered : t.bgHeader;
      ctx.fillRect(rect.x, rect.y, rect.width, rect.height);
      ctx.textBaseline = "middle";
      ctx.textAlign = "center";
      ctx.font = `500 11px ${t.fontFamily}`;
      ctx.fillStyle = isSelected ? t.textHeaderSelected : active ? t.accentColor : t.textLight;
      ctx.fillText(columnLetter(dataIndex), rect.x + rect.width / 2, rect.y + 13);
      ctx.textAlign = "left";
      ctx.font = `600 12px ${t.fontFamily}`;
      ctx.fillStyle = isSelected ? t.textHeaderSelected : t.textMedium;
      const left = rect.x + 8;
      drawTypeIcon(ctx, view.type, left, rect.y + 30);
      const iconWidth = TYPE_ICON_WIDTH;
      const masked = view.masked === true;
      const reserved = 8 + (masked ? MASK_MARK_WIDTH : 0) + (dir !== undefined ? 14 : 0) + (filtered.has(view.id) ? 12 : 0) + 18;
      const maxText = Math.max(0, rect.width - 8 - iconWidth - reserved);
      ctx.font = `600 13px ${t.fontFamily}`;
      ctx.fillStyle = isSelected ? t.textHeaderSelected : t.textHeader;
      let label = columnTitle(view);
      if (ctx.measureText(label).width > maxText) {
        while (label.length > 1 && ctx.measureText(`${label}…`).width > maxText) label = label.slice(0, -1);
        label = `${label}…`;
      }
      ctx.fillText(label, left + iconWidth, rect.y + 30);
      let right = rect.x + rect.width - 8;
      if (isHovered || active) {
        ctx.fillStyle = isSelected ? t.textHeaderSelected : t.textMedium;
        ctx.textAlign = "right";
        ctx.fillText("▾", right, rect.y + 30);
        right -= 14;
      }
      if (dir !== undefined) {
        ctx.fillStyle = t.accentColor;
        ctx.textAlign = "right";
        ctx.fillText(dir === "asc" ? "↑" : "↓", right, rect.y + 30);
        right -= 14;
      }
      if (filtered.has(view.id)) {
        ctx.fillStyle = t.accentColor;
        ctx.beginPath();
        ctx.arc(right - 4, rect.y + 30, 3, 0, Math.PI * 2);
        ctx.fill();
        right -= 12;
      }
      if (masked) {
        ctx.fillStyle = isSelected ? t.textHeaderSelected : t.textMedium;
        drawMaskMark(ctx, right - 12, rect.y + 30);
      }
      ctx.restore();
    },
    [columns, filtered, sortByColumn, zoom],
  );

  // A click on the canvas frame or its blank area leaves focus on `body` in some browsers; hand it to the grid.
  const onFrameClick = useCallback((event: MouseEvent<HTMLDivElement>) => {
    const frame = event.currentTarget;
    const active = document.activeElement;
    if (active === null || active === document.body || !frame.contains(active)) {
      if (active instanceof HTMLElement && active !== document.body && !frame.contains(active) && active.closest("[role='dialog'],[role='menu']")) return;
      gridRef.current?.focus();
    }
  }, []);

  return (
    // The frame forwards a click to the grid; the canvas itself carries the keyboard handling.
    // eslint-disable-next-line jsx-a11y/click-events-have-key-events, jsx-a11y/no-static-element-interactions
    <div
      ref={frameRef}
      data-name="sheet-grid"
      aria-describedby={activeError === null ? undefined : errorLineId}
      className="relative h-full min-h-[240px] w-full overflow-hidden bg-background"
      // Chromium draws canvas text with the canvas element's inherited letter-spacing, and dark mode sets 0.025em on
      // <body>: cells came out ~5% wider than the widths fitted for them. The grid's text is unspaced in both modes.
      style={{ letterSpacing: 0 }}
      onClick={onFrameClick}
    >
      {size.width > 0 && size.height > 0 && (
        <DataEditor
          ref={gridRef}
          {...virtualScrollProps}
          width={size.width}
          height={size.height}
          columns={gridColumns}
          rows={rows}
          getCellContent={getCellContent}
          theme={theme}
          rowHeight={rowHeight}
          headerHeight={headerHeight}
          rowMarkers={rowMarkers}
          freezeColumns={frozen}
          smoothScrollX
          smoothScrollY
          drawHeader={drawHeader}
          // Past the last column the grid's own blank strip carried header fill and row rules, which read as an extra
          // empty column. Cover it plain, as Google Sheets does: header surface on the header row only, cell surface below.
          rightElement={
            <div aria-hidden data-name="grid-edge" style={{ height: "100%", background: theme.bgCell }}>
              <div style={{ height: headerHeight, background: theme.bgHeader }} />
            </div>
          }
          rightElementProps={{ fill: true }}
          getCellsForSelection
          // Sheets have no merged cells. Glide's span expansion reads every cell of a new range and spreads them into
          // one push(), which overflows the call stack past ~120k rows and drops the selection change (F5 risk #2).
          spanRangeBehavior="allowPartial"
          gridSelection={selection}
          onGridSelectionChange={onGridSelectionChange}
          keybindings={KEYBINDINGS}
          onKeyDown={onKeyDown}
          onVisibleRegionChanged={onVisibleRegionChanged}
          onItemHovered={args => {
            if (args.kind === "cell") {
              const [col, row] = args.location;
              const view = shown[col];
              const text = view === undefined ? null : errorTipText(source.peek(row, view.index), row, undefined);
              const frame = frameRef.current?.getBoundingClientRect();
              setHoverError(text === null || frame === undefined ? null : { text, x: Math.max(0, args.bounds.x - frame.left), y: args.bounds.y - frame.top + args.bounds.height + 4 });
            } else {
              setHoverError(e => (e === null ? e : null));
            }
            if (args.kind !== "header") {
              setHoverHeader(h => (h === null ? h : null));
              return;
            }
            const column = columns[args.location[0]];
            const frame = frameRef.current?.getBoundingClientRect();
            if (column === undefined || column.masked !== true || frame === undefined) {
              setHoverHeader(h => (h === null ? h : null));
              return;
            }
            setHoverHeader({ id: column.id, x: Math.max(0, args.bounds.x - frame.left), y: args.bounds.y - frame.top + args.bounds.height + 4 });
          }}
          // The grid reports widths on screen, and its limits are on screen too; widths are kept and saved at 100 %.
          minColumnWidth={MIN_DRAG_WIDTH * zoom}
          maxColumnWidth={MAX_DRAG_WIDTH * zoom}
          onColumnResizeStart={(_column, width, index) => columnDrag.start(index, width)}
          onColumnResize={(column, width, index) => {
            if (column.id === undefined) return;
            const what = columnDrag.move(index, width);
            if (what === "drag") setResizing(r => ({ ...r, [column.id!]: width / zoom }));
            if (what !== "fit") return;
            // Fit to the data, not to the grid's own measure.
            const view = columns.find(c => c.id === column.id);
            onColumnWidth(column.id, Math.round((view === undefined ? null : fitOf(view)) ?? width / zoom));
          }}
          onColumnResizeEnd={(column, width) => {
            if (column.id === undefined) return;
            setResizing(r => {
              const { [column.id!]: _gone, ...rest } = r;
              return rest;
            });
            if (columnDrag.end() === "save") onColumnWidth(column.id, Math.round(width / zoom));
          }}
          onColumnMoved={(from, to) => {
            const column = columns[from];
            if (column !== undefined) onColumnMove(column.id, to);
          }}
          onHeaderMenuClick={(col, bounds) => {
            const column = columns[col];
            if (column !== undefined) onHeaderMenu(column.id, bounds);
          }}
          onHeaderContextMenu={(col, event) => {
            const column = columns[col];
            if (column === undefined) return;
            event.preventDefault();
            onHeaderMenu(column.id, event.bounds);
          }}
        />
      )}
      <MaskedColumnsA11y columns={columns} />
      {activeError !== null && (
        <div
          id={errorLineId}
          role="status"
          aria-label="Active cell error"
          data-name="active-cell-error"
          className="absolute bottom-1 left-1 z-10 max-w-[480px] rounded border bg-background px-2 py-0.5 text-xs text-destructive shadow"
        >
          {activeError}
        </div>
      )}
      {hoverError !== null && (
        <div
          role="tooltip"
          data-name="error-cell-tip"
          className="pointer-events-none absolute z-20 max-w-[320px] rounded-md border border-border bg-popover px-2 py-1 text-xs text-popover-foreground shadow-md"
          style={{ left: hoverError.x, top: hoverError.y }}
        >
          {hoverError.text}
        </div>
      )}
      {hoverHeader !== null && <MaskedHeaderTip column={columns.find(c => c.id === hoverHeader.id)} x={hoverHeader.x} y={hoverHeader.y} />}
      {frozen > 0 && (
        <div
          aria-hidden
          data-name="frozen-divider"
          className="pointer-events-none absolute top-0 bottom-0"
          style={{
            // A solid line centred on the boundary, as Google Sheets draws it; a shadow read as a rendering glitch.
            left: rowMarkers.width + shown.slice(0, frozen).reduce((sum, c) => sum + zoomedSize(resizing[c.id] ?? c.width, zoom), 0) - 1,
            width: 3,
            background: "color-mix(in srgb, var(--foreground) 28%, var(--background))",
          }}
        />
      )}
    </div>
  );
}
