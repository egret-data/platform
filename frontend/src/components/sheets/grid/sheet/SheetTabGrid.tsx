import { CompactSelection, DataEditor, GridCellKind, type DataEditorRef, type GridCell, type GridSelection, type Item, type Rectangle } from "@glide-grid";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { expandSelection, mergeDropsValue, ownerOf, step, type MergeIndex } from "./merges";
import { useSheetClipboard } from "../clipboard/useSheetClipboard";
import { FormulaEditor, type CommitMove, type FormulaEditorHandle } from "../../formula/FormulaEditor";
import { canPoint } from "../../formula/pointMode";
import type { EditorRef } from "../../formula/refColors";
import type { FormulaCheckFn, FunctionDoc } from "../../formula/types";
import { readSheetTokens } from "../theme/cssTokens";
import { ZOOM_LEVELS } from "../../shell/zoom";
import { columnLetter, measureSheetText, sheetTheme, SHEET_ROW_HEIGHT, zoomedSize, zoomTheme, type SheetThemeMode } from "../theme/sheetTheme";
import { useFontRevision } from "../theme/textCanvas";
import { MAX_DRAG_WIDTH, MIN_DRAG_WIDTH, useColumnDrag } from "../columnDrag";
import { createEditState, reduceEditKey, setSelection, syncCell, type EditState } from "./editKeys";
import { withFormats, type FormatLayers } from "../../format/condPaint";
import { canvasMeasure, cellTheme, contextTarget, drawUnderline, gridOf, measureToFit, paintCommentMark, paintOverlay, textPlan, type Painted } from "./cellPaint";
import { HeaderMenu } from "./HeaderMenus";
import type { LeaseGate } from "../../collab/gate";
import { NO_MARKS, type CommentMarks } from "../../collab/comments/commentMarkers";
import type { SheetGridApi } from "../../shell/gridApi";
import { dataEdge } from "./dataEdge";
import { browserKey, isMacPlatform, match, type GridKeyLike } from "../../shell/keymap";
import { overlayOpen } from "../../shell/overlay";
import { footprintOf, type TableObject as TableObjectDoc } from "../../doc/objects";
import { clampHostRange, stopBefore } from "../../objects/tableNav";
import { contains, intersects } from "../../objects/pivot/pivotPlaces";
import { TABLE_READ_ONLY, useTableBridge, type TableBridge } from "../../objects/useTableBridge";
import { WorkbookFormulaBar } from "../../shell/WorkbookFormulaBar";
import { formatAddress, type Jump, type NamedTable } from "../../shell/nameBoxParse";
import { autofitWidths, clampSize, resizeOp } from "./headerOps";
import { useFillHandle } from "./fillWiring";
import { refRegions } from "./refBorders";
import { isMovedOn, readErrorText } from "./readRetry";
import { SheetOpsBanner } from "./SheetOpsBanner";
import type { SelectionStats, SheetCellSource } from "./SheetCellSource";
import type { CellOp, CellRange } from "./types";
import type { HostGeometry } from "../../objects/HostObjects";
import type { SheetOps } from "./useSheetOps";
import { underTable } from "../../objects/tableGuard";
import { editsPivot, PIVOT_READ_ONLY } from "../../objects/pivot/pivotGuard";
import { OPENING_ROWS } from "../../objects/pivot/usePivotHost";
import { PivotStatus } from "../../objects/pivot/PivotBadge";
import type { PivotCells } from "../../objects/pivot/usePivotCells";
import { mountPresencePaint, type PresenceGeometry, type PresencePaintHandle } from "../../coedit/presencePaint";
import { presenceColorVar, type PresenceStore } from "../../coedit/presenceStore";
import { useHostScroller } from "../../objects/useHostScroll";

/** Other people's cursors and object outlines on this sheet (edited together only). */
export interface SheetPresence {
  store: PresenceStore;
  /** This browser tab's client id (its own presence is never drawn). */
  ownClient: string;
  /** The tab key presence events carry (the workbook's active key, not the tab's display name). */
  tabKey: string;
  /** The cells a table or pivot an `object` event names covers. */
  objectRange: (id: string) => CellRange | null;
}

const HEADER_HEIGHT = 24;
const MARKER_WIDTH = 46;
/** How much of a group label's cell its open/close mark takes: a press there toggles the group. */
const TOGGLE_WIDTH = 20;

export interface JumpRequest {
  seq: number;
  r0: number;
  c0: number;
  r1: number;
  c1: number;
  /** The jump brings this object into view, and the object is what gets selected; without it the cells are. */
  object?: string;
  /** Bring all of this into view, not only its first cell. */
  reveal?: CellRange;
  /** Scroll no further than that takes: what the person looks at stays in view as far as it can. */
  near?: boolean;
}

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
  /** The selected range, each time it changes (Insert > Chart reads it); null when the grid unmounts. */
  onRange?: (range: CellRange | null) => void;
  /** Count, sum and average of the selection for the status bar; null when the tab closes. */
  onStats?: (stats: SelectionStats | null) => void;
  /** The format, clear and clipboard calls for the menu bar and toolbar; null when the tab closes. */
  onApi?: (api: SheetGridApi | null) => void;
  /** The edit lease (spec §4): the first edit asks it for control; while someone else has it a commit keeps the text in the editor. */
  gate?: LeaseGate;
  /** True while a cell editor is open (a draft that is not committed yet); false when it closes or the grid unmounts. */
  onEditing?: (editing: boolean) => void;
  /** False hides the grid lines (View > Gridlines). */
  gridlines?: boolean;
  /** Every tab's name, for the name box's list and `Sheet2!C3`. */
  tabNames?: string[];
  /** The name box asked for another tab (a tab name or `Other!C3`): the workbook switches there. */
  /** The workbook's connected tables, for the name box. */
  namedTables?: readonly NamedTable[];
  namedCharts?: readonly NamedTable[];
  onJumpTab?: (jump: Jump) => void;
  /** A jump that arrived with this tab (the name box on another tab asked for `Here!C3`); `seq` makes each one new. */
  jumpRequest?: JumpRequest | null;
  /** Tests and screenshots: start with this cell selected (jsdom cannot click the canvas). */
  initialCell?: { row: number; col: number };
  /** The viewer's zoom (1 is 100 %): every size the grid is handed is scaled; sizes saved by a resize are at 100 %. */
  zoom?: number;
  /** Where this tab's open comments sit (S5 F4): a marker in the cell corner or the row header. */
  commentMarks?: CommentMarks;
  /** "Add comment" in the cell and row menus; absent when this person cannot comment (or the server has no comments). */
  onAddComment?: (place: { kind: "cell"; r: number; c: number } | { kind: "row"; r: number }) => void;
  /** Changes when the tab was opened again under this grid: the rows on screen are asked for again. */
  opened?: unknown;
  /** The object selected over the cells; the toolbar, the menus and the keys leave the cells alone while there is one. */
  object?: SheetGridApi["object"];
  /** Undo and Redo over all the undo stacks of the screen, not this sheet's alone. */
  onUndo?: () => void;
  onRedo?: () => void;
  /** The cells take the focus: they are what is selected now. */
  onCells?: () => void;
  /**
   * Enter or a double click on a cell of a pivot: false when nothing opens there, else what to say (the promise: once it is known, null
   * for nothing). Asked of a reader too.
   */
  onPivotOpen?: (row: number, col: number) => string | Promise<string | null> | false;
  /** The groups of a pivot open and close here; not where pivots are only read. */
  canToggle?: boolean;
  /** What lies over the cells and scrolls with them (`HostObjects`): tables, pivots and charts. */
  objectLayer?: (host: HostGeometry, bridge: TableBridge) => ReactNode;
  /** The tables over the cells (not one that fills the sheet): the keys go into them, and a selection stops at them. */
  tables?: readonly TableObjectDoc[];
  /** What is painted over the cells' own formats, and who hears which cells are on screen (G7b). */
  formats?: { layers: FormatLayers | null; onArea: (area: CellRange) => void };
  /** The call that calculates the sheet's pivots, for the note that some cells still wait for it. */
  pivots?: Pick<PivotCells, "phase" | "calculating" | "problem" | "run">;
  /** Other people's selections on this sheet, edited together only; absent with co-editing off (nothing is drawn). */
  presence?: SheetPresence;
  /** Edited together: the sheet's own banner (loaded on demand) takes the place of the one-editor one. */
  banner?: ReactNode;
}

interface Editing {
  row: number;
  col: number;
  value: string;
  mode: "enter" | "edit";
}

type MenuState = { axis: "row" | "col"; from: number; to: number; x: number; y: number; comment?: { kind: "cell"; r: number; c: number } | { kind: "row"; r: number } } | null;

const NO_TABLES: readonly TableObjectDoc[] = [];

