import { useEffect, useRef, useState, type SyntheticEvent } from "react";
import { createPortal } from "react-dom";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";

const stop = (event: SyntheticEvent) => event.stopPropagation();

/**
 * The menu of a row of a connected table, at the cell it was opened on. React hands its events on to the grid it was opened from,
 * which would take the focus on a press in the menu, and so close it: they end here.
 */
export function RowMenu({ at, row, keyboard, onComment, column, onClose }: { at: { x: number; y: number }; row: number; /** Opened by a key: the item has the focus, so Enter takes it. */ keyboard: boolean; onComment: () => void; /** The menu of the column the cell is in, where the grid has one. */ column?: { title: string; open: () => void } | null; onClose: (chosen: boolean) => void }) {
  const [open, setOpen] = useState(true);
  // The menu also reports its closing after a choice: that one is not a dismissal.
  const chosen = useRef(false);
  const item = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (!keyboard) return;
    const frame = requestAnimationFrame(() => item.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, [keyboard]);
  // On the page itself: a table inside a sheet sits in a moved (transformed) layer, where "fixed" is counted from that layer.
  return createPortal(
    <DropdownMenu
      open={open}
      modal={false}
      onOpenChange={next => {
        setOpen(next);
        if (!next && !chosen.current) onClose(false);
      }}
    >
      <DropdownMenuTrigger asChild>
        <span aria-hidden style={{ position: "fixed", left: at.x, top: at.y, width: 1, height: 1, pointerEvents: "none" }} />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" sideOffset={2} aria-label={`Row ${(row + 1).toLocaleString("en-US")}`} aria-labelledby={undefined} className="w-52" data-name="table-row-menu" onPointerDown={stop} onClick={stop} onFocus={stop} onKeyDown={stop} onCloseAutoFocus={e => e.preventDefault()}>
        <DropdownMenuItem
          ref={item}
          onSelect={() => {
            chosen.current = true;
            setOpen(false);
            onClose(true);
            onComment();
          }}
        >
          Comment on this row
        </DropdownMenuItem>
        {column != null && (
          <DropdownMenuItem
            onSelect={() => {
              chosen.current = true;
              setOpen(false);
              onClose(true);
              column.open();
            }}
          >
            Column {column.title}…
          </DropdownMenuItem>
        )}
      </DropdownMenuContent>
    </DropdownMenu>,
    document.body,
  );
}
