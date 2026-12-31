import { canShowThread } from "@/components/sheets/collab/comments/CommentThreadView";
import { CompactSelection, type GridSelection } from "@glide-grid";
import { useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, MessageSquare, Share2, Sheet } from "lucide-react";
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type KeyboardEvent } from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router-dom";

import { isSheetsNotEnabled, sourceForbiddenObject, useHasRefreshSettings, useSheetsExportMaxRows, useSheetsImportMaxMb, useSheetsMaxRows, useSheetsMaxTabs, useWorkbookMutations } from "@/api/sheets";
import type { Anchor, CellRange, CommentThread, EdgeDir, ExportFormat, ExportScope, OpenTabResponse, SheetColumnMeta, SheetTab, SortSpec, TabSource, TabWarning, Workbook, WorkbookDoc } from "@/api/generated/model";
import { getSheetsListVersionsQueryKey, sheetsGetWorkbook, useSheetsGetWorkbook } from "@/api/generated/sheets/sheets";
import { PageContainer } from "@/components/layout/PageContainer";
import { MenuBar } from "@/components/sheets/shell/MenuBar";
import { Toolbar } from "@/components/sheets/shell/Toolbar";
import { CustomFormatDialog, MergeConfirmDialog, ShortcutsDialog } from "@/components/sheets/shell/ShellDialogs";
import type { SheetGridApi } from "@/components/sheets/shell/gridApi";
import type { MergeMode, CellOp } from "@/components/sheets/grid/sheet/types";
import { buildActions, type ShellContext } from "@/components/sheets/shell/menuModel";
import { overlayOpen } from "@/components/sheets/shell/overlay";
import { readZoom, writeZoom } from "@/components/sheets/shell/zoom";
import { runCommentShortcut, runShortcut } from "@/components/sheets/shell/shortcuts";
import { focusMenuBar, stepRegion } from "@/components/sheets/shell/regions";
import { GoToRowDialog } from "@/components/sheets/chrome/GoToRowDialog";
import { RefreshSettingsDialog } from "@/components/sheets/refresh/RefreshSettingsDialog";
import { insertChoices } from "@/components/sheets/chrome/InsertMenu";
import { selectionFromGrid } from "@/components/sheets/chrome/selection";
import { isUnsupportedEngine, StatusBar } from "@/components/sheets/chrome/StatusBar";
import { ColumnMenu, type MenuAnchor } from "@/components/sheets/ColumnMenu";
import { ColumnsPanel, FilterChips, type ColumnActions } from "@/components/sheets/ColumnsPanel";
import { AddCalcColumn } from "@/components/sheets/calc/AddCalcColumn";
import { BrokenFormulas } from "@/components/sheets/calc/BrokenFormulas";
import { addCalcColumn, calcNameError, canAddCalc, deleteCalcColumn, renameCalcColumn, resolveCalcRejection, setCalcFormula } from "@/components/sheets/calc/calcOps";
import { useFormulaTools } from "@/components/sheets/calc/formulaTools";
import { WorkbookFormulaBar } from "@/components/sheets/shell/WorkbookFormulaBar";
import { formatAddress, type Jump } from "@/components/sheets/shell/nameBoxParse";
import { OpenSourceDialog, type PickWords } from "@/components/sheets/dialogs/OpenSourceDialog";
import type { SelectionStats } from "@/components/sheets/grid/sheet/SheetCellSource";
import type { JumpRequest } from "@/components/sheets/grid/sheet/SheetTabGrid";
import { SheetTabPane } from "@/components/sheets/grid/sheet/SheetTabPane";
import { ChartPane } from "@/components/sheets/viz/ChartPane";
import { dropIdleSources, refreshSources, seedSource } from "@/components/sheets/viz/linking";
import { DashboardWarnings, workbookDashboards } from "@/components/sheets/viz/DashboardWarnings";
import { PivotTabPane } from "@/components/sheets/viz/PivotTabPane";
import { useRunQueue } from "@/components/sheets/viz/useRunQueue";
import { insertChartTab, insertPivotTab } from "@/components/sheets/viz/vizTabs";
import type { KeptRow, SheetOps, UseSheetOpsOptions } from "@/components/sheets/grid/sheet/useSheetOps";
import { ContentReadError, latestContent } from "@/components/sheets/doc/duplicateSheetTab";
import { TabStrip } from "@/components/sheets/TabStrip";
import { useFocusAfterMenu } from "@/components/sheets/useFocusAfterMenu";
import { ExportToast } from "@/components/sheets/export/ExportToast";
import { useExportJobs } from "@/components/sheets/export/useExportJob";
import { ImportPreviewDialog } from "@/components/sheets/import/ImportPreviewDialog";
import { ImportToast, type ImportedFile } from "@/components/sheets/import/ImportToast";
import { IMPORT_ACCEPT, useImport } from "@/components/sheets/import/useImport";
import { isSaved } from "@/components/sheets/import/pendingImport";
import { isTextEntry, tabStep } from "@/components/sheets/tabKeys";
import { OpenNotices } from "@/components/sheets/OpenNotices";
import { SourceForbidden } from "@/components/sheets/SourceForbidden";
import { isWindowLimit, isWindowUnavailable, NOTHING_ORDERABLE_TEXT, sheetErrorText, sortRefusal, unsortableText, WORKBOOK_TOO_LARGE_TEXT } from "@/components/sheets/sheetErrors";
import { useSidePanel, GRID_TEST_ID, type PanelKind } from "@/components/sheets/shell/panels";
import { SidePanel } from "@/components/sheets/shell/SidePanel";
import { WorkbookTitle } from "@/components/sheets/shell/WorkbookTitle";
import { VersionHistory } from "@/components/sheets/VersionHistory";
import { copyNotice, type CopyNotice } from "@/components/sheets/copyNotice";
import {
  addFilter,
  addTab,
  columnTitle,
  duplicateTab,
  moveColumn,
  moveTab,
  newSheetTab,
  newTabKey,
  patchTab,
  defaultTabName,
  removeFilter,
  removeTabWithDependents,
  dataTabsOf,
  sessionTabsOf,
  dependentsOf,
  objectReaders,
  leavingWith,
  renameTab as renamedTab,
  addDrillTab,
  setColumnProp,
  setFrozen,
  setSort,
  sortFilterKey,
  tabByKey,
  tabKind,
  takenIds,
  takenNames,
  removeTab,
  uniqueTabName,
  validateTabName,
  viewColumns,
} from "@/components/sheets/doc/docOps";
import { editTable, fillTable, findObject, footprintOf, tableObjects, tablesOverCells, tableTab, unfilled, type TableObject as TableObjectDoc } from "@/components/sheets/doc/objects";
import { LiveTables } from "@/components/sheets/objects/liveTables";
import { optionsTable } from "@/components/sheets/objects/optionsAction";
import { TablePane } from "@/components/sheets/objects/TablePanel";
import { TableStatus } from "@/components/sheets/objects/TableStatus";
import { RefreshSection } from "@/components/sheets/refresh/RefreshSection";
import { StepStore, StepStores } from "@/components/sheets/doc/stepStore";
import { redoFrom, undoFrom } from "@/components/sheets/doc/docHistory";
import { useInsertTable } from "@/components/sheets/objects/useInsertTable";
import type { InsertPlace } from "@/components/sheets/objects/insertTable";
import { FillTablePane } from "@/components/sheets/objects/FillTablePane";
import { useTableEdits, type ChangeTable } from "@/components/sheets/objects/useTableEdits";
import { DeleteObjectDialog } from "@/components/sheets/objects/DeleteObjectDialog";
import { askObjects } from "@/components/sheets/objects/objectEdit";
import { InsertPivotDialog, type PivotPlaceChoice } from "@/components/sheets/objects/pivot/InsertPivotDialog";
import { PivotObjectPane } from "@/components/sheets/objects/pivot/PivotObjectPane";
import type { PivotObject } from "@/components/sheets/objects/pivot/pivotParts";
import type { PivotDrill } from "@/components/sheets/objects/pivot/usePivotHost";
import { useObjectEdits } from "@/components/sheets/objects/useObjectEdits";
import { useInsertObject } from "@/components/sheets/objects/useInsertObject";
import { ChartObjectPane } from "@/components/sheets/objects/chart/ChartObjectPane";
import type { ChartChoice } from "@/components/sheets/objects/chart/insertChart";
import { chartFrame } from "@/components/sheets/objects/chart/chartKeys";
import type { ChartObjectDoc } from "@/components/sheets/objects/chart/chartOps";
import type { ChartSelect } from "@/components/sheets/objects/chart/useChartHost";
import { chartAnchor, chartFrom, insertChartObject, withChartSheet } from "@/components/sheets/objects/chart/insertChart";
import { rangeStartParams } from "@/components/sheets/viz/rangeChart";
import { BackToSheetDialog } from "@/components/sheets/objects/chart/BackToSheetDialog";
import { RANGE_REST_MS, refreshRangeCharts } from "@/components/sheets/objects/chart/RangeCharts";
import { ChartSheetPane } from "@/components/sheets/objects/chart/ChartSheetPane";
import { backPlaces, homeOf, moveBack, moveToOwnSheet, ownSheetChart } from "@/components/sheets/objects/chart/ownSheet";
import { chartSourceTabs, resolveChartSource } from "@/components/sheets/viz/chartSource";
import { useInsertPivot } from "@/components/sheets/objects/pivot/useInsertPivot";
import { withPivotSheet } from "@/components/sheets/objects/pivot/insertPivot";
import { insertTableChoice } from "@/components/sheets/objects/insertChoice";
import type { EnterRequest } from "@/components/sheets/objects/useEnterTable";
import { FORMAT_CHOICES } from "@/components/sheets/doc/formatCell";
import { hostKey } from "@/components/sheets/doc/viewedTab";
import { useWorkbookEditor, type SaveStatus, type WorkbookEditorCoedit } from "@/components/sheets/doc/useWorkbookEditor";
import { forgetWorkbook } from "@/components/sheets/collab/forgetWorkbook";
import { clearUnsentWorkbook, loadUnsent, onUnsentChange, reopenUnsent, saveUnsent, shutUnsent, splitByTab, entriesOf, type Unsent } from "@/components/sheets/collab/unsentStore";
import { useActiveTab } from "@/components/sheets/collab/useActiveTab";
import { useWorkbookLive } from "@/components/sheets/collab/useWorkbookLive";
import { PresenceAvatars } from "@/components/sheets/coedit/PresenceAvatars";
import { usePresenceRoster, usePresenceSender, usePresenceStore, type PresenceEntry } from "@/components/sheets/coedit/presenceStore";
import { CoeditWorkbookBanner } from "@/components/sheets/coedit/CoeditBanner";
import { headerStatus, type CellsState } from "@/components/sheets/grid/sheet/cellsState";
import { createCoeditBus, CoeditRegistry, useCoeditWorkbook, type CoeditWorkbookKept, type CoeditWorkbookSnapshot } from "@/components/sheets/coedit/useCoedit";
import { splitOpsByKind } from "@/components/sheets/coedit/docOps";
import { COEDIT_GATE } from "@/components/sheets/collab/gate";
import { createCommentsClient, useComments } from "@/components/sheets/collab/comments/useComments";
import { THREAD_GONE_TEXT, useLinkedThread } from "@/components/sheets/collab/comments/linkedThread";
import { commentMarks, NO_MARKS } from "@/components/sheets/collab/comments/commentMarkers";
import { hostCanvas } from "@/components/sheets/objects/hostCanvas";
import type { CommentTarget } from "@/components/sheets/collab/comments/CommentsPanel";
import { RowSessions } from "@/components/sheets/collab/comments/RowSessions";
import { activeTable, RowCommentsProvider, useRowState, useRowStore } from "@/components/sheets/collab/comments/rowStore";
import { columnLetter } from "@/components/sheets/grid/theme/sheetTheme";
import { EditControlBar } from "@/components/sheets/collab/EditControlBar";
import { EditRequestBanner } from "@/components/sheets/collab/EditRequestBanner";
import { MergeNotice } from "@/components/sheets/collab/MergeNotice";
import { useEditLease, useGateProxy } from "@/components/sheets/collab/useEditLease";
import type { SheetCellSource } from "@/components/sheets/grid/sheet/SheetCellSource";
import type { CopyOutcome } from "@/components/sheets/grid/clipboard/copySelection";
import { SheetGrid, type SheetGridHandle } from "@/components/sheets/grid/SheetGrid";
import { ServerWindowSource } from "@/components/sheets/grid/source/ServerWindowSource";
import { useTheme } from "@/components/theme-provider";
import { Button } from "@/components/ui/button";
import { useAuth } from "@/auth/useAuth";
import { canManageWorkbook } from "@/lib/sheetPermissions";
import { Progress } from "@/components/ui/progress";
import { Skeleton } from "@/components/ui/skeleton";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { errorText } from "@/lib/errorText";
import { cn } from "@/lib/utils";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";
import { copyTextOf, describeOps } from "@/components/sheets/collab/reapply";
import { tabOf } from "@/components/sheets/grid/sheet/opTab";

// The comments pane loads on demand (spec §10): nobody who never opens it downloads it.
const CommentsPane = lazy(() => import("@/components/sheets/collab/comments/CommentsPane"));
const ShareDialog = lazy(() => import("@/components/sharing/ShareDialog").then(m => ({ default: m.ShareDialog })));

const STATUS_TEXT: Record<Exclude<SaveStatus, "conflict">, string> = {
  too_large: WORKBOOK_TOO_LARGE_TEXT,
  saved: "Saved",
  dirty: "Unsaved changes",
  saving: "Saving…",
  offline: "Not saved: reconnecting",
  readonly: "View only",
  locked: "Someone else is editing, so this change was not saved.",
};

/** The one-editor kept text of a workbook whose sheet panes are not on screen, one list per sheet tab. */
function oneEditorKept(stored: Unsent | null, activeTab: string, tabNames: Record<string, string>): CoeditWorkbookKept[] {
  if (stored === null) return [];
  const byTab = new Map<string, CellOp[]>();
  for (const entry of entriesOf(stored)) {
    const tab = tabOf(entry.op) ?? activeTab;
    const ops = byTab.get(tab);
    if (ops === undefined) byTab.set(tab, [entry.op]);
    else ops.push(entry.op);
  }
  return [...byTab].map(([tab, ops]) => ({
    tab,
    name: tabNames[tab] ?? tab,
    kept: {
      rows: describeOps(ops).map((row): KeptRow => ({ ...row, tab: "", now: "" })),
      total: ops.reduce((n, op) => n + (op.op === "set_range" ? op.inputs.reduce((m, row) => m + row.length, 0) : 1), 0),
      copyText: copyTextOf(ops),
      canReapply: false,
      why: null,
    },
  }));
}

function withOneEditorKept(base: CoeditWorkbookSnapshot, extra: CoeditWorkbookKept[]): CoeditWorkbookSnapshot {
  if (extra.length === 0) return base;
  const kept = [...base.kept];
  for (const item of extra) {
    const at = kept.findIndex(entry => entry.tab === item.tab);
    if (at < 0) {
      kept.push(item);
      continue;
    }
    const first = kept[at]!;
    kept[at] = {
      ...first,
      name: first.name ?? item.name,
      kept: {
        rows: [...first.kept.rows, ...item.kept.rows],
        total: first.kept.total + item.kept.total,
        copyText: [first.kept.copyText, item.kept.copyText].filter(text => text !== "").join("\n"),
        canReapply: false,
        why: first.kept.why ?? item.kept.why,
      },
    };
  }
  return { ...base, kept, unsent: base.unsent === true || kept.length > 0 };
}

/** The source dialog when it adds a table to a sheet; `filledBy` is the table the open sheet is full of. */
function tableWords(filledBy: { name: string } | null): PickWords {
  const where = filledBy === null ? "The table goes in at the selected cell." : `“${filledBy.name}” fills this sheet, so the table goes on a new sheet.`;
  return { title: "Insert a connected table", description: `Choose the data the table shows. ${where} It stays read-only and follows its source.`, noun: "table", nameLabel: "Table name", submit: "Insert", submitting: "Inserting…" };
}

const GRIDLINES_KEY = "egret.sheets.gridlines";
const DOCS_URL = "https://egret-data.github.io/docs/platform/explore/sheets";


const NO_SELECTION: GridSelection = { columns: CompactSelection.empty(), rows: CompactSelection.empty() };

function cellSelection(col: number, row: number): GridSelection {
  return {
    current: { cell: [col, row], range: { x: col, y: row, width: 1, height: 1 }, rangeStack: [] },
    columns: CompactSelection.empty(),
    rows: CompactSelection.empty(),
  };
}

/** By name: an `AbortError` DOMException need not be an `Error` of this realm (jsdom's is not). */
/** Whether a drag carries files from the desktop (not text or a tab being moved). */
function draggingFiles(data: Pick<DataTransfer, "types"> | null): boolean {
  return data !== null && Array.from(data.types ?? []).includes("Files");
}

function isAbort(error: unknown): boolean {
  return typeof error === "object" && error !== null && (error as { name?: unknown }).name === "AbortError";
}

function prefersDark(theme: string): boolean {
  if (theme === "dark") return true;
  return theme === "system" && typeof window.matchMedia === "function" && window.matchMedia("(prefers-color-scheme: dark)").matches;
}

/**
 * The server is still building the window index a sort needs: a bar that fills with the reported progress,
 * or moves without a figure until the first one arrives. No time estimate: the build reports none.
 */
function BuildingBar({ progress }: { progress: number }) {
  const percent = Math.round(progress * 100);
  const known = progress > 0;
  return (
    <div className="flex items-center gap-3 border-b px-3 py-1 text-sm text-muted-foreground">
      <Progress
        aria-label="Preparing rows"
        value={known ? percent : null}
        className="h-1.5 max-w-48"
      />
      <span>{known ? `Preparing rows… ${percent}%` : "Preparing rows…"}</span>
    </div>
  );
}