/** The header menu for column or row `index`, spanning the selection when the index sits inside it. */
function headerMenuAt(selection: GridSelection, axis: "row" | "col", index: number, x: number, y: number): NonNullable<MenuState> {
  const cur = selection.current;
  const inSel = axis === "col" ? cur !== undefined && index >= cur.range.x && index < cur.range.x + cur.range.width : cur !== undefined && index >= cur.range.y && index < cur.range.y + cur.range.height;
  const from = inSel && cur !== undefined ? (axis === "col" ? cur.range.x : cur.range.y) : index;
  const to = inSel && cur !== undefined ? (axis === "col" ? cur.range.x + cur.range.width - 1 : cur.range.y + cur.range.height - 1) : index;
  return { axis, from, to, x, y };
}

const ARROWS: Record<string, readonly [number, number]> = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] };

function normaliseSelection(index: MergeIndex, sel: GridSelection): GridSelection {
  const cur = sel.current;
  if (cur === undefined || index.list.length === 0) return sel;
  const { x, y, width, height } = cur.range;
  const grown = expandSelection(index, { r0: y, c0: x, r1: y + height - 1, c1: x + width - 1 });
  const owner = ownerOf(index, cur.cell[1], cur.cell[0]);
  const same = grown.c0 === x && grown.r0 === y && grown.c1 === x + width - 1 && grown.r1 === y + height - 1 && owner.col === cur.cell[0] && owner.row === cur.cell[1];
  if (same) return sel;
  return { ...sel, current: { ...cur, cell: [owner.col, owner.row], range: { x: grown.c0, y: grown.r0, width: grown.c1 - grown.c0 + 1, height: grown.r1 - grown.r0 + 1 } } };
}

function rangeOf(selection: GridSelection, fallback: { row: number; col: number }): CellRange {
  const cur = selection.current;
  if (cur === undefined) return { r0: fallback.row, c0: fallback.col, r1: fallback.row, c1: fallback.col };
  const { x, y, width, height } = cur.range;
  return { r0: y, c0: x, r1: y + height - 1, c1: x + width - 1 };
}

/** A selection that is dragged or stretched stops at a table's edge; whole rows, whole columns and the whole sheet may cross one. */
function stopAtTables(next: GridSelection, before: GridSelection, footprints: readonly CellRange[], source: SheetCellSource): GridSelection {
  const cur = next.current;
  if (cur === undefined || footprints.length === 0) return next;
  const { x, y, width, height } = cur.range;
  if ((width === 1 && height === 1) || width >= source.colCount() || height >= source.rowCount()) return next;
  const cell = { r: cur.cell[1], c: cur.cell[0] };
  const cut = clampHostRange(cell, { r0: y, c0: x, r1: y + height - 1, c1: x + width - 1 }, footprints);
  // A merged area at the cut is taken whole; when that would reach under a table, the selection stays as it was.
  const whole = expandSelection(source.mergeLookup(), cut);
  if (footprints.some(f => intersects(whole, f) && !contains(f, cell.r, cell.c))) return before;
  return { ...next, current: { ...cur, range: { x: cut.c0, y: cut.r0, width: cut.c1 - cut.c0 + 1, height: cut.r1 - cut.r0 + 1 } } };
}

