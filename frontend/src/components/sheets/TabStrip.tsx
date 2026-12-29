import { ArrowLeft, ArrowRight, BarChart3, Copy, Grid3x3, List, Pencil, Plus, Table2, TableProperties, Trash2, type LucideIcon } from "lucide-react";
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
import { DEFAULT_EXPORT_MAX_ROWS, DEFAULT_MAX_TABS } from "@/api/sheets";
import { tabKind, validateTabName, type TabKindName } from "@/components/sheets/doc/docOps";
import { tablesOverCells } from "@/components/sheets/doc/objects";
import { tabStep } from "@/components/sheets/tabKeys";
import { overlayOpen } from "@/components/sheets/shell/overlay";
import { DownloadItems } from "@/components/sheets/export/ExportMenu";
import type { ExportFormat, SheetObject } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { alsoDeleteText } from "./viz/linking";
import { presenceColorVar } from "./coedit/presenceStore";

/** The drag payload type, so a drop of anything else (a file, text) is ignored. */
const TAB_DRAG_TYPE = "text/x-egret-tab";

/** How long the line saying why a typed tab name was not saved stays up. */
const NOT_SAVED_MS = 8000;

const KIND_LABEL: Record<TabKindName, string> = { data: "Data tab", sheet: "Sheet tab", pivot: "Pivot tab", chart: "Chart tab" };
const KIND_ICON: Record<TabKindName, LucideIcon> = { data: Table2, sheet: Grid3x3, pivot: TableProperties, chart: BarChart3 };

/** Who else is on one sheet tab: the dot carries the first person's colour, the label names everyone as text. */
export interface TabPresenceDot {
  names: readonly string[];
  color: number;
}

function presenceDotLabel(names: readonly string[]): string {
  return `${names.join(", ")} ${names.length === 1 ? "is" : "are"} on this sheet`;
}

interface TabStripProps {
  /** `kind` is spec §7.2's "data" | "sheet" | "pivot" | "chart"; a tab without one is a data tab. */
  tabs: readonly { key: string; name: string; kind?: string; objects?: readonly SheetObject[] | null }[];
  activeKey: string;
  writable: boolean;
  onSelect: (key: string) => void;
  onRename: (key: string, name: string) => void;
  onDelete: (key: string) => void;
  /** The pivots and charts that read tab `key` and go with it (S3 §5), each a `tab` or an object on a sheet; the dialog asks "Also delete …?". */
  dependents?: (key: string) => readonly { name: string; kind: string; tab?: boolean }[];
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
  /** The workspace's `export_max_rows`, named in the Excel download hint. */
  exportMaxRows?: number;
  /** Downloads tab `key` (S4 export); given only to a holder of `sheet:export`, who gets the tab menu even as a viewer. */
  onDownload?: (key: string, format: ExportFormat) => void;
  /** Other people on each tab (edited together only): a dot and a text name, never colour alone. */
  presenceDots?: ReadonlyMap<string, TabPresenceDot>;
}

