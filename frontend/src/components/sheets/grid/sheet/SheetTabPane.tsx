import { cellsStateOf, type CellsState } from "./cellsState";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApiError } from "@/api/client";
import { sheetsOpenTab, sheetsReadCells } from "@/api/generated/sheets/sheets";
import type { ExportFormat, ObjectHeader, SheetObject, SheetSnapshot, TabWarning } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import type { FormulaCheckFn, FunctionDoc } from "../../formula/types";
import type { CellRange } from "./types";
import type { SheetThemeMode } from "../theme/sheetTheme";
import { createReadCells } from "./readCells";
import { isMovedOn, retryMovedOn, SHEET_MOVED_ON_TEXT } from "./readRetry";
import type { SheetGridApi } from "../../shell/gridApi";
import { SheetCellSource, type SelectionStats } from "./SheetCellSource";
import { SheetTabGrid, type JumpRequest, type SheetPresence, type SheetTabGridProps } from "./SheetTabGrid";
import type { Jump } from "../../shell/nameBoxParse";
import type { LeaseGate } from "../../collab/gate";
import { footprintOf, type TableObject as TableObjectDoc } from "../../doc/objects";
import { SheetTables, type SheetTablesProps } from "../../objects/SheetTables";
import { useMoveTable } from "../../objects/useMoveTable";
import { useObjectChange } from "../../objects/useObjectChange";
import { PHONE_VIEWPORT_PX, useIsNarrowViewport } from "@/lib/useIsNarrowViewport";
import { usePivotCells, type PivotCells } from "../../objects/pivot/usePivotCells";
import { chartFrame, revealObject } from "../../objects/chart/chartKeys";
import { useChartHost, type ChartScreen } from "../../objects/chart/useChartHost";
import { useSheetFormats } from "../../format/useSheetFormats";
import { usePivotHost, type PivotDrill, type PivotHostOptions } from "../../objects/pivot/usePivotHost";
import { RangeCharts } from "../../objects/chart/RangeCharts";
import { useExtractHost, useExtractLinks } from "../../extract/useExtractHost";
import { useSheetOps, type SheetOps, type UseSheetOpsOptions } from "./useSheetOps";
import { CoeditBanner } from "../../coedit/CoeditBanner";
import type { CoeditMode } from "../../coedit/useCoedit";