/** The canvas grid of a sheet tab: typed cells, the S2 edit keys, the formula editor with coloured reference borders, header menus. */
export function SheetTabGrid({ ws, workbookId, source, ops, tab, mode, canWrite, functions, check, initialEdit, initialCell, onRange, onStats, onApi, gate, onEditing, gridlines = true, tabNames = [], namedTables, namedCharts, onJumpTab, jumpRequest = null, zoom = 1, commentMarks = NO_MARKS, onAddComment, opened, objectLayer, tables = NO_TABLES, object = null, onCells, pivots, onUndo, onRedo, onPivotOpen, canToggle = true, formats, presence, banner }: SheetTabGridProps) {
  // The screen knows every undo stack; without it (a grid on its own) this sheet's is all there is.
  const undo = onUndo ?? (() => void ops.undo());
  const redo = onRedo ?? (() => void ops.redo());
  const gridRef = useRef<DataEditorRef | null>(null);
  const frameRef = useRef<HTMLDivElement | null>(null);
  // Presence observes the grid's scroller only while edited together; with co-editing off the frame ref stays empty.
  const presenceOffFrame = useRef<HTMLElement | null>(null);
  const presenceScroller = useHostScroller(presence !== undefined ? frameRef : presenceOffFrame);
  const presenceLayerRef = useRef<HTMLDivElement | null>(null);
  const presencePaintRef = useRef<PresencePaintHandle | null>(null);
  const presenceGeometryRef = useRef<PresenceGeometry | null>(null);
  const presenceRef = useRef<SheetPresence | undefined>(presence);
  presenceRef.current = presence;
  const resolvePresenceObjectRange = useCallback((id: string) => presenceRef.current?.objectRange(id) ?? null, []);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [drawn, tick] = useState(0);
  // A selection holds a merged area whole, and its active cell is the merge's top-left.
  const [selection, setSelRaw] = useState<GridSelection>(() =>
    normaliseSelection(source.mergeLookup(), {
      columns: CompactSelection.empty(),
      rows: CompactSelection.empty(),
      current: initialCell === undefined ? undefined : { cell: [initialCell.col, initialCell.row], range: { x: initialCell.col, y: initialCell.row, width: 1, height: 1 }, rangeStack: [] },
    }),
  );
  const setSel = useCallback((next: GridSelection) => setSelRaw(normaliseSelection(source.mergeLookup(), next)), [source]);
  const [editing, setEditing] = useState<Editing | null>(initialEdit ?? null);
  /** Edited together: a cell of mine another person changed, outlined in their colour for a moment. */
  const [flashBox, setFlashBox] = useState<{ x: number; y: number; width: number; height: number; color: number; who: string } | null>(null);
  const flash = ops.flash ?? null;
  useEffect(() => {
    if (flash === null || flash.tab !== tab) return;
    const bounds = gridRef.current?.getBounds(flash.c, flash.r);
    const frame = frameRef.current?.getBoundingClientRect();
    if (bounds === undefined || frame === undefined) return;
    setFlashBox({ x: bounds.x - frame.left, y: bounds.y - frame.top, width: bounds.width, height: bounds.height, color: flash.color, who: flash.who });
    const timer = setTimeout(() => setFlashBox(null), 1200);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [flash?.tab, flash?.r, flash?.c, flash?.color, flash?.who, tab]);
  const [refs, setRefs] = useState<EditorRef[]>([]);
  const draftOpen = editing !== null;
  useEffect(() => {
    onEditing?.(draftOpen);
    return () => onEditing?.(false);
  }, [draftOpen, onEditing]);
  const [menu, setMenu] = useState<MenuState>(null);
  const [anchorBounds, setAnchorBounds] = useState<Rectangle | null>(null);
  const edit = useRef<EditState>(createEditState({ rows: source.rowCount(), cols: source.colCount() }));
  const [resizing, setResizing] = useState<Record<string, number>>({});
  const columnDrag = useColumnDrag();
  const [loadError, setLoadError] = useState<unknown>(null);
  const [topRow, setTopRow] = useState(0);
  const lastRegion = useRef<{ y: number; height: number } | null>(null);
  const fontRevision = useFontRevision();
  const theme = useMemo(() => {
    const base = zoomTheme(sheetTheme(mode, readSheetTokens()), zoom);
    return gridlines ? base : { ...base, borderColor: "transparent", horizontalBorderColor: "transparent" };
    // A new theme object repaints the grid: a font that arrived is not something the theme can show.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mode, gridlines, zoom, fontRevision]);
  const headerHeight = Math.round(HEADER_HEIGHT * zoom);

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
      } else {
        // The grid could not place the cell (hidden or off-screen): still show the editor, so typed keys are not lost.
        setAnchorBounds({ x: 0, y: headerHeight, width: 160 * zoom, height: SHEET_ROW_HEIGHT * zoom });
      }
    };
    id = requestAnimationFrame(place);
    return () => cancelAnimationFrame(id);
  }, [editing, size, headerHeight, zoom]);

  // The grid hands focus back to its canvas a moment after a click (and after a commit). If that lands after a key has opened the
  // editor, typing would go to the canvas. While the editor is open, a focus move into the grid that no pointer press caused goes
  // back to the editor: one `focusin` listener, so it holds however late the grid's own call comes. A press on the grid is the
  // user leaving the editor, and is left alone.
  const editorOpen = editing !== null;
  /** True once the person left the open editor (a press on the grid, or a key that ends it). */
  const leftEditor = useRef(false);
  useEffect(() => {
    if (!editorOpen) return;
    const frame = frameRef.current;
    if (frame === null) return;
    const editorBox = () => frame.querySelector<HTMLTextAreaElement>("[data-name='cell-editor'] textarea");
    const pressed = leftEditor;
    pressed.current = false;
    const onPress = () => {
      pressed.current = true;
    };
    const reclaim = (target: EventTarget | null) => {
      const box = editorBox();
      if (box === null || pressed.current || !(target instanceof Node) || box.parentElement?.parentElement?.contains(target)) return;
      if (target === document.body || frame.contains(target)) box.focus();
    };
    const onFocusIn = (event: FocusEvent) => reclaim(event.target);
    frame.addEventListener("pointerdown", onPress, true);
    // Enter, Tab and Escape in the editor end it: the grid taking focus then is the commit or cancel, not a late call.
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Enter" || event.key === "Tab" || event.key === "Escape") pressed.current = true;
    };
    frame.addEventListener("keydown", onKey, true);
    frame.addEventListener("focusin", onFocusIn);
    // Focus may already have gone to the grid between the key and this effect: look once, after the grid has committed.
    const frameId = requestAnimationFrame(() => reclaim(document.activeElement));
    return () => {
      cancelAnimationFrame(frameId);
      frame.removeEventListener("pointerdown", onPress, true);
      frame.removeEventListener("keydown", onKey, true);
      frame.removeEventListener("focusin", onFocusIn);
    };
  }, [editorOpen]);

  const columns = useMemo(
    // `resizing` holds sizes at 100 %, like the source.
    () => source.columns.map((c, i) => ({ id: c.id, title: columnLetter(i), width: zoomedSize(resizing[String(i)] ?? c.width, zoom), hasMenu: true })),
    // `tick` re-renders after a merge; the source object is the same, so the columns are read again each render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [source, resizing, source.columns, zoom],
  );

  const ensureRegion = useCallback(
    (y: number, height: number) => {
      lastRegion.current = { y, height };
      setTopRow(y);
      source
        .ensure(y, height + 60)
        .then(() => setLoadError(null))
        .catch((error: unknown) => {
          if (error instanceof DOMException && error.name === "AbortError") return;
          setLoadError(error);
        });
    },
    [source],
  );

  const openedOnce = useRef(opened);
  useEffect(() => {
    if (openedOnce.current === opened) return;
    openedOnce.current = opened;
    const region = lastRegion.current;
    if (region !== null) ensureRegion(region.y, region.height);
  }, [opened, ensureRegion]);

  const layers = formats?.layers ?? null;
  const paintGrid = useMemo(() => {
    const grid = gridOf(source, zoom);
    // A group label of a pivot starts with its open/close mark, in every way its text is drawn.
    grid.display = (r, c) => {
      const toggle = source.toggleAt(r, c);
      return toggle === undefined ? source.display(r, c) : `${toggle.collapsed ? "▸" : "▾"} ${source.display(r, c)}`;
    };
    return layers === null ? grid : withFormats(grid, layers, theme.textDark);
  }, [source, zoom, layers, theme.textDark]);
  const measure = useMemo(() => canvasMeasure({ baseFontPx: 13, zoom, fontFamily: theme.fontFamily, fallback: measureSheetText }), [theme.fontFamily, zoom]);
  const toFit = useMemo(() => measureToFit(ZOOM_LEVELS.map(percent => percent / 100), { baseFontPx: 13, fontFamily: theme.fontFamily, fallback: measureSheetText }), [theme.fontFamily]);

  const getCellContent = useCallback(
    ([col, row]: Item): GridCell => {
      // Text the grid cannot draw inside the cell (wrapped, aligned vertically, running into empty neighbours, or in a merged area) is
      // painted after the grid lines (`drawCell.afterGrid`), so the cell itself stays empty.
      const planned = source.mergeAt(row, col) !== undefined || textPlan(paintGrid, row, col, measure) !== null;
      const text = planned ? "" : paintGrid.display(row, col);
      const style = paintGrid.style(row, col);
      const cell = source.peek(row, col);
      const numeric = cell?.t === "n" || cell?.t === "d" || cell?.t === "ts";
      const error = cell?.t === "e";
      return {
        kind: GridCellKind.Text,
        // What a screen reader reads of the cell: what it shows. The formula is in the formula bar.
        data: paintGrid.display(row, col),
        displayData: text,
        allowOverlay: false,
        readonly: true,
        contentAlign: style.h ?? (source.toggleAt(row, col) !== undefined ? "left" : numeric ? "right" : error ? "center" : "left"),
        themeOverride: cellTheme(style, theme, error, zoom),
      };
    },
    // `drawn`: the cells that screen readers read are written anew only for a new function.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [source, theme, paintGrid, measure, zoom, drawn],
  );

  // What the cells of one pass drew; `afterGrid` paints their borders, merges and planned text once the lines are down.
  const painted = useRef<Painted[]>([]);
  const drawCell = useMemo(() => {
    const draw: NonNullable<ComponentProps<typeof DataEditor>["drawCell"]> = (args, drawContent) => {
      const { col, row, cell, rect, ctx } = args;
      // The row header (column -1) carries only the row's comment marker.
      if (col < 0) {
        drawContent();
        paintCommentMark(ctx, rect, row, col, commentMarks, zoom);
        return;
      }
      if (cell.kind === GridCellKind.Text) painted.current.push({ row, col, rect: { x: rect.x, y: rect.y, width: rect.width, height: rect.height } });
      if (source.mergeAt(row, col) !== undefined) return;
      drawContent();
      paintCommentMark(ctx, rect, row, col, commentMarks, zoom);
      if (!paintGrid.style(row, col).u || cell.kind !== GridCellKind.Text) return;
      const align = cell.contentAlign === "right" || cell.contentAlign === "center" ? cell.contentAlign : "left";
      drawUnderline(ctx, rect, cell.displayData, align, args.theme.textDark, zoom);
    };
    draw.afterGrid = ctx => {
      const cells = painted.current;
      painted.current = [];
      if (cells.length === 0) return;
      const tint = (m: CellRange) => {
        const sel = rangeNow.current;
        return sel.r0 <= m.r1 && sel.r1 >= m.r0 && sel.c0 <= m.c1 && sel.c1 >= m.c0 ? (theme.accentLight ?? undefined) : undefined;
      };
      paintOverlay(ctx, paintGrid, cells, measure, { bg: theme.bgCell, text: theme.textDark, tint, baseFontPx: 13, fontFamily: theme.fontFamily });
      // A merged area is filled by the overlay, so its comment marker (the anchor cell's) goes on top of that fill, in the area's own corner.
      for (const { row, col, rect } of cells) {
        const merge = source.mergeAt(row, col);
        if (merge === undefined || merge.r0 !== row || merge.c0 !== col || !commentMarks.has(row, col)) continue;
        let width = 0;
        for (let c = merge.c0; c <= merge.c1; c++) width += paintGrid.width(c);
        paintCommentMark(ctx, { x: rect.x, y: rect.y, width, height: rect.height }, row, col, commentMarks, zoom);
      }
    };
    return draw;
  }, [source, theme, paintGrid, measure, zoom, commentMarks]);

  let frozenRowsHeight = 0;
  for (let r = 0; r < source.frozen.rows; r++) frozenRowsHeight += zoomedSize(source.size("row", r), zoom);
  const errorCell = source.peek(activeRow, activeCol);
  const errorLine = errorCell?.t === "e" && source.errorMessage(activeRow, activeCol) !== null ? `${errorCell.v} ${source.errorMessage(activeRow, activeCol)}` : null;

  // Something typed, pasted, filled or cleared would change a pivot's cells: it is not sent, and the reason is said each time.
  const [refused, setRefused] = useState<{ n: number; text: string } | null>(null);
  /** Said in the event that is still running: a selection the same event moves (a fill takes in its new cells) does not end it. */
  const justSaid = useRef(false);
  useEffect(() => {
    // The next key or press is a new event, however soon it comes.
    const next = () => {
      justSaid.current = false;
    };
    window.addEventListener("keydown", next, true);
    window.addEventListener("pointerdown", next, true);
    return () => {
      window.removeEventListener("keydown", next, true);
      window.removeEventListener("pointerdown", next, true);
    };
  }, []);
  const say = useCallback((text: string | null) => {
    if (text !== null) {
      justSaid.current = true;
      window.setTimeout(() => (justSaid.current = false));
    }
    setRefused(before => (text === null ? null : { n: (before?.n ?? 0) + 1, text }));
  }, []);
  const refusePivot = useCallback(() => say(PIVOT_READ_ONLY), [say]);
  const send = useCallback(
    (list: CellOp[]): boolean => {
      if (editsPivot(list, source.pivotList(), tab)) {
        refusePivot();
        return false;
      }
      const why = underTable(list, tables, tab);
      if (why !== null) {
        say(why);
        return false;
      }
      say(null);
      void ops.submit(list);
      return true;
    },
    [ops, refusePivot, say, source, tab, tables],
  );
  /** The table that lies over the active cell: one chosen in the name box can be under it. */
  const hiding = tables.find(t => {
    const at = footprintOf(t);
    return at !== null && contains(at, activeRow, activeCol);
  });
  // A draft names its cell by address. When a re-open moved rows or columns under it, that address is another cell: it is listed.
  const layoutEpoch = useCallback(() => ops.layoutEpoch?.() ?? 0, [ops]);
  const draftEpoch = useRef(0);
  const barEpoch = useRef(0);
  const handedEpoch = useRef<number | null>(null);
  /** The unsaved text of the formula bar, for a selection that moves on; null when it holds the cell's own. */
  const barText = useRef<string | null>(null);
  const sendDraft = useCallback((list: CellOp[], begun: number) => (begun === layoutEpoch() ? send(list) : ops.setAside(list)), [layoutEpoch, ops, send]);

  // F5: clipboard and fill handle read the selection when they fire.
  const rangeNow = useRef<CellRange>(rangeOf(selection, activeCell));
  const activeNow = useRef(activeCell);
  useEffect(() => {
    activeNow.current = activeCell;
    rangeNow.current = rangeOf(selection, activeCell);
  }, [selection, activeCell]);
  const range = rangeOf(selection, activeCell);
  const { r0, c0, r1, c1 } = range;
  // One whole merge reads as its top-left cell, like a single cell.
  const onlyMerge = source.mergeAt(r0, c0);
  const shownAddress = onlyMerge !== undefined && onlyMerge.r0 === r0 && onlyMerge.c0 === c0 && onlyMerge.r1 === r1 && onlyMerge.c1 === c1 ? formatAddress(r0, c0) : formatAddress(r0, c0, r1, c1);
  useEffect(() => {
    onRange?.({ r0, c0, r1, c1 });
  }, [onRange, r0, c0, r1, c1]);
  useEffect(() => () => onRange?.(null), [onRange]);
  // The reason is about the cell it was said on.
  useEffect(() => {
    if (!justSaid.current) say(null);
  }, [say, r0, c0, r1, c1]);
  // The status bar's figures follow the selection and the cells as they load or change.
  useEffect(() => {
    if (onStats === undefined) return;
    const send = () => onStats(source.selectionStats({ r0, c0, r1, c1 }));
    send();
    return source.subscribe(send);
  }, [onStats, source, r0, c0, r1, c1]);
  useEffect(() => () => onStats?.(null), [onStats]);
  // A screen reader hears where the cursor went ("B5, 1200"), once the cursor has rested 150 ms. Not role="status": the
  // cell-error note owns that role on this screen.
  const noted = commentMarks.has(activeRow, activeCol) ? ", has a comment" : commentMarks.hasRow(activeRow) ? ", row has a comment" : "";
  const group = source.toggleAt(activeRow, activeCol);
  const spoken = `${shownAddress}, ${source.display(activeRow, activeCol)}${group === undefined ? "" : group.collapsed ? ", group closed" : ", group open"}${noted}`;
  const [announced, setAnnounced] = useState("");
  useEffect(() => {
    const timer = window.setTimeout(() => setAnnounced(spoken), 150);
    return () => window.clearTimeout(timer);
  }, [spoken]);
  // `send` changes whenever the ops object does; the handle reads it through a ref so the shell is not re-rendered for that.
  // The open editor's text, for a hand-over that commits it from outside (the editor owns the buffer; `onChange` reports it).
  const bufferRef = useRef("");
  const commitNow = useRef<() => void>(() => undefined);
  const editingNow = useRef<Editing | null>(null);
  const sendNow = useRef(send);
  useEffect(() => {
    sendNow.current = send;
  });
  // Every write the toolbar, the menus and the keys can start asks this first: a reader, and someone who does not hold the edit
  // lease, write nothing (the same rule as the shell's `writable`, read when the action runs, not when it was rendered).
  const gateNow = useRef(gate);
  useEffect(() => {
    gateNow.current = gate;
  });
  const mayWrite = useCallback(() => canWrite && object === null && gateNow.current?.blocked() !== true, [canWrite, object]);
  // Paint format: armed with the range whose formats it carries; the next selection made on the grid receives them.
  const [painter, setPainter] = useState<{ src: CellRange; sticky: boolean } | null>(null);
  const selectionHasMerge = source.merges().some(m => m.r0 <= r1 && m.r1 >= r0 && m.c0 <= c1 && m.c1 >= c0);
  const selectionIsSingle = (r0 === r1 && c0 === c1) || (onlyMerge !== undefined && onlyMerge.r0 === r0 && onlyMerge.c0 === c0 && onlyMerge.r1 === r1 && onlyMerge.c1 === c1);
  useEffect(() => {
    if (painter === null) return;
    const onUp = (event: MouseEvent) => {
      // Only a press that ends on the grid paints: a click on the name box or a menu must not.
      if (!(event.target instanceof Node) || frameRef.current?.contains(event.target) !== true) return;
      if (!mayWrite()) {
        setPainter(null);
        return;
      }
      const dst = rangeNow.current;
      const same = dst.r0 === painter.src.r0 && dst.c0 === painter.src.c0 && dst.r1 === painter.src.r1 && dst.c1 === painter.src.c1;
      if (same) return;
      sendNow.current([{ op: "copy", src: { tab, range: painter.src }, dst, mode: "formats" }]);
      if (!painter.sticky) setPainter(null);
    };
    window.addEventListener("mouseup", onUp);
    return () => window.removeEventListener("mouseup", onUp);
  }, [painter, tab, mayWrite]);
  /**
   * Brings cells into view: `near`, by as little as it takes; `whole`, with the first of them at the top left unless all are in view, or as much as
   * can be from where they begin.
   * To a place of the scroll bar, not by a distance, and once the grid is done: it scrolls to a newly selected cell by itself, mostly,
   * and counts from where it last drew, which can be frames old. Asked twice by distance it goes twice as far. The last asked is what counts.
   */
  const placeOf = useRef<(range: CellRange) => { top: number; bottom: number; left: number; right: number; pinned: number }>(() => ({ top: 0, bottom: 0, left: 0, right: 0, pinned: 0 }));
  const revealing = useRef(0);
  const bringIn = useCallback((range: CellRange, how: "near" | "whole") => {
    const go = (frames: number) => {
      const scroller = frameRef.current?.querySelector<HTMLElement>(".dvn-scroller") ?? null;
      const at = placeOf.current(range);
      // A sheet that has just opened is not laid out for some frames.
      if (frames > 118 || scroller === null || scroller.scrollHeight < at.top) {
        if (frames > 0) revealing.current = requestAnimationFrame(() => go(frames - 1));
        return;
      }
      const next = (from: number, to: number, now: number, view: number) => (from >= now && (to <= now + view || (to - from > view && from <= now + view / 2)) ? now : how === "whole" || from < now || to - from > view ? from : to - view);
      const top = next(at.top, at.bottom, scroller.scrollTop, scroller.clientHeight - headerHeight);
      const left = next(at.left, at.right, scroller.scrollLeft, scroller.clientWidth - at.pinned);
      if (top !== scroller.scrollTop) scroller.scrollTop = top;
      if (left !== scroller.scrollLeft && at.right > 0) scroller.scrollLeft = left;
    };
    cancelAnimationFrame(revealing.current);
    go(120);
  }, [headerHeight]);
  /** The last jump that was made. Forgotten with the grid: a scroll that was still to come goes with it, so a grid that is back makes it again. */
  const lastJump = useRef<number | null>(null);
  useEffect(
    () => () => {
      cancelAnimationFrame(revealing.current);
      lastJump.current = null;
    },
    [],
  );
  const reveal = useCallback((range: CellRange) => bringIn(range, "whole"), [bringIn]);
  const moveTo = useCallback((row: number, col: number) => {
    bringIn({ r0: row, c0: col, r1: row, c1: col }, "near");
    setSel({ columns: CompactSelection.empty(), rows: CompactSelection.empty(), current: { cell: [col, row], range: { x: col, y: row, width: 1, height: 1 }, rangeStack: [] } });
  }, [bringIn, setSel]);
  const editorRef = useRef<FormulaEditorHandle | null>(null);
  /** The formula bar takes the focus: it goes on with the text of the open cell editor, which closes. */
  const barRef = useRef<FormulaEditorHandle | null>(null);
  const { bridge, footprints, covered, enterAt, enterTable, focusTable } = useTableBridge({
    frameRef,
    tables,
    sheet: () => ({ rows: source.rowCount(), cols: source.colCount() }),
    select: moveTo,
    reveal,
    focusHost: () => gridRef.current?.focus(),
    say,
    drafting: () => (editing !== null ? editorRef.current : barText.current !== null && document.activeElement?.closest("[data-name='sheet-formula-bar']") != null ? barRef.current : null),
  });
  /** A step of the cursor: onto this cell, or into the table that lies over it. True for the table, which then has the focus. */
  const goTo = useCallback(
    (row: number, col: number): boolean => {
      if (enterAt({ r: row, c: col })) return true;
      moveTo(row, col);
      return false;
    },
    [enterAt, moveTo],
  );
  // The menu bar and toolbar act on the selection through this; the style is the active cell's.
  const activeStyle = source.style(activeRow, activeCol);
  const styleKey = JSON.stringify(activeStyle);
  const api = useMemo<SheetGridApi>(
    () => ({
      style: JSON.parse(styleKey) as SheetGridApi["style"],
      canWrite,
      activeCell: () => ({ r: activeNow.current.row, c: activeNow.current.col }),
      object,
      format: patch => {
        if (!mayWrite()) return;
        sendNow.current([{ op: "format", range: rangeNow.current, style: patch }]);
        gridRef.current?.focus();
      },
      clear: what => {
        if (!mayWrite()) return;
        sendNow.current([{ op: "clear", range: rangeNow.current, what }]);
        gridRef.current?.focus();
      },
      exec: kind => {
        if (object !== null) return;
        gridRef.current?.focus();
        document.execCommand(kind);
      },
      focus: () => gridRef.current?.focus(),
      enterTable: (id, cell) => enterTable(id, cell),
      focusTable,
      borders: (preset, side) => {
        if (!mayWrite()) return;
        sendNow.current([{ op: "borders", range: rangeNow.current, preset, ...(side === undefined ? {} : { side }) }]);
        gridRef.current?.focus();
      },
      merge: mode => {
        if (!mayWrite()) return;
        sendNow.current([{ op: "merge", range: rangeNow.current, mode }]);
        gridRef.current?.focus();
      },
      unmerge: () => {
        if (!mayWrite()) return;
        sendNow.current([{ op: "unmerge", range: rangeNow.current }]);
        gridRef.current?.focus();
      },
      selection: { single: selectionIsSingle, merged: selectionHasMerge, hiddenValues: mode => mergeDropsValue(rangeNow.current, mode, (r, c) => source.input(r, c), r => source.peek(r, 0) !== undefined) },
      paint: painter === null ? "off" : painter.sticky ? "sticky" : "once",
      armPaint: sticky => {
        if (mayWrite()) setPainter({ src: rangeNow.current, sticky });
      },
      disarmPaint: () => setPainter(null),
      commitEditor: () => commitNow.current(),
      editorOpen: () => editingNow.current !== null,
    }),
    [styleKey, canWrite, object, mayWrite, selectionIsSingle, selectionHasMerge, painter, source, enterTable, focusTable],
  );
  useEffect(() => {
    onApi?.(api);
  }, [onApi, api]);
  useEffect(() => () => onApi?.(null), [onApi]);
  const selectRange = useCallback((r: CellRange) => {
    setSel({ columns: CompactSelection.empty(), rows: CompactSelection.empty(), current: { cell: [r.c0, r.r0], range: { x: r.c0, y: r.r0, width: r.c1 - r.c0 + 1, height: r.r1 - r.r0 + 1 }, rangeStack: [] } });
  }, [setSel]);
  const chooseCells = useRef<(next: GridSelection) => void>(setSel);
  // The name box: a cell or range on this tab selects it and scrolls to its top-left; another tab is the workbook's call.
  const jumpTo = useCallback(
    (j: Jump) => {
      // A table of this sheet is entered, scrolled to first when it is far away.
      if (j.kind === "table" && enterTable(j.id)) return;
      if (j.kind === "table" || j.kind === "chart" || j.kind === "tab" || (j.tab !== undefined && j.tab !== tab)) {
        onJumpTab?.(j);
        return;
      }
      const r = j.kind === "cell" ? { r0: j.r, c0: j.c, r1: j.r, c1: j.c } : { r0: j.r0, c0: j.c0, r1: j.r1, c1: j.c1 };
      bringIn({ r0: r.r0, c0: r.c0, r1: r.r0, c1: r.c0 }, "near");
      // As a press on it: a draft still open, in the cell or in the formula bar, is saved first.
      chooseCells.current({ columns: CompactSelection.empty(), rows: CompactSelection.empty(), current: { cell: [r.c0, r.r0], range: { x: r.c0, y: r.r0, width: r.c1 - r.c0 + 1, height: r.r1 - r.r0 + 1 }, rangeStack: [] } });
    },
    [bringIn, enterTable, onJumpTab, tab],
  );
  useEffect(() => {
    if (jumpRequest === null || lastJump.current === jumpRequest.seq) return;
    lastJump.current = jumpRequest.seq;
    const { r0, c0, r1, c1, object: shows, reveal: whole, near = false } = jumpRequest;
    jumpTo({ kind: "range", r0, c0, r1, c1 });
    if (shows === undefined) onCells?.();
    // A link's jump comes before the grid is laid out, a few frames after it is mounted: until then it does not scroll.
    const drawn = () => (gridRef.current?.getBounds(c0, r0)?.width ?? 0) > 0;
    const scroll = (frames: number) => {
      if (drawn()) gridRef.current?.scrollTo(c0, r0);
      else if (frames > 0) requestAnimationFrame(() => scroll(frames - 1));
    };
    if (whole !== undefined) bringIn(whole, near ? "near" : "whole");
    else if (!drawn()) scroll(120);
  }, [bringIn, jumpRequest, jumpTo, onCells]);
  const clip = useSheetClipboard({ ws, workbookId, tab, canWrite, source, frameRef, editing: editing !== null, range: () => rangeNow.current, send, onPasted: selectRange, covered });
  const fill = useFillHandle({ canWrite, source, frameRef, range: () => rangeNow.current, send, onFilled: selectRange });

  /** Moves the keys from the box they are in to the grid. A sheet that is still opening draws its grid some frames later. */
  const takeKeys = useCallback(() => {
    const box = document.activeElement;
    const take = (frames: number) => {
      if (document.activeElement !== box) return;
      gridRef.current?.focus();
      if (document.activeElement === box && frames > 0) requestAnimationFrame(() => take(frames - 1));
    };
    take(120);
  }, []);

  const applyIntent = useCallback(
    (state: EditState, begun?: number) => {
      const { intent } = state;
      const send = (list: CellOp[]) => sendDraft(list, begun ?? layoutEpoch());
      if (intent === null) return;
      if (intent.kind !== "clear") clip.edited();
      if (intent.kind === "set") send([{ op: "set", r: intent.row, c: intent.col, input: intent.value }]);
      else if (intent.kind === "set_all") send([{ op: "set_all", range: intent.range, input: intent.value }]);
      else send([{ op: "clear", range: intent.range, what: "contents" }]);
    },
    [clip, layoutEpoch, sendDraft],
  );

  const commit = useCallback(
    (value: string, move: CommitMove, flush = false, to?: GridSelection) => {
      if (editing === null || editingNow.current === null) return;
      // Someone else has control: the text stays in the editor (the bar says who), nothing is sent. A flush (the hand-over saving
      // what is typed before it lets go) is not new typing: this tab still holds the lease then, and the text must go out.
      if (!flush && gate?.blocked() === true) return;
      const state: EditState = { ...edit.current, mode: editing.mode, row: editing.row, col: editing.col, original: editing.value, buffer: value, caret: value.length };
      const key = move.dCol !== 0 ? "Tab" : "Enter";
      const next = reduceEditKey(state, { key, shiftKey: move.dRow < 0 || move.dCol < 0 });
      edit.current = next;
      applyIntent(next, draftEpoch.current);
      setEditing(null);
      editingNow.current = null;
      setRefs([]);
      if (to !== undefined) setSel(to);
      else if (goTo(next.row, next.col)) return;
      gridRef.current?.focus();
    },
    [applyIntent, editing, gate, goTo, setSel],
  );

  /** The cell first pressed while a formula waits for a reference: a drag runs from there. */
  const pointFrom = useRef<{ row: number; col: number } | null>(null);
  /**
   * The grid's own selection moved: a press, as keys go to the editor while it is open. A press on another cell saves the draft, as
   * Enter does, and keeps the pressed cell. When the draft cannot be saved now (someone else has control) or is a formula whose
   * caret still waits for a reference, the editor stays, with the focus: nothing typed next is lost. Such a formula takes the address
   * of the pressed cells.
   */
  /** The row's menu was just asked for: the grid then moves its selection to the row's first cell, which may lie under a table. */
  const rowMenu = useRef(false);
  const onGridSelection = useCallback(
    (asked: GridSelection, named = false) => {
      if (rowMenu.current) {
        // The row numbers select nothing.
        rowMenu.current = false;
        return;
      }
      const next = named ? asked : stopAtTables(asked, selection, footprints, source);
      if (editing !== null) {
        const box = frameRef.current?.querySelector<HTMLTextAreaElement>("[data-name='cell-editor'] textarea") ?? null;
        const value = bufferRef.current;
        const pressed = next.current;
        if (pressed !== undefined && gate?.blocked() !== true) {
          // The selection stays on the cell being edited, so the grid stretches a drag from there: its other corner is the cell under
          // the pointer, and the reference runs from the cell first pressed to that one. A merged area is named by its first cell.
          const { x, y, width, height } = pressed.range;
          const [col, row] = pressed.cell;
          const single = width === 1 && height === 1;
          const hit = single ? { row, col } : { row: row === y ? y + height - 1 : y, col: col === x ? x + width - 1 : x };
          const to = ownerOf(source.mergeLookup(), hit.row, hit.col);
          // A range chosen in the name box begins at its own first cell.
          const dragged = !single && row === activeRow && col === activeCol;
          const from = single ? to : dragged ? (pointFrom.current ?? to) : { row, col };
          pointFrom.current = from;
          if (editorRef.current?.pickCells?.(from, to) === true) {
            leftEditor.current = false;
            return;
          }
        }
        if (gate?.blocked() === true || canPoint(value, box?.selectionStart ?? value.length)) {
          // Not left after all: when the grid takes the focus for this press, the listener above hands it back.
          leftEditor.current = false;
          return;
        }
        commit(value, { dRow: 1, dCol: 0 }, false, next);
        return;
      }
      const text = barText.current;
      if (text !== null) {
        // A formula in the bar that waits for a reference stays, as one in the cell does.
        if (canPoint(text, text.length)) return;
        barText.current = null;
        clip.edited();
        sendDraft([{ op: "set", r: activeRow, c: activeCol, input: text }], barEpoch.current);
      }
      // A key (Tab, an arrow of the grid's own) that leads under a table leads into it. A cell named in the name box is selected.
      const step = named ? undefined : next.current;
      if (step !== undefined && step.range.width === 1 && step.range.height === 1 && enterAt({ r: step.cell[1], c: step.cell[0] })) return;
      setSel(next);
    },
    [activeCol, activeRow, clip, commit, editing, enterAt, footprints, gate, selection, sendDraft, setSel, source],
  );
  useEffect(() => {
    chooseCells.current = next => onGridSelection(next, true);
  }, [onGridSelection]);

  const onBarFocus = () => {
    if (editing === null) return;
    const text = bufferRef.current;
    const begun = draftEpoch.current;
    leftEditor.current = true;
    setEditing(null);
    setRefs([]);
    if (text === source.input(editing.row, editing.col)) return;
    // It was begun in the cell: rows moved since then count from there. Only for this text: the bar reports the draft while it takes it.
    handedEpoch.current = begun;
    barRef.current?.setText?.(text);
    handedEpoch.current = null;
    barText.current = text;
    barEpoch.current = begun;
  };

  useEffect(() => {
    commitNow.current = () => {
      if (editing !== null) commit(bufferRef.current, { dRow: 1, dCol: 0 }, true);
    };
    editingNow.current = editing;
  });

  const startEditing = useCallback((hitRow: number, hitCol: number, value: string, kind: "enter" | "edit") => {
    if (!canWrite) return;
    if (source.pivotAt(hitRow, hitCol) !== undefined) {
      refusePivot();
      return;
    }
    // Nothing is typed where nobody can see it, only to be refused at the end.
    const why = underTable([{ op: "set", r: hitRow, c: hitCol, input: "x" }], tables, tab);
    if (why !== null) {
      say(why);
      return;
    }
    // The first edit asks for control, once: the answer is shared with every write that waits for it. Typing goes on meanwhile.
    void gate?.ensure();
    bufferRef.current = value;
    pointFrom.current = null;
    draftEpoch.current = layoutEpoch();
    const { row, col } = ownerOf(source.mergeLookup(), hitRow, hitCol);
    // The editor mounts with this very keystroke (it takes focus in its mount effect), so keys typed right after the first
    // are not lost to the canvas. Its place is the cell's box when the grid can say it now, else it is measured next frame.
    const bounds = gridRef.current?.getBounds(col, row);
    const frame = frameRef.current?.getBoundingClientRect();
    const known = bounds !== undefined && frame !== undefined && Number.isFinite(bounds.x) && Number.isFinite(bounds.y) && bounds.width > 0;
    setAnchorBounds(known ? { x: bounds.x - frame.left, y: bounds.y - frame.top, width: bounds.width, height: bounds.height } : null);
    setEditing({ row, col, value, mode: kind });
  }, [canWrite, gate, layoutEpoch, refusePivot, say, source, tab, tables]);

  /** Opens or closes the group of a pivot's label. Its place is one of the picture on screen, so only one goes at a time. */
  const toggleGroup = useCallback(
    (row: number, col: number): boolean => {
      const toggle = source.toggleAt(row, col);
      if (toggle === undefined) return false;
      if (canToggle && mayWrite() && ops.pending === 0 && source.pivotAt(row, col)?.view.state === "ok") sendNow.current([{ op: "pivot_toggle", id: toggle.id, at: toggle.at }]);
      return true;
    },
    [canToggle, mayWrite, ops, source],
  );
  const openPivot = useCallback(
    (row: number, col: number): boolean => {
      if (source.toggleAt(row, col) !== undefined) return false;
      const said = onPivotOpen?.(row, col) ?? false;
      if (said === false) return false;
      if (typeof said === "string") say(said);
      else {
        say(OPENING_ROWS);
        void said.then(say);
      }
      return true;
    },
    [onPivotOpen, say, source],
  );

  const onKeyDown = useCallback(
    (event: GridKeyLike & { cancel: () => void; preventDefault: () => void }) => {
      if (editing !== null) return;
      const id = match(browserKey(event), "grid", isMacPlatform());
      if (id !== null && overlayOpen()) return;
      // A key on Glide's accessibility cell bubbles through the canvas to the frame, which takes undo/redo once.
      const rawTarget = event.rawEvent?.nativeEvent.target;
      if (
        (id === "edit.undo" || id === "edit.redo") &&
        rawTarget instanceof Element &&
        rawTarget.tagName === "TD" &&
        rawTarget.closest("canvas") !== null
      ) {
        return;
      }
      if (clip.onKey(event, id) || fill.onKey(id)) {
        event.cancel();
        return;
      }
      const range = rangeOf(selection, activeCell);
      const mod = event.ctrlKey || event.metaKey;
      if (id === "edit.undo") {
        event.cancel();
        undo();
        return;
      }
      if (id === "edit.redo") {
        event.cancel();
        redo();
        return;
      }
      if (event.key === "Escape" && painter !== null) {
        event.cancel();
        setPainter(null);
        return;
      }
      const arrow = ARROWS[event.key];
      // Ctrl/Cmd+arrow (with or without Shift) is the keymap's grid.edge-*: the edge of the data, not of the sheet.
      const edgeId = arrow === undefined ? null : match(new KeyboardEvent("keydown", { key: event.key, ctrlKey: event.ctrlKey, metaKey: event.metaKey, altKey: event.altKey }), "grid", isMacPlatform());
      if (arrow !== undefined && edgeId?.startsWith("grid.edge-") === true) {
        event.cancel();
        event.preventDefault();
        const dir = { dRow: arrow[0], dCol: arrow[1] };
        if (!event.shiftKey) {
          const edge = dataEdge(source.edgeGrid(), activeCell, dir);
          const to = stopBefore({ r: activeCell.row, c: activeCell.col }, { r: edge.row, c: edge.col }, footprints);
          moveTo(to.r, to.c);
          return;
        }
        // Shift moves the selection's far side from its anchor, along the anchor's row or column.
        const anchor = activeCell;
        const far = { row: arrow[0] === 0 ? anchor.row : range.r0 < anchor.row ? range.r0 : range.r1, col: arrow[1] === 0 ? anchor.col : range.c0 < anchor.col ? range.c0 : range.c1 };
        const to = dataEdge(source.edgeGrid(), far, dir);
        const { r0, c0, r1, c1 } = clampHostRange(
          { r: anchor.row, c: anchor.col },
          {
            r0: arrow[0] === 0 ? range.r0 : Math.min(anchor.row, to.row),
            r1: arrow[0] === 0 ? range.r1 : Math.max(anchor.row, to.row),
            c0: arrow[1] === 0 ? range.c0 : Math.min(anchor.col, to.col),
            c1: arrow[1] === 0 ? range.c1 : Math.max(anchor.col, to.col),
          },
          footprints,
        );
        gridRef.current?.scrollTo(Math.max(c0, Math.min(to.col, c1)), Math.max(r0, Math.min(to.row, r1)));
        setSel({ columns: CompactSelection.empty(), rows: CompactSelection.empty(), current: { cell: [anchor.col, anchor.row], range: { x: c0, y: r0, width: c1 - c0 + 1, height: r1 - r0 + 1 }, rangeStack: [] } });
        return;
      }
      if (arrow !== undefined && !mod && !event.shiftKey && !event.altKey && (source.merges().length > 0 || footprints.length > 0)) {
        event.cancel();
        const to = step(source.mergeLookup(), activeCell, arrow[0], arrow[1], { rows: source.rowCount(), cols: source.colCount() });
        goTo(to.row, to.col);
        return;
      }
      if (id === "grid.context-menu") {
        // Shift+F10 or the Menu key: the menu a right click on the active cell opens, under that cell.
        event.cancel();
        event.preventDefault();
        const box = gridRef.current?.getBounds(activeCell.col, activeCell.row);
        if (box !== undefined) setMenu({ ...headerMenuAt(selection, "col", activeCell.col, box.x, box.y + box.height), comment: { kind: "cell", r: activeCell.row, c: activeCell.col } });
        return;
      }
      if (event.key === "Enter" && !mod && !event.altKey && enterAt({ r: activeCell.row, c: activeCell.col })) {
        event.cancel();
        event.preventDefault();
        return;
      }
      if (event.key === "Enter" && !mod && !event.altKey && !event.shiftKey && openPivot(activeCell.row, activeCell.col)) {
        event.cancel();
        event.preventDefault();
        return;
      }
      if (!canWrite || mod || event.altKey) return;
      if (source.pivotAt(activeCell.row, activeCell.col) !== undefined && (event.key.length === 1 || event.key === "Backspace" || id === "grid.edit-cell")) {
        event.cancel();
        event.preventDefault();
        if (event.key !== "Enter" || !toggleGroup(activeCell.row, activeCell.col)) refusePivot();
        return;
      }
      const base = setSelection(syncCell(edit.current, activeCell.row, activeCell.col, source.input(activeCell.row, activeCell.col)), range);
      const printable = event.key.length === 1;
      if (printable || event.key === "Backspace" || (id === "grid.edit-cell" && event.key === "F2")) {
        event.cancel();
        // The editor takes focus before the browser inserts the key: stop the insert, the key is already the editor's start value.
        event.preventDefault();
        const next = reduceEditKey(base, { key: event.key });
        edit.current = next;
        startEditing(activeCell.row, activeCell.col, next.mode === "enter" ? event.key : next.buffer, next.mode === "enter" ? "enter" : "edit");
      } else if (id === "edit.delete") {
        event.cancel();
        applyIntent(reduceEditKey(base, { key: "Delete" }));
      } else if (id === "grid.edit-cell") {
        event.cancel();
        // The editor has focus before the browser acts on the key: unstopped, Enter would put a newline in it.
        event.preventDefault();
        startEditing(activeCell.row, activeCell.col, source.input(activeCell.row, activeCell.col), "edit");
      }
    },
    [activeCell, applyIntent, canWrite, clip, editing, enterAt, fill, footprints, goTo, moveTo, openPivot, ops, painter, refusePivot, selection, setSel, source, startEditing, toggleGroup],
  );

  const openMenu = (axis: "row" | "col", index: number, x: number, y: number, comment?: NonNullable<MenuState>["comment"]) => setMenu({ ...headerMenuAt(selection, axis, index, x, y), comment });
  const marqueeBox = clip.region(theme.accentLight ?? theme.accentColor);
  const regions = useMemo(() => {
    const list = editing === null ? [] : refRegions(refs, { tab, dark: mode === "dark", rows: source.rowCount(), cols: source.colCount() });
    const all = marqueeBox === undefined ? list : [...list, marqueeBox];
    return all.length === 0 ? undefined : all;
  }, [editing, refs, tab, mode, source, marqueeBox]);

  const rowHeight = (r: number) => zoomedSize(source.size("row", r), zoom);
  const markerWidth = Math.round(MARKER_WIDTH * zoom);
  // Other people's cursors: geometry follows the grid's own sizes, zoom included; the painter updates the DOM itself.
  presenceGeometryRef.current = {
    columns,
    rowCount: source.rowCount(),
    defaultRowHeight: SHEET_ROW_HEIGHT,
    sizedRows: source.sizedRows(),
    rowHeight,
    frozenRows: source.frozen.rows,
    frozenCols: source.frozen.columns,
    marker: markerWidth,
    header: headerHeight,
    zoom,
  };
  useLayoutEffect(() => {
    const geometry = presenceGeometryRef.current;
    if (presencePaintRef.current !== null && geometry !== null) presencePaintRef.current.updateGeometry(geometry);
  });
  useEffect(() => {
    const layer = presenceLayerRef.current;
    const geometry = presenceGeometryRef.current;
    if (presence === undefined || layer === null || presenceScroller === null || geometry === null) return;
    const handle = mountPresencePaint({
      layer,
      scroller: presenceScroller,
      store: presence.store,
      tab: presence.tabKey,
      geometry,
      objectRange: resolvePresenceObjectRange,
    });
    presencePaintRef.current = handle;
    return () => {
      handle.destroy();
      if (presencePaintRef.current === handle) presencePaintRef.current = null;
    };
    // The store, tab key and scroller are the stable parts; `objectRange` is read through a ref so a new callback does not remount.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [presence?.store, presence?.tabKey, presence?.ownClient, presenceScroller, resolvePresenceObjectRange]);
  useEffect(() => {
    placeOf.current = range => {
      const sum = (from: number, to: number, size: (i: number) => number) => {
        let n = 0;
        for (let i = from; i < to; i++) n += size(i);
        return n;
      };
      const width = (i: number) => columns[i]?.width ?? 0;
      const top = sum(0, range.r0, rowHeight);
      // Counted from after the frozen columns, as the scroll bar does; a table that begins in them is always at its place.
      const left = sum(Math.min(source.frozen.columns, range.c0), range.c0, width);
      const right = range.c0 < source.frozen.columns ? 0 : left + sum(range.c0, range.c1 + 1, width);
      return { top, bottom: top + sum(range.r0, range.r1 + 1, rowHeight), left: right === 0 ? 0 : left, right, pinned: markerWidth + sum(0, source.frozen.columns, width) };
    };
  });

  return (
    <div className="flex h-full min-h-[240px] w-full flex-col">
    <div aria-live="polite" data-name="active-cell-live" className="sr-only">
      {announced}
    </div>
    <div className="flex items-start border-b bg-background">
      <div className="min-w-0 flex-1">
        <WorkbookFormulaBar
          mode="cell"
          nameBox={{
            address: object?.type === "table" || object?.type === "chart" ? object.name : shownAddress,
            tabNames,
            tables: namedTables,
            charts: namedCharts,
            limits: { rows: source.rowCount(), cols: source.colCount() },
            onJump: jumpTo,
            // Esc in the box goes back to where the person was: into the table, when one is selected.
            onDone: jumps => {
              if (jumps || object?.type !== "table" || !focusTable(object.id)) takeKeys();
            },
          }}
          row={activeRow}
          col={activeCol}
          rows={source.rowCount()}
          cols={source.colCount()}
          input={source.input(activeRow, activeCol)}
          readOnly={object?.type === "table" ? TABLE_READ_ONLY : source.pivotAt(activeRow, activeCol) !== undefined ? PIVOT_READ_ONLY : hiding === undefined ? undefined : `Under the table "${hiding.name}"`}
          tab={tab}
          functions={functions}
          check={check}
          canWrite={canWrite}
          editorRef={barRef}
          onFocus={onBarFocus}
          onDraft={() => {
            barEpoch.current = handedEpoch.current ?? layoutEpoch();
            handedEpoch.current = null;
          }}
          onText={text => {
            barText.current = text;
          }}
          onCommit={(value, move) => {
            clip.edited();
            barText.current = null;
            sendDraft([{ op: "set", r: activeRow, c: activeCol, input: value }], barEpoch.current);
            if (goTo(Math.max(0, Math.min(source.rowCount() - 1, activeRow + move.dRow)), Math.max(0, Math.min(source.colCount() - 1, activeCol + move.dCol)))) return;
            gridRef.current?.focus();
          }}
          onDone={() => {
            handedEpoch.current = null;
            gridRef.current?.focus();
          }}
        />
      </div>
    </div>
    {/* The canvases inside carry the keyboard; this hears the keys a table leaves to the sheet, and which of the two has the focus. */}
    {/* eslint-disable-next-line jsx-a11y/no-static-element-interactions */}
    <div
      ref={frameRef}
      onFocus={event => {
        if (object !== null && event.target.closest("[data-object-id]") === null) onCells?.();
      }}
      onKeyDown={event => {
        if (!(event.target instanceof Element) || overlayOpen()) return;
        const id = match(browserKey(event), "grid", isMacPlatform());
        const objectTarget = event.target.closest("[data-object-id]") !== null;
        // Glide moves focus to the focused cell's accessibility <td> inside the canvas after a commit; the canvas's own
        // keydown never sees those keys, so undo/redo are taken here when the target is not the canvas itself.
        const cellTarget = event.target.tagName === "TD" && event.target.closest("canvas") !== null;
        if (id !== "edit.undo" && id !== "edit.redo") return;
        if (!objectTarget && !cellTarget) return;
        event.preventDefault();
        if (id === "edit.undo") undo();
        else redo();
      }}
      data-name="sheet-tab-grid" className="relative min-h-0 w-full flex-1 overflow-hidden bg-background" style={{ letterSpacing: 0 }}>
      {size.width > 0 && size.height > 0 && (
        <DataEditor
          ref={gridRef}
          width={size.width}
          height={size.height}
          columns={columns}
          rows={source.rowCount()}
          getCellContent={getCellContent}
          theme={theme}
          rowHeight={rowHeight}
          headerHeight={headerHeight}
          rowMarkers={{ kind: "number", width: markerWidth, headerDisabled: false }}
          freezeColumns={source.frozen.columns}
          smoothScrollX
          smoothScrollY
          getCellsForSelection
          spanRangeBehavior="allowPartial"
          gridSelection={selection}
          onGridSelectionChange={onGridSelection}
          highlightRegions={regions}
          keybindings={{ copy: false, cut: false, paste: false }}
          fillHandle={canWrite}
          onFillPattern={fill.onFillPattern}
          onMouseMove={fill.onMouseMove}
          onKeyDown={onKeyDown}
          onCellClicked={([c, r], event) => {
            // The row numbers select nothing, so the grid does not tell of a press there: it leaves a draft as one on a letter does.
            if (c < 0 && editing !== null) onGridSelection(selection);
            else if (editing === null && canWrite && event.localEventX <= TOGGLE_WIDTH * zoom) toggleGroup(r, c);
          }}
          onCellActivated={([c, r]) => {
            // The second press of a quick pair on a group's mark is not one on its text.
            if (!fill.isOverHandle() && source.toggleAt(r, c) === undefined && !openPivot(r, c)) startEditing(r, c, source.input(r, c), "edit");
          }}
          onVisibleRegionChanged={range => {
            ensureRegion(range.y, range.height);
            formats?.onArea({ r0: range.y, c0: range.x, r1: range.y + range.height - 1, c1: range.x + range.width - 1 });
          }}
          drawCell={drawCell}
          // The grid reports widths on screen, and its limits are on screen too; widths are kept and saved at 100 %.
          minColumnWidth={MIN_DRAG_WIDTH * zoom}
          maxColumnWidth={MAX_DRAG_WIDTH * zoom}
          onColumnResizeStart={canWrite ? (_c, width, index) => columnDrag.start(index, width) : undefined}
          onColumnResize={canWrite ? (_c, width, index) => {
            const what = columnDrag.move(index, width);
            if (what === "drag") setResizing(r => ({ ...r, [String(index)]: clampSize("col", width / zoom) }));
            else if (what === "fit") send([resizeOp("col", autofitWidths(source, [index], toFit, paintGrid.style))]);
          } : undefined}
          onColumnResizeEnd={canWrite ? (_c, width, index) => {
            setResizing({});
            if (columnDrag.end() === "save") send([resizeOp("col", { [String(index)]: clampSize("col", width / zoom) })]);
          } : undefined}
          onHeaderMenuClick={(col, bounds) => openMenu("col", col, bounds.x, bounds.y + bounds.height)}
          onHeaderContextMenu={(col, event) => {
            event.preventDefault();
            openMenu("col", col, event.bounds.x, event.bounds.y + event.bounds.height);
          }}
          onCellContextMenu={([col, row], event) => {
            event.preventDefault();
            if (col < 0) {
              rowMenu.current = true;
              window.setTimeout(() => (rowMenu.current = false));
            }
            const target = contextTarget([col, row]);
            openMenu(target.axis, target.index, event.bounds.x, event.bounds.y + event.bounds.height, col < 0 ? { kind: "row", r: row } : { kind: "cell", r: row, c: col });
          }}
        />
      )}
      {presence !== undefined && <div ref={presenceLayerRef} data-name="presence-layer" aria-hidden="true" className="pointer-events-none absolute inset-0 z-[6] overflow-clip" />}
      {flashBox !== null && (
        <div
          data-name="coedit-flash"
          data-flash-who={flashBox.who}
          data-flash-color={flashBox.color}
          aria-hidden
          className="pointer-events-none absolute z-[7] rounded-sm"
          style={{ left: flashBox.x, top: flashBox.y, width: flashBox.width, height: flashBox.height, boxShadow: `inset 0 0 0 2px ${presenceColorVar(flashBox.color)}` }}
        />
      )}
      {objectLayer?.({ frame: frameRef, columns, rowCount: source.rowCount(), defaultRowHeight: SHEET_ROW_HEIGHT, sizedRows: source.sizedRows(), rowHeight, frozenCols: source.frozen.columns, marker: MARKER_WIDTH, header: HEADER_HEIGHT, zoom }, bridge)}
      {banner ?? <SheetOpsBanner ops={ops} />}
      {pivots !== undefined && (
        <PivotStatus
          phase={pivots.phase}
          calculating={pivots.calculating}
          problem={pivots.problem}
          onRun={() => {
            pivots.run();
            gridRef.current?.focus();
          }}
        />
      )}
      {/* The region stays, its text comes and goes, and each refusal is a new node: the same sentence is read out again. */}
      <div aria-live="polite" data-name="pivot-notice" className="pointer-events-none absolute bottom-2 left-2 z-20">
        {refused !== null && (
          <span key={refused.n} className="block rounded-md border bg-popover px-3 py-2 text-sm text-popover-foreground shadow-md">
            {refused.text}
          </span>
        )}
      </div>
      {loadError !== null && (
        <div role="alert" className="absolute inset-x-0 bottom-0 z-30 flex items-center gap-2 border-t bg-background p-2 text-sm">
          <span className="flex-1">{readErrorText(loadError, "The rows could not be read.")}</span>
          <Button
            type="button"
            size="sm"
            onClick={() => {
              const region = lastRegion.current;
              if (region !== null) ensureRegion(region.y, region.height);
            }}
          >
            {isMovedOn(loadError) ? "Try again" : "Retry"}
          </Button>
        </div>
      )}
      {source.frozen.rows > 0 && topRow === 0 && (
        <div data-name="frozen-rows-divider" aria-hidden className="pointer-events-none absolute inset-x-0 z-10 h-[2px] bg-border" style={{ top: headerHeight + frozenRowsHeight - 1 }} />
      )}
      {errorLine !== null && (
        <div role="status" data-name="cell-error" className="absolute bottom-1 left-1 z-10 rounded border bg-background px-2 py-0.5 text-xs text-destructive shadow">
          {errorLine}
        </div>
      )}
      {editing !== null && (
        // Not `hidden`: a hidden box cannot take focus. Until the cell's box is known the editor is invisible, but mounted and focused.
        <div
          data-name="cell-editor"
          className="absolute z-20"
          style={{ left: anchorBounds?.x ?? 0, top: anchorBounds?.y ?? headerHeight, opacity: anchorBounds === null ? 0 : 1 }}
        >
          {/* The editor's text is set in rem; at a zoom the whole box is scaled to the cell, from its top-left corner. */}
          <div data-name="cell-editor-zoom" style={{ minWidth: Math.max((anchorBounds?.width ?? 0) / zoom, 160), transform: zoom === 1 ? undefined : `scale(${zoom})`, transformOrigin: zoom === 1 ? undefined : "top left" }}>
          <FormulaEditor
            initialValue={editing.value}
            startMode={editing.mode}
            tab={tab}
            at={{ r: editing.row, c: editing.col }}
            grid={{ rows: source.rowCount(), cols: source.colCount(), row: editing.row, col: editing.col }}
            functions={functions}
            check={check}
            onCommit={commit}
            onChange={value => {
              bufferRef.current = value;
            }}
            multiline
            onFill={value => {
              const range = rangeNow.current;
              setEditing(null);
              setRefs([]);
              clip.edited();
              sendDraft([{ op: "set_all", range, input: value }], draftEpoch.current);
              gridRef.current?.focus();
            }}
            onCancel={() => {
              setEditing(null);
              setRefs([]);
              gridRef.current?.focus();
            }}
            onRefsChange={setRefs}
            handleRef={editorRef}
          />
          </div>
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
      {ops.refusal != null && (
        <div data-name="sheet-refusal" role="alert" className="absolute bottom-2 left-1/2 z-30 flex max-w-[640px] -translate-x-1/2 items-start gap-3 rounded-md border border-destructive/40 bg-popover px-3 py-2 text-sm text-destructive shadow-md">
          <span>{ops.refusal}</span>
          <button type="button" className="shrink-0 text-xs text-muted-foreground hover:text-foreground" onClick={() => {
              ops.dismissRefusal?.();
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
          sizes={source}
          onOps={send}
          onAddComment={onAddComment !== undefined && menu.comment !== undefined ? () => onAddComment(menu.comment!) : undefined}
          onClose={() => setMenu(null)}
          onCloseFocus={() => gridRef.current?.focus()}
        />
      )}
    </div>
    </div>
  );
}
