import { useEffect, useId, useRef, useState } from "react";
import { MoreVertical } from "lucide-react";
import type { ExportFormat, ExtractMode } from "@/api/generated/model";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { DOWNLOAD_CHOICES } from "../export/ExportMenu";
import { EXTRACT_LABEL } from "./extractActions";
import { EXTRACT_FORBIDDEN_WHY } from "./extractErrors";
import { MOVE_TABLE_LABEL } from "../objects/moveActions";
import { TABLE_OPTIONS_LABEL } from "../objects/optionsAction";

/** The menu of a connected table, in its caption; a right click anywhere on the caption opens it too. Without `onPick` (a reader, a phone) it has only the downloads. */
export function TableMenu({ name, canExport, onPick, onMove, onFill, onOptions, onPivot, onDelete, onDownload }: { name: string; canExport: boolean; onPick?: (mode: ExtractMode) => void; onMove?: () => void; onFill?: () => void; onOptions?: () => void; onPivot?: () => void; onDelete?: () => void; onDownload?: (format: ExportFormat) => void }) {
  const why = useId();
  const [open, setOpen] = useState(false);
  /** Where a right click was, from the button's own place: the button of a wide table is off the screen. Null: opened by the button. */
  const [from, setFrom] = useState<{ x: number; y: number } | null>(null);
  const button = useRef<HTMLButtonElement | null>(null);
  // The dialog that a pick opens takes the focus; the menu must not take it back to its button.
  const picked = useRef(false);
  useEffect(() => {
    const caption = button.current?.closest('[data-name="table-caption"]');
    const onContextMenu = (event: Event) => {
      event.preventDefault();
      const at = button.current?.getBoundingClientRect();
      if (at !== undefined && event instanceof MouseEvent) setFrom({ x: event.clientX - at.left, y: event.clientY - at.bottom });
      setOpen(true);
    };
    caption?.addEventListener("contextmenu", onContextMenu);
    return () => caption?.removeEventListener("contextmenu", onContextMenu);
  }, []);
  return (
    <DropdownMenu
      open={open}
      onOpenChange={next => {
        if (next) setFrom(null);
        setOpen(next);
      }}
    >
      <DropdownMenuTrigger asChild>
        <button
          ref={button}
          type="button"
          aria-label={`Actions for ${name}`}
          className="flex h-full w-6 shrink-0 items-center justify-center rounded-sm hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
          // The table takes the focus on a press anywhere in it; here the press is the menu's.
          onPointerDown={event => event.stopPropagation()}
        >
          <MoreVertical aria-hidden className="size-[1em]" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align={from === null ? "end" : "start"}
        {...(from === null ? {} : { alignOffset: from.x, sideOffset: from.y, sticky: "always" as const })}
        className="max-w-xs"
        onCloseAutoFocus={event => {
          if (picked.current) event.preventDefault();
          picked.current = false;
        }}
      >
        {onPick !== undefined && (["extract", "explode"] as const).map(mode => (
          <DropdownMenuItem
            key={mode}
            // Still in the arrow order when it is off, so everyone reaches it and hears why.
            aria-disabled={canExport ? undefined : true}
            aria-describedby={canExport ? undefined : why}
            className="aria-disabled:opacity-50"
            onSelect={event => {
              if (!canExport) return event.preventDefault();
              picked.current = true;
              onPick(mode);
            }}
          >
            {EXTRACT_LABEL[mode]}
          </DropdownMenuItem>
        ))}
        {onMove !== undefined && (
          <DropdownMenuItem
            onSelect={() => {
              picked.current = true;
              onMove();
            }}
          >
            {MOVE_TABLE_LABEL}
          </DropdownMenuItem>
        )}
        {onOptions !== undefined && (
          <DropdownMenuItem
            onSelect={() => {
              picked.current = true;
              onOptions();
            }}
          >
            {TABLE_OPTIONS_LABEL}
          </DropdownMenuItem>
        )}
        {canExport && onDownload !== undefined && (
          <>
            {onPick !== undefined && <DropdownMenuSeparator />}
            {DOWNLOAD_CHOICES.map(c => (
              <DropdownMenuItem key={c.format} onSelect={() => onDownload(c.format)}>
                {c.label}
              </DropdownMenuItem>
            ))}
          </>
        )}
        {!canExport && onPick !== undefined && <p id={why} className="px-2 py-1.5 text-xs text-muted-foreground">{EXTRACT_FORBIDDEN_WHY}</p>}
        {(onPivot ?? onFill ?? onDelete) !== undefined && <DropdownMenuSeparator />}
        {onPivot !== undefined && (
          <DropdownMenuItem
            onSelect={() => {
              picked.current = true;
              onPivot();
            }}
          >
            Pivot table…
          </DropdownMenuItem>
        )}
        {onFill !== undefined && <DropdownMenuItem onSelect={onFill}>Fill the sheet</DropdownMenuItem>}
        {onDelete !== undefined && (
          <DropdownMenuItem
            onSelect={() => {
              picked.current = true;
              onDelete();
            }}
          >
            Delete table…
          </DropdownMenuItem>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