function RetryButton({ onClick }: { onClick: () => void }) {
  return (
    <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs" onClick={onClick}>
      Retry
    </Button>
  );
}

function BackLink({ ws }: { ws: string }) {
  return (
    <Link to={`/explore/${ws}/sheets`} className="mb-2 inline-flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground">
      <ArrowLeft aria-hidden className="h-4 w-4" /> Sheets
    </Link>
  );
}

/** The workbook screen: loads the workbook, then hands it to the editor; the live view's "revoked" and "trashed" end it for good. */
/** How many cells of standard size a new chart reaches over, to scroll to all of it. */
const CHART_REACH = { rows: 14, cols: 3 };
/** The jump that selects the cell a chart begins on and brings that cell in; the chart itself is brought in as it takes the focus. */
const chartJump = (object: string, { r, c }: Anchor) => ({ r0: r, c0: c, r1: r, c1: c, object, reveal: { r0: r, c0: c, r1: r, c1: c }, near: true });

export default function SheetView() {
  const { workspace: ws = "", id = "" } = useParams();
  const [closed, setClosed] = useState<{ ws: string; id: string; why: "revoked" | "trashed" } | null>(null);
  const { me } = useAuth();
  const userId = me?.user_id ?? null;
  const onClosed = useCallback(
    (why: "revoked" | "trashed") => {
      // Before the sentence is on the page: no kept text of this workbook stays in this browser, and none comes back.
      if (userId !== null) shutUnsent(userId, id);
      setClosed({ ws, id, why });
    },
    [ws, id, userId],
  );
  if (closed !== null && closed.ws === ws && closed.id === id) return <WorkbookClosed ws={ws} id={id} why={closed.why} />;
  return <WorkbookLoader ws={ws} id={id} onClosed={onClosed} />;
}

/**
 * Access taken away or the workbook trashed (the live view heard it): a full message. The loader and the workbook are gone
 * from the tree first (nothing watches their queries any more), and then everything of the workbook is dropped from the cache.
 */
function WorkbookClosed({ ws, id, why }: { ws: string; id: string; why: "revoked" | "trashed" }) {
  const queryClient = useQueryClient();
  useEffect(() => {
    forgetWorkbook(queryClient, ws, id);
  }, [queryClient, ws, id]);
  return (
    <PageContainer>
      <BackLink ws={ws} />
      <p role="alert" className="rounded-md border px-3 py-2 text-sm text-muted-foreground" data-name="workbook-closed">
        {why === "revoked" ? "You no longer have access to this workbook." : "This workbook was moved to Trash."}
      </p>
    </PageContainer>
  );
}

function WorkbookLoader({ ws, id, onClosed }: { ws: string; id: string; onClosed: (why: "revoked" | "trashed") => void }) {
  const query = useSheetsGetWorkbook(ws, id, { query: { retry: false, refetchOnWindowFocus: false } });
  const workbook = query.data && "name" in (query.data.data as object) ? (query.data.data as Workbook) : null;
  // S5 §10: `?comment={thread}` opens that thread. A thread the person cannot see, or one that is gone, shows only the §7.4
  // sentence: nothing of the workbook, not even its name.
  const [params] = useSearchParams();
  const linked = useLinkedThread(ws, id, params.get("comment"));

  if (linked.status === "gone") {
    return (
      <PageContainer>
        <BackLink ws={ws} />
        <p role="alert" className="rounded-md border px-3 py-2 text-sm text-muted-foreground" data-name="comment-gone">
          {THREAD_GONE_TEXT}
        </p>
      </PageContainer>
    );
  }
  if (query.isError) {
    return (
      <PageContainer>
        <BackLink ws={ws} />
        {isSheetsNotEnabled(query.error) ? (
          <p role="alert" className="rounded-md border px-3 py-2 text-sm text-muted-foreground">
            Egret Sheets is not turned on for this workspace.
          </p>
        ) : (
          <p role="alert" className="text-sm text-destructive">
            {errorText(query.error, "Failed to load the workbook.")}
          </p>
        )}
      </PageContainer>
    );
  }
  if (query.isLoading || workbook === null || linked.status === "loading") {
    return (
      <PageContainer>
        <BackLink ws={ws} />
        <Skeleton className="h-8 w-64" />
        <Skeleton className="mt-4 h-[320px] w-full" />
      </PageContainer>
    );
  }
  return (
    <RowCommentsProvider>
      <Workbench ws={ws} workbook={workbook} etag={query.data?.headers?.get("etag") ?? null} onClosed={onClosed} linkedThread={linked.status === "ok" ? linked.thread : null} />
    </RowCommentsProvider>
  );
}

interface OpenNoticesState {
  tab: string;
  warnings: readonly TabWarning[];
  dismissed: readonly string[];
}

interface OpenState {
  source: ServerWindowSource;
  meta: SheetColumnMeta[] | null;
  asOf: string | null;
  error: unknown;
}

/** A random id for this browser tab's live view, so the server can tell two tabs of one person apart. */
function newClientId(): string {
  return typeof crypto !== "undefined" && typeof crypto.randomUUID === "function" ? crypto.randomUUID() : `c-${Math.random().toString(36).slice(2)}${Date.now().toString(36)}`;
}

