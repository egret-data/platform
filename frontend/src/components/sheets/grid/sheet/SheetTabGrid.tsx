import { CompactSelection, DataEditor, GridCellKind, type DataEditorRef, type GridCell, type GridColumn, type GridSelection, type Item, type Rectangle } from "@glide-grid";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useSheetClipboard } from "../clipboard/useSheetClipboard";
import { FormulaEditor, type CommitMove } from "../../formula/FormulaEditor";
import type { EditorRef } from "../../formula/refColors";
import type { FormulaCheckFn, FunctionDoc } from "../../formula/types";
import { readSheetTokens } from "../theme/cssTokens";
import { columnLetter, measureSheetText, sheetTheme, SHEET_ROW_HEIGHT, type SheetThemeMode } from "../theme/sheetTheme";
import { createEditState, reduceEditKey, setSelection, syncCell, type EditState } from "./editKeys";
import { formatShortcut } from "./formats";
import { HeaderMenu } from "./HeaderMenus";
import { autofitWidths, clampSize, resizeOp } from "./headerOps";
import { useFillHandle } from "./fillWiring";
import { refRegions } from "./refBorders";
import type { SheetCellSource } from "./SheetCellSource";
import type { CellOp, CellRange } from "./types";
import type { SheetOps } from "./useSheetOps";

const HEADER_HEIGHT = 24;

export interface SheetTabGridProps {
  /** Workspace and workbook: the clipboard's Egret origin (F5). */
  ws: string;
  workbookId: string;
  source: SheetCellSource;
  ops: SheetOps;
  tab: string;
  mode: SheetThemeMode;
  canWrite: boolean;
  functions: readonly FunctionDoc[];
  check?: FormulaCheckFn;
  /** Tests and screenshots: start with this cell already being edited. */
  initialEdit?: { row: number; col: number; value: string; mode: "enter" | "edit" };
}

interface Editing {
  row: number;
  col: number;
  value: string;
  mode: "enter" | "edit";
}

type MenuState = { axis: "row" | "col"; from: number; to: number; x: number; y: number } | null;

function rangeOf(selection: GridSelection, fallback: { row: number; col: number }): CellRange {
  const cur = selection.current;
  if (cur === undefined) return { r0: fallback.row, c0: fallback.col, r1: fallback.row, c1: fallback.col };
  const { x, y, width, height } = cur.range;
  return { r0: y, c0: x, r1: y + height - 1, c1: x + width - 1 };
}

