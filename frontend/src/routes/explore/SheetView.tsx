import { useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, Columns3, History as HistoryIcon, Redo2, Sheet, Trash2, Undo2 } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";

import { isSheetsNotEnabled, sourceForbiddenObject, useWorkbookMutations } from "@/api/sheets";
import type { OpenTabResponse, SheetColumnMeta, Workbook } from "@/api/generated/model";
import { getSheetsListVersionsQueryKey, useSheetsGetWorkbook } from "@/api/generated/sheets/sheets";
import { PageContainer } from "@/components/layout/PageContainer";
import { ColumnMenu, type MenuAnchor } from "@/components/sheets/ColumnMenu";
import { ColumnsPanel, FilterChips, type ColumnActions } from "@/components/sheets/ColumnsPanel";
import { TabStrip } from "@/components/sheets/TabStrip";
import { SourceForbidden } from "@/components/sheets/SourceForbidden";
import { VersionHistory } from "@/components/sheets/VersionHistory";
import {
  addFilter,
  columnTitle,
  moveColumn,
  patchTab,
  removeFilter,
  removeTab,
  setColumnProp,
  setFrozen,
  setSort,
  sortFilterKey,
  tabByKey,
  viewColumns,
} from "@/components/sheets/doc/docOps";
import { FORMAT_CHOICES } from "@/components/sheets/doc/formatCell";
import { useWorkbookEditor, type SaveStatus } from "@/components/sheets/doc/useWorkbookEditor";
import { SheetGrid, type SheetGridHandle } from "@/components/sheets/grid/SheetGrid";
import { ServerWindowSource } from "@/components/sheets/grid/source/ServerWindowSource";
import { useTheme } from "@/components/theme-provider";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useAuth } from "@/auth/useAuth";
import { canManageWorkbook } from "@/lib/sheetPermissions";
import { Skeleton } from "@/components/ui/skeleton";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { errorText } from "@/lib/errorText";
import { cn } from "@/lib/utils";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";

const STATUS_TEXT: Record<Exclude<SaveStatus, "conflict">, string> = {
  saved: "Saved",
  dirty: "Unsaved changes",
  saving: "Saving…",
  offline: "Not saved: reconnecting",
  readonly: "View only",
};

const pad = (n: number) => String(n).padStart(2, "0");