function Workbench({
  ws,
  workbook,
  etag,
  onClosed,
  linkedThread = null,
}: {
  ws: string;
  workbook: Workbook;
  etag: string | null;
  onClosed: (why: "revoked" | "trashed") => void;
  /** The thread a `?comment=` link named, once read: the pane opens on it. */
  linkedThread?: CommentThread | null;
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const can = useWorkspacePermission();
  const canWrite = can("sheet:write");
  const { me } = useAuth();
  // Trash follows the spec's API table (as the Sheets list does): the owner, or a sheet:manage holder; not every editor.
  const canTrash = canManageWorkbook(workbook, me, can("sheet:manage"));
  // The share routes ask for sheet:manage alone, to read the list as much as to change it: the workbook's creator gets a 403 too.
  const canShare = can("sheet:manage");
  const [shareOpen, setShareOpen] = useState(false);
  const { theme } = useTheme();
  const { trash, duplicate: copyWorkbook } = useWorkbookMutations(ws);
  const id = workbook.id;

  // `?tab=` opens a sheet, or the sheet of an object (a dashboard tile's chart).
  const [params, setParams] = useSearchParams();
  const askedTab = params.get("tab");
  // `?object=` also goes to the object on that sheet (below); the workbook opens there at once, not on another sheet first.
  const linkedObject = params.get("object");
  // The edit lease (spec §4) is built after the editor and the ops, which it needs to save; they reach it through this gate.
  const leaseGate = useGateProxy();
  const sheetOps = useRef<SheetOps | null>(null);
  const coeditRef = useRef(false);
  const [coeditSteps] = useState(() => new StepStore());
  // Document changes made while the open sheet is still loading wait for its queue.
  const opsWaiting = useRef<((ops: SheetOps) => void)[]>([]);
  // What the server said about a document change it did not take.
  const [docRefusal, setDocRefusal] = useState<string | null>(null);
  const coeditEditor = useMemo<WorkbookEditorCoedit>(
    () => ({
      active: () => coeditRef.current,
      onDocOps: async ops => {
        setDocRefusal(null);
        try {
          let reply: unknown;
          for (const run of splitOpsByKind(ops)) {
            const current = sheetOps.current ?? (await new Promise<SheetOps>(resolve => opsWaiting.current.push(resolve)));
            reply = await current.change(run);
          }
          return reply;
        } catch (error) {
          setDocRefusal(`That change was not saved. ${errorText(error)}`);
          throw error;
        }
      },
    }),
    [],
  );
  const streamRevRef = useRef<number | null>(null);
  const editor = useWorkbookEditor({
    ws,
    workbook,
    canWrite,
    etag,
    gate: leaseGate.gate,
    coedit: coeditEditor,
    streamRev: () => streamRevRef.current,
    openTab: linkedObject ?? askedTab,
    onSaved: () => {
      sheetOps.current?.noteSave();
      void queryClient.invalidateQueries({ queryKey: getSheetsListVersionsQueryKey(ws, id) });
    },
  });
  const { value, saved, edit: editRaw, look, replay } = editor;
  const valueRef = useRef(value);
  useEffect(() => {
    valueRef.current = value;
  });
  useEffect(() => {
    if (askedTab === null) return;
    const host = hostKey(valueRef.current.doc, askedTab);
    if (host !== null) look(host);
    // Once: after that the person's own choice counts, also when the page is loaded again.
    setParams(now => {
      const next = new URLSearchParams(now);
      next.delete("tab");
      return next;
    }, { replace: true });
  }, [askedTab, look, setParams]);
  const layoutRevNow = useCallback(() => editor.shownRevs().layout_rev, [editor]);
  // `sheetOps`, the open sheet tab's ops: its undo stack is the one the toolbar and Ctrl+Z use, so a document change made while a sheet tab is
  // open goes on it too (spec §9). A change that also goes to another sheet (one added or copied), or one coalesced into the previous (typing a name), stays in
  // the document's own history.
  const [sheetUndo, setSheetUndo] = useState({ canUndo: false, canRedo: false });
  const [opsReadOnly, setOpsReadOnly] = useState<string | null>(null);
  const applyingDocStep = useRef(false);
  const dataOpen = useRef(false);
  const [paneCells, setPaneCells] = useState<CellsState>(null);
  const [oneEditorUnsent, setOneEditorUnsent] = useState<Unsent | null>(null);
  // Co-edit writes still waiting for their answer while the setting goes off: the header may not say Saved yet.
  const [drainingCount, setDrainingCount] = useState(0);
  const onOps = useCallback((ops: SheetOps | null) => {
    sheetOps.current = ops;
    setSheetUndo({ canUndo: ops?.canUndo === true, canRedo: ops?.canRedo === true });
    setOpsReadOnly(ops?.readOnly ?? null);
    if (ops !== null) for (const resolve of opsWaiting.current.splice(0)) resolve(ops);
  }, []);
  // One Reload for both banners: with a sheet tab open, its ops re-read the workbook through the editor and re-open the session,
  // so the workbook banner and the tab's own banner clear together; with none open, the editor reloads alone.
  /** The sheet on screen: the one looked at, or the next one when somebody deleted that. */
  const activeKeyRef = useRef("");
  const reloadAll = useCallback(() => {
    const ops = sheetOps.current;
    if (ops === null) void editor.reload();
    else ops.reload();
    // The open pivot or chart holds a session of the old data: open the tab it reads again (a data tab, or the sheet of a range
    // chart) so it re-runs (spec §8). Only that tab: every open writes an audit row, so the workbook's other sources are left alone.
    const doc = valueRef.current.doc;
    void refreshSources(queryClient, ws, id, sessionTabsOf(doc, activeKeyRef.current));
  }, [editor, queryClient, ws, id]);
  const [tabNotice, setTabNotice] = useState<string | null>(null);
  // The live view (spec §6): the stream only says that something moved; this reader re-reads through its own routes.
  const [clientId] = useState(newClientId);
  // Presence of the other browser tabs: off until `useWorkbookLive` hears `EditState.mode = coedit`.
  const presenceStore = usePresenceStore(clientId, me?.user_id ?? null);
  const [editingNow, setEditingNow] = useState(false);
  const sheetSource = useRef<SheetCellSource | null>(null);
  const onSource = useCallback((source: SheetCellSource | null) => {
    sheetSource.current = source;
  }, []);
  const cellDraft = useRef(false);
  const onEditing = useCallback((editing: boolean) => {
    cellDraft.current = editing;
    // With co-editing off nothing sends or draws this; keeping it out of state saves SheetView two renders per edit.
    if (coeditRef.current) setEditingNow(prev => (prev === editing ? prev : editing));
  }, []);
  const reloadAllRef = useRef(() => {});
  const refreshScheduledRef = useRef<() => Promise<"done" | "busy">>(async () => "done");
  const editorStatusRef = useRef<SaveStatus>("saved");
  const liveShown = useRef({ rev: 0, layout_rev: 0, doc_rev: 0, tabKind: "data" as "sheet" | "data" | "other" });
  /** The revision of another person's change that the cells on screen have; the editor's own moves with this person's writes and re-opens only. */
  const heardRev = useRef({ id, rev: 0 });
  const onCellsLive = useCallback(async (rev: number): Promise<"done" | "busy"> => {
    const source = sheetSource.current;
    if (source === null) return "busy";
    const ops = sheetOps.current;
    if (ops !== null && (!ops.settled() || ops.problem !== null)) return "busy";
    const newStyle = await source.refreshVisible();
    heardRev.current = { id, rev };
    // A look the open session has not got can only come with a re-open.
    if (newStyle) {
      // The re-open would drop a cell the reader is typing in: wait for the commit, then it opens.
      if (cellDraft.current) return "busy";
      reloadAllRef.current();
    }
    return "done";
  }, [id]);
  const onReopenLive = useCallback(async (): Promise<"done" | "busy"> => {
    const ops = sheetOps.current;
    const own = editorStatusRef.current;
    // A cell the reader is typing in lives only in the grid: a re-open would drop it, so wait until it is committed or cancelled.
    if (cellDraft.current) return "busy";
    if ((ops !== null && (!ops.settled() || ops.problem !== null)) || own === "dirty" || own === "saving" || own === "offline" || own === "conflict" || own === "too_large") return "busy";
    reloadAllRef.current();
    return "done";
  }, []);
  const onDocStep = useCallback<NonNullable<UseSheetOpsOptions["onDocStep"]>>(
    (direction, step) => {
      type Kept = ReturnType<Parameters<typeof editRaw>[0]>;
      const [from, to] = (direction === "undo" ? [step.after, step.before] : [step.before, step.after]) as [Kept, Kept];
      // Made on the document as it is: this step may be from an earlier visit of the sheet, and object ops moved on since.
      const target = replay(from, to);
      const apply = (doc: typeof target) => {
        applyingDocStep.current = true;
        try {
          // The mixed stack owns this step: the editor's history follows it without recording it a second time.
          editRaw(() => doc, { now: true, replace: true });
        } finally {
          applyingDocStep.current = false;
        }
      };
      // A sheet tab this step brings back carries the content ref the document held when the step was recorded; cell ops since then
      // moved the server's, so take the server's before putting the tab back (the old ref is still stored, and would bring old content).
      const present = valueRef.current.doc.tabs ?? [];
      // (A sheet one table fills has no cells to lose.)
      const back = (target.doc.tabs ?? []).filter(t => tabKind(t) === "sheet" && fillTable(t) === null && !present.some(p => p.key === t.key));
      if (back.length === 0) {
        apply(target);
        return;
      }
      void (async () => {
        try {
          const reply = await sheetsGetWorkbook(ws, id);
          if (reply.status !== 200) throw new Error("workbook not read");
          const held = reply.data.doc.tabs ?? [];
          // A tab the server no longer holds has no current ref to read, and the recorded one may be older than cell ops it took: do not restore it on a guess.
          const lost = back.filter(t => !held.some(h => h.key === t.key));
          if (lost.length > 0) {
            setTabNotice(`${lost.map(t => t.name).join(", ")} was not restored: the server no longer holds its content.`);
            return;
          }
          apply({ ...target, doc: { ...target.doc, tabs: (target.doc.tabs ?? []).map(t => (back.includes(t) ? { ...t, content: held.find(h => h.key === t.key)!.content } : t)) } });
          setTabNotice(null);
        } catch {
          setTabNotice(`${back.map(t => t.name).join(", ")} was not restored: its latest content could not be read.`);
        }
      })();
    },
    [editRaw, replay, id, ws],
  );
  const edit = useCallback<typeof editRaw>(
    (change, options) => {
      editRaw(change, {
        ...options,
        // A change that goes on the sheet tab's stack is not also a step of the document's own history.
        replace: (before, after) => {
          const ops = sheetOps.current;
          // On a data tab (a sheet one table fills) they stay in the document's own, as they do at schema 1, and can be undone from any tab.
          if (ops === null || dataOpen.current || applyingDocStep.current || options?.coalesce !== undefined || before.doc.active_tab !== after.doc.active_tab) return false;
          ops.recordDocStep(before, after);
          return true;
        },
      });
    },
    [editRaw],
  );
  // What the editor of a pivot on a sheet changed, until it is sent.
  const objectEdits = useObjectEdits({ docNow: editor.docNow, ops: () => sheetOps.current, gate: leaseGate.gate });
  const { flush: flushEdits, pending: editsPending } = objectEdits;
  useUnsavedChangesWarning(objectEdits.waiting || editor.status === "dirty" || editor.status === "saving" || editor.status === "offline" || editor.status === "conflict" || editor.status === "too_large");

  const gridHandle = useRef<SheetGridHandle | null>(null);
  // When the menu or a dialog closes, focus goes back to the grid at once. A pick that changes the session (sort, filter) also
  // swaps the grid for a skeleton while the new session opens, so for that pick a claim waits for the new grid and hands it the
  // focus. The claim lives while the session is pending, and ends as soon as the user moves focus or the pointer outside the grid.
  const refocusClaim = useRef(false);
  const menuFromGrid = useRef(false);
  const pickChangesSession = useRef(false);
  // The pick sends the focus to the formula box: closing the menu must not take it to the grid.
  const pickEditsFormula = useRef(false);
  const gridArea = useRef<HTMLDivElement | null>(null);
  const giveFocusToGrid = useCallback(() => gridHandle.current?.focus(), []);
  const afterMenu = useFocusAfterMenu(giveFocusToGrid);
  const sidePanel = useSidePanel();
  const historyOpen = sidePanel.panel?.kind === "history";
  const [condHost, setCondHost] = useState<HTMLElement | null>(null);
  const columnsOpen = sidePanel.panel?.kind === "columns";
  const vizPanelOpen = sidePanel.panel?.kind === "pivot" || sidePanel.panel?.kind === "chart";
  const togglePanel = (kind: PanelKind) => (sidePanel.panel?.kind === kind ? sidePanel.close() : sidePanel.open({ kind, tabKey: kind === "pivot" || kind === "chart" ? (sheetGridRef.current?.pivot?.id ?? (sheetGridRef.current?.object?.type === "chart" ? sheetGridRef.current.object.id : activeKey)) : undefined }));
  // Where a pivot or chart tab's editor is drawn: the body of the side panel while it shows this tab's editor.
  const [editorHost, setEditorHost] = useState<HTMLElement | null>(null);
  const [optionsId, setOptionsId] = useState<string | null>(null);
  const [menu, setMenu] = useState<({ id: string } & MenuAnchor) | null>(null);
  const menuNow = useRef(menu);
  useLayoutEffect(() => {
    menuNow.current = menu;
  });
  // Why the last sort was undone, said inside the column menu it was picked from.
  const [menuNotice, setMenuNotice] = useState<{ column: string; text: string } | null>(null);
  // Said under the toolbar when an undone sort was not picked from a column menu (the Columns panel, a saved doc).
  const [sortNotice, setSortNotice] = useState<string | null>(null);
  // Columns the server refused to sort by: their type has no order, so Sort is disabled for them from then on.
  const [unsortable, setUnsortable] = useState<ReadonlySet<string>>(() => new Set());
  // The sort pick that made the current session, so a refusal can put the sort back as it was.
  const sortAttempt = useRef<{ column: string; previous: SortSpec[]; anchor: MenuAnchor | null } | null>(null);
  // A Retry after a retryable 503 opens a fresh session over the same saved tab.
  const [retries, setRetries] = useState(0);
  // A load error belongs to the session it came from; a new session starts clean.
  const [failedLoad, setFailedLoad] = useState<{ source: ServerWindowSource; error: unknown } | null>(null);

  const docActive = value.doc.active_tab ?? value.doc.tabs?.[0]?.key ?? "";
  const docTabs = value.doc.tabs ?? [];
  // Another editor deleted the open tab (a re-open brought the new list): the reader moves to the next one and is told.
  const { activeKey, notice: movedNotice } = useActiveTab(docTabs, docActive);
  const hostTab = tabByKey(value.doc, activeKey);
  // A sheet one table fills (schema 2; every data tab becomes one) is drawn and used as a data tab: `tab` is that table, shaped as
  // one, and `dataKey` is what its rows are read by. What changes it is an op on the sheet instead of a save of the document.
  const tableEdits = useTableEdits({ docNow: editor.docNow, ops: () => sheetOps.current, gate: leaseGate.gate });
  const filled = fillTable(hostTab);
  /** The chart that has the open sheet to itself: there are no cells to show or to select. */
  const ownChart = ownSheetChart(hostTab);
  const shownFill = filled === null ? null : tableEdits.shown(filled);
  const tab = useMemo(() => (shownFill === null ? hostTab : tableTab(shownFill)), [hostTab, shownFill]);
  const dataKey = filled?.id ?? activeKey;
  useEffect(() => {
    dataOpen.current = filled !== null || ownChart !== null;
  });
  // One undo stack per sheet while the workbook is open, whatever draws it; coming back to a sheet finds its steps again.
  const [stores] = useState(() => new StepStores());
  const steps = stores.of(activeKey);
  useEffect(() => {
    stores.enter(activeKey, layoutRevNow());
    return () => stores.leave(activeKey, layoutRevNow());
  }, [activeKey, layoutRevNow, stores]);
  // Leaving the sheet does not wait for the person to rest.
  useEffect(() => () => void flushEdits(), [activeKey, flushEdits]);
  const copyOrigin = useMemo(() => ({ ws, workbook: id, tab: dataKey, kind: "data" as const }), [ws, id, dataKey]);
  const savedHost = tabByKey(saved.doc, activeKey);
  const savedFill = fillTable(savedHost);
  const savedTab = useMemo(() => (filled === null ? savedHost : savedFill === null ? undefined : tableTab(savedFill)), [filled, savedHost, savedFill]);
  // A sheet tab has no source to open a session on: SheetTabPane opens it and mounts its cell grid (spec §9).
  const sheetTab = tab !== undefined && tabKind(tab) === "sheet";
  // A pivot or chart tab draws a viz/run result; it has no rows of its own to open (spec §5, §6).
  const vizTab = tab !== undefined && (tabKind(tab) === "pivot" || tabKind(tab) === "chart");
  // A pivot or chart tab opens its editor on arrival; closing it sticks until the tab is left and entered again.
  // The selected range belongs to the tab that reported it: a switch never pairs the new tab with the old selection.
  const [rangeByTab, setRangeByTab] = useState<{ tab: string; range: CellRange | null } | null>(null);
  const sheetRange = rangeByTab !== null && rangeByTab.tab === activeKey ? rangeByTab.range : null;
  // The live view (spec §6): the callbacks read the screen through refs, so the stream is not reopened by a re-render.
  useEffect(() => {
    reloadAllRef.current = reloadAll;
    editorStatusRef.current = editor.status;
    liveShown.current = { rev: editor.currentRev() ?? 0, ...editor.shownRevs(), tabKind: sheetTab && ownChart === null ? "sheet" : vizTab || ownChart !== null ? "other" : "data" };
  });
  const { currentRev: revNow } = editor;
  // The revision as of now, not of the last render: an answer may have come since.
  const getShown = useCallback(() => ({ ...liveShown.current, rev: Math.max(liveShown.current.rev, revNow() ?? 0) }), [revNow]);
  // A 401 on the stream or a poll: the same path a 401 anywhere takes; `me` answers null and the route guard goes to the sign-in page.
  const onUnauthorized = useCallback(() => void queryClient.invalidateQueries({ queryKey: ["me"] }), [queryClient]);
  // Comments (S5 F4): the stream's empty `comments` event and a layout move read the threads again.
  const commentsRefresh = useRef<() => void>(() => undefined);
  const onCommentsLive = useCallback(() => commentsRefresh.current(), []);
  // A chart over cells of a sheet that is not open hears of a change there only from the stream, which does not say where it was.
  const newsTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(newsTimer.current), []);
  const onNews = useCallback(() => {
    clearTimeout(newsTimer.current);
    newsTimer.current = setTimeout(() => refreshRangeCharts(queryClient, ws, id, valueRef.current.doc), RANGE_REST_MS);
  }, [queryClient, ws, id]);
  const coeditBus = useMemo(() => createCoeditBus(), []);
  const live = useWorkbookLive(ws, id, clientId, {
    onNews,
    getShown,
    onCells: onCellsLive,
    onRefresh: () => refreshScheduledRef.current(),
    onReopen: onReopenLive,
    onUnauthorized,
    onComments: onCommentsLive,
    onPresenceMode: coedit => presenceStore?.setEnabled(coedit),
    onPresence: event => presenceStore?.apply(event),
    onEdits: event => coeditBus.edits(event),
    onResync: event => coeditBus.resync(event),
    onHello: () => {
      if (coeditBus.from() !== null) coeditBus.reconnect();
    },
    from: () => coeditBus.from(),
  });
  // Edited together (`EditState.mode` is coedit): only then do presence ui, cursors and sending exist.
  const coedit = live.state?.mode === "coedit";
  useEffect(() => {
    streamRevRef.current = live.state?.rev ?? null;
  }, [live.state?.rev]);
  // The co-edit controllers live above the sheet panes, one per tab for this workbook: switching sheets keeps sending.
  const coeditRegistry = useMemo(
    () => (coedit ? new CoeditRegistry({ client: clientId, bus: coeditBus, ws, workbookId: id, user: me?.user_id ?? null }) : null),
    [coedit, clientId, coeditBus, ws, id, me?.user_id],
  );
  const coeditNow = useRef(coedit);
  coeditNow.current = coedit;
  useEffect(() => {
    if (coeditRegistry === null) return;
    coeditRegistry.restore();
    return () => {
      if (coeditNow.current) coeditRegistry.dispose();
      else {
        setDrainingCount(n => n + 1);
        void coeditRegistry.turnOff().finally(() => setDrainingCount(n => Math.max(0, n - 1)));
      }
    };
  }, [coeditRegistry]);
  const coeditWorkbook = useCoeditWorkbook(coeditRegistry);
  const userId = me?.user_id ?? null;
  // Before any effect that keeps or restores edits: this person may have been closed out of the workbook earlier on this page.
  useLayoutEffect(() => {
    if (userId !== null) reopenUnsent(userId, id);
  }, [userId, id]);
  useEffect(() => {
    if (userId === null) return;
    const read = () => {
      const saved = loadUnsent(userId, id);
      setOneEditorUnsent(saved !== null && saved.ops.length > 0 ? saved : null);
    };
    read();
    return onUnsentChange((user, wb) => {
      if (user === userId && (wb === null || wb === id)) read();
    });
  }, [userId, id]);
  // Write access taken away while people type: the stream's state says so within 30 s, and every open sheet goes read-only.
  useEffect(() => {
    if (coedit && live.state?.can?.edit === false) coeditRegistry?.loseWriteAccess();
  }, [coedit, live.state?.can?.edit, coeditRegistry]);
  // Every pane that writes (cells, a table that fills its sheet, a chart's own sheet) goes through the same kind of queue.
  const coeditMode = coedit ? { enabled: true, client: clientId, bus: coeditBus, registry: coeditRegistry ?? undefined } : undefined;
  const activeSteps = coedit ? coeditSteps : steps;
  const presenceRoster = usePresenceRoster(coedit ? presenceStore : null);
  const sendPresence = usePresenceSender(ws, id, clientId, coedit);
  useEffect(() => {
    coeditRef.current = coedit;
    presenceStore?.setEnabled(coedit);
  }, [presenceStore, coedit]);
  useEffect(() => {
    setEditingNow(coedit ? cellDraft.current : false);
  }, [coedit]);
  useEffect(() => {
    if (!coedit) return;
    sendPresence({ tab: activeKey, sel: sheetTab ? sheetRange : null, editing: sheetTab && editingNow });
  }, [coedit, sendPresence, activeKey, sheetTab, sheetRange, editingNow]);
  const presenceDots = useMemo(() => {
    if (!coedit) return undefined;
    const dots = new Map<string, { names: string[]; color: number }>();
    for (const person of presenceRoster) {
      if (person.tab === null) continue;
      const at = dots.get(person.tab);
      if (at === undefined) dots.set(person.tab, { names: [person.name], color: person.color });
      else at.names.push(person.name);
    }
    return dots;
  }, [coedit, presenceRoster]);
  const rowStore = useRowStore();
  const commentsClient = useMemo(() => (ws === "" || id === "" ? null : createCommentsClient(ws, id)), [ws, id]);
  // Read defensively: a proxy or an older server can answer the edit state with a body of another shape.
  const liveCan = (live.state as { can?: { comment?: unknown } } | null)?.can;
  const liveLayoutRev = (live.state as { layout_rev?: unknown } | null)?.layout_rev;
  // Plan F4: with `can.comment` false the comments UI shows only while the workbook has threads, and then read-only.
  const commentsOn = liveCan?.comment === true;
  const comments = useComments({ client: commentsClient, canComment: commentsOn, layoutRev: typeof liveLayoutRev === "number" ? liveLayoutRev : undefined, rev: () => editor.currentRev() ?? 0 });
  useEffect(() => {
    commentsRefresh.current = () => {
      comments.refresh();
      rowStore?.refresh();
    };
  });
  // This tab's side of the edit lease. `flushAll` is what a hand-over runs first: commit the open cell editor, send the queued
  // ops, save the document (spec §4.4). `syncTo` brings a new holder up to the revision its grant carries before it types.
  const sheetGridRef = useRef<SheetGridApi | null>(null);
  const editorRef = useRef(editor);
  useEffect(() => {
    editorRef.current = editor;
  });
  const flushAll = useCallback(async (): Promise<boolean> => {
    sheetGridRef.current?.commitEditor();
    await flushEdits();
    await sheetOps.current?.idle();
    const saved = await editorRef.current.flushNow();
    return saved && (sheetOps.current?.settled() ?? true);
  }, [flushEdits]);
  const syncTo = useCallback(async (rev: number): Promise<void> => {
    const known = editorRef.current.currentRev();
    if (known !== null && rev <= known) return;
    // A document change that is not saved yet (this very grant is for its save) would be moved into a hidden copy and the screen
    // would show the old document: the save goes out as it is, and if the server is ahead the person gets the conflict banner,
    // which keeps the change visible until they choose Reload.
    if (editorStatusRef.current === "saved") await editorRef.current.reload();
    const source = sheetSource.current;
    // Moved rows or columns, or a look the open session lacks, need a re-open. The grid stays mounted, and what is typed from now on
    // waits for it: `reopen` holds every request from this call on, before the grant lets the first one go.
    if (sheetOps.current?.layoutMoved() === true) void sheetOps.current.reopen();
    else if (source !== null && (await source.refreshVisible())) void sheetOps.current?.reopen();
  }, []);
  const isQuiet = useCallback(() => sheetGridRef.current?.editorOpen() !== true && (sheetOps.current?.settled() ?? true) && !editsPending() && editorStatusRef.current === "saved", [editsPending]);
  const lease = useEditLease({ ws, id, clientId, live: live.state, flushAll, syncTo, isQuiet });
  const bindGate = leaseGate.bind;
  useEffect(() => {
    bindGate(coedit ? COEDIT_GATE : lease.gate);
  }, [bindGate, coedit, lease.gate]);
  // Control is back (or free) and a save was refused meanwhile: send it now.
  const { flushNow } = editor;
  const regained = lease.canEdit;
  const editorLocked = editor.status === "locked";
  useEffect(() => {
    if (regained && editorLocked) void flushNow();
  }, [regained, editorLocked, flushNow]);
  const liveClosed = live.closed;
  useEffect(() => {
    if (liveClosed !== null) onClosed(liveClosed);
  }, [liveClosed, onClosed]);
  // The selected cell of each sheet tab, so a re-open (another editor changed the layout) keeps the reader's place.
  const [placeByTab, setPlaceByTab] = useState<Record<string, { row: number; col: number }>>({});
  useEffect(() => {
    activeKeyRef.current = activeKey;
  });
  const onSheetRange = useCallback((range: CellRange | null) => {
    const key = activeKeyRef.current;
    if (range !== null) setPlaceByTab(m => (m[key]?.row === range.r0 && m[key]?.col === range.c0 ? m : { ...m, [key]: { row: range.r0, col: range.c0 } }));
    setRangeByTab(prev => (prev !== null && prev.tab === key && prev.range === range ? prev : { tab: key, range }));
  }, []);
  const vizKind = tab !== undefined && vizTab ? (tabKind(tab) as "pivot" | "chart") : null;
  // The result header's double-click and Edit button bring the editor back; with it open there is nothing to reopen.
  const reopenEditor = vizPanelOpen || vizKind === null ? undefined : () => sidePanel.open({ kind: vizKind, tabKey: activeKey });
  const { follow: followPanel } = sidePanel;
  // An editor opened for a pivot or chart that is an object of the active sheet stays: its key is the object's id, also when the
  // server moved the workbook to schema 2 under it (the old tab key became that id).
  const panelKey = sidePanel.panel?.tabKey;
  const panelOnSheet = panelKey !== undefined && tab?.objects?.some(o => o.id === panelKey) === true;
  useEffect(() => {
    if (vizKind === null && panelOnSheet) return;
    followPanel(vizKind === null ? null : { kind: vizKind, tabKey: activeKey });
  }, [followPanel, vizKind, activeKey, panelOnSheet]);
  // `viz/run` and drill look the tab up in the saved document: a tab added a moment ago must be saved before it runs.
  const vizPersisted = tab === undefined || (savedTab !== undefined && tabKind(savedTab) === tabKind(tab));
  /** What the source dialog adds: a data tab (schema 1), a table on the sheet, or a sheet one table fills (schema 2's data tab). */
  const [picking, setPicking] = useState<"tab" | "table" | "fill" | null>(null);
  const [coeditNotice, setCoeditNotice] = useState<string | null>(null);
  // The sheet tab's selected range feeds Insert > Chart (a range source); it clears when the tab closes.
  // The same tab's count, sum and average for the status bar.
  const [sheetStats, setSheetStats] = useState<SelectionStats | null>(null);
  const onSheetStats = useCallback(
    (next: SelectionStats | null) => {
            setSheetStats(prev => (prev === next || (prev !== null && next !== null && prev.count === next.count && prev.numeric === next.numeric && prev.sum === next.sum && prev.complete === next.complete) ? prev : next));
    },
    [],
  );
  // "Data as of" per data tab, kept when a pivot or chart reads through that tab.
  const [asOfByTab, setAsOfByTab] = useState<Record<string, string>>({});
  // The steps of the open sheet and the document's own history are one line to the person: the newest goes first.
  const undoNow = useRef<() => void>(() => undefined);
  const undoAny = () => {
    // A change that was not sent yet is the newest: it goes out first, so that it can be redone.
    if (editsPending()) {
      void flushEdits().then(done => done && undoNow.current());
      return;
    }
    if (undoFrom({ undo: sheetOps.current?.undoTop() }, editor.tops()) === "own") void sheetOps.current?.undo();
    else editor.undo();
  };
  useEffect(() => {
    undoNow.current = undoAny;
  });
  const redoAny = () => {
    const next = redoFrom(sheetOps.current === null ? {} : activeSteps.tops, editor.tops());
    if (next === "own") void sheetOps.current?.redo();
    else if (next === "doc") editor.redo();
  };
  // A copy of a sheet tab takes the content the server holds now: cell ops move it and their replies do not say where to.
  const duplicate = async (key: string) => {
    const source = tabByKey(value.doc, key);
    if (source === undefined || tabKind(source) !== "sheet" || fillTable(source) !== null) {
      edit(c => ({ ...c, doc: duplicateTab(c.doc, key) }));
      return;
    }
    setTabNotice(null);
    let content: string | null;
    try {
      content = await latestContent(key, {
        flush: () => (key === activeKey ? (sheetOps.current?.idle() ?? Promise.resolve()) : Promise.resolve()),
        fetchWorkbook: async () => {
          const reply = await sheetsGetWorkbook(ws, id);
          if (reply.status !== 200) throw new Error("workbook not read");
          return reply.data;
        },
      });
    } catch (error) {
      // No silent fallback: the client's ref may be stale, and a copy of it would carry old content.
      if (!(error instanceof ContentReadError)) throw error;
      setTabNotice(`${source.name} was not copied: its latest content could not be read. Try again.`);
      return;
    }
    edit(c => ({ ...c, doc: duplicateTab(c.doc, key, content) }));
  };
  // The server reads sort and filters from the saved tab: a different key is a different session.
  const sessionKey = sortFilterKey(savedTab);

  // What the last open of a tab said about its data; a session that expired is opened again by the source on its own.
  // They belong to the tab on screen: a tab change clears them, and an open that answers after its tab was left is ignored.
  // `dismissed` holds the codes hidden since then: a sort, a filter or an expired session opens the tab again but shows only new ones;
  // Refresh clears it.
  const [notices, setNotices] = useState<OpenNoticesState>({ tab: activeKey, warnings: [], dismissed: [] });
  if (notices.tab !== activeKey) setNotices({ tab: activeKey, warnings: [], dismissed: [] });
  const onNotices = useCallback((opened: { tab: string; warnings?: readonly TabWarning[] }) => setNotices(n => (n.tab === opened.tab ? { ...n, warnings: opened.warnings ?? [] } : n)), []);
  const dismissNotices = (codes: string[]) => {
    setNotices(n => ({ ...n, dismissed: [...n.dismissed, ...codes] }));
    if (sheetGrid === null) giveFocusToGrid();
    else sheetGrid.focus();
  };
  // Null until the first open of the source below has answered.
  const [open, setOpen] = useState<OpenState | null>(null);
  // Only the source on screen speaks: an older one of the same tab (asked before a tab switch and back, a sort, a filter or a
  // Refresh) that answers late is ignored.
  const sourceNow = useRef<ServerWindowSource | null>(null);
  const source = useMemo(() => {
    const made: ServerWindowSource = new ServerWindowSource({
      ws,
      workbookId: id,
      tab: dataKey,
      onOpen: opened => {
        if (sourceNow.current === made) onNotices({ tab: activeKey, warnings: opened.warnings });
        // An expired session is opened again by the source itself: the columns, their masks and the time may have changed since.
        setOpen(before => (before?.source === made && before.meta !== null ? { ...before, meta: opened.columns, asOf: opened.data_as_of } : before));
      },
    });
    return made;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ws, id, dataKey, sessionKey, retries]);
  // Set before the effect below opens it: layout effects run first.
  useLayoutEffect(() => {
    sourceNow.current = source;
  }, [source]);
  const notSaved = filled !== null && savedTab === undefined;
  useEffect(() => {
    // A filled sheet that is not saved yet (a copy just made) has no table to read on the server.
    if (sheetTab || vizTab || notSaved) return;
    let live = true;
    source
      .open()
      .then((opened: OpenTabResponse) => {
        if (!live) return;
        setOpen({ source, meta: opened.columns, asOf: opened.data_as_of, error: null });
        if (opened.data_as_of != null) setAsOfByTab(m => (m[dataKey] === opened.data_as_of ? m : { ...m, [dataKey]: opened.data_as_of as string }));
        // The pivots and charts on this data tab read through the session its grid just opened (spec S3-7).
        seedSource(queryClient, ws, id, dataKey, opened);
      })
      .catch((error: unknown) => {
        if (live) setOpen({ source, meta: null, asOf: null, error });
      });
    return () => {
      live = false;
    };
  }, [source, sheetTab, vizTab, notSaved, queryClient, ws, id, dataKey]);
  const loadError = failedLoad?.source === source ? failedLoad.error : null;
  const setLoadError = useCallback((error: unknown) => setFailedLoad({ source, error }), [source]);
  const current = open?.source === source ? open : null;
  const meta = current?.meta ?? null;
  const forbidden = current?.error === undefined || current?.error === null ? null : sourceForbiddenObject(current.error);
  // The session's sort refused by the server, on open or on a window read.
  const sessionError = current?.error ?? loadError ?? null;
  const refusal = useMemo(() => sortRefusal(sessionError, savedTab?.sort ?? []), [sessionError, savedTab?.sort]);
  // Refresh and Try again open the tab again: what was dismissed shows again, as on any other open of the tab.
  const retry = useCallback(() => {
    setRetries(n => n + 1);
    setNotices(n => (n.warnings.length === 0 && n.dismissed.length === 0 ? n : { ...n, warnings: [], dismissed: [] }));
  }, []);

  // Serve the claim once the grid for the new session is on screen.
  const gridShown = meta !== null && tab !== undefined && forbidden === null;
  const openFailed = current?.error != null;
  useEffect(() => {
    if (openFailed) refocusClaim.current = false;
    if (!gridShown || !refocusClaim.current) return;
    // The canvas appears a frame or two after the grid mounts, so try until focus is really inside it.
    const timer = setInterval(() => {
      if (!refocusClaim.current) {
        clearInterval(timer);
        return;
      }
      giveFocusToGrid();
      if (gridArea.current?.contains(document.activeElement) === true && document.activeElement !== gridArea.current) {
        refocusClaim.current = false;
        clearInterval(timer);
      }
    }, 50);
    return () => clearInterval(timer);
  }, [gridShown, openFailed, source, giveFocusToGrid]);
  // Focus or a pointer landing outside the grid means the user went elsewhere: the claim ends.
  useEffect(() => {
    const outside = (event: Event) => {
      const target = event.target;
      if (refocusClaim.current && target instanceof Node && gridArea.current?.contains(target) !== true) refocusClaim.current = false;
    };
    document.addEventListener("focusin", outside);
    document.addEventListener("pointerdown", outside, true);
    return () => {
      document.removeEventListener("focusin", outside);
      document.removeEventListener("pointerdown", outside, true);
      refocusClaim.current = false;
    };
  }, []);

  const rejection = editor.rejection;
  const rejected = useMemo(() => resolveCalcRejection(rejection, editor.value), [editor.value, rejection]);
  // While a sort or a filter opens the tab anew, the columns of the session before stay: a filter being typed is about one of them.
  const [known, setKnown] = useState<{ key: string; meta: SheetColumnMeta[] } | null>(null);
  if (meta !== null && (known?.meta !== meta || known.key !== dataKey)) setKnown({ key: dataKey, meta });
  const shownMeta = meta ?? (known?.key === dataKey && forbidden === null ? known.meta : null);
  const columns = useMemo(() => (tab !== undefined && shownMeta !== null ? viewColumns(tab, shownMeta) : []), [tab, shownMeta]);
  const visible = useMemo(() => columns.filter(c => !c.hidden), [columns]);

  // The row count follows the window replies; the status bar and Go to row read it.
  const rowCount = useSyncExternalStore(
    useCallback(notify => {
      const stops = [source.subscribe(() => notify()), source.subscribeTotal(notify)];
      return () => stops.forEach(stop => stop());
    }, [source]),
    () => source.rowCount(),
  );
  const countUnavailable = useSyncExternalStore(
    useCallback(notify => source.subscribeTotal(notify), [source]),
    () => source.countState() === "unavailable",
  );
  // Selection, jumps and edge errors belong to the session they were made in, like a load error.
  const [picked, setPicked] = useState<{ source: ServerWindowSource; selection: GridSelection } | null>(null);
  const gridSelection = picked?.source === source ? picked.selection : NO_SELECTION;
  // A refused or failed copy is said under the toolbar until the selection changes.
  const [copyState, setCopyState] = useState<{ source: ServerWindowSource; notice: CopyNotice } | null>(null);
  const copyMessage = copyState?.source === source ? copyState.notice : null;
  const onCopy = useCallback(
    (outcome: CopyOutcome) => {
      const notice = copyNotice(outcome);
      setCopyState(notice === null ? null : { source, notice });
    },
    [source],
  );
  // The window index the server is still building for a sort, with its progress when it has one.
  const building = useSyncExternalStore(
    useCallback(notify => source.subscribeBuilding(notify), [source]),
    () => source.building(),
  );
  const setGridSelection = useCallback(
    (selection: GridSelection) => {
      setPicked({ source, selection });
      setCopyState(null);
    },
    [source],
  );
  const visibleIds = useMemo(() => visible.map(c => c.id), [visible]);
  const sheetSelection = useMemo(() => selectionFromGrid(gridSelection, visibleIds), [gridSelection, visibleIds]);
  const summarize = useMemo(() => source.summary.bind(source), [source]);
  const [goToOpen, setGoToOpen] = useState(false);
  const openGoToRow = useCallback(() => setGoToOpen(true), []);
  const [jump, setJump] = useState<{ row: number; col: number; seq: number } | null>(null);
  const [edgeFailure, setEdgeFailure] = useState<{ source: ServerWindowSource; error: unknown } | null>(null);
  const edgeError = edgeFailure?.source === source ? edgeFailure.error : null;
  const edgeAbort = useRef<AbortController | null>(null);
  useEffect(() => () => edgeAbort.current?.abort(), [source]);

  const landOn = useCallback(
    (col: number, row: number) => {
      setPicked({ source, selection: cellSelection(col, row) });
      setCopyState(null);
      setJump(j => ({ row, col, seq: (j?.seq ?? 0) + 1 }));
    },
    [source],
  );
  const activeCol = gridSelection.current?.cell[0] ?? 0;
  const goToRow = useCallback((row: number) => landOn(activeCol, row), [activeCol, landOn]);
  // The name box (G1 T4). A jump to another tab switches there first; a cell on that tab is applied once it is open.
  const [pendingJump, setPendingJump] = useState<(JumpRequest & { key: string }) | null>(null);
  /** The tab whose grid takes the focus once it is there. */
  const focusGridFor = useRef<string | null>(null);
  const [enterTable, setEnterTable] = useState<EnterRequest | null>(null);
  /** The chart the open sheet selects: just inserted, or gone to. */
  const [chartMade, setChartMade] = useState<ChartSelect | null>(null);
  const onTableEntered = useCallback(() => setEnterTable(null), []);
  /** To a table, wherever it is: its sheet opens, scrolls to it and gives it the keys. One that fills its sheet is that sheet. */
  const jumpToTable = useCallback(
    (key: string) => {
      const found = findObject(value.doc, key);
      if (found?.object.type !== "table") return;
      const { host, object } = found;
      if (object.fill_sheet === true) focusGridFor.current = host.key;
      else {
        const { r, c } = object.anchor;
        setPendingJump(p => ({ key: host.key, seq: (p?.seq ?? 0) + 1, r0: r, c0: c, r1: r, c1: c, object: key, reveal: footprintOf(object) ?? undefined }));
        setEnterTable(e => ({ id: key, seq: (e?.seq ?? 0) + 1 }));
      }
      look(host.key);
    },
    [look, value.doc],
  );
  /** To a chart, wherever it is: its sheet opens and scrolls to it, and it is selected with the keys. */
  const jumpToChart = useCallback(
    (key: string) => {
      const found = findObject(value.doc, key);
      if (found?.object.type !== "chart") return;
      // One that has its sheet to itself is there as soon as the sheet is.
      if (found.object.fill_sheet !== true)
        setPendingJump(p => ({ key: found.host.key, seq: (p?.seq ?? 0) + 1, ...chartJump(key, found.object.anchor) }));
      setChartMade(m => ({ id: key, seq: (m?.seq ?? 0) + 1, focus: true }));
      look(found.host.key);
    },
    [look, value.doc],
  );
  const jumpToTab = useCallback(
    (j: Jump) => {
      if (j.kind === "chart") return jumpToChart(j.id);
      if (j.kind === "table") return jumpToTable(j.id);
      const name = (j.tab ?? "").toLowerCase();
      const target = (value.doc.tabs ?? []).find(t => t.name.toLowerCase() === name);
      if (target === undefined) return;
      if (j.kind !== "tab") {
        const r = j.kind === "cell" ? { r0: j.r, c0: j.c, r1: j.r, c1: j.c } : j;
        setPendingJump(p => ({ key: target.key, seq: (p?.seq ?? 0) + 1, r0: r.r0, c0: r.c0, r1: r.r1, c1: r.c1 }));
      }
      look(target.key);
    },
    [jumpToChart, jumpToTable, look, value.doc.tabs],
  );
  useEffect(() => {
    // A cell asked for on a data tab from another tab: land on it once that tab's rows are there.
    if (pendingJump === null || pendingJump.key !== activeKey || tab === undefined || sheetTab || vizTab || !rowCount) return;
    landOn(pendingJump.c0, pendingJump.r0);
    setPendingJump(null);
  }, [pendingJump, activeKey, tab, sheetTab, vizTab, rowCount, landOn]);
  const jumpOnData = useCallback(
    (j: Jump) => {
      if (j.kind === "table" && j.id === dataKey) return giveFocusToGrid();
      if (j.kind === "table" || j.kind === "chart" || j.kind === "tab" || (j.tab !== undefined && j.tab.toLowerCase() !== (hostTab?.name ?? "").toLowerCase())) return jumpToTab(j);
      // On a data tab a range lands on its top-left cell: the grid has no programmatic range selection.
      if (j.kind === "cell") landOn(j.c, j.r);
      else landOn(j.c0, j.r0);
    },
    [dataKey, giveFocusToGrid, jumpToTab, landOn, hostTab?.name],
  );
  /** Clicking a person in the presence list goes to their sheet and their cell (or object). */
  const goToPresence = useCallback(
    (entry: PresenceEntry) => {
      if (entry.tab === null) return;
      const key = entry.tab;
      const target = (value.doc.tabs ?? []).find(t => t.key === key);
      if (target === undefined) return;
      if (entry.object !== null) {
        const object = target.objects?.find(o => o.id === entry.object);
        if (object !== undefined) {
          const { r, c } = object.anchor;
          setPendingJump(p => ({ key, seq: (p?.seq ?? 0) + 1, r0: r, c0: c, r1: r, c1: c, object: object.id, reveal: footprintOf(object) ?? undefined }));
          look(key);
          return;
        }
      }
      if (entry.sel !== null) {
        const { r0, c0, r1, c1 } = entry.sel;
        setPendingJump(p => ({ key, seq: (p?.seq ?? 0) + 1, r0, c0, r1, c1 }));
      }
      look(key);
    },
    [look, value.doc],
  );
  const lastEdge = useRef<{ col: number; row: number; dir: EdgeDir } | null>(null);
  const onEdgeKey = useCallback(
    (col: number, row: number, dir: EdgeDir) => {
      lastEdge.current = { col, row, dir };
      const column = visible[col];
      if (column === undefined) return;
      edgeAbort.current?.abort();
      const controller = new AbortController();
      edgeAbort.current = controller;
      setEdgeFailure(null);
      source.edge(column.id, row, dir, controller.signal).then(
        target => {
          if (!controller.signal.aborted) landOn(col, target);
        },
        (error: unknown) => {
          if (!controller.signal.aborted && !isAbort(error)) setEdgeFailure({ source, error });
        },
      );
    },
    [landOn, source, visible],
  );
  const titles = useMemo(() => new Map(columns.map(c => [c.id, columnTitle(c)])), [columns]);

  const { change: changeTable } = tableEdits;
  /** A table's change, with a refusal said above the grid. */
  const askTable = useCallback(
    async (key: string, fn: ChangeTable): Promise<boolean> => {
      setTabNotice(null);
      const refusal = await changeTable(key, fn);
      if (refusal !== null) setTabNotice(refusal.text);
      return refusal === null;
    },
    [changeTable],
  );
  const fillId = filled?.id ?? null;
  const change = useCallback(
    (fn: (t: NonNullable<typeof tab>) => NonNullable<typeof tab>, now = false) => {
      if (fillId !== null) void askTable(fillId, table => editTable(table, fn));
      else edit(c => ({ ...c, doc: patchTab(c.doc, activeKey, fn) }), { now });
    },
    [activeKey, askTable, edit, fillId],
  );

  // A sort pick remembers the sort before it and the menu it came from, so a refusal can undo it and say why there.
  const startSort = useCallback(
    (col: string, dir: SortSpec["dir"] | null) => {
      sortAttempt.current = { column: col, previous: tab?.sort ?? [], anchor: menu !== null && menu.id === col ? { x: menu.x, y: menu.y } : null };
      setSortNotice(null);
      change(t => setSort(t, col, dir), true);
    },
    [change, menu, tab?.sort],
  );

  // Calculated columns: the add dialog, and the formula bar that follows the selected column.
  const formulaTools = useFormulaTools(ws, id);
  const [addCalcAfter, setAddCalcAfter] = useState<{ after: string | null } | null>(null);
  const [barFocus, setBarFocus] = useState(0);
  const selectedCol = gridSelection.current?.cell[0] ?? gridSelection.columns.first() ?? null;
  const selectedColumn = selectedCol === null ? null : (visible[selectedCol] ?? null);
  const selectedRow = gridSelection.current?.cell[1] ?? 0;
  const focusFormula = useCallback(
    (col: string) => {
      const at = visible.findIndex(c => c.id === col);
      if (at >= 0) setPicked({ source, selection: cellSelection(at, selectedRow) });
      setBarFocus(n => n + 1);
    },
    [selectedRow, source, visible],
  );

  const actions: ColumnActions = useMemo(
    () => ({
      addCalc: after => setAddCalcAfter({ after }),
      editFormula: focusFormula,
      renameCalc: (col, name) => {
        if (tab === undefined || shownMeta === null) return null;
        const problem = calcNameError(name, tab, shownMeta, col);
        if (problem !== null) return problem;
        change(t => renameCalcColumn(t, col, name), true);
        return null;
      },
      deleteCalc: col => {
        pickChangesSession.current = true;
        change(t => deleteCalcColumn(t, col), true);
      },
      hide: (col, hidden) => change(t => setColumnProp(t, col, { hidden })),
      sort: startSort,
      label: (col, label) => change(t => setColumnProp(t, col, { label })),
      freezeUpTo: col => change(t => setFrozen(t, visible.findIndex(c => c.id === col) + 1)),
      move: (col, delta) => {
        const at = columns.findIndex(c => c.id === col);
        if (at >= 0 && shownMeta !== null) change(t => moveColumn(t, shownMeta, col, at + delta));
      },
      format: (col, choice) => {
        const picked = FORMAT_CHOICES[choice];
        if (picked !== undefined) change(t => setColumnProp(t, col, { format: picked.format }));
      },
      filter: filter => change(t => addFilter(t, filter), true),
    }),
    [change, columns, focusFormula, shownMeta, startSort, tab, visible],
  );

  // A refused sort column: put the sort back as it was before the pick, disable Sort for that column, and say why at the
  // column menu it was picked from (reopened), else under the toolbar. Each refusal is handled once.
  const handledRefusal = useRef<unknown>(null);
  useEffect(() => {
    if (refusal?.kind !== "column" || handledRefusal.current === sessionError) return;
    handledRefusal.current = sessionError;
    const attempt = sortAttempt.current;
    sortAttempt.current = null;
    const column = refusal.column ?? attempt?.column ?? null;
    if (column === null) return;
    setUnsortable(prev => new Set(prev).add(column));
    const reverted = attempt !== null && attempt.column === column ? attempt.previous : (savedTab?.sort ?? []).filter(s => s.column !== column);
    change(t => ({ ...t, sort: reverted }), true);
    const text = unsortableText(titles.get(column) ?? column);
    // A menu or a filter being typed since then is not taken away.
    if (attempt?.anchor != null && attempt.column === column && menuNow.current === null && !overlayOpen() && !isTextEntry(document.activeElement)) {
      setMenu({ id: column, ...attempt.anchor });
      setMenuNotice({ column, text });
    } else {
      setSortNotice(text);
    }
  }, [change, refusal, savedTab?.sort, sessionError, titles]);

  // The menu's own copy of the actions notes whether the pick changes the session (sort or filter), which decides the refocus claim.
  const menuActions: ColumnActions = useMemo(
    () => ({
      ...actions,
      sort: (col, dir) => {
        pickChangesSession.current = true;
        actions.sort(col, dir);
      },
      filter: filter => {
        pickChangesSession.current = true;
        actions.filter(filter);
      },
      editFormula: col => {
        pickEditsFormula.current = true;
        focusFormula(col);
      },
    }),
    [actions, focusFormula],
  );

  // Deleting a tab deletes the pivots and charts that read it in the same change, so one Undo brings them all back (spec §9).
  const deleteTabWithDependents = (key: string) => {
    const before = valueRef.current.doc;
    if (removeTabWithDependents(before, key) === before) {
      setTabNotice("A workbook needs at least one tab. Add another tab before deleting this one.");
      return;
    }
    setTabNotice(null);
    edit(c => ({ ...c, doc: removeTabWithDependents(c.doc, key) }));
  };

  const tabsNow = value.doc.tabs ?? [];
  const tabNamesNow = Object.fromEntries(tabsNow.map(t => [t.key, t.name]));
  const unsentCells = userId !== null && oneEditorUnsent !== null;
  // The document's own state says nothing about the cells: "Saved" needs both, here and in every other sheet tab, also
  // when one-editor text waits in this browser after the workbook became edited together.
  const coeditKeptNow = coedit ? withOneEditorKept(coeditWorkbook, oneEditorKept(oneEditorUnsent, activeKey, tabNamesNow)) : coeditWorkbook;
  const status = headerStatus(editor.status, paneCells, coedit ? coeditKeptNow : { unsent: unsentCells || drainingCount > 0 });
  const writable = canWrite && status !== "readonly" && opsReadOnly === null && (!coedit || live.state?.can?.edit !== false);
  const maxTabs = useSheetsMaxTabs(ws);
  const exportMaxRows = useSheetsExportMaxRows(ws);

  // Alt+Down/Up and Ctrl+Shift+PgDn/PgUp in a grid switch tabs, as they do on the strip; a cell or formula editor keeps
  // its keys. Focus moves to the new tab's grid so the next press works too.
  const onGridAreaKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.defaultPrevented || isTextEntry(event.target) || overlayOpen()) return;
    const step = tabStep(event.nativeEvent);
    if (step === 0) return;
    event.preventDefault();
    event.stopPropagation();
    const tabs = value.doc.tabs ?? [];
    const next = tabs[tabs.findIndex(t => t.key === activeKey) + step];
    if (next === undefined) return;
    focusGridFor.current = next.key;
    look(next.key);
  };
  useEffect(() => {
    if (focusGridFor.current !== activeKey) return;
    // A sheet tab's grid can mount a moment later (after its first save); look for it for a few seconds.
    const until = Date.now() + 3000;
    let frame = 0;
    const tryFocus = () => {
      // A menu or a dialog opened meanwhile has the focus, and would close without it. The sheet of a chart has no cells: the chart takes the keys.
      const canvas = overlayOpen() ? null : (hostCanvas(gridArea.current) ?? gridArea.current?.querySelector<HTMLElement>("[data-name='chart-sheet'] [data-name='chart-object']"));
      if (canvas) {
        canvas.focus();
        focusGridFor.current = null;
      } else if (Date.now() < until) {
        frame = requestAnimationFrame(tryFocus);
      }
    };
    tryFocus();
    return () => cancelAnimationFrame(frame);
  }, [activeKey]);

  // The menu bar, the toolbar and the global shortcuts read one action table through one context (G1 T3).
  const shellActions = useMemo(() => buildActions(), []);
  const [sheetGrid, setSheetGridState] = useState<SheetGridApi | null>(null);
  const setSheetGrid = useCallback((api: SheetGridApi | null) => {
    sheetGridRef.current = api;
    setSheetGridState(api);
  }, []);
  const [gridlines, setGridlinesState] = useState(() => localStorage.getItem(GRIDLINES_KEY) !== "off");
  const setGridlines = useCallback((on: boolean) => {
    setGridlinesState(on);
    localStorage.setItem(GRIDLINES_KEY, on ? "on" : "off");
  }, []);
  // Zoom is the viewer's own (a viewer can zoom too): kept in this browser, never sent to the workbook.
  const [zoom, setZoomState] = useState(() => readZoom());
  const setZoom = useCallback((percent: number) => {
    setZoomState(percent);
    writeZoom(percent);
  }, []);
  const [customOpen, setCustomOpen] = useState(false);
  const [pendingMerge, setPendingMerge] = useState<MergeMode | null>(null);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const hasRefreshSettings = useHasRefreshSettings(ws, id);
  const [refreshSettingsOpen, setRefreshSettingsOpen] = useState(false);
  // The refresh point moved: the open data tab opens again, or the tab the open pivot or chart reads. Every other tab opens at
  // the new point when it is next shown, so the sessions kept for them are dropped rather than opened now (each open is audited).
  // The tab is read here, not when the run started: it may have changed since.
  const onRefreshed = () => {
    const doc = valueRef.current.doc;
    dropIdleSources(queryClient, ws, id);
    if (sheetTab) refreshSheet();
    else retry();
    void refreshSources(queryClient, ws, id, sessionTabsOf(doc, activeKeyRef.current));
  };
  const refreshOwnChart = () => {
    const read = ownChart === null ? null : resolveChartSource(ownChart.viz.source, chartSourceTabs(valueRef.current.doc));
    if (read?.ok === true) void refreshSources(queryClient, ws, id, [read.openKey]);
  };
  useEffect(() => {
    if (coeditRegistry === null) return;
    coeditRegistry.noteTabNames(tabsNow.map(t => t.key), tabsNow.map(t => t.name));
  }, [coeditRegistry, tabsNow]);
  // Tables on the open sheet (G3 F11): what each has read, the one that is selected, and the side pane about one of them.
  const [liveTables] = useState(() => new LiveTables());
  const [readAgain, setReadAgain] = useState(0);
  /**
   * Opens the sheet again, for its formulas, then its tables. A table held at a refresh point follows that point, which the sheet's open
   * tells it; one that is not (the workbook has none, or its source cannot be held at one) is read again. In this order each opens once.
   */
  const refreshSheet = async (): Promise<void> => {
    if (ownChart !== null) {
      refreshOwnChart();
      return;
    }
    await sheetOps.current?.reopen();
    setReadAgain(n => n + 1);
    // The charts and pivots that read these tables have a session of their own on each.
    await refreshSources(queryClient, ws, id, (tabByKey(valueRef.current.doc, activeKeyRef.current)?.objects ?? []).filter(o => o.type === "table").map(o => o.id));
  };
  refreshScheduledRef.current = async () => {
    const doc = valueRef.current.doc;
    dropIdleSources(queryClient, ws, id);
    if (sheetTab) await refreshSheet();
    else retry();
    await refreshSources(queryClient, ws, id, sessionTabsOf(doc, activeKeyRef.current));
    return "done";
  };
  const sheetTables = sheetTab ? (tab?.objects ?? []).filter((o): o is TableObjectDoc => o.type === "table") : [];
  const selectedTable = filled?.id ?? (sheetTab && sheetGrid?.object?.type === "table" ? sheetGrid.object.id : null);
  const paneId = sidePanel.panel?.kind === "table" ? (sidePanel.panel.tabKey ?? null) : null;
  const paneTable = shownFill !== null && shownFill.id === paneId ? shownFill : (sheetTables.find(t => t.id === paneId) ?? null);
  const { drop: dropPanel } = sidePanel;
  useEffect(() => {
    if (paneId === null) return;
    if (selectedTable !== null && selectedTable !== paneId) followPanel({ kind: "table", tabKey: selectedTable });
    else if (paneTable === null) dropPanel();
  }, [dropPanel, followPanel, paneId, paneTable, selectedTable]);
  const openTableOptions = (key: string) => sidePanel.open({ kind: "table", tabKey: key });
  const optionsOf = optionsTable(selectedTable, sheetTables);
  const tableNames = tableObjects(value.doc).map(({ table }) => ({ key: table.id, name: table.name }));
  const namedTables = tableObjects(value.doc).map(({ host, table }) => ({ id: table.id, name: table.name, tab: host.key }));
  const namedCharts = tabsNow.flatMap(host => (host.objects ?? []).flatMap(o => (o.type === "chart" ? [{ id: o.id, name: o.name, tab: host.key }] : [])));
  /** The table over the sheet's cells that has the selection: the status bar and Go to row are about it. */
  const statusTable = sheetTab ? selectedTable : null;
  // The table that fills a sheet is renamed with it, in the one change: at schema 1 the two were one thing.
  const renameTab = (key: string, name: string) => edit(c => ({ ...c, doc: renamedTab(c.doc, key, name) }));
  const renameTable = async (table: TableObjectDoc, name: string): Promise<string | null> => {
    // Its own name is free to it, and so is that of the sheet it fills: both get the new one.
    const others = [...tabsNow.filter(t => filled?.id !== table.id || t.key !== activeKey), ...tableNames.filter(t => t.key !== table.id)];
    const why = validateTabName(name, others, null, "table");
    if (why !== null) return why;
    if (filled?.id === table.id) {
      renameTab(activeKey, name);
      return null;
    }
    return (await changeTable(table.id, t => ({ ...t, name })))?.text ?? null;
  };
  // Pivots on sheets (G4 T10). The editor comes and goes with the selection; closed by the person, it stays closed until another pivot is
  // selected, and another panel that is open is left alone.
  const editorsShut = !writable;
  const pivotId = sheetGrid?.pivot?.id ?? null;
  const chartId = ownChart?.id ?? (pivotId === null && sheetGrid?.object?.type === "chart" ? sheetGrid.object.id : null);
  const editedId = pivotId ?? chartId;
  const editedSeen = useRef<string | null>(null);
  /** A pivot or a chart that was just inserted opens its editor over any other panel. */
  const objectMade = useRef<string | null>(null);
  const panelKind = sidePanel.panel?.kind ?? null;
  useEffect(() => {
    if (editedSeen.current === editedId) return;
    editedSeen.current = editedId;
    const made = editedId !== null && objectMade.current === editedId;
    if (editedId !== null) objectMade.current = null;
    // A chart is also selected to move it, so its editor does not open by itself: it only takes the place of another chart's.
    if (editedId !== null && !editorsShut && (made || panelKind === (chartId === null ? "pivot" : "chart") || (chartId === null && panelKind === null))) followPanel({ kind: chartId === null ? "pivot" : "chart", tabKey: editedId });
    else if (editedId === null || chartId !== null) followPanel(null);
  }, [followPanel, panelKind, editedId, chartId, editorsShut]);
  useEffect(() => {
    if (sheetTab && editorsShut) followPanel(null);
  }, [followPanel, editorsShut, sheetTab]);
  const panelPivot = (panelKind === "pivot" && sheetTab ? tab?.objects?.find((o): o is PivotObject => o.type === "pivot" && o.id === panelKey) : undefined) ?? null;
  /** The cells a pivot of the open sheet takes for this viewer. */
  const pivotPlace = (key: string) => sheetSource.current?.pivotList().find(p => p.id === key)?.range ?? null;
  const tableOf = (key: string) => tableObjects(value.doc).find(t => t.table.id === key)?.table ?? null;
  const { change: changePivotNow, problem: editProblem } = objectEdits;
  const changePivot = useCallback(
    async (key: string, fn: (pivot: PivotObject) => PivotObject) => {
      setTabNotice(null);
      const no = await changePivotNow("pivot", key, fn);
      if (no !== null) setTabNotice(no.text);
    },
    [changePivotNow],
  );
  const [pivotAsked, setPivotAsked] = useState<{ source: string; cell: { r: number; c: number } } | null>(null);
  const [deleteAsked, setDeleteAsked] = useState<{ kind: "table" | "pivot" | "chart"; id: string; name: string; unknown?: boolean } | null>(null);
  const askPivot = (from?: string) => {
    const first = from ?? selectedTable ?? sheetTables[0]?.id ?? tableNames[0]?.key;
    if (first !== undefined) setPivotAsked({ source: first, cell: sheetGridRef.current?.activeCell?.() ?? { r: 0, c: 0 } });
  };
  const insertPivot = useInsertPivot({ docNow: editor.docNow, ops: () => sheetOps.current, gate: leaseGate.gate });
  const placePivot = async (from: string, place: PivotPlaceChoice): Promise<string | null> => {
    if (place === "sheet") {
      const made = withPivotSheet(editor.docNow(), from);
      objectMade.current = made.pivot.id;
      focusGridFor.current = made.key;
      edit(c => ({ ...c, doc: withPivotSheet(c.doc, from).doc }), { now: true });
      return null;
    }
    const reply = await insertPivot(activeKey, pivotAsked!.cell, from);
    if ("refusal" in reply) return reply.refusal;
    objectMade.current = reply.id;
    return null;
  };
  const panelChart = (panelKind === "chart" && sheetTab ? tab?.objects?.find((o): o is ChartObjectDoc => o.type === "chart" && o.id === panelKey) : undefined) ?? null;
  const insertChart = useInsertObject("chart", { docNow: editor.docNow, ops: () => sheetOps.current, gate: leaseGate.gate });
  const placeChart = async () => {
    if (chartChoice.source === null) return;
    const { source: from, beside } = chartChoice;
    // A range starts with its X and Y picked, in the same step as the chart, so one Undo takes both.
    const start = rangeStartParams(from, (r, c) => sheetSource.current?.peek(r, c));
    if (filled !== null) {
      const made = withChartSheet(editor.docNow(), from, start);
      objectMade.current = made.chart.id;
      setChartMade(m => ({ id: made.chart.id, seq: (m?.seq ?? 0) + 1 }));
      edit(c => ({ ...c, doc: withChartSheet(c.doc, from, start).doc }), { now: true });
      return;
    }
    setTabNotice(null);
    const cells = sheetSource.current;
    const at = chartAnchor(beside, { rows: cells?.rowCount() ?? 1000, cols: cells?.colCount() ?? 26 });
    const reply = await insertChart(activeKey, JSON.stringify([activeKey, from, at]), doc => insertChartObject(doc, activeKey, from, at, start));
    if ("refusal" in reply) return setTabNotice(reply.refusal);
    objectMade.current = reply.id;
    setChartMade(m => ({ id: reply.id, seq: (m?.seq ?? 0) + 1 }));
    // The selection stays; the sheet only scrolls until the chart is seen.
    const kept = sheetRange ?? beside;
    setPendingJump(j => ({ key: activeKey, seq: (j?.seq ?? 0) + 1, ...kept, object: reply.id, reveal: { r0: at.r, c0: at.c, r1: at.r + CHART_REACH.rows, c1: at.c + CHART_REACH.cols }, near: true }));
  };
  const deleteObject = async ({ id: key, kind }: { id: string; kind: "table" | "pivot" | "chart" }) => {
    setTabNotice(null);
    await flushEdits();
    // A chart's own sheet goes with it, unless it is the last one.
    const own = kind === "chart" ? (editor.docNow().tabs ?? []).find(t => ownSheetChart(t)?.id === key) : undefined;
    if (own !== undefined && (editor.docNow().tabs?.length ?? 0) > 1) {
      focusGridFor.current = removeTab(editor.docNow(), own.key).active_tab ?? null;
      return edit(c => ({ ...c, doc: removeTab(c.doc, own.key) }), { now: true });
    }
    // Who reads it goes first: at no moment is there a pivot without its table.
    const no = await askObjects(
      { ops: sheetOps.current, gate: leaseGate.gate },
      () => {
        const doc = editor.docNow();
        const own = findObject(doc, key);
        if (own === null) return [];
        return [...objectReaders(doc, key), { key, host: own.host.key }].map(o => ({ op: "object_delete" as const, tab: o.host, id: o.key }));
      },
      { fallback: `The ${kind} was not deleted.` },
    );
    if (no !== null) setTabNotice(no.text);
  };
  /** A chart no dashboard shows goes at once, as Undo brings it back; one that is on a dashboard, or may be, is asked about. */
  const askDeleteChart = useRef<(chart: ChartObjectDoc) => void>(() => undefined);
  const askingDelete = useRef<string | null>(null);
  useEffect(() => {
    askDeleteChart.current = chart => {
      if (askingDelete.current === chart.id) return;
      askingDelete.current = chart.id;
      void queryClient
        .fetchQuery(workbookDashboards(ws, id))
        .then(({ items }) => items.some(d => d.tab_keys.includes(chart.id)), () => null)
        .then(shownOn => {
          askingDelete.current = null;
          if (findObject(editor.docNow(), chart.id) === null) return;
          if (shownOn !== false) return setDeleteAsked({ kind: "chart", id: chart.id, name: chart.name, unknown: shownOn === null });
          void deleteObject({ id: chart.id, kind: "chart" });
          sheetGridRef.current?.focus();
        });
    };
  });
  const onDeleteChart = useCallback((chart: ChartObjectDoc) => askDeleteChart.current(chart), []);
  const [backAsked, setBackAsked] = useState<string | null>(null);
  /** The chart has the keys again, or the sheet when it is gone. */
  const focusChart = (key: string) => (chartFrame(key) ?? hostCanvas(gridArea.current))?.focus({ preventScroll: true });
  /** Moves a chart by one save of the document, once all that is on its way to the server has landed: a late answer would bring the old list of the sheet back. */
  const moveChart = async (key: string, make: (doc: WorkbookDoc) => WorkbookDoc | null) => {
    setTabNotice(null);
    if (!(await flushEdits())) return;
    await sheetOps.current?.idle();
    if (sheetOps.current?.settled() === false) return setTabNotice("The chart was not moved: an earlier change is not saved yet.");
    if (!(await lease.gate.ensure())) return setTabNotice(lease.gate.refusal() ?? "The chart was not moved: someone else is editing this workbook.");
    const made = make(editor.docNow());
    if (made === null) return setTabNotice("The chart was not moved: the workbook changed meanwhile. Try again.");
    // It keeps the keys where it goes, and that sheet scrolls to it.
    const to = findObject(made, key);
    if (to?.object.type === "chart" && to.object.fill_sheet !== true) setPendingJump(p => ({ key: to.host.key, seq: (p?.seq ?? 0) + 1, ...chartJump(key, to.object.anchor) }));
    setChartMade(m => ({ id: key, seq: (m?.seq ?? 0) + 1, focus: true }));
    edit(c => ({ ...c, doc: make(c.doc) ?? c.doc }), { now: true });
  };
  const moveChartNow = useRef(moveChart);
  useEffect(() => {
    moveChartNow.current = moveChart;
  });
  const onOwnSheet = useCallback((key: string) => void moveChartNow.current(key, doc => moveToOwnSheet(doc, key)?.doc ?? null), []);
  const homeName = ownChart === null ? null : (homeOf(value.doc, ownChart.id)?.name ?? null);
  const backHome = useMemo(
    () => ({ label: homeName === null ? "Move back to a sheet…" : `Move back to ${homeName}`, run: (key: string) => (homeName === null ? setBackAsked(key) : void moveChartNow.current(key, doc => moveBack(doc, key))) }),
    [homeName],
  );
  const changeSource = async (key: string, next: TabSource) => {
    const refusal = await changeTable(key, t => ({ ...t, source: next }), { sql: next.type === "sql" });
    // A table over its cells sees its new source by itself; the grid of a filled sheet opens for the same table, so it is told.
    if (refusal === null && filled?.id === key) retry();
    return refusal;
  };
  // A sheet one table fills is a data tab to the person, in the strip too.
  const stripTabs = tabsNow.map(t => (fillTable(t) !== null ? { ...t, kind: "data" as const } : ownSheetChart(t) !== null ? { ...t, kind: "chart" as const } : t));
  const tabLimitWhy = tabsNow.length >= maxTabs ? `This workbook already has the most tabs allowed (${maxTabs}).` : null;
  const filling = filled ?? ownChart;
  const pivotPlaces = { sheet: tabLimitWhy, cell: filling === null ? null : `“${filling.name}” fills this sheet.` };
  const noPivotWhy = tableNames.length === 0 ? "Insert a connected table first: a pivot reads one." : pivotPlaces.cell !== null ? pivotPlaces.sheet : null;
  const lockedWhy = writable && lease.blocked ? lease.gate.refusal() : null;
  const drill: PivotDrill = {
    rev: () => {
      const own = editor.currentRev();
      return own === null ? null : Math.max(own, heardRev.current.id === id ? heardRev.current.rev : 0);
    },
    // A change of this person that is not saved yet stays on screen: its save brings the revision.
    onOld: () => editorStatusRef.current === "saved" && reloadAllRef.current(),
    why: !writable ? "Opening the rows behind a value adds a sheet, and you can only view this workbook." : (lockedWhy ?? (tabLimitWhy === null ? null : `${tabLimitWhy} Delete one to open these rows.`)),
    onDrilled: rows =>
      edit(
        c => {
          const doc = addDrillTab(c.doc, rows);
          focusGridFor.current = doc.active_tab ?? null;
          return { ...c, doc };
        },
        // The server reads the rows of a saved sheet only.
        { now: true },
      ),
  };
  /** What Insert > Chart would read: the selected table or pivot, or the selected cells. */
  const chartObject = ((): { type: "tab" | "pivot"; id: string; at: CellRange } | null => {
    if (selectedTable !== null) {
      const own = tableOf(selectedTable);
      return own === null ? null : { type: "tab", id: own.id, at: footprintOf(own)! };
    }
    if (pivotId === null) return null;
    const own = tab?.objects?.find(o => o.id === pivotId);
    return own === undefined ? null : { type: "pivot", id: pivotId, at: pivotPlace(pivotId) ?? footprintOf(own)! };
  })();
  const chartChoice: ChartChoice =
    filled !== null && tabLimitWhy !== null
        ? { why: tabLimitWhy, source: null }
        : chartFrom(activeKey, filled === null ? (tab?.objects?.length ?? 0) : 0, { object: chartObject, range: sheetTab && sheetGrid?.object == null ? sheetRange : null });
  // Pivots and charts of a schema-2 workbook are objects on a sheet (G4, G5): the tabs made here would be refused by the server.
  const choices = value.doc.schema === 2 ? { pivot: { why: noPivotWhy, sourceKey: null }, chart: chartChoice } : insertChoices(tabsNow, activeKey, sheetTab ? sheetRange : null, maxTabs);
  // Export (S4 F3): File > Export and the tab menu, for a holder of sheet:export. A data tab's export reads the session on screen.
  const canExport = can("sheet:export");
  const runQueue = useRunQueue(id);
  const canSaveCharts = can("dashboard:manage");
  const { open: openEditor } = sidePanel;
  const editChart = useCallback((key: string) => openEditor({ kind: "chart", tabKey: key }), [openEditor]);
  const editedChart = panelChart?.id ?? null;
  const { shown: shownObject } = objectEdits;
  const jumpNow = useRef(jumpToChart);
  useEffect(() => {
    jumpNow.current = jumpToChart;
  });
  const onGoTo = useCallback((key: string) => jumpNow.current(key), []);
  const chartScreen = useMemo(
    () => ({ doc: value.doc, queue: runQueue, savedRev: editor.version, canSave: canSaveCharts, onEdit: editorsShut ? undefined : editChart, onOwnSheet: editorsShut ? undefined : onOwnSheet, ownSheetWhy: tabLimitWhy, back: backHome, onDelete: onDeleteChart, shown: shownObject, editing: editedChart, select: chartMade, onGoTo }),
    [value.doc, runQueue, editor.version, canSaveCharts, editorsShut, editChart, onOwnSheet, tabLimitWhy, backHome, onDeleteChart, shownObject, editedChart, chartMade, onGoTo],
  );
  const chartSources = useMemo(() => chartSourceTabs(value.doc), [value.doc]);
  const exportJobs = useExportJobs(ws, id);
  const gridRange = gridSelection.current?.range;
  const exportSelection: CellRange | null = sheetTab
    ? sheetRange
    : !vizTab && gridRange !== undefined
      ? { r0: gridRange.y, c0: gridRange.x, r1: gridRange.y + gridRange.height - 1, c1: gridRange.x + gridRange.width - 1 }
      : null;
  const startExport = (key: string, format: ExportFormat, scope: ExportScope) => {
    const onData = key === activeKey && tab !== undefined && !sheetTab && !vizTab;
    exportJobs.start({ tab: fillTable(tabByKey(value.doc, key))?.id ?? key, format, scope, selection: scope === "selection" ? exportSelection : null, session: onData ? source.session() : null });
  };
  // A table over a sheet's cells is not in the sheet's file: it has its own, with the rows of the session on screen.
  const exportTable = (key: string, format: ExportFormat) => exportJobs.start({ tab: key, format, scope: "tab", selection: null, session: liveTables.get(key)?.source?.session() ?? null });
  const overCells = tablesOverCells(sheetTables);
  const tableToExport = overCells.find(t => t.id === optionsTable(selectedTable, overCells).id);
  // Import (S4 F4): File > Import file… or a file dropped on the grid area → preview → a new sheet tab, one undo step.
  // The imported tab until a save holds it: a version conflict on that save reloads the workbook and appends it once more.
  // `key` is the key it got in this workbook, so a second import of the same file (same content) is told apart.
  const pendingImport = useRef<{ tab: SheetTab; key: string; retried: boolean } | null>(null);
  const appendImported = useCallback(
    (tab: SheetTab) =>
      edit(
        c => {
          const tabs = c.doc.tabs ?? [];
          const key = takenIds(c.doc).has(tab.key) ? newTabKey(c.doc) : tab.key;
          if (pendingImport.current?.tab === tab) pendingImport.current.key = key;
          return { ...c, doc: addTab(c.doc, { ...tab, key, name: uniqueTabName(tab.name, tabs) }) };
        },
        { now: true },
      ),
    [edit],
  );
  const [importedFiles, setImportedFiles] = useState<readonly ImportedFile[]>([]);
  const onImported = (tab: SheetTab, late: string[], fileName: string) => {
    pendingImport.current = { tab, key: tab.key, retried: false };
    if (late.length > 0) setImportedFiles(all => [...all, { key: (all.at(-1)?.key ?? 0) + 1, fileName, notices: late }]);
    appendImported(tab);
  };
  const importMaxMb = useSheetsImportMaxMb(ws);
  const importer = useImport(ws, id, { maxMb: importMaxMb, onImported, gate: lease.gate });
  const importInput = useRef<HTMLInputElement>(null);
  const canImport = writable && importer.state.phase === "idle" && tabsNow.length < maxTabs;
  useEffect(() => {
    const pending = pendingImport.current;
    if (pending === null) return;
    if (status === "saved" && isSaved(pending, saved.doc.tabs ?? [])) pendingImport.current = null;
    else if (status === "conflict") {
      if (pending.retried) {
        pendingImport.current = null;
        return;
      }
      pending.retried = true;
      void editor.reload().then(() => appendImported(pending.tab));
    }
  }, [status, saved, editor, appendImported]);
  // A file dropped anywhere else on the screen (the import dialog, the toolbar) is held from the browser too, which would
  // otherwise open it and leave the workbook; only the grid area takes a drop (above).
  useEffect(() => {
    const hold = (event: DragEvent) => {
      if (event.defaultPrevented || !draggingFiles(event.dataTransfer)) return;
      event.preventDefault();
      if (event.dataTransfer !== null) event.dataTransfer.dropEffect = "none";
    };
    window.addEventListener("dragover", hold);
    window.addEventListener("drop", hold);
    return () => {
      window.removeEventListener("dragover", hold);
      window.removeEventListener("drop", hold);
    };
  }, []);
  const pickImportFile = (files: FileList | null | undefined) => {
    const file = files?.[0];
    if (file === undefined) return;
    if (canImport) importer.upload(file);
    // A writer dropping a file at the tab limit is told why, in the words the disabled File → Import file… item uses.
    else if (writable && importer.state.phase === "idle" && tabLimitWhy !== null) setTabNotice(tabLimitWhy);
  };
  // Insert > Connected table (G3 F7): a workbook of schema 2 takes tables on its sheets; one of schema 1 gets a data tab, as before.
  const onSheets = value.doc.schema === 2;
  const filledBy = filled;
  const tableChoice = onSheets ? insertTableChoice(filledBy, tabLimitWhy) : null;
  const maxRows = useSheetsMaxRows(ws);
  /** The sheet the dialog added for its table, until the table is on it: it goes again when the person gives up. */
  const sheetAdded = useRef<{ key: string; before: string } | null>(null);
  const tableIn = useRef(false);
  const insertTable = useInsertTable({
    docNow: editor.docNow,
    ops: () => sheetOps.current,
    gate: leaseGate.gate,
    flush: () => editorRef.current.flushNow(),
    place: (name): InsertPlace => {
      const doc = editor.docNow();
      const added = sheetAdded.current?.key;
      const again = added !== undefined && tabByKey(doc, added) !== undefined ? { host: added, at: { r: 0, c: 0 }, maxRows } : null;
      if (picking === "fill") {
        if (again !== null) return { ...again, fill: true };
        const made = { ...newSheetTab(doc), name: defaultTabName(name, takenNames(doc)) };
        sheetAdded.current = { key: made.key, before: activeKey };
        edit(c => ({ ...c, doc: addTab(c.doc, made) }), { now: true });
        return { host: made.key, at: { r: 0, c: 0 }, maxRows, fill: true };
      }
      const now = tabByKey(doc, doc.active_tab ?? "") ?? tabByKey(doc, activeKey) ?? doc.tabs?.[0];
      if (now !== undefined && fillTable(now) === null && ownSheetChart(now) === null) return { host: now.key, at: sheetGridRef.current?.activeCell?.() ?? { r: 0, c: 0 }, maxRows };
      const made = newSheetTab(doc);
      sheetAdded.current = { key: made.key, before: activeKey };
      edit(c => ({ ...c, doc: addTab(c.doc, made) }), { now: true });
      return { host: made.key, at: { r: 0, c: 0 }, maxRows };
    },
    onInserted: (id, place) => {
      sheetAdded.current = null;
      tableIn.current = true;
      if (place.fill === true) {
        refocusClaim.current = true;
        return;
      }
      // The place chosen may have scrolled away meanwhile.
      setPendingJump(p => ({ key: place.host, seq: (p?.seq ?? 0) + 1, r0: place.at.r, c0: place.at.c, r1: place.at.r, c1: place.at.c, object: id }));
      setEnterTable(e => ({ id, seq: (e?.seq ?? 0) + 1 }));
    },
  });
  const closePicker = (open: boolean) => {
    if (open) return;
    setPicking(null);
    const added = sheetAdded.current;
    sheetAdded.current = null;
    if (added === null || (tabByKey(editor.docNow(), added.key)?.objects?.length ?? 0) > 0) return;
    edit(c => ({ ...c, doc: { ...removeTab(c.doc, added.key), active_tab: added.before } }));
  };
  /** One table between "the whole sheet" and "a table over its cells"; it keeps the focus. */
  const setFill = (key: string, on: boolean) => {
    const shownColumns = visible.length;
    void askTable(key, t => (on ? { ...t, fill_sheet: true } : unfilled(t, shownColumns))).then(done => {
      if (!done) return;
      if (on) refocusClaim.current = true;
      else setEnterTable(e => ({ id: key, seq: (e?.seq ?? 0) + 1 }));
    });
  };
  const editorTops = editor.tops();
  /** A change of a pivot that was refused after its editor was gone. */
  const strayProblem = editProblem !== null && editProblem.id !== (panelPivot ?? panelChart)?.id ? editProblem.text : null;
  const shell: ShellContext = {
    // The toolbars and menus are off while someone else has control; typing in the grid is not (it waits in the editor).
    writable: writable && !lease.blocked,
    writeOffWhy: lockedWhy,
    canCreate: canWrite,
    canTrash,
    trashing: trash.isPending,
    tab: tab === undefined ? null : tabKind(tab),
    canUndo: objectEdits.waiting || editor.canUndo || sheetUndo.canUndo,
    canRedo: (editor.canRedo || sheetUndo.canRedo) && redoFrom(sheetUndo.canRedo || sheetUndo.canUndo ? activeSteps.tops : {}, editorTops) !== null,
    undo: undoAny,
    redo: redoAny,
    sheetGrid: sheetTab ? sheetGrid : null,
    panel: sidePanel.panel?.kind ?? null,
    togglePanel,
    gridlines,
    setGridlines,
    zoom,
    setZoom,
    insert: choices,
    tabLimitWhy,
    pivotEditorWhy: !onSheets || !sheetTab ? undefined : !editorsShut ? null : "You can view this workbook but not edit it",
    insertPivot: () => (onSheets ? askPivot() : choices.pivot.sourceKey !== null && edit(c => ({ ...c, doc: insertPivotTab(c.doc, choices.pivot.sourceKey!) }))),
    insertChart: () => (onSheets ? void placeChart() : choices.chart.source !== null && edit(c => ({ ...c, doc: insertChartTab(c.doc, choices.chart.source!) }))),
    insertSheet: () => edit(c => ({ ...c, doc: addTab(c.doc, newSheetTab(c.doc)) })),
    insertDataTab: () => setPicking(onSheets ? "table" : "tab"),
    insertTable: tableChoice,
    unfill: filled !== null && meta !== null ? () => setFill(filled.id, false) : null,
    // Refresh of the data tab: its grid opens a new session, and that open is handed to the pivots and charts reading
    // this tab (seedSource), so they re-run on it; no other tab is opened. Not refreshSource here: it would open the
    // tab a second time (a second audit row) and leave the grid and its pivots on different sessions (spec S3-7).
    canRefresh: sheetTab ? sheetTables.length > 0 || ownChart !== null : tab !== undefined && !vizTab && current !== null,
    refresh: sheetTab ? refreshSheet : retry,
    tableOptions: onSheets ? { why: optionsOf.why, open: () => optionsOf.id !== null && openTableOptions(optionsOf.id) } : null,
    hasRefreshSettings,
    openRefreshSettings: () => setRefreshSettingsOpen(true),
    canGoToRow: statusTable !== null || (tab !== undefined && !sheetTab && !vizTab && meta !== null),
    goToRow: () => setGoToOpen(true),
    newWorkbook: () => navigate(`/explore/${ws}/sheets?new=1${workbook.folder_id ? `&folder=${workbook.folder_id}` : ""}`),
    openList: () => navigate(`/explore/${ws}/sheets`),
    makeCopy: () =>
      copyWorkbook.mutate(
        { id, name: `Copy of ${value.name}` },
        { onSuccess: copy => navigate(`/explore/${ws}/sheets/${copy.id}`), onError: () => setTabNotice("The copy was not made. Try again.") },
      ),
    moveToTrash: () => trash.mutate(id, { onSuccess: () => navigate(`/explore/${ws}/sheets`) }),
    customFormat: () => setCustomOpen(true),
    confirmMerge: setPendingMerge,
    openShortcuts: () => setShortcutsOpen(true),
    openDocs: () => window.open(DOCS_URL, "_blank", "noopener,noreferrer"),
    canExport,
    exportMaxRows,
    exportSelection,
    exportAs: (format, scope) => startExport(activeKey, format, scope),
    exportTable: overCells.length === 0 ? null : { name: tableToExport?.name ?? null, start: format => tableToExport !== undefined && exportTable(tableToExport.id, format) },
    canImport,
    importFile: () => importInput.current?.click(),
  };
  // Comments: a new comment goes on the selected cell, or on the cell or row a menu's "Add comment" named until the
  // selection moves. The box keeps its text whatever the target becomes (spec §7.1: pick the cell again).
  type CommentPlace = { kind: "cell"; r: number; c: number } | { kind: "row"; r: number };
  const [commentPin, setCommentPin] = useState<{ place: CommentPlace; range: CellRange | null } | null>(null);
  const [commentFocus, setCommentFocus] = useState(0);
  const canAddComment = comments.visible && comments.canComment && sheetTab;
  const pinned = commentPin !== null && commentPin.range === sheetRange ? commentPin.place : null;
  const commentPlace: CommentPlace | null = !sheetTab ? null : (pinned ?? (sheetRange === null ? null : { kind: "cell", r: sheetRange.r0, c: sheetRange.c0 }));
  const commentTarget: CommentTarget | null =
    commentPlace === null
      ? null
      : commentPlace.kind === "row"
        ? { anchor: { kind: "row", tab: activeKey, r: commentPlace.r }, label: `Row ${commentPlace.r + 1}` }
        : { anchor: { kind: "cell", tab: activeKey, r: commentPlace.r, c: commentPlace.c }, label: `${columnLetter(commentPlace.c)}${commentPlace.r + 1}` };
  const openCommentBox = (place?: CommentPlace) => {
    setCommentPin(place === undefined ? null : { place, range: sheetRange });
    sidePanel.open({ kind: "comments" });
    setCommentFocus(n => n + 1);
  };
  // Stable across renders, so the `?comment=` effect below and the comments pane do not see a new function each time.
  const docNow = useRef(value.doc);
  docNow.current = value.doc;
  const showThread = useCallback(
    (t: CommentThread) => {
      const p = t.anchor;
      if (!canShowThread(p, key => tabByKey(docNow.current, key) !== undefined) || p.r === null) return;
      const r = p.r;
      const c = p.c ?? 0;
      setPendingJump(j => ({ key: p.tab, seq: (j?.seq ?? 0) + 1, r0: r, c0: c, r1: r, c1: c }));
      if (p.tab !== activeKey) look(p.tab);
    },
    [activeKey, look],
  );
  // Comments on rows of the connected table the person works in (S5 F6): counted with the others, and enough for the pane to show.
  const rowComments = useRowState(rowStore, s => {
    const table = activeTable(s);
    const session = table === null ? undefined : s.sessions[table.object];
    return session?.shown === true ? session.comments : null;
  }, null);
  const commentsShown = comments.visible || rowComments !== null;
  const openComments = (comments.visible ? comments.openCount : 0) + (rowComments?.openCount ?? 0);
  useEffect(() => {
    rowStore?.opensPane(() => sidePanel.open({ kind: "comments" }));
  });
  // The `?comment=` thread, once the comments are there: open the pane, go to its tab and cell, show it (spec §10).
  const [reveal, setReveal] = useState<CommentThread | null>(null);
  const linkedDone = useRef(false);
  const openPanel = sidePanel.open;
  useEffect(() => {
    if (linkedDone.current || linkedThread === null) return;
    if (linkedThread.anchor.kind === "table_row") {
      linkedDone.current = true;
      openPanel({ kind: "comments" });
      rowStore?.link(linkedThread);
      // To its data tab, or to the table's place on its sheet; the table shows the row once it is there.
      const { tab: key } = linkedThread.anchor;
      const found = findObject(docNow.current, key);
      const host = found?.host.key ?? key;
      if (tabByKey(docNow.current, host) === undefined) return;
      if (found !== null) setPendingJump(j => ({ key: host, seq: (j?.seq ?? 0) + 1, r0: found.object.anchor.r, c0: found.object.anchor.c, r1: found.object.anchor.r, c1: found.object.anchor.c, object: found.object.id }));
      look(host);
      return;
    }
    if (!comments.visible) return;
    linkedDone.current = true;
    openPanel({ kind: "comments" });
    showThread(linkedThread);
    setReveal(linkedThread);
  }, [linkedThread, comments.visible, openPanel, showThread, rowStore, look]);
  // `?object=` (a dashboard tile's "Open in Sheets"): the sheet that holds it opens, scrolled to it with it selected. Used once, so a
  // reload or Back does not pull the person away from where they went since.
  useEffect(() => {
    if (linkedObject === null) return;
    setParams(
      now => {
        const next = new URLSearchParams(now);
        next.delete("object");
        next.delete("tab");
        return next;
      },
      { replace: true },
    );
    const doc = docNow.current;
    const found = findObject(doc, linkedObject);
    const host = found?.host.key ?? (tabByKey(doc, linkedObject) === undefined ? null : linkedObject);
    if (host === null) return setTabNotice("That chart was deleted.");
    if (found?.object.type === "chart") return onGoTo(linkedObject);
    look(host);
    if (found === null) return;
    const { r, c } = found.object.anchor;
    setPendingJump(j => ({ key: host, seq: (j?.seq ?? 0) + 1, r0: r, c0: c, r1: r, c1: c, object: linkedObject }));
  }, [linkedObject, look, setParams, onGoTo]);
  // "Not here? Share the workbook" (spec §7.4) only for those who may share it: the same rule as the Share button.
  const onShare = canShare ? () => setShareOpen(true) : undefined;
  const tabMarks = useMemo(() => (comments.visible && sheetTab ? commentMarks(comments.open, activeKey) : NO_MARKS), [comments.visible, comments.open, sheetTab, activeKey]);
  const openCommentRef = useRef<(() => void) | null>(null);
  useEffect(() => {
    const table = rowStore === null ? null : activeTable(rowStore.get());
    openCommentRef.current = table !== null && rowComments?.canComment === true ? () => rowStore?.comment(table.object) : canAddComment ? () => openCommentBox() : null;
  });

  // Bound shortcuts (Ctrl+B …) run from anywhere on the screen, never while a field or the cell editor has the key.
  // Alt+Shift+letter, which opens a menu, is the menu bar's own listener.
  const shellRef = useRef(shell);
  useEffect(() => {
    shellRef.current = shell;
  });
  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      // F6 and Shift+F6 move between the menu bar, toolbar, name box, grid, side panel and sheet tabs.
      const focusGrid = () => {
        const grid = shellRef.current.sheetGrid ?? gridHandle.current;
        if (grid === null || grid === undefined) return false;
        grid.focus();
        return true;
      };
      if (stepRegion(event, { focusGrid })) return;
      const openComment = openCommentRef.current;
      if (openComment !== null && runCommentShortcut(event, openComment)) return;
      runShortcut(event, shellActions, shellRef.current);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [shellActions]);

  return (
    // A full-height column inside <main>: the grid takes whatever the header, tabs and chips leave, so the status bar
    // stays on screen at any window height (a fixed calc() of the viewport ran past the footer at 1440×900).
    <PageContainer className="flex h-full min-h-0 flex-col">
      <BackLink ws={ws} />
      <div className="flex flex-wrap items-center gap-2" data-name="title-row">
        <Sheet aria-hidden className="h-5 w-5 text-primary" />
        <WorkbookTitle name={value.name} canRename={writable} onChange={name => edit(c => ({ ...c, name }), { coalesce: "name" })} />
        <div role="status" className={cn("text-xs", status === "offline" || status === "conflict" || status === "too_large" ? "text-destructive" : "text-muted-foreground")}>
          {status === "conflict" ? (
            <span className="inline-flex items-center gap-2">
              This workbook changed elsewhere. Your edit is kept as an unsaved copy.
              <Button type="button" size="sm" variant="outline" onClick={reloadAll}>
                Reload
              </Button>
            </span>
          ) : (
            STATUS_TEXT[status]
          )}
        </div>
        <div className="ml-auto flex items-center gap-2">
          {commentsShown && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className={cn("h-7 gap-1 px-2", sidePanel.panel?.kind === "comments" && "bg-muted")}
              aria-pressed={sidePanel.panel?.kind === "comments"}
              aria-label={openComments === 1 ? "Comments, 1 open" : `Comments, ${openComments} open`}
              data-name="comments-toggle"
              onClick={() => togglePanel("comments")}
            >
              <MessageSquare aria-hidden className="h-4 w-4" />
              <span className="hidden sm:inline">Comments</span>
              {openComments > 0 && <span className="rounded-full bg-primary px-1.5 text-xs leading-4 text-primary-foreground">{openComments}</span>}
            </Button>
          )}
          {canShare && (
            <Button type="button" size="sm" aria-label="Share" onClick={() => setShareOpen(true)}>
              <Share2 aria-hidden className="h-4 w-4" />
              <span className="hidden sm:inline">Share</span>
            </Button>
          )}
        </div>
      </div>
      <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 border-b pb-1" data-name="shell-bars">
        <MenuBar
          actions={shellActions}
          ctx={shell}
          trailing={
            coedit ? (
              <PresenceAvatars store={presenceStore} roster={presenceRoster} tabs={tabsNow} activeTab={activeKey} onGoTo={goToPresence} />
            ) : undefined
          }
        />
        <Toolbar actions={shellActions} ctx={shell} />
      </div>
      {trash.isError && (
        <p role="alert" className="mt-2 text-sm text-destructive">
          {errorText(trash.error, "Failed to move the workbook to Trash.")}
        </p>
      )}
      {!coedit && <EditControlBar lease={lease} canWrite={canWrite} />}
      {!coedit && <EditRequestBanner requests={lease.requests} answer={lease.answer} />}
      <MergeNotice lines={editor.mergeNotice} dismiss={editor.dismissMergeNotice} />
      {coedit && (
        <CoeditWorkbookBanner
          state={coeditKeptNow}
          excludeTab={sheetTab ? activeKey : null}
          tabNames={tabNamesNow}
          onDiscard={tabs => {
            coeditRegistry?.discardKept(tabs);
            if (userId === null) return;
            let stored = loadUnsent(userId, id);
            if (stored === null) return;
            for (const tab of tabs) {
              if (stored === null) break;
              stored = splitByTab(stored, tab).rest;
            }
            if (stored === null) clearUnsentWorkbook(userId, id);
            else saveUnsent(userId, id, stored);
          }}
        />
      )}
      {!writable && <p className="mt-1 text-xs text-muted-foreground">View only: you can read this workbook but not change it.</p>}

      {tab !== undefined && !sheetTab && !vizTab && (
        <div className="mt-2">
          <BrokenFormulas columns={columns} onFix={focusFormula} canWrite={writable} rejected={rejected} />
          <WorkbookFormulaBar
            mode="column"
            nameBox={{
              address: formatAddress(selectedRow, activeCol),
              tabNames: tabsNow.map(t => t.name),
              tables: namedTables,
              charts: namedCharts,
              limits: { rows: Math.max(1, rowCount ?? 1), cols: Math.max(1, visible.length) },
              onJump: jumpOnData,
              onDone: giveFocusToGrid,
            }}
            column={selectedColumn}
            tab={dataKey}
            functions={formulaTools.functions}
            check={formulaTools.check}
            canWrite={writable}
            unavailable={formulaTools.unavailable}
            focusKey={barFocus}
            onSave={(col, formula) => change(t => setCalcFormula(t, col, formula), true)}
          />
        </div>
      )}
      {(vizTab || ownChart !== null) && tab !== undefined && (
        <div className="mt-2">
          <WorkbookFormulaBar mode="viz" kind={vizTab && tabKind(tab) === "pivot" ? "Pivot table" : "Chart"} />
        </div>
      )}

      <div className={cn("mt-2", vizTab && "hidden")}>
        <FilterChips filters={tab?.filters ?? []} titles={titles} onRemove={col => change(t => removeFilter(t, col), true)} canWrite={writable} />
      </div>

      {(docRefusal ?? tabNotice ?? movedNotice ?? strayProblem) !== null && (
        <p role="alert" className="mt-2 text-sm text-destructive" data-name="tab-notice">
          {docRefusal ?? tabNotice ?? movedNotice ?? strayProblem}
        </p>
      )}
      <div className="mt-2 flex min-h-[320px] flex-1 gap-0 rounded-md border" data-name="workbook-grid-area"
        onKeyDownCapture={onGridAreaKeyDown}
        onDragOver={event => {
          if (!draggingFiles(event.dataTransfer)) return;
          // Always held from the browser, which would otherwise open the file and leave the workbook.
          event.preventDefault();
          event.dataTransfer.dropEffect = canImport ? "copy" : "none";
        }}
        onDrop={event => {
          if (!draggingFiles(event.dataTransfer)) return;
          event.preventDefault();
          pickImportFile(event.dataTransfer.files);
        }}
      >
        <div ref={gridArea} data-testid={GRID_TEST_ID} tabIndex={-1} className="relative flex min-w-0 flex-1 flex-col outline-none">
          {/* Edited together, a tab with no cell grid still needs the queue for document changes. */}
          {(filled !== null || ownChart !== null || (coedit && !sheetTab)) && (
            <FillTablePane
              key={activeKey}
              ws={ws}
              workbookId={id}
              tab={activeKey}
              currentRev={editor.currentRev}
              onRev={editor.adoptRev}
              onObjects={editor.adoptObjects}
              onConflict={editor.noteConflict}
              reloadWorkbook={editor.reload}
              refreshRev={editor.refreshRev}
              exclusive={editor.exclusive}
              gate={coedit ? COEDIT_GATE : leaseGate.gate}
              coedit={coeditMode}
              user={me?.user_id ?? null}
              layoutRev={layoutRevNow}
              onDocStep={onDocStep}
              onOps={onOps}
              onCellsState={setPaneCells}
              onReload={retry}
              steps={activeSteps}
              tabNames={tabsNow.map(t => t.name)}
              tabKeys={tabsNow.map(t => t.key)}
            />
          )}
          {!vizTab && <OpenNotices warnings={notices.warnings} dismissed={notices.dismissed} onDismiss={dismissNotices} />}
          {vizTab && tab.kind === "chart" ? (
            <ChartPane
              editorHost={vizPanelOpen ? editorHost : null}
              onOpenEditor={reopenEditor}
              workbookId={id}
              tab={tab}
              tabs={value.doc.tabs ?? []}
              writable={writable}
              onChange={viz => edit(c => ({ ...c, doc: patchTab(c.doc, tab.key, t => ({ ...t, viz })) }))}
              persisted={vizPersisted}
              savedRev={editor.version}
            />
          ) : vizTab ? (
            <PivotTabPane
              editorHost={vizPanelOpen ? editorHost : null}
              onOpenEditor={reopenEditor}
              workbookId={id}
              tab={tab}
              tabs={value.doc.tabs ?? []}
              writable={writable}
              onChange={viz => edit(c => ({ ...c, doc: patchTab(c.doc, tab.key, t => ({ ...t, viz })) }))}
              maxTabs={maxTabs}
              persisted={vizPersisted}
              savedRev={editor.version}
              onDrilled={drilled => edit(c => ({ ...c, doc: addDrillTab(c.doc, drilled) }))}
            />
          ) : ownChart !== null ? (
            <div className="relative min-h-0 flex-1">
              <ChartSheetPane key={ownChart.id} ws={ws} workbookId={id} chart={ownChart} screen={chartScreen} canWrite={!editorsShut} />
            </div>
          ) : sheetTab && (savedTab === undefined || tabKind(savedTab) !== "sheet") ? (
            // The server opens a tab from the saved document: a sheet tab added a moment ago waits for its first save.
            <Skeleton className="h-full w-full" data-name="sheet-tab-saving" />
          ) : sheetTab ? (
            <SheetTabPane
              ws={ws}
              workbookId={id}
              tab={activeKey}
              mode={prefersDark(theme) ? "dark" : "light"}
              canWrite={writable}
              functions={formulaTools.functions}
              check={formulaTools.check}
              currentRev={editor.currentRev}
              onRev={editor.adoptRev}
              onObjects={editor.adoptObjects}
              onConflict={editor.noteConflict}
              reloadWorkbook={editor.reload}
              refreshRev={editor.refreshRev}
              exclusive={editor.exclusive}
              gate={coedit ? COEDIT_GATE : leaseGate.gate}
              coedit={coeditMode}
              onCoeditNotice={setCoeditNotice}
              user={me?.user_id ?? null}
              layoutRev={layoutRevNow}
              onDocStep={onDocStep}
              onOps={onOps}
              onCellsState={setPaneCells}
              onRange={onSheetRange}
              onSource={onSource}
              onEditing={onEditing}
              presence={coedit && presenceStore !== null ? { store: presenceStore, ownClient: clientId, tabKey: activeKey } : undefined}
              initialCell={placeByTab[activeKey]}
              onStats={onSheetStats}
              onApi={setSheetGrid}
              onNotices={onNotices}
              gridlines={gridlines}
              zoom={zoom / 100}
              objects={tab?.objects}
              workbookPivots={tabsNow.some(t => t.objects?.some(o => o.type === "pivot") === true)}
              canExport={canExport}
              enterTable={enterTable}
              onTableEntered={onTableEntered}
              onFillTable={key => setFill(key, true)}
              onChangeTable={askTable}
              onUndo={undoAny}
              onRedo={redoAny}
              onTableOptions={openTableOptions}
              drill={drill}
              onChangePivot={(key, fn) => void changePivot(key, fn)}
              onPivotTable={askPivot}
              onDeleteTable={key => setDeleteAsked({ kind: "table", id: key, name: tableOf(key)?.name ?? "" })}
              onDownloadTable={exportTable}
              viewOnly={!canWrite}
              liveTables={liveTables}
              onGoToRow={openGoToRow}
              readAgain={readAgain}
              steps={activeSteps}
              tabNames={tabsNow.map(t => t.name)}
              tabKeys={tabsNow.map(t => t.key)}
              namedTables={namedTables}
              namedCharts={namedCharts}
              onJumpTab={jumpToTab}
              jumpRequest={pendingJump !== null && pendingJump.key === activeKey ? pendingJump : null}
              commentMarks={tabMarks}
              onAddComment={canAddComment ? openCommentBox : undefined}
              charts={chartScreen}
              condHost={condHost}
            />
          ) : forbidden !== null ? (
            <div className="p-4">
              <SourceForbidden ws={ws} object={forbidden} />
            </div>
          ) : current?.error != null && refusal?.kind !== "column" ? (
            <p role="alert" className="flex items-center gap-2 p-4 text-sm text-destructive">
              {refusal?.kind === "nothing_orderable" ? NOTHING_ORDERABLE_TEXT : sheetErrorText(current.error, "Failed to open the data.")}
              {isWindowUnavailable(current.error) && <RetryButton onClick={retry} />}
            </p>
          ) : meta === null || tab === undefined ? (
            <Skeleton className="h-full w-full" />
          ) : (
            <>
              {sortNotice !== null && (
                <p role="alert" className="border-b px-3 py-1 text-sm text-destructive">
                  {sortNotice}
                </p>
              )}
              {loadError !== null && refusal?.kind !== "column" && (
                <p role="alert" className="flex items-center gap-2 border-b px-3 py-1 text-sm text-destructive">
                  {refusal?.kind === "nothing_orderable" ? NOTHING_ORDERABLE_TEXT : sheetErrorText(loadError, "Failed to load rows.")}
                  {(isWindowUnavailable(loadError) || isWindowLimit(loadError)) && <RetryButton onClick={retry} />}
                </p>
              )}
              {edgeError !== null && (
                <p role="alert" className="flex items-center gap-2 border-b px-3 py-1 text-sm text-destructive">
                  {isUnsupportedEngine(edgeError)
                    ? "Jumping to the edge of the data works on Trino sources only."
                    : sheetErrorText(edgeError, "Failed to find the edge of the data.")}
                  {isWindowUnavailable(edgeError) && (
                    <RetryButton
                      onClick={() => {
                        const last = lastEdge.current;
                        if (last !== null) onEdgeKey(last.col, last.row, last.dir);
                      }}
                    />
                  )}
                </p>
              )}
              {copyMessage !== null &&
                (copyMessage.tone === "status" ? (
                  <p role="status" className="border-b px-3 py-1 text-sm text-muted-foreground">
                    {copyMessage.text}
                  </p>
                ) : (
                  <p role="alert" className="border-b px-3 py-1 text-sm text-destructive">
                    {copyMessage.text}
                  </p>
                ))}
              {building !== null && <BuildingBar progress={building} />}
              <div className="min-h-0 flex-1">
                <SheetGrid
                  gridlines={gridlines}
                  zoom={zoom / 100}
                  handleRef={gridHandle}
                  source={source}
                  columns={visible}
                  frozen={Math.min(tab.frozen?.columns ?? 0, visible.length)}
                  sort={tab.sort ?? []}
                  filters={tab.filters ?? []}
                  mode={prefersDark(theme) ? "dark" : "light"}
                  onColumnWidth={(col, width) => change(t => setColumnProp(t, col, { width }))}
                  onColumnMove={(col, to) => {
                    const target = visible[to];
                    if (target === undefined || meta === null) return;
                    change(t => moveColumn(t, meta, col, columns.findIndex(c => c.id === target.id)));
                  }}
                  onHeaderMenu={(col, bounds) => {
                    // Driven from the grid unless focus sat on some other control when the menu opened.
                    const active = document.activeElement;
                    menuFromGrid.current = active === null || active === document.body || gridArea.current?.contains(active) === true;
                    pickChangesSession.current = false;
                    pickEditsFormula.current = false;
                    afterMenu.keep();
                    setMenu({ id: col, x: bounds.x, y: bounds.y + bounds.height });
                  }}
                  onLoadError={setLoadError}
                  selection={gridSelection}
                  onSelectionChange={setGridSelection}
                  copyOrigin={copyOrigin}
                  onEdgeKey={onEdgeKey}
                  onGoToRowKey={() => setGoToOpen(true)}
                  jump={jump}
                  onCopy={onCopy}
                  rowComments={{ object: dataKey, name: tab.name, source, columns, meta, onShow: goToRow }}
                />
              </div>
            </>
          )}
        </div>
        {menu !== null && columns.some(c => c.id === menu.id) && (
          <ColumnMenu
            key={`${menu.id}:${menu.x}:${menu.y}`}
            column={columns.find(c => c.id === menu.id)!}
            anchor={menu}
            sort={tab?.sort?.[0]}
            actions={menuActions}
            canWrite={writable}
            sortable={!unsortable.has(menu.id)}
            notice={menuNotice?.column === menu.id ? menuNotice.text : null}
            onClose={() => {
              setMenu(null);
              setMenuNotice(null);
              // The menu and its dialogs let go of focus without returning it: the grid's active cell gets it back.
              // A sort swaps the grid for a skeleton and back: then the focus waits for the new grid.
              if (menuFromGrid.current && pickChangesSession.current) refocusClaim.current = true;
              if (!pickEditsFormula.current) afterMenu.give();
            }}
          />
        )}
        {addCalcAfter !== null && tab !== undefined && meta !== null && (
          <AddCalcColumn
            tab={dataKey}
            functions={formulaTools.functions}
            check={formulaTools.check}
            unavailable={formulaTools.unavailable}
            afterTitle={addCalcAfter.after === null ? null : (titles.get(addCalcAfter.after) ?? null)}
            nameError={name => (canAddCalc(tab) ? calcNameError(name, tab, meta) : "A tab can have at most 50 calculated columns.")}
            onSubmit={input => {
              change(t => addCalcColumn(t, meta, input, addCalcAfter.after)?.tab ?? t, true);
              setAddCalcAfter(null);
            }}
            onClose={() => setAddCalcAfter(null)}
          />
        )}
        {writable && (
          <OpenSourceDialog
            ws={ws}
            open={picking !== null}
            onOpenChange={closePicker}
            onCreated={() => undefined}
            tabs={picking === "table" || picking === "fill" ? takenNames(value.doc).map((t, i) => ({ key: String(i), name: t.name })) : (value.doc.tabs ?? [])}
            words={picking === "table" ? tableWords(filledBy) : undefined}
            onCloseAutoFocus={event => {
              // The new table takes the focus; the menu the dialog was opened from must not.
              if (tableIn.current) event.preventDefault();
              tableIn.current = false;
            }}
            onPicked={(picked, name) => {
              if (picking === "table" || picking === "fill") return insertTable(picked, name);
              edit(c => ({
                ...c,
                doc: addTab(c.doc, { key: newTabKey(c.doc), name: uniqueTabName(name, c.doc.tabs ?? []), kind: "data", source: picked }),
              }));
            }}
          />
        )}
        {pivotAsked !== null && (
          <InsertPivotDialog
            tables={tableNames}
            source={pivotAsked.source}
            cell={formatAddress(pivotAsked.cell.r, pivotAsked.cell.c)}
            why={pivotPlaces}
            onInsert={placePivot}
            onClose={() => setPivotAsked(null)}
            onCloseFocus={() => (sheetTab ? sheetGridRef.current?.focus() : giveFocusToGrid())}
          />
        )}
        {deleteAsked !== null && (
          <DeleteObjectDialog
            workbookId={id}
            kind={deleteAsked.kind}
            id={deleteAsked.id}
            unknown={deleteAsked.unknown}
            name={deleteAsked.name}
            readers={objectReaders(value.doc, deleteAsked.id)}
            onDelete={() => void deleteObject(deleteAsked)}
            onClose={() => setDeleteAsked(null)}
            onCloseFocus={() => (deleteAsked.kind === "chart" ? focusChart(deleteAsked.id) : sheetGridRef.current?.focus())}
          />
        )}
        {backAsked !== null && ownChart?.id === backAsked && (
          <BackToSheetDialog
            name={ownChart.name}
            places={backPlaces(value.doc, backAsked)}
            onPick={target => {
              setBackAsked(null);
              void moveChart(backAsked, doc => moveBack(doc, backAsked, target));
            }}
            onClose={() => setBackAsked(null)}
            onCloseFocus={() => focusChart(backAsked)}
          />
        )}
        <CustomFormatDialog open={customOpen} initial={sheetGrid?.style.num_fmt ?? ""} onApply={code => sheetGrid?.format({ num_fmt: code })} onOpenChange={setCustomOpen} />
        <MergeConfirmDialog open={pendingMerge !== null} onConfirm={() => pendingMerge !== null && sheetGrid?.merge(pendingMerge)} onOpenChange={open => !open && setPendingMerge(null)} />
        <ShortcutsDialog open={shortcutsOpen} onOpenChange={setShortcutsOpen} charts={onSheets} comments={(comments.visible && comments.canComment) || rowComments?.canComment === true} />
        <RefreshSettingsDialog
          ws={ws}
          id={id}
          open={refreshSettingsOpen}
          onOpenChange={setRefreshSettingsOpen}
          canWrite={writable}
          tabs={[...tableNames, ...tabsNow]}
          onRefreshed={onRefreshed}
          onCloseFocus={() => {
            const grid = sheetTab ? sheetGrid : vizTab ? null : gridHandle.current;
            if (grid === null) return focusMenuBar();
            if (!sheetTab || selectedTable === null || sheetGrid?.focusTable?.(selectedTable) !== true) grid.focus();
            return true;
          }}
        />
        {rowStore !== null && <RowSessions store={rowStore} ws={ws} workbookId={id} canComment={commentsOn} rev={() => editor.currentRev() ?? 0} />}
        <SidePanel panel={sidePanel.panel} onClose={sidePanel.close}>
          {historyOpen && (
            <VersionHistory
              ws={ws}
              id={id}
              currentVersion={editor.version}
              canRestore={writable && !lease.blocked && status === "saved"}
              unsavedCopies={editor.unsavedCopies}
              onRestore={editor.restoreVersion}
              onApplyCopy={editor.applyCopy}
            />
          )}
          {panelPivot !== null && (
            <PivotObjectPane
              key={panelPivot.id}
              workbookId={id}
              pivot={objectEdits.shown(panelPivot)}
              source={"tab" in panelPivot.viz.source ? tableOf(panelPivot.viz.source.tab) : null}
              canWrite={!editorsShut && !lease.blocked}
              problem={editProblem?.id === panelPivot.id ? editProblem.text : null}
              onChange={viz => objectEdits.edit(panelPivot.id, { viz })}
              onDelete={() => setDeleteAsked({ kind: "pivot", id: panelPivot.id, name: panelPivot.name })}
            />
          )}
          {panelChart !== null && (
            <ChartObjectPane
              key={panelChart.id}
              workbookId={id}
              chart={objectEdits.shown(panelChart)}
              tabs={chartSources}
              queue={runQueue}
              savedRev={editor.version}
              canWrite={!editorsShut && !lease.blocked}
              problem={editProblem?.id === panelChart.id ? editProblem.text : null}
              onChange={patch => objectEdits.edit(panelChart.id, patch)}
            />
          )}
          {vizPanelOpen && !sheetTab && <div ref={setEditorHost} data-name="viz-editor-host" />}
          {sidePanel.panel?.kind === "comments" && commentsShown && rowStore !== null && (
            <Suspense fallback={<p className="p-3 text-sm text-muted-foreground">Loading comments…</p>}>
              <CommentsPane store={rowStore} canWrite={writable} comments={comments} target={commentTarget} tabName={key => tabByKey(value.doc, key)?.name} onShow={showThread} focusKey={commentFocus} reveal={reveal} onShare={onShare} />
            </Suspense>
          )}
          {paneTable !== null && (
            <TablePane
              key={paneTable.id}
              live={liveTables}
              ws={ws}
              table={paneTable}
              meta={paneTable.id === filled?.id ? meta : undefined}
              canWrite={writable && !lease.blocked}
              onChange={fn => void askTable(paneTable.id, fn)}
              onRename={name => renameTable(paneTable, name)}
              onChangeSource={next => changeSource(paneTable.id, next)}
              refresh={hasRefreshSettings ? <RefreshSection ws={ws} id={id} canWrite={writable} tabs={[...tableNames, ...tabsNow]} onRefreshed={onRefreshed} onReadAgain={sheetTab ? refreshSheet : retry} onSettings={() => setRefreshSettingsOpen(true)} /> : null}
            />
          )}
          {sidePanel.panel?.kind === "cond" && (sheetTab && ownChart === null ? <div ref={setCondHost} data-name="cond-host" /> : <p className="p-3 text-sm text-muted-foreground">Open a sheet with cells to see its rules.</p>)}
          {columnsOpen && <ColumnsPanel columns={columns} sort={tab?.sort?.[0]} actions={actions} canWrite={writable} openId={optionsId} onOpenChange={setOptionsId} />}
        </SidePanel>
        {canShare && (
          <Suspense fallback={null}>
            <ShareDialog ws={ws} kind="sheet" id={id} folderId={workbook.folder_id} name={value.name} open={shareOpen} onOpenChange={setShareOpen} />
          </Suspense>
        )}
      </div>
      <div data-name="bottom-bar" className="flex min-w-0 items-center border-t">
        <TabStrip
          tabs={stripTabs}
          activeKey={activeKey}
          writable={writable}
          onSelect={look}
          onRename={renameTab}
          onDelete={deleteTabWithDependents}
          dependents={key => dependentsOf(value.doc, key)}
          deleteExtra={key => <DashboardWarnings workbookId={id} going={leavingWith(value.doc, key)} />}
          onDuplicate={key => void duplicate(key)}
          onMove={(key, toIndex) => edit(c => ({ ...c, doc: moveTab(c.doc, key, toIndex) }))}
          onNewSheetTab={() => edit(c => ({ ...c, doc: addTab(c.doc, newSheetTab(c.doc)) }))}
          onNewDataTab={() => setPicking(onSheets ? "fill" : "tab")}
          maxTabs={maxTabs}
          exportMaxRows={exportMaxRows}
          onDownload={canExport ? (key, format) => startExport(key, format, "tab") : undefined}
          presenceDots={presenceDots}
        />
        {statusTable !== null ? (
          <TableStatus live={liveTables} id={statusTable} onGoToRow={openGoToRow} />
        ) : sheetTab ? (
          <StatusBar kind="sheet" stats={sheetStats} notice={coeditNotice} />
        ) : vizTab ? (
          <StatusBar kind="viz" asOf={dataTabsOf(value.doc, activeKey)[0] === undefined ? null : (asOfByTab[dataTabsOf(value.doc, activeKey)[0]!] ?? null)} />
        ) : (
          <StatusBar selection={sheetSelection} rowCount={rowCount} countUnavailable={countUnavailable} summarize={summarize} onGoToRow={() => setGoToOpen(true)} asOf={current?.asOf ?? asOfByTab[dataKey] ?? null} />
        )}
      </div>
      {/* On a narrow screen the side panel is a bottom sheet pinned over the page: this room lets the tab bar scroll clear of it. */}
      {sidePanel.panel !== null && <div aria-hidden data-name="sheet-room" className="hidden h-[45vh] shrink-0 max-[769px]:block" />}
      <GoToRowDialog
        open={goToOpen}
        total={statusTable === null ? rowCount : (liveTables.get(statusTable)?.source?.rowCount() ?? null)}
        onGo={row => (statusTable === null ? goToRow(row) : void sheetGrid?.enterTable?.(statusTable, { row, col: liveTables.get(statusTable)?.selection?.current?.cell[0] ?? 0 }))}
        onOpenChange={setGoToOpen}
        onCloseFocus={() => (statusTable === null ? giveFocusToGrid() : void sheetGrid?.focusTable?.(statusTable))}
      />
      <div className="fixed bottom-4 right-4 z-50 flex w-80 flex-col gap-2">
        <ImportToast items={importedFiles} onDismiss={key => setImportedFiles(all => all.filter(f => f.key !== key))} />
        <ExportToast entries={exportJobs.entries} onCancel={exportJobs.cancel} onDismiss={exportJobs.dismiss} />
      </div>
      <input
        ref={importInput}
        type="file"
        accept={IMPORT_ACCEPT}
        aria-label="Import file"
        tabIndex={-1}
        className="hidden"
        onChange={event => {
          pickImportFile(event.target.files);
          event.target.value = "";
        }}
      />
      <ImportPreviewDialog flow={importer} tabs={tabsNow} />
    </PageContainer>
  );
}
