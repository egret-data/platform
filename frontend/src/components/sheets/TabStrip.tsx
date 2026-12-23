import { ArrowLeft, ArrowRight, BarChart3, Copy, Grid3x3, Pencil, Plus, Table2, TableProperties, Trash2, type LucideIcon } from "lucide-react";
import { useEffect, useId, useRef, useState, type DragEvent, type KeyboardEvent, type ReactNode } from "react";

import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { DEFAULT_MAX_TABS } from "@/api/sheets";
import { tabKind, validateTabName, type TabKindName } from "@/components/sheets/doc/docOps";
import { tabStep } from "@/components/sheets/tabKeys";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { alsoDeleteText } from "./viz/linking";

/** The drag payload type, so a drop of anything else (a file, text) is ignored. */
const TAB_DRAG_TYPE = "text/x-egret-tab";

/** How long the line saying why a typed tab name was not saved stays up. */
const NOT_SAVED_MS = 8000;

const KIND_LABEL: Record<TabKindName, string> = { data: "Data tab", sheet: "Sheet tab", pivot: "Pivot tab", chart: "Chart tab" };
const KIND_ICON: Record<TabKindName, LucideIcon> = { data: Table2, sheet: Grid3x3, pivot: TableProperties, chart: BarChart3 };

/** Insert → Pivot table / Chart in the + menu: each is off with the reason when `…Why` is set (see `insertChoices`). */
export interface TabStripInsert {
  pivotWhy: string | null;
  chartWhy: string | null;
  onNewPivot: () => void;
  onNewChart: () => void;
}

interface TabStripProps {
  /** `kind` is spec §7.2's "data" | "sheet" | "pivot" | "chart"; a tab without one is a data tab. */
  tabs: readonly { key: string; name: string; kind?: string }[];
  activeKey: string;
  writable: boolean;
  onSelect: (key: string) => void;
  onRename: (key: string, name: string) => void;
  onDelete: (key: string) => void;
  /** Names of the pivots and charts that read tab `key` and go with it (S3 §5); the dialog asks "Also delete …?". */
  dependents?: (key: string) => readonly string[];
  /** More the delete dialog says about tab `key` (the dashboards its charts are on). */
  deleteExtra?: (key: string) => React.ReactNode;
  onDuplicate: (key: string) => void;
  /** Moves the tab to this position among all tabs. */
  onMove: (key: string, toIndex: number) => void;
  onNewSheetTab: () => void;
  /** Opens the source picker; the tab is added once a source is chosen. */
  onNewDataTab: () => void;
  /** The workspace's `max_tabs`: at this many tabs nothing adds another. */
  maxTabs?: number;
  /** Right-aligned content, such as the "Data as of" chip. */
  trailing?: ReactNode;
  /** Pivot table and Chart in the + menu; left out, the menu offers only sheet and data tabs. */
  insert?: TabStripInsert;
}

/** A menu item whose name is `label` and whose description, when it is off, says why. */
export function ExplainedItem({ icon, label, why, onSelect }: { icon: ReactNode; label: string; why: string | null; onSelect: () => void }) {
  const id = useId();
  return (
    <DropdownMenuItem
      disabled={why !== null}
      aria-labelledby={`${id}-label`}
      aria-describedby={why !== null ? `${id}-why` : undefined}
      onSelect={onSelect}
      className="items-start"
    >
      {icon}
      <span className="flex flex-col">
        <span id={`${id}-label`}>{label}</span>
        {why !== null && (
          <span id={`${id}-why`} className="max-w-56 text-xs text-muted-foreground">
            {why}
          </span>
        )}
      </span>
    </DropdownMenuItem>
  );
}

/** The tab kind's icon, named for screen readers, and the same words as the tab's description (`id`). */
function KindIcon({ kind, id }: { kind: TabKindName; id: string }) {
  const Icon = KIND_ICON[kind];
  return (
    <>
      <Icon role="img" aria-label={KIND_LABEL[kind]} data-kind={kind} className="mr-1.5 h-3.5 w-3.5 shrink-0" />
      <span id={id} className="sr-only">
        {KIND_LABEL[kind]}
      </span>
    </>
  );
}