/** The same UTC clock the `timestamp` cells show, with the zone named. */
function formatUtc(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())} UTC`;
}

function prefersDark(theme: string): boolean {
  if (theme === "dark") return true;
  return theme === "system" && typeof window.matchMedia === "function" && window.matchMedia("(prefers-color-scheme: dark)").matches;
}

function BackLink({ ws }: { ws: string }) {
  return (
    <Link to={`/explore/${ws}/sheets`} className="mb-2 inline-flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground">
      <ArrowLeft aria-hidden className="h-4 w-4" /> Sheets
    </Link>
  );
}

/** The workbook screen: loads the workbook, then hands it to the editor. */
export default function SheetView() {
  const { workspace: ws = "", id = "" } = useParams();
  const query = useSheetsGetWorkbook(ws, id, { query: { retry: false, refetchOnWindowFocus: false } });
  const workbook = query.data && "name" in (query.data.data as object) ? (query.data.data as Workbook) : null;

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
  if (query.isLoading || workbook === null) {
    return (
      <PageContainer>
        <BackLink ws={ws} />
        <Skeleton className="h-8 w-64" />
        <Skeleton className="mt-4 h-[320px] w-full" />
      </PageContainer>
    );
  }
  return <Workbench ws={ws} workbook={workbook} etag={query.data?.headers?.get("etag") ?? null} />;
}

interface OpenState {
  source: ServerWindowSource;
  meta: SheetColumnMeta[] | null;
  asOf: string | null;
  error: unknown;
}

function Workbench({ ws, workbook, etag }: { ws: string; workbook: Workbook; etag: string | null }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const can = useWorkspacePermission();
  const canWrite = can("sheet:write");
  const { me } = useAuth();
  // Trash follows the spec's API table (as the Sheets list does): the owner, or a sheet:manage holder; not every editor.
  const canTrash = canManageWorkbook(workbook, me, can("sheet:manage"));
  const { theme } = useTheme();
  const { trash } = useWorkbookMutations(ws);
  const id = workbook.id;

  const editor = useWorkbookEditor({
    ws,
    workbook,
    canWrite,
    etag,
    onSaved: () => void queryClient.invalidateQueries({ queryKey: getSheetsListVersionsQueryKey(ws, id) }),
  });
  const { value, saved, edit } = editor;
  useUnsavedChangesWarning(editor.status === "dirty" || editor.status === "saving" || editor.status === "offline" || editor.status === "conflict");

  const gridHandle = useRef<SheetGridHandle | null>(null);
  // When the menu or a dialog closes, focus goes back to the grid at once. A pick that changes the session (sort, filter) also
  // swaps the grid for a skeleton while the new session opens, so for that pick a claim waits for the new grid and hands it the
  // focus. The claim lives while the session is pending, and ends as soon as the user moves focus or the pointer outside the grid.
  const refocusClaim = useRef(false);
  const menuFromGrid = useRef(false);
  const pickChangesSession = useRef(false);
  const gridArea = useRef<HTMLDivElement | null>(null);
  const giveFocusToGrid = useCallback(() => gridHandle.current?.focus(), []);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [columnsOpen, setColumnsOpen] = useState(false);
  const [optionsId, setOptionsId] = useState<string | null>(null);
  const [menu, setMenu] = useState<({ id: string } & MenuAnchor) | null>(null);
  // A load error belongs to the session it came from; a new session starts clean.
  const [failedLoad, setFailedLoad] = useState<{ source: ServerWindowSource; error: unknown } | null>(null);

  const activeKey = value.doc.active_tab ?? value.doc.tabs?.[0]?.key ?? "";
  const tab = tabByKey(value.doc, activeKey);
  const savedTab = tabByKey(saved.doc, activeKey);
  // The server reads sort and filters from the saved tab: a different key is a different session.
  const sessionKey = sortFilterKey(savedTab);

  const source = useMemo(
    () => new ServerWindowSource({ ws, workbookId: id, tab: activeKey }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [ws, id, activeKey, sessionKey],
  );
  const [open, setOpen] = useState<OpenState>({ source, meta: null, asOf: null, error: null });
  useEffect(() => {
    let live = true;
    source
      .open()
      .then((opened: OpenTabResponse) => {
        if (live) setOpen({ source, meta: opened.columns, asOf: opened.data_as_of, error: null });
      })
      .catch((error: unknown) => {
        if (live) setOpen({ source, meta: null, asOf: null, error });
      });
    return () => {
      live = false;
    };
  }, [source]);
  const loadError = failedLoad?.source === source ? failedLoad.error : null;
  const setLoadError = useCallback((error: unknown) => setFailedLoad({ source, error }), [source]);
  const current = open.source === source ? open : null;
  const meta = current?.meta ?? null;
  const forbidden = current?.error === undefined || current?.error === null ? null : sourceForbiddenObject(current.error);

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

  const columns = useMemo(() => (tab !== undefined && meta !== null ? viewColumns(tab, meta) : []), [tab, meta]);
  const visible = useMemo(() => columns.filter(c => !c.hidden), [columns]);
  const titles = useMemo(() => new Map(columns.map(c => [c.id, columnTitle(c)])), [columns]);

  const change = useCallback(
    (fn: (t: NonNullable<typeof tab>) => NonNullable<typeof tab>, now = false) =>
      edit(c => ({ ...c, doc: patchTab(c.doc, activeKey, fn) }), { now }),
    [activeKey, edit],
  );

  const actions: ColumnActions = useMemo(
    () => ({
      hide: (col, hidden) => change(t => setColumnProp(t, col, { hidden })),
      sort: (col, dir) => change(t => setSort(t, col, dir), true),
      label: (col, label) => change(t => setColumnProp(t, col, { label })),
      freezeUpTo: col => change(t => setFrozen(t, visible.findIndex(c => c.id === col) + 1)),
      move: (col, delta) => {
        const at = columns.findIndex(c => c.id === col);
        if (at >= 0 && meta !== null) change(t => moveColumn(t, meta, col, at + delta));
      },
      format: (col, choice) => {
        const picked = FORMAT_CHOICES[choice];
        if (picked !== undefined) change(t => setColumnProp(t, col, { format: picked.format }));
      },
      filter: filter => change(t => addFilter(t, filter), true),
    }),
    [change, columns, meta, visible],
  );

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
    }),
    [actions],
  );

  const status = editor.status;
  const writable = canWrite && status !== "readonly";

  return (
    <PageContainer>
      <BackLink ws={ws} />
      <div className="flex flex-wrap items-center gap-2">
        <Sheet aria-hidden className="h-5 w-5 text-primary" />
        <Input
          aria-label="Workbook name"
          value={value.name}
          readOnly={!writable}
          onChange={event => edit(c => ({ ...c, name: event.target.value }), { coalesce: "name" })}
          className="h-9 w-72 text-base font-semibold"
        />
        <div role="status" className={cn("text-xs", status === "offline" || status === "conflict" ? "text-destructive" : "text-muted-foreground")}>
          {status === "conflict" ? (
            <span className="inline-flex items-center gap-2">
              This workbook changed elsewhere. Your edit is kept as an unsaved copy.
              <Button type="button" size="sm" variant="outline" onClick={() => void editor.reload()}>
                Reload
              </Button>
            </span>
          ) : (
            STATUS_TEXT[status]
          )}
        </div>
        <div className="ml-auto flex items-center gap-1">
          <Button type="button" variant="ghost" size="sm" aria-label="Undo" disabled={!editor.canUndo} onClick={editor.undo}>
            <Undo2 aria-hidden className="h-4 w-4" />
          </Button>
          <Button type="button" variant="ghost" size="sm" aria-label="Redo" disabled={!editor.canRedo} onClick={editor.redo}>
            <Redo2 aria-hidden className="h-4 w-4" />
          </Button>
          <div className="relative">
            <Button
              type="button"
              variant="outline"
              size="sm"
              aria-label="Columns"
              aria-expanded={columnsOpen}
              disabled={columns.length === 0}
              onClick={() => setColumnsOpen(o => !o)}
            >
              <Columns3 aria-hidden className="mr-1 h-4 w-4" /> Columns
            </Button>
            {columnsOpen && (
              <div className="absolute right-0 z-20 mt-1">
                <ColumnsPanel columns={columns} sort={tab?.sort?.[0]} actions={actions} canWrite={writable} openId={optionsId} onOpenChange={setOptionsId} />
              </div>
            )}
          </div>
          <Button type="button" variant="outline" size="sm" aria-label="Version history" aria-pressed={historyOpen} onClick={() => setHistoryOpen(o => !o)}>
            <HistoryIcon aria-hidden className="mr-1 h-4 w-4" /> History
          </Button>
          {canTrash && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={trash.isPending}
              onClick={() => trash.mutate(id, { onSuccess: () => navigate(`/explore/${ws}/sheets`) })}
            >
              <Trash2 aria-hidden className="mr-1 h-4 w-4" /> Move to Trash
            </Button>
          )}
        </div>
      </div>
      {trash.isError && (
        <p role="alert" className="mt-2 text-sm text-destructive">
          {errorText(trash.error, "Failed to move the workbook to Trash.")}
        </p>
      )}
      {!writable && <p className="mt-1 text-xs text-muted-foreground">View only: you can read this workbook but not change it.</p>}

      <TabStrip
        tabs={value.doc.tabs ?? []}
        activeKey={activeKey}
        writable={writable}
        onSelect={key => edit(c => ({ ...c, doc: { ...c.doc, active_tab: key } }))}
        onRename={(key, name) => edit(c => ({ ...c, doc: patchTab(c.doc, key, x => ({ ...x, name })) }))}
        onDelete={key => edit(c => ({ ...c, doc: removeTab(c.doc, key) }))}
        trailing={
          current?.asOf != null && (
            <span className="rounded bg-muted px-2 py-0.5 text-xs text-muted-foreground tabular-nums" title={current.asOf}>
              Data as of {formatUtc(current.asOf)}
            </span>
          )
        }
      />

      <div className="mt-2">
        <FilterChips filters={tab?.filters ?? []} titles={titles} onRemove={col => change(t => removeFilter(t, col), true)} canWrite={writable} />
      </div>

      <div className="mt-2 flex min-h-[320px] gap-0 rounded-md border" data-name="workbook-grid-area" style={{ height: "calc(100vh - 13rem)" }}>
        <div ref={gridArea} className="min-w-0 flex-1">
          {forbidden !== null ? (
            <div className="p-4">
              <SourceForbidden ws={ws} object={forbidden} />
            </div>
          ) : current?.error != null ? (
            <p role="alert" className="p-4 text-sm text-destructive">
              {errorText(current.error, "Failed to open the data.")}
            </p>
          ) : meta === null || tab === undefined ? (
            <Skeleton className="h-full w-full" />
          ) : (
            <>
              {loadError !== null && (
                <p role="alert" className="border-b px-3 py-1 text-sm text-destructive">
                  {errorText(loadError, "Failed to load rows.")}
                </p>
              )}
              <SheetGrid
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
                  setMenu({ id: col, x: bounds.x, y: bounds.y + bounds.height });
                }}
                onLoadError={setLoadError}
              />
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
            onClose={() => {
              setMenu(null);
              // The menu and its dialogs let go of focus without returning it: the grid's active cell gets it back.
              // A sort swaps the grid for a skeleton and back: then the focus waits for the new grid.
              if (menuFromGrid.current && pickChangesSession.current) refocusClaim.current = true;
              setTimeout(giveFocusToGrid, 0);
            }}
          />
        )}
        {historyOpen && (
          <VersionHistory
            ws={ws}
            id={id}
            currentVersion={editor.version}
            canRestore={writable && status === "saved"}
            unsavedCopies={editor.unsavedCopies}
            onRestore={editor.restoreVersion}
            onApplyCopy={editor.applyCopy}
            onClose={() => setHistoryOpen(false)}
          />
        )}
      </div>
    </PageContainer>
  );
}