export interface SheetTabPaneProps {
  ws: string;
  workbookId: string;
  /** The sheet tab's key. */
  tab: string;
  mode: SheetThemeMode;
  canWrite: boolean;
  functions: readonly FunctionDoc[];
  check?: FormulaCheckFn;
  /** The workbook revision the document editor holds, and the way to tell it about a newer one (cell ops share the revision). */
  currentRev: () => number | null;
  onRev: (rev: number) => void;
  /** An object op's reply: the document takes the changed sheets' objects. */
  onObjects?: UseSheetOpsOptions["onObjects"];
  onConflict?: (currentVersion?: number) => void;
  reloadWorkbook?: () => Promise<void>;
  /** Re-reads the workbook's revision (ETag) from the server. */
  refreshRev?: () => Promise<number | null>;
  /** The workbook editor's write turn, shared with the document autosave. */
  exclusive?: UseSheetOpsOptions["exclusive"];
  /** The mixed undo stack's doc side: the workbook screen applies a doc step the stack hands back. */
  onDocStep?: UseSheetOpsOptions["onDocStep"];
  /** The open tab's ops (undo, redo, flush, doc steps) for the screen around it; null when the tab closes. */
  onOps?: (ops: SheetOps | null) => void;
  /** Whether text of this tab still waits for the server (the header may not say "Saved" then). */
  onCellsState?: (state: CellsState) => void;
  /** The grid's selected range, for the screen's Insert > Chart; null when the tab closes. */
  onRange?: (range: CellRange | null) => void;
  /** The selection's count, sum and average for the status bar; null when the tab closes. */
  onStats?: (stats: SelectionStats | null) => void;
  onApi?: (api: SheetGridApi | null) => void;
  /** What this open said about the data shown, for the screen to say above the grid. Must be stable. */
  onNotices?: (notices: { tab: string; warnings: readonly TabWarning[] }) => void;
  /** The edit lease (spec §4): the grid asks it on the first edit; the ops send its headers. */
  gate?: LeaseGate;
  /** Who is signed in: unsent edits are kept for this user and workbook (S5 §5.1). */
  user?: string | null;
  /** The workbook's `layout_rev` as the editor last read it (S5 §5.3). */
  layoutRev?: () => number;
  /** The open tab's cell source, so the live view can re-read the rows on screen; null when the tab closes. */
  onSource?: (source: SheetCellSource | null) => void;
  /** True while a cell draft is open in the grid: a re-open would drop it, so the live view waits. */
  onEditing?: (editing: boolean) => void;
  /** The cell to select when the tab opens: a re-open after another editor's layout change keeps the reader's place. */
  initialCell?: { row: number; col: number };
  gridlines?: boolean;
  /** The viewer's zoom (1 is 100 %). */
  zoom?: number;
  /** The sheet's objects as the document holds them now; its connected tables are drawn over the cells. */
  objects?: readonly SheetObject[];
  /** A pivot is on some sheet of the workbook, maybe not this one: a formula here may read it. */
  workbookPivots?: boolean;
  /** The person holds `sheet:export`, which copying a table into cells needs (G6). */
  canExport?: boolean;
  /** Go into this table once it is drawn (Insert > Connected table); `onTableEntered` ends the request. */
  enterTable?: SheetTablesProps["enter"];
  onTableEntered?: () => void;
  onFillTable?: (id: string) => void;
  onChangeTable?: SheetTablesProps["onChange"];
  /** Opens the side pane of a table (G3 F11). */
  onTableOptions?: (id: string) => void;
  liveTables?: SheetTablesProps["live"];
  /** Pivots (G4 T10): opening the rows behind a value, a change of one, and a table's menu items about them. */
  drill?: PivotDrill;
  onChangePivot?: PivotHostOptions["onChange"];
  onPivotTable?: (id: string) => void;
  onDeleteTable?: (id: string) => void;
  /** Exports the rows of a table of this sheet to a file. */
  onDownloadTable?: (id: string, format: ExportFormat) => void;
  /** Pivots and charts are only read here: this viewer lacks `sheet:write`. */
  viewOnly?: boolean;
  /** Ctrl+G in a table. */
  onGoToRow?: () => void;
  readAgain?: number;
  /** The sheet's undo stack, held by the screen so it outlives this grid. */
  steps?: UseSheetOpsOptions["steps"];
  onUndo?: () => void;
  onRedo?: () => void;
  tabNames?: string[];
  tabKeys?: string[];
  namedTables?: SheetTabGridProps["namedTables"];
  namedCharts?: SheetTabGridProps["namedCharts"];
  onJumpTab?: (jump: Jump) => void;
  jumpRequest?: JumpRequest | null;
  /** Comment markers and "Add comment" (S5 F4), handed to the grid. */
  commentMarks?: SheetTabGridProps["commentMarks"];
  onAddComment?: SheetTabGridProps["onAddComment"];
  /** The workbook around the sheet's charts (G5); without it no chart is drawn. */
  charts?: ChartScreen;
  /** Where the panel of the conditional formats goes (G7b F2); null while it is closed. */
  condHost?: HTMLElement | null;
  /** Other people's cursors (edited together only): the store, this tab's client and the workbook tab key. */
  presence?: Pick<SheetPresence, "store" | "ownClient" | "tabKey">;
  /** Edited together: the co-edit queue and the stream's co-edit events through the screen's bus. */
  coedit?: CoeditMode;
  /** Edited together: the status bar's short message (`Lan changed C4`, dropped cells). */
  onCoeditNotice?: (text: string | null) => void;
}

interface Opened {
  session: string | null;
  snapshot: SheetSnapshot;
  /** What this viewer may see of the sheet's objects. */
  headers: readonly ObjectHeader[];
  /** A pivot this sheet shows or reads has no values yet for this viewer. */
  pivotsPending: boolean;
}

/** The person may not read this sheet (any more), or it is gone. */
const isLost = (error: unknown) => error instanceof ApiError && (error.status === 403 || error.status === 404);
const LOST_TEXT = "You no longer have access to this sheet.";

const NO_OBJECTS: readonly SheetObject[] = [];

/** Opens a sheet tab (`POST …/open`) and mounts its grid over the snapshot; Reload and a 410 open it again. */
export function SheetTabPane(props: SheetTabPaneProps) {
  return <SheetTabSession key={`${props.ws}:${props.workbookId}:${props.tab}`} {...props} />;
}

/**
 * One tab's sessions. A re-open keeps the grid mounted and swaps the new snapshot into it when it arrives: the person may be
 * typing (control was granted a moment ago), and the editor with its text, caret and focus lives in the grid.
 */