/**
 * The tab strip: click to switch, double-click or the right-click menu to rename, the menu to duplicate, move or
 * delete, drag to reorder, + to add a sheet or data tab. Ctrl+PgDn/PgUp (also with Shift) and Alt+Down/Up switch tabs.
 * No control of its own looks like a tab.
 */
export function TabStrip({
  tabs,
  activeKey,
  writable,
  onSelect,
  onRename,
  onDelete,
  dependents,
  deleteExtra,
  onDuplicate,
  onMove,
  onNewSheetTab,
  onNewDataTab,
  maxTabs = DEFAULT_MAX_TABS,
  trailing,
  insert,
}: TabStripProps) {
  const atLimit = tabs.length >= maxTabs;
  const limitWhy = atLimit ? `This workbook already has the most tabs allowed (${maxTabs}).` : null;
  const idBase = useId();
  const [renaming, setRenaming] = useState<string | null>(null);
  const [renameError, setRenameError] = useState<string | null>(null);
  // Why a name typed and then left by clicking away was not saved; cleared when the next rename starts.
  const [notSaved, setNotSaved] = useState("");
  useEffect(() => {
    if (notSaved === "") return;
    const timer = setTimeout(() => setNotSaved(""), NOT_SAVED_MS);
    return () => clearTimeout(timer);
  }, [notSaved]);
  const [dragging, setDragging] = useState<string | null>(null);
  const [menuFor, setMenuFor] = useState<{ key: string; x: number; y: number } | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const going = deleting === null ? [] : (dependents?.(deleting) ?? []);
  const strip = useRef<HTMLDivElement | null>(null);
  // The tab that gets focus back once its rename field or menu has gone.
  const refocus = useRef<string | null>(null);
  useEffect(() => {
    if (refocus.current === null || renaming !== null || menuFor !== null) return;
    strip.current?.querySelector<HTMLElement>(`[data-tab-key="${CSS.escape(refocus.current)}"]`)?.focus();
    refocus.current = null;
  }, [renaming, menuFor]);

  const focusTab = (key: string) => strip.current?.querySelector<HTMLElement>(`[data-tab-key="${CSS.escape(key)}"]`)?.focus();

  const onTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>, key: string) => {
    const at = tabs.findIndex(t => t.key === key);
    // Next/previous tab: switches and keeps focus on the strip; stops at either end, as spreadsheets do.
    const step = tabStep(event);
    if (step !== 0) {
      event.preventDefault();
      const next = tabs[at + step];
      if (next === undefined) return;
      onSelect(next.key);
      focusTab(next.key);
      return;
    }
    const to =
      event.key === "ArrowRight" ? (at + 1) % tabs.length
      : event.key === "ArrowLeft" ? (at - 1 + tabs.length) % tabs.length
      : event.key === "Home" ? 0
      : event.key === "End" ? tabs.length - 1
      : null;
    if (to !== null) {
      event.preventDefault();
      focusTab(tabs[to]!.key);
    } else if (event.key === "F2" && writable) {
      event.preventDefault();
      startRename(key);
    } else if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
      event.preventDefault();
      if (!writable) return;
      const rect = event.currentTarget.getBoundingClientRect();
      setMenuFor({ key, x: rect.left, y: rect.bottom });
    }
  };

  const menuTab = tabs.find(t => t.key === menuFor?.key);
  const menuIndex = tabs.findIndex(t => t.key === menuFor?.key);

  const startRename = (key: string) => {
    setNotSaved("");
    setRenaming(key);
  };

  const endRename = (key: string) => {
    setRenaming(null);
    setRenameError(null);
    refocus.current = key;
  };

  const onDrop = (event: DragEvent<HTMLButtonElement>, key: string) => {
    const from = event.dataTransfer.getData(TAB_DRAG_TYPE);
    setDragging(null);
    if (!writable || from === "" || from === key) return;
    event.preventDefault();
    onMove(from, tabs.findIndex(t => t.key === key));
  };
  const errorId = `${idBase}-rename-error`;
  const deletingTab = tabs.find(t => t.key === deleting);

  return (
    <div className="mt-3 flex items-end gap-0.5 border-b">
      <div ref={strip} role="tablist" aria-label="Workbook tabs" className="flex min-w-0 items-end gap-0.5">
      {tabs.map(t =>
        renaming === t.key ? (
          <span key={t.key} className="relative mb-0.5 inline-flex">
            <Input
              autoFocus
              aria-label="Tab name"
              aria-invalid={renameError !== null}
              aria-describedby={renameError !== null ? errorId : undefined}
              defaultValue={t.name}
              className="h-7 w-48"
              onFocus={event => event.currentTarget.select()}
              onChange={() => setRenameError(null)}
              onBlur={event => {
                // Leaving the field saves a valid new name; a refused one keeps the old name and says why.
                const name = event.target.value.trim();
                const cancelled = event.target.dataset.cancelled === "1";
                endRename(t.key);
                if (cancelled || name === t.name) return;
                const refusal = validateTabName(name, tabs, t.key);
                if (refusal !== null) {
                  setNotSaved(`“${name}” was not saved: ${refusal}`);
                  return;
                }
                onRename(t.key, name);
              }}
              onKeyDown={event => {
                if (event.key === "Escape") {
                  event.currentTarget.dataset.cancelled = "1";
                  event.currentTarget.blur();
                } else if (event.key === "Enter") {
                  event.preventDefault();
                  const error = validateTabName(event.currentTarget.value, tabs, t.key);
                  if (error !== null) setRenameError(error);
                  else event.currentTarget.blur();
                }
              }}
            />
            {renameError !== null && (
              <span
                id={errorId}
                role="alert"
                className="absolute left-0 top-full z-30 mt-1 w-72 rounded-md border border-destructive/50 bg-background px-2 py-1 text-xs text-destructive shadow-md"
              >
                {renameError}
              </span>
            )}
          </span>
        ) : (
          <button
            key={t.key}
            type="button"
            role="tab"
            aria-selected={t.key === activeKey}
            data-tab-key={t.key}
            aria-label={t.name}
            aria-describedby={`${idBase}-kind-${t.key}`}
            tabIndex={t.key === activeKey ? 0 : -1}
            draggable={writable}
            onDragStart={event => {
              event.dataTransfer.setData(TAB_DRAG_TYPE, t.key);
              event.dataTransfer.effectAllowed = "move";
              setDragging(t.key);
            }}
            onDragEnd={() => setDragging(null)}
            onDragOver={event => {
              if (!writable || !event.dataTransfer.types.includes(TAB_DRAG_TYPE)) return;
              event.preventDefault();
              event.dataTransfer.dropEffect = "move";
            }}
            onDrop={event => onDrop(event, t.key)}
            onKeyDown={event => onTabKeyDown(event, t.key)}
            onClick={() => onSelect(t.key)}
            onDoubleClick={() => writable && startRename(t.key)}
            onContextMenu={event => {
              event.preventDefault();
              if (writable) setMenuFor({ key: t.key, x: event.clientX, y: event.clientY });
            }}
            className={cn(
              "-mb-px inline-flex items-center rounded-t-md border-b-2 px-3 py-1.5 text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
              dragging === t.key && "opacity-50",
              t.key === activeKey ? "border-primary bg-muted/60 font-medium text-foreground" : "border-transparent text-muted-foreground hover:bg-muted/40 hover:text-foreground",
            )}
          >
            <KindIcon kind={tabKind(t)} id={`${idBase}-kind-${t.key}`} />
            {t.name}
          </button>
        ),
      )}
      </div>
      {writable && (
        <DropdownMenu modal={false}>
          <DropdownMenuTrigger asChild>
            <Button type="button" variant="ghost" size="sm" aria-label="Add tab" title="Add tab" className="mb-0.5 h-7 w-7 p-0">
              <Plus aria-hidden className="h-4 w-4" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start">
            <ExplainedItem icon={<Grid3x3 aria-hidden className="mr-2 mt-0.5 h-4 w-4" />} label="New sheet tab" why={limitWhy} onSelect={onNewSheetTab} />
            <ExplainedItem icon={<Table2 aria-hidden className="mr-2 mt-0.5 h-4 w-4" />} label="New data tab…" why={limitWhy} onSelect={onNewDataTab} />
            {insert !== undefined && (
              <>
                <DropdownMenuSeparator />
                <ExplainedItem icon={<TableProperties aria-hidden className="mr-2 mt-0.5 h-4 w-4" />} label="Pivot table" why={insert.pivotWhy} onSelect={insert.onNewPivot} />
                <ExplainedItem icon={<BarChart3 aria-hidden className="mr-2 mt-0.5 h-4 w-4" />} label="Chart" why={insert.chartWhy} onSelect={insert.onNewChart} />
              </>
            )}
          </DropdownMenuContent>
        </DropdownMenu>
      )}
      {notSaved !== "" && (
        <span role="status" className="mb-1.5 ml-2 min-w-0 truncate text-xs text-destructive">
          {notSaved}
        </span>
      )}
      {trailing !== undefined && <div className="mb-1 ml-auto">{trailing}</div>}

      {menuFor !== null && menuTab !== undefined && (
        <DropdownMenu open modal={false} onOpenChange={open => {
          if (open) return;
          refocus.current = menuFor.key;
          setMenuFor(null);
        }}>
          <DropdownMenuTrigger asChild>
            <span aria-hidden style={{ position: "fixed", left: menuFor.x, top: menuFor.y, width: 1, height: 1, pointerEvents: "none" }} />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" aria-label={`Tab ${menuTab.name}`} aria-labelledby={undefined} onCloseAutoFocus={event => event.preventDefault()}>
            <DropdownMenuItem
              onSelect={() => {
                startRename(menuTab.key);
                setMenuFor(null);
              }}
            >
              <Pencil aria-hidden className="mr-2 h-4 w-4" /> Rename
            </DropdownMenuItem>
            <ExplainedItem
              icon={<Copy aria-hidden className="mr-2 mt-0.5 h-4 w-4" />}
              label="Duplicate"
              why={limitWhy}
              onSelect={() => onDuplicate(menuTab.key)}
            />
            <DropdownMenuItem disabled={menuIndex <= 0} onSelect={() => onMove(menuTab.key, menuIndex - 1)}>
              <ArrowLeft aria-hidden className="mr-2 h-4 w-4" /> Move left
            </DropdownMenuItem>
            <DropdownMenuItem disabled={menuIndex >= tabs.length - 1} onSelect={() => onMove(menuTab.key, menuIndex + 1)}>
              <ArrowRight aria-hidden className="mr-2 h-4 w-4" /> Move right
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem
              disabled={tabs.length <= 1}
              onSelect={() => {
                setDeleting(menuTab.key);
                setMenuFor(null);
              }}
            >
              <Trash2 aria-hidden className="mr-2 h-4 w-4" /> Delete
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      )}

      <AlertDialog open={deletingTab !== undefined} onOpenChange={open => !open && setDeleting(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete the tab “{deletingTab?.name}”?</AlertDialogTitle>
            <AlertDialogDescription asChild>
              <div className="space-y-2">
                <p>The tab leaves this workbook. Undo brings it back until you leave the screen.</p>
                {going.length > 0 && <p className="font-medium text-foreground">{alsoDeleteText(going)}</p>}
                {deleting !== null && deleteExtra?.(deleting)}
              </div>
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                if (deleting !== null) onDelete(deleting);
                setDeleting(null);
              }}
            >
              {going.length > 0 ? `Delete ${going.length + 1} tabs` : "Delete tab"}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
