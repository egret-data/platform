import { Pencil, Trash2 } from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";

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
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";

interface TabStripProps {
  tabs: readonly { key: string; name: string }[];
  activeKey: string;
  writable: boolean;
  onSelect: (key: string) => void;
  onRename: (key: string, name: string) => void;
  onDelete: (key: string) => void;
  /** Right-aligned content, such as the "Data as of" chip. */
  trailing?: ReactNode;
}

/**
 * The tab strip: click to switch, double-click or the right-click menu to rename, the menu to delete.
 * No control of its own looks like a tab.
 */
export function TabStrip({ tabs, activeKey, writable, onSelect, onRename, onDelete, trailing }: TabStripProps) {
  const [renaming, setRenaming] = useState<string | null>(null);
  const [menuFor, setMenuFor] = useState<{ key: string; x: number; y: number } | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const strip = useRef<HTMLDivElement | null>(null);
  // The tab that gets focus back once its rename field or menu has gone.
  const refocus = useRef<string | null>(null);
  useEffect(() => {
    if (refocus.current === null || renaming !== null || menuFor !== null) return;
    strip.current?.querySelector<HTMLElement>(`[data-tab-key="${CSS.escape(refocus.current)}"]`)?.focus();
    refocus.current = null;
  }, [renaming, menuFor]);

  const onTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>, key: string) => {
    const at = tabs.findIndex(t => t.key === key);
    const to =
      event.key === "ArrowRight" ? (at + 1) % tabs.length
      : event.key === "ArrowLeft" ? (at - 1 + tabs.length) % tabs.length
      : event.key === "Home" ? 0
      : event.key === "End" ? tabs.length - 1
      : null;
    if (to !== null) {
      event.preventDefault();
      strip.current?.querySelector<HTMLElement>(`[data-tab-key="${CSS.escape(tabs[to]!.key)}"]`)?.focus();
    } else if (event.key === "F2" && writable) {
      event.preventDefault();
      setRenaming(key);
    } else if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
      event.preventDefault();
      if (!writable) return;
      const rect = event.currentTarget.getBoundingClientRect();
      setMenuFor({ key, x: rect.left, y: rect.bottom });
    }
  };

  const menuTab = tabs.find(t => t.key === menuFor?.key);
  const deletingTab = tabs.find(t => t.key === deleting);

  return (
    <div ref={strip} role="tablist" aria-label="Workbook tabs" className="mt-3 flex items-end gap-0.5 border-b">
      {tabs.map(t =>
        renaming === t.key ? (
          <Input
            key={t.key}
            autoFocus
            aria-label="Tab name"
            defaultValue={t.name}
            className="mb-0.5 h-7 w-40"
            onFocus={event => event.currentTarget.select()}
            onBlur={event => {
              const name = event.target.value.trim();
              setRenaming(null);
              refocus.current = t.key;
              if (name !== "" && name !== t.name && event.target.dataset.cancelled !== "1") onRename(t.key, name);
            }}
            onKeyDown={event => {
              if (event.key === "Escape") event.currentTarget.dataset.cancelled = "1";
              if (event.key === "Enter" || event.key === "Escape") event.currentTarget.blur();
            }}
          />
        ) : (
          <button
            key={t.key}
            type="button"
            role="tab"
            aria-selected={t.key === activeKey}
            data-tab-key={t.key}
            tabIndex={t.key === activeKey ? 0 : -1}
            onKeyDown={event => onTabKeyDown(event, t.key)}
            onClick={() => onSelect(t.key)}
            onDoubleClick={() => writable && setRenaming(t.key)}
            onContextMenu={event => {
              event.preventDefault();
              if (writable) setMenuFor({ key: t.key, x: event.clientX, y: event.clientY });
            }}
            className={cn(
              "-mb-px rounded-t-md border-b-2 px-3 py-1.5 text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
              t.key === activeKey ? "border-primary bg-muted/60 font-medium text-foreground" : "border-transparent text-muted-foreground hover:bg-muted/40 hover:text-foreground",
            )}
          >
            {t.name}
          </button>
        ),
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
                setRenaming(menuTab.key);
                setMenuFor(null);
              }}
            >
              <Pencil aria-hidden className="mr-2 h-4 w-4" /> Rename
            </DropdownMenuItem>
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
            <AlertDialogDescription>The tab leaves this workbook. Undo brings it back until you leave the screen.</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                if (deleting !== null) onDelete(deleting);
                setDeleting(null);
              }}
            >
              Delete tab
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