function SheetTabSession(props: SheetTabPaneProps) {
  const { ws, workbookId, tab, onNotices } = props;
  const [opens, setOpens] = useState(0);
  const [opened, setOpened] = useState<Opened | null>(null);
  const [failed, setFailed] = useState<"failed" | "moved_on" | "lost" | null>(null);
  const waiters = useRef<(() => void)[]>([]);
  /** Asks for a re-open; resolves once its snapshot is in the grid. */
  const reopen = useCallback(
    () =>
      new Promise<void>(resolve => {
        waiters.current.push(resolve);
        setOpens(n => n + 1);
      }),
    [],
  );
  /** Nothing of the sheet stays on the page, not even hidden behind the message. */
  const onLost = useCallback(() => {
    setOpened(null);
    setFailed("lost");
  }, []);
  const onSwapped = useCallback(() => {
    for (const resolve of waiters.current.splice(0)) resolve();
  }, []);

  useEffect(() => {
    let cancelled = false;
    const ctl = new AbortController();
    void (async () => {
      try {
        // The generated fetcher: the session is opened once per mount, not cached as a query (FE-DATA-2 exception).
        // A 409 (a save moved the workbook on under the open) is asked again quietly a few times before it is shown.
        const response = await retryMovedOn(() => sheetsOpenTab(ws, workbookId, tab), ctl.signal);
        if (cancelled) return;
        const reply = response.status === 200 ? response.data : null;
        const snapshot = reply?.sheet ?? null;
        if (reply !== null) onNotices?.({ tab, warnings: reply.warnings });
        if (reply === null || snapshot === null) setFailed("failed");
        else {
          setFailed(null);
          setOpened({ session: reply.session ?? null, snapshot, headers: reply.objects ?? [], pivotsPending: reply.pivots_pending === true });
        }
      } catch (error) {
        if (cancelled) return;
        if (isLost(error)) onLost();
        else setFailed(isMovedOn(error) ? "moved_on" : "failed");
      }
    })();
    return () => {
      cancelled = true;
      ctl.abort();
    };
  }, [ws, workbookId, tab, opens, onNotices, onLost]);

  return (
    <>
      {failed !== null && (
        <p role="alert" className="flex flex-wrap items-center gap-x-3 gap-y-2 p-4 text-sm">
          <span className="min-w-0 flex-1 text-destructive">{failed === "moved_on" ? SHEET_MOVED_ON_TEXT : failed === "lost" ? LOST_TEXT : "Failed to open this sheet tab."}</span>
          <Button
            variant="outline"
            size="sm"
            onClick={() => {
              setFailed(null);
              setOpens(n => n + 1);
            }}
          >
            {failed === "moved_on" ? "Try again" : "Retry"}
          </Button>
        </p>
      )}
      {opened === null ? (
        failed === null && <Skeleton className="h-full w-full" data-name="sheet-tab-loading" />
      ) : (
        // Hidden, not unmounted, while an open has failed: a draft in the grid comes back with Retry.
        <div className={failed === null ? "contents" : "hidden"}>
          <OpenedSheetTab {...props} opened={opened} onReopen={reopen} onSwapped={onSwapped} onLost={onLost} />
        </div>
      )}
    </>
  );
}

