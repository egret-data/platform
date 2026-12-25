import { useCallback, useEffect, useMemo, useState } from "react";
import { sheetsOpenTab, sheetsReadCells } from "@/api/generated/sheets/sheets";
import type { SheetSnapshot, TabWarning } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import type { FormulaCheckFn, FunctionDoc } from "../../formula/types";
import type { CellRange } from "./types";
import type { SheetThemeMode } from "../theme/sheetTheme";
import { createReadCells } from "./readCells";
import { isMovedOn, retryMovedOn, SHEET_MOVED_ON_TEXT } from "./readRetry";
import type { SheetGridApi } from "../../shell/gridApi";
import { SheetCellSource, type SelectionStats } from "./SheetCellSource";
import { SheetTabGrid, type SheetTabGridProps } from "./SheetTabGrid";
import type { Jump } from "../../shell/nameBoxParse";
import type { LeaseGate } from "../../collab/gate";
import { useSheetOps, type SheetOps, type UseSheetOpsOptions } from "./useSheetOps";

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
  tabNames?: string[];
  tabKeys?: string[];
  onJumpTab?: (jump: Jump) => void;
  jumpRequest?: { seq: number; r0: number; c0: number; r1: number; c1: number } | null;
  /** Comment markers and "Add comment" (S5 F4), handed to the grid. */
  commentMarks?: SheetTabGridProps["commentMarks"];
  onAddComment?: SheetTabGridProps["onAddComment"];
}

interface Opened {
  session: string | null;
  snapshot: SheetSnapshot;
}

/** Opens a sheet tab (`POST …/open`) and mounts its grid over the snapshot; Reload and a 410 open it again. */
export function SheetTabPane(props: SheetTabPaneProps) {
  const { ws, workbookId, tab, onNotices } = props;
  const [opens, setOpens] = useState(0);
  const [state, setState] = useState<{ key: string; opened: Opened | null; failed: boolean; movedOn?: boolean }>({ key: "", opened: null, failed: false });
  const key = `${ws}:${workbookId}:${tab}:${opens}`;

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
        setState({ key, opened: reply === null || snapshot === null ? null : { session: reply.session ?? null, snapshot }, failed: snapshot === null });
      } catch (error) {
        if (!cancelled) setState({ key, opened: null, failed: true, movedOn: isMovedOn(error) });
      }
    })();
    return () => {
      cancelled = true;
      ctl.abort();
    };
  }, [ws, workbookId, tab, key, onNotices]);

  if (state.key !== key) return <Skeleton className="h-full w-full" data-name="sheet-tab-loading" />;
  if (state.opened === null || state.failed) {
    return (
      <p role="alert" className="flex flex-wrap items-center gap-x-3 gap-y-2 p-4 text-sm">
        <span className="min-w-0 flex-1 text-destructive">{state.movedOn === true ? SHEET_MOVED_ON_TEXT : "Failed to open this sheet tab."}</span>
        <Button variant="outline" size="sm" onClick={() => setOpens(n => n + 1)}>
          {state.movedOn === true ? "Try again" : "Retry"}
        </Button>
      </p>
    );
  }
  return <OpenedSheetTab key={key} {...props} opened={state.opened} onReopen={() => setOpens(n => n + 1)} />;
}

function OpenedSheetTab({ ws, workbookId, tab, mode, canWrite, functions, check, currentRev, onRev, onConflict, reloadWorkbook, refreshRev, exclusive, onDocStep, onOps, onRange, onStats, onApi, onSource, onEditing, gate, user, layoutRev, initialCell, gridlines, zoom, tabNames, tabKeys, onJumpTab, jumpRequest, commentMarks, onAddComment, opened, onReopen }: SheetTabPaneProps & { opened: Opened; onReopen: () => void }) {
  const source = useMemo(
    () =>
      new SheetCellSource(opened.snapshot, {
        tab,
        readCells: createReadCells({
          post: async (body, signal) => (await sheetsReadCells(ws, workbookId, tab, body, { signal })).data as { cells: SheetSnapshot["cells"] },
          getSession: () => opened.session,
          reopen: async () => {
            onReopen();
            return null;
          },
        }),
      }),
    // The snapshot is this open's; a new open remounts this component.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );
  const tabNamesNow = useCallback(() => tabNames ?? [], [tabNames]);
  const tabKeysNow = useCallback(() => tabKeys ?? [], [tabKeys]);
  const ops = useSheetOps({ ws, workbookId, tab, session: opened.session, rev: currentRev(), source, currentRev, onRev, onConflict, reloadWorkbook, refreshRev, exclusive, gate, user, layoutRev, tabNames: tabNamesNow, tabKeys: tabKeysNow, onReload: onReopen, onDocStep });
  const { canUndo, canRedo, undo, redo, idle, settled, recordDocStep } = ops;
  useEffect(() => {
    onOps?.({ ...ops });
    // `ops` is a new object each render; what the screen uses is below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [canUndo, canRedo, undo, redo, idle, settled, recordDocStep, onOps]);
  useEffect(() => () => onOps?.(null), [onOps]);
  useEffect(() => {
    onSource?.(source);
    return () => onSource?.(null);
  }, [source, onSource]);
  return <SheetTabGrid ws={ws} workbookId={workbookId} source={source} ops={ops} tab={tab} mode={mode} canWrite={canWrite} functions={functions} check={check} onRange={onRange} onStats={onStats} onApi={onApi} gate={gate} onEditing={onEditing} initialCell={initialCell} gridlines={gridlines} zoom={zoom} tabNames={tabNames} onJumpTab={onJumpTab} jumpRequest={jumpRequest} commentMarks={commentMarks} onAddComment={onAddComment} />;
}