/** The button that deletes: pivots and charts of a schema-2 workbook are not tabs but stand on sheets, which stay. */
function deleteText(going: readonly { kind: string; tab?: boolean }[]): string {
  if (going.length === 0) return "Delete tab";
  if (going.every(g => g.tab === true)) return `Delete ${going.length + 1} tabs`;
  return going.length === 1 ? `Delete tab and ${going[0]!.kind}` : `Delete tab and ${going.length} more`;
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
 * delete, drag to reorder, + to add a sheet or data tab, ≡ to list every tab. It sits at the bottom of the workbook. Ctrl+PgDn/PgUp (also with Shift) and Alt+Down/Up switch tabs.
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
  exportMaxRows = DEFAULT_EXPORT_MAX_ROWS,
  onDownload,
  presenceDots,
}: TabStripProps) {
  const hasMenu = writable || onDownload !== undefined;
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

  // 30 tabs overflow the strip sideways; the active one is brought into view whenever it changes.
  useEffect(() => {
    strip.current?.querySelector<HTMLElement>(`[data-tab-key="${CSS.escape(activeKey)}"]`)?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }, [activeKey, tabs.length]);

  const focusTab = (key: string) => strip.current?.querySelector<HTMLElement>(`[data-tab-key="${CSS.escape(key)}"]`)?.focus();

  const onTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>, key: string) => {
    if (overlayOpen()) return;
    const at = tabs.findIndex(t => t.key === key);
    // Next/previous tab: switches and keeps focus on the strip; stops at either end, as spreadsheets do.
    const step = tabStep(event.nativeEvent);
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
      if (!hasMenu) return;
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
    <div className="flex min-w-0 items-center gap-0.5 px-1" data-name="tab-strip">
      {writable && (
        <DropdownMenu modal={false}>
          <DropdownMenuTrigger asChild>
            <Button type="button" variant="ghost" size="sm" aria-label="Add sheet" title="Add sheet" className="h-7 w-7 shrink-0 p-0">
              <Plus aria-hidden className="h-4 w-4" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" side="top">
            <ExplainedItem icon={<Grid3x3 aria-hidden className="mr-2 mt-0.5 h-4 w-4" />} label="New sheet tab" why={limitWhy} onSelect={onNewSheetTab} />
            <ExplainedItem icon={<Table2 aria-hidden className="mr-2 mt-0.5 h-4 w-4" />} label="New data tab…" why={limitWhy} onSelect={onNewDataTab} />
          </DropdownMenuContent>
        </DropdownMenu>
      )}
      <DropdownMenu modal={false}>
        <DropdownMenuTrigger asChild>
          <Button type="button" variant="ghost" size="sm" aria-label="All sheets" title="All sheets" className="h-7 w-7 shrink-0 p-0">
            <List aria-hidden className="h-4 w-4" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" side="top" className="max-h-72 overflow-y-auto">
          <DropdownMenuRadioGroup value={activeKey} onValueChange={onSelect}>
            {tabs.map(t => (
              <DropdownMenuRadioItem key={t.key} value={t.key}>
                {t.name}
              </DropdownMenuRadioItem>
            ))}
          </DropdownMenuRadioGroup>
        </DropdownMenuContent>
      </DropdownMenu>
      <div ref={strip} role="tablist" aria-label="Workbook tabs" className="flex min-w-0 items-center gap-0.5 overflow-x-auto">
      {tabs.map(t =>
        renaming === t.key ? (
          <span key={t.key} className="relative inline-flex shrink-0">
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
          (() => {
            const dot = presenceDots?.get(t.key);
            const dotLabel = dot === undefined ? null : presenceDotLabel(dot.names);
            const label = dotLabel === null ? t.name : `${t.name} — ${dotLabel}`;
            return (
          <button
            key={t.key}
            type="button"
            role="tab"
            aria-selected={t.key === activeKey}
            data-tab-key={t.key}
            aria-label={label}
            title={label}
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
              if (hasMenu) setMenuFor({ key: t.key, x: event.clientX, y: event.clientY });
            }}
            className={cn(
              "-mt-px inline-flex max-w-[12rem] shrink-0 items-center rounded-b-md border-t-2 px-3 py-1.5 text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
              dragging === t.key && "opacity-50",
              t.key === activeKey ? "border-primary bg-muted/60 font-medium text-foreground" : "border-transparent text-muted-foreground hover:bg-muted/40 hover:text-foreground",
            )}
          >
            <KindIcon kind={tabKind(t)} id={`${idBase}-kind-${t.key}`} />
            <span className="truncate">{t.name}</span>
            {dot !== undefined && dotLabel !== null && (
              <span data-name="tab-presence" className="ml-1.5 inline-flex shrink-0 items-center">
                <span aria-hidden="true" className="inline-block h-2 w-2 rounded-full border border-background" style={{ backgroundColor: presenceColorVar(dot.color) }} />
                <span className="sr-only">{dotLabel}</span>
              </span>
            )}
          </button>
            );
          })()
        ),
      )}
      </div>
      {notSaved !== "" && (
        <span role="status" className="ml-2 min-w-0 truncate text-xs text-destructive">
          {notSaved}
        </span>
      )}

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
            {writable && (
              <>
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
              </>
            )}
            {onDownload !== undefined && (
              <>
                {writable && <DropdownMenuSeparator />}
                <DownloadItems data={tabKind(menuTab) === "chart"} tables={tablesOverCells(menuTab.objects).length > 0} maxRows={exportMaxRows} onDownload={format => onDownload(menuTab.key, format)} />
              </>
            )}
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
                {going.length > 0 && <p className="font-medium text-foreground">{alsoDeleteText(going.map(g => g.name))}</p>}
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
              {deleteText(going)}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