function OpenedSheetTab({ ws, workbookId, tab, mode, canWrite, functions, check, currentRev, onRev, onObjects, onConflict, reloadWorkbook, refreshRev, exclusive, onDocStep, onOps, onRange, onStats, onApi, onSource, onEditing, gate, user, layoutRev, initialCell, gridlines, zoom, objects = NO_OBJECTS, enterTable, onTableEntered, onFillTable, onChangeTable, onTableOptions, liveTables, drill, onChangePivot, onPivotTable, onDeleteTable, onDownloadTable, viewOnly = false, onGoToRow, readAgain, steps, onUndo, onRedo, onCellsState, canExport = false, tabNames, tabKeys, namedTables, namedCharts, onJumpTab, jumpRequest, commentMarks, onAddComment, opened, onReopen, onSwapped, onLost, workbookPivots = false, charts, condHost = null, presence, coedit, onCoeditNotice }: SheetTabPaneProps & { opened: Opened; onReopen: () => Promise<void>; onSwapped: () => void; onLost: () => void }) {
  const session = useRef(opened.session);
  const reopenOps = useRef(onReopen);
  const source = useMemo(
    () =>
      new SheetCellSource(opened.snapshot, {
        tab,
        headers: opened.headers,
        readCells: createReadCells({
          post: async (body, signal) => (await sheetsReadCells(ws, workbookId, tab, body, { signal })).data as { cells: SheetSnapshot["cells"] },
          getSession: () => session.current,
          // Resolves when the new snapshot is in, so the read that met the expired session goes again with the new one.
          reopen: async () => {
            await reopenOps.current();
            return session.current;
          },
        }),
      }),
    // The first open's snapshot; a later one is swapped in below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );
  const sessionNow = useCallback(() => session.current, []);
  const presenceForGrid = useMemo<SheetPresence | undefined>(() => {
    if (presence === undefined) return undefined;
    return {
      ...presence,
      objectRange: (id: string) => {
        const pivot = source.pivotList().find(p => p.id === id);
        if (pivot !== undefined) return pivot.range;
        const object = objects.find(o => o.id === id);
        return object === undefined ? null : footprintOf(object);
      },
    };
    // The painter reads `objectRange` through a stable lookup, so new objects do not remount it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [presence?.store, presence?.ownClient, presence?.tabKey, source, objects]);
  const tabNamesNow = useCallback(() => tabNames ?? [], [tabNames]);
  const tabKeysNow = useCallback(() => tabKeys ?? [], [tabKeys]);
  // The pivots and the ops know of each other: a reply to an edit may ask for a calculation, an expired session for a re-open.
  const pivotReply = useRef<PivotCells["onReply"]>(() => undefined);
  const formatReply = useRef<PivotCells["onReply"]>(() => undefined);
  const onReply = useCallback<PivotCells["onReply"]>(reply => {
    pivotReply.current(reply);
    formatReply.current(reply);
  }, []);
  const links = useExtractLinks(opened.snapshot);
  const ops = useSheetOps({ ws, workbookId, tab, session: opened.session, rev: currentRev(), source, currentRev, onRev, onObjects, onExtracts: links.set, onConflict, reloadWorkbook, refreshRev, exclusive, gate, user, layoutRev, tabNames: tabNamesNow, tabKeys: tabKeysNow, onReload: onReopen, onReply, onDocStep, steps, coedit });
  const { ask, canUndo, canRedo, undo, redo, idle, settled, recordDocStep, reopen, readOnly, redraw } = ops;
  const coeditBanner = coedit?.enabled === true ? <CoeditBanner ops={ops} /> : undefined;
  const canWriteNow = canWrite && readOnly == null;
  // After the ops hook's own effects, so its next request already has the new session when the re-open is reported done.
  const shown = useRef(opened);
  useEffect(() => {
    reopenOps.current = reopen;
    if (shown.current === opened) return;
    shown.current = opened;
    session.current = opened.session;
    source.replace(opened.snapshot, opened.headers);
    redraw?.();
    onSwapped();
  }, [opened, onSwapped, redraw, reopen, source]);
  // Its effects come after the swap above: a run of this open never lands in the snapshot before.
  const pivots = usePivotCells({ ws, workbookId, tab, source, opened, workbookPivots, reopen, onLost });
  useEffect(() => {
    pivotReply.current = pivots.onReply;
  }, [pivots.onReply]);
  useEffect(() => {
    onOps?.({ ...ops });
    // `ops` is a new object each render; what the screen uses is below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ask, canUndo, canRedo, undo, redo, idle, settled, recordDocStep, readOnly, onOps]);
  useEffect(() => {
    onCoeditNotice?.(ops.coedit === true ? (ops.notice ?? null) : null);
  }, [ops.coedit, ops.notice, onCoeditNotice]);
  useEffect(() => () => onCoeditNotice?.(null), [onCoeditNotice]);
  useEffect(() => () => onOps?.(null), [onOps]);
  const cellsState = cellsStateOf(ops);
  useEffect(() => onCellsState?.(cellsState), [cellsState, onCellsState]);
  useEffect(() => () => onCellsState?.(null), [onCellsState]);
  useEffect(() => {
    onSource?.(source);
    return () => onSource?.(null);
  }, [source, onSource]);
  // One thing is selected at a time: cells of the sheet, or an object over them.
  const [selectedId, setSelectedId] = useState<string | null>(null);
  // An object that is gone (exploded, undone, deleted by someone else) is not selected any more, also when an undo brings it back.
  if (selectedId !== null && !objects.some(o => o.id === selectedId)) setSelectedId(null);
  const selectedObject = useMemo(() => {
    const found = objects.find(o => o.id === selectedId);
    return found === undefined ? null : { type: found.type, id: found.id, name: found.name };
  }, [objects, selectedId]);
  const onCells = useCallback(() => setSelectedId(null), []);
  const tables = useMemo(() => objects.filter((o): o is TableObjectDoc => o.type === "table" && o.fill_sheet !== true), [objects]);
  const narrow = useIsNarrowViewport(PHONE_VIEWPORT_PX);
  const { change, refusal, drop, dismiss } = useObjectChange(ops.change, gate);
  const chartHost = useChartHost({ screen: charts, ws, workbookId, objects, drop });
  // Selected as it arrives, for whoever put it there; later it is the person's to select.
  const arrived = useRef(0);
  const wanted = charts?.select ?? null;
  const here = wanted !== null && objects.some(o => o.id === wanted.id);
  useEffect(() => {
    if (wanted === null || !here || arrived.current === wanted.seq) return;
    arrived.current = wanted.seq;
    setSelectedId(wanted.id);
    if (wanted.focus !== true) return;
    // Seen as a whole, also when the sheet still scrolls to its cell for some frames.
    const show = (frame: HTMLElement, frames: number) => {
      if (document.activeElement !== frame) return;
      const area = frame.closest("[data-name='sheet-tab-grid']");
      revealObject(frame.closest("[data-object-id]"), area?.querySelector<HTMLElement>(".dvn-scroller") ?? null);
      if (frames > 0) requestAnimationFrame(() => show(frame, frames - 1));
    };
    // Asked for from the keyboard: it gets the keys, once the sheet has scrolled to it and it is there.
    const take = (frames: number) => {
      const frame = chartFrame(wanted.id);
      if (frame !== null) {
        frame.focus({ preventScroll: true });
        show(frame, 12);
      }
      else if (frames > 0) requestAnimationFrame(() => take(frames - 1));
    };
    take(120);
  }, [here, wanted]);
  const formats = useSheetFormats({ ws, workbookId, tab, source, opened, rev: currentRev() ?? 0, tables, selectedId, change: ops.change, reopen, gate, canWrite, narrow, host: condHost, onApi });
  const moveTable = useMoveTable({ tables, selectedId, canWrite, narrow, change, onApi: formats.onApi });
  const extract = useExtractHost({ ws, workbookId, tab, objects, selectedId, links, canWrite, canExport, once: ops.once, onMove: moveTable.open, onFill: onFillTable, onOptions: onTableOptions, onPivot: onPivotTable, onDelete: onDeleteTable, onDownload: onDownloadTable, onApi: moveTable.onApi, onRange });
  useEffect(() => {
    formatReply.current = formats.onReply;
  }, [formats.onReply]);
  const pivotHost = usePivotHost({ ws, workbookId, source, objects, headers: opened.headers, selectedId, session: sessionNow, reopen, drill, calculating: pivots.running, onChange: onChangePivot, onApi: extract.onApi, onRange: extract.onRange });
  const { onRange: passRange } = pivotHost;
  const { onRange: formatRange } = formats;
  const heardRange = useCallback(
    (range: CellRange | null) => {
      formatRange(range);
      passRange(range);
    },
    [formatRange, passRange],
  );
  return (
    <>
      <SheetTabGrid object={selectedObject} onCells={onCells} opened={opened} ws={ws} workbookId={workbookId} source={source} ops={ops} tab={tab} mode={mode} canWrite={canWriteNow} functions={functions} check={check} onRange={heardRange} formats={formats.grid} onStats={onStats} onApi={pivotHost.onApi} onPivotOpen={pivotHost.open} canToggle={!viewOnly} gate={gate} onEditing={onEditing} initialCell={initialCell} gridlines={gridlines} zoom={zoom} tabNames={tabNames} namedTables={namedTables} namedCharts={namedCharts} onJumpTab={onJumpTab} jumpRequest={jumpRequest} commentMarks={commentMarks} onAddComment={onAddComment} onUndo={onUndo} onRedo={onRedo} pivots={pivots} tables={tables} presence={presenceForGrid} banner={coeditBanner} objectLayer={objects.length === 0 ? undefined : (host, bridge) => <SheetTables phone={narrow} rulesOf={formats.rulesOf} onTold={formats.onTold} charts={chartHost.host} canWriteCharts={canWriteNow && !viewOnly} shownChart={charts?.shown} editedChart={charts?.editing} host={host} bridge={bridge} ws={ws} workbookId={workbookId} objects={objects} headers={opened.headers} mode={mode} canWrite={canWriteNow} gridlines={gridlines} selectedId={selectedId} onSelect={setSelectedId} places={source.pivotList()} pivots={pivots} onDrop={canWriteNow && !narrow ? drop : undefined} refusal={refusal} onDismiss={dismiss} tableMenu={extract.tableMenu} enter={enterTable} onEntered={onTableEntered} onChange={onChangeTable} live={liveTables} onGoToRow={onGoToRow} again={readAgain} />} />
      {extract.dialog}
      {moveTable.dialog}
      {chartHost.dialog}
      {charts !== undefined && <RangeCharts ws={ws} workbookId={workbookId} tab={tab} source={source} doc={charts.doc} settled={settled} idle={idle} />}
      {formats.panel}
      {formats.dialog}
    </>
  );
}
