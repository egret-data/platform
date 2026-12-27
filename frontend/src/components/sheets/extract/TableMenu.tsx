import { useEffect, useId, useRef, useState } from "react";
import { MoreVertical } from "lucide-react";
import type { ExtractMode } from "@/api/generated/model";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { EXTRACT_LABEL } from "./extractActions";
import { EXTRACT_FORBIDDEN_WHY } from "./extractErrors";
import { MOVE_TABLE_LABEL } from "../objects/moveActions";
import { TABLE_OPTIONS_LABEL } from "../objects/optionsAction";

/** The menu of a connected table, in its caption; a right click anywhere on the caption opens it too. */
export function TableMenu({ name, canExport, onPick, onMove, onFill, onOptions }: { name: string; canExport: boolean; onPick: (mode: ExtractMode) => void; onMove?: () => void; onFill?: () => void; onOptions?: () => void }) {
  const why = useId();
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement | null>(null);
  // The dialog that a pick opens takes the focus; the menu must not take it back to its button.
  const picked = useRef(false);
  useEffect(() => {
    const caption = button.current?.closest('[data-name="table-caption"]');
    const onContextMenu = (event: Event) => {
      event.preventDefault();
      setOpen(true);
    };
    caption?.addEventListener("contextmenu", onContextMenu);
    return () => caption?.removeEventListener("contextmenu", onContextMenu);
  }, []);
  return (
    <DropdownMenu open={open} onOpenChange={setOpen}>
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
        align="end"
        className="max-w-xs"
        onCloseAutoFocus={event => {
          if (picked.current) event.preventDefault();
          picked.current = false;
        }}
      >
        {(["extract", "explode"] as const).map(mode => (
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
        {!canExport && <p id={why} className="px-2 py-1.5 text-xs text-muted-foreground">{EXTRACT_FORBIDDEN_WHY}</p>}
        {onFill !== undefined && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem onSelect={onFill}>Fill the sheet</DropdownMenuItem>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