/** The canvas grid of a sheet tab: typed cells, the S2 edit keys, the formula editor with coloured reference borders, header menus. */
export function SheetTabGrid({ ws, workbookId, source, ops, tab, mode, canWrite, functions, check, initialEdit }: SheetTabGridProps) {
  const gridRef = useRef<DataEditorRef | null>(null);
  const frameRef = useRef<HTMLDivElement | null>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [, tick] = useState(0);
  const [selection, setSel] = useState<GridSelection>({ columns: CompactSelection.empty(), rows: CompactSelection.empty(), current: undefined });
  const [editing, setEditing] = useState<Editing | null>(initialEdit ?? null);
  const [refs, setRefs] = useState<EditorRef[]>([]);
  const [menu, setMenu] = useState<MenuState>(null);
  const [anchorBounds, setAnchorBounds] = useState<Rectangle | null>(null);
  const edit = useRef<EditState>(createEditState({ rows: source.rowCount(), cols: source.colCount() }));
  const [resizing, setResizing] = useState<Record<string, number>>({});
  const dragging = useRef(false);
  const theme = useMemo(() => sheetTheme(mode, readSheetTokens()), [mode]);

  useEffect(() => source.subscribe(() => tick(n => n + 1)), [source]);
  useEffect(() => {
    const frame = frameRef.current;
    if (frame === null) return;
    const observer = new ResizeObserver(([entry]) => entry && setSize({ width: entry.contentRect.width, height: entry.contentRect.height }));
    observer.observe(frame);
    return () => observer.disconnect();
  }, []);

  const active = selection.current?.cell ?? (initialEdit !== undefined ? ([initialEdit.col, initialEdit.row] as const) : ([0, 0] as const));
  const activeRow = active[1];
  const activeCol = active[0];
  const activeCell = useMemo(() => ({ row: activeRow, col: activeCol }), [activeRow, activeCol]);

  // Where the editor sits: the active cell's box, read from the grid once the edit opens.
  useEffect(() => {
    if (editing === null) return;
    let id = 0;
    let tries = 0;
    const place = () => {
      const bounds = gridRef.current?.getBounds(editing.col, editing.row);
      const frame = frameRef.current?.getBoundingClientRect();
      if (bounds !== undefined && frame !== undefined && Number.isFinite(bounds.x) && Number.isFinite(bounds.y) && bounds.width > 0) {
        setAnchorBounds({ x: bounds.x - frame.left, y: bounds.y - frame.top, width: bounds.width, height: bounds.height });
      } else if (tries++ < 30) {
        id = requestAnimationFrame(place);
      }
    };
    id = requestAnimationFrame(place);
    return () => cancelAnimationFrame(id);
  }, [editing, size]);

  const columns = useMemo<GridColumn[]>(
    () => source.columns.map((c, i) => ({ id: c.id, title: columnLetter(i), width: resizing[String(i)] ?? c.width, hasMenu: true })),
    // `tick` re-renders after a merge; the source object is the same, so the columns are read again each render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [source, resizing, source.columns],
  );

  const getCellContent = useCallback(
    ([col, row]: Item): GridCell => {
      const text = source.display(row, col);
      const style = source.style(row, col);
      const cell = source.peek(row, col);
      const numeric = cell?.t === "n" || cell?.t === "d" || cell?.t === "ts";
      const error = cell?.t === "e";
      return {
        kind: GridCellKind.Text,
        data: source.input(row, col),
        displayData: text,
        allowOverlay: false,
        readonly: true,
        contentAlign: style.h ?? (numeric ? "right" : error ? "center" : "left"),
        themeOverride: { ...(style.b ? { baseFontStyle: `bold ${theme.baseFontStyle}` } : {}), ...(error ? { textDark: "#d93025" } : {}) },
      };
    },
    [source, theme.baseFontStyle],
  );

  const send = useCallback((list: CellOp[]) => void ops.submit(list), [ops]);

  // F5: clipboard and fill handle read the selection when they fire.
  const rangeNow = useRef<CellRange>(rangeOf(selection, activeCell));
  useEffect(() => {
    rangeNow.current = rangeOf(selection, activeCell);
  }, [selection, activeCell]);
  const selectRange = useCallback((r: CellRange) => {
    setSel({ columns: CompactSelection.empty(), rows: CompactSelection.empty(), current: { cell: [r.c0, r.r0], range: { x: r.c0, y: r.r0, width: r.c1 - r.c0 + 1, height: r.r1 - r.r0 + 1 }, rangeStack: [] } });
  }, []);
  const clip = useSheetClipboard({ ws, workbookId, tab, canWrite, source, frameRef, editing: editing !== null, range: () => rangeNow.current, send, onPasted: selectRange });
  const fill = useFillHandle({ canWrite, source, frameRef, range: () => rangeNow.current, send, onFilled: selectRange });

  const applyIntent = useCallback(
    (state: EditState) => {
      const { intent } = state;
      if (intent === null) return;
      if (intent.kind !== "clear") clip.edited();
      if (intent.kind === "set") send([{ op: "set", r: intent.row, c: intent.col, input: intent.value }]);
      else if (intent.kind === "set_all") send([{ op: "set_all", range: intent.range, input: intent.value }]);
      else send([{ op: "clear", range: intent.range, what: "contents" }]);
    },
    [clip, send],
  );

  const moveTo = useCallback((row: number, col: number) => {
    gridRef.current?.scrollTo(col, row);
    setSel({ columns: CompactSelection.empty(), rows: CompactSelection.empty(), current: { cell: [col, row], range: { x: col, y: row, width: 1, height: 1 }, rangeStack: [] } });
  }, []);

  const commit = useCallback(
    (value: string, move: CommitMove) => {
      if (editing === null) return;
      const state: EditState = { ...edit.current, mode: editing.mode, row: editing.row, col: editing.col, original: editing.value, buffer: value, caret: value.length };
      const key = move.dCol !== 0 ? "Tab" : "Enter";
      const next = reduceEditKey(state, { key, shiftKey: move.dRow < 0 || move.dCol < 0 });
      edit.current = next;
      applyIntent(next);
      setEditing(null);
      setRefs([]);
      moveTo(next.row, next.col);
      gridRef.current?.focus();
    },
    [applyIntent, editing, moveTo],
  );

  const startEditing = useCallback((row: number, col: number, value: string, kind: "enter" | "edit") => {
    if (!canWrite) return;
    setEditing({ row, col, value, mode: kind });
  }, [canWrite]);

  const onKeyDown = useCallback(
    (event: { key: string; code?: string; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; altKey: boolean; cancel: () => void; preventDefault: () => void }) => {
      if (editing !== null) return;
      if (clip.onKey(event) || fill.onKey(event)) {
        event.cancel();
        return;
      }
      const range = rangeOf(selection, activeCell);
      const mod = event.ctrlKey || event.metaKey;
      if (mod && !event.shiftKey && event.key.toLowerCase() === "z") {
        event.cancel();
        void ops.undo();
        return;
      }
      if (mod && (event.key.toLowerCase() === "y" || (event.shiftKey && event.key.toLowerCase() === "z"))) {
        event.cancel();
        void ops.redo();
        return;
      }
      if (canWrite) {
        const op = formatShortcut(event, range, source.style(activeCell.row, activeCell.col));
        if (op !== null) {
          event.cancel();
          send([op]);
          return;
        }
      }
      if (!canWrite || mod || event.altKey) return;
      const base = setSelection(syncCell(edit.current, activeCell.row, activeCell.col, source.input(activeCell.row, activeCell.col)), range);
      const printable = event.key.length === 1;
      if (printable || event.key === "Backspace" || event.key === "F2") {
        event.cancel();
        const next = reduceEditKey(base, { key: event.key });
        edit.current = next;
        startEditing(activeCell.row, activeCell.col, next.mode === "enter" ? event.key : next.buffer, next.mode === "enter" ? "enter" : "edit");
      } else if (event.key === "Delete") {
        event.cancel();
        applyIntent(reduceEditKey(base, { key: "Delete" }));
      } else if (event.key === "Enter") {
        event.cancel();
        startEditing(activeCell.row, activeCell.col, source.input(activeCell.row, activeCell.col), "edit");
      }
    },
    [activeCell, applyIntent, canWrite, clip, editing, fill, ops, selection, send, source, startEditing],
  );

  const marqueeBox = clip.region(theme.accentLight ?? theme.accentColor);
  const regions = useMemo(() => {
    const list = editing === null ? [] : refRegions(refs, { tab, dark: mode === "dark", rows: source.rowCount(), cols: source.colCount() });
    const all = marqueeBox === undefined ? list : [...list, marqueeBox];
    return all.length === 0 ? undefined : all;
  }, [editing, refs, tab, mode, source, marqueeBox]);

  const openMenu = (axis: "row" | "col", index: number, x: number, y: number) => {
    const cur = selection.current;
    const inSel = axis === "col" ? cur !== undefined && index >= cur.range.x && index < cur.range.x + cur.range.width : cur !== undefined && index >= cur.range.y && index < cur.range.y + cur.range.height;
    const from = inSel && cur !== undefined ? (axis === "col" ? cur.range.x : cur.range.y) : index;
    const to = inSel && cur !== undefined ? (axis === "col" ? cur.range.x + cur.range.width - 1 : cur.range.y + cur.range.height - 1) : index;
    setMenu({ axis, from, to, x, y });
  };

  return (
    <div ref={frameRef} data-name="sheet-tab-grid" className="relative h-full min-h-[240px] w-full overflow-hidden bg-background" style={{ letterSpacing: 0 }}>
      {size.width > 0 && size.height > 0 && (
        <DataEditor
          ref={gridRef}
          width={size.width}
          height={size.height}
          columns={columns}
          rows={source.rowCount()}
          getCellContent={getCellContent}
          theme={theme}
          rowHeight={r => source.rowHeight(r) ?? SHEET_ROW_HEIGHT}
          headerHeight={HEADER_HEIGHT}
          rowMarkers={{ kind: "number", width: 46, headerDisabled: false }}
          freezeColumns={source.frozen.columns}
          smoothScrollX
          smoothScrollY
          getCellsForSelection
          spanRangeBehavior="allowPartial"
          gridSelection={selection}
          onGridSelectionChange={setSel}
          highlightRegions={regions}
          keybindings={{ copy: false, cut: false, paste: false }}
          fillHandle={canWrite}
          onFillPattern={fill.onFillPattern}
          onMouseMove={fill.onMouseMove}
          onKeyDown={onKeyDown}
          onCellActivated={([c, r]) => {
            if (!fill.isOverHandle()) startEditing(r, c, source.input(r, c), "edit");
          }}
          onVisibleRegionChanged={range => void source.ensure(range.y, range.height + 60).catch(() => {})}
          onColumnResizeStart={() => {
            dragging.current = true;
          }}
          onColumnResize={(_c, width, index) => setResizing(r => ({ ...r, [String(index)]: clampSize("col", width) }))}
          onColumnResizeEnd={(_c, width, index) => {
            const fit = !dragging.current;
            dragging.current = false;
            setResizing({});
            const px = fit ? autofitWidths(source, [index], measureSheetText)[String(index)]! : clampSize("col", width);
            send([resizeOp("col", { [String(index)]: px })]);
          }}
          onHeaderMenuClick={(col, bounds) => openMenu("col", col, bounds.x, bounds.y + bounds.height)}
          onHeaderContextMenu={(col, event) => {
            event.preventDefault();
            openMenu("col", col, event.bounds.x, event.bounds.y + event.bounds.height);
          }}
          onCellContextMenu={([col, row], event) => {
            event.preventDefault();
            openMenu(col < 0 ? "row" : "row", row, event.bounds.x, event.bounds.y + event.bounds.height);
          }}
        />
      )}
      {editing !== null && anchorBounds !== null && (
        <div data-name="cell-editor" className="absolute z-20" style={{ left: anchorBounds.x, top: anchorBounds.y, minWidth: Math.max(anchorBounds.width, 160) }}>
          <FormulaEditor
            initialValue={editing.value}
            startMode={editing.mode}
            tab={tab}
            at={{ r: editing.row, c: editing.col }}
            grid={{ rows: source.rowCount(), cols: source.colCount(), row: editing.row, col: editing.col }}
            functions={functions}
            check={check}
            onCommit={commit}
            onCancel={() => {
              setEditing(null);
              setRefs([]);
              gridRef.current?.focus();
            }}
            onRefsChange={setRefs}
          />
        </div>
      )}
      {clip.notice !== null && (
        <div
          data-name="sheet-clipboard-notice"
          role={clip.notice.tone === "alert" ? "alert" : "status"}
          className="absolute bottom-2 left-1/2 z-30 flex max-w-[640px] -translate-x-1/2 items-start gap-3 rounded-md border bg-popover px-3 py-2 text-sm text-popover-foreground shadow-md"
        >
          <span>{clip.notice.text}</span>
          <button type="button" className="shrink-0 text-xs text-muted-foreground hover:text-foreground" onClick={() => {
              clip.dismissNotice();
              gridRef.current?.focus();
            }}>
            Dismiss
          </button>
        </div>
      )}
      {ops.problem?.code === "paste_blocked" && (
        <div data-name="sheet-paste-blocked" role="alert" className="absolute bottom-2 left-1/2 z-30 flex max-w-[640px] -translate-x-1/2 items-start gap-3 rounded-md border border-destructive/40 bg-popover px-3 py-2 text-sm text-destructive shadow-md">
          <span>{ops.problem.message}</span>
          <button type="button" className="shrink-0 text-xs text-muted-foreground hover:text-foreground" onClick={() => {
              ops.dismissProblem();
              gridRef.current?.focus();
            }}>
            Dismiss
          </button>
        </div>
      )}
      {menu !== null && (
        <HeaderMenu
          axis={menu.axis}
          from={menu.from}
          to={menu.to}
          anchor={{ x: menu.x, y: menu.y }}
          frozen={source.frozen}
          canWrite={canWrite}
          onOps={send}
          onClose={() => setMenu(null)}
        />
      )}
    </div>
  );
}
