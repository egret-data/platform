import { useRef, useState } from "react";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { columnLetter } from "../theme/sheetTheme";
import { headerOps, type Axis, type HeaderAction, type SizeBook } from "./headerOps";
import type { CellOp } from "./types";

interface HeaderMenuProps {
  axis: Axis;
  /** Selected span, zero-based inclusive. */
  from: number;
  to: number;
  /** Viewport coordinates of the header's bottom-left corner. */
  anchor: { x: number; y: number };
  frozen: { rows: number; columns: number };
  canWrite: boolean;
  /** Remembers a hidden line's size so Show restores it. */
  sizes?: SizeBook;
  onOps: (ops: CellOp[]) => void;
  /** "Add comment" on the cell or row the menu was opened on (S5 F4); absent when this person cannot comment. */
  onAddComment?: () => void;
  onClose: () => void;
  /** After a pick or Escape the keys go back to the grid. Not after "Add comment", nor a press elsewhere: the focus is where that took it. */
  onCloseFocus?: () => void;
}

const name = (axis: Axis, i: number) => (axis === "col" ? columnLetter(i) : String(i + 1));

/** The menu a row or column header opens: insert, delete, hide, freeze. Resizing is the drag and double-click on the header edge. */
export function HeaderMenu({ axis, from, to, anchor, frozen, canWrite, sizes, onOps, onAddComment, onClose, onCloseFocus }: HeaderMenuProps) {
  const [open, setOpen] = useState(true);
  const elsewhere = useRef(false);
  const count = to - from + 1;
  const noun = axis === "col" ? "column" : "row";
  const span = from === to ? name(axis, from) : `${name(axis, from)}–${name(axis, to)}`;
  const title = `${count === 1 ? (axis === "col" ? "Column" : "Row") : axis === "col" ? "Columns" : "Rows"} ${span}`;
  const plural = count === 1 ? noun : `${noun}s`;
  const [before, after] = axis === "col" ? ["left", "right"] : ["above", "below"];
  const run = (action: HeaderAction) => () => {
    onOps(headerOps(action, { axis, from, to }, frozen, sizes));
    setOpen(false);
    onClose();
  };
  return (
    <DropdownMenu
      open={open}
      modal={false}
      onOpenChange={next => {
        setOpen(next);
        if (!next) onClose();
      }}
    >
      <DropdownMenuTrigger asChild>
        <span aria-hidden style={{ position: "fixed", left: anchor.x, top: anchor.y, width: 1, height: 1, pointerEvents: "none" }} />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" sideOffset={2} aria-label={title} aria-labelledby={undefined} className="w-60" data-name="header-menu"
        onInteractOutside={() => {
          elsewhere.current = true;
        }}
        onCloseAutoFocus={event => {
          event.preventDefault();
          if (!elsewhere.current) onCloseFocus?.();
        }}
      >
        {onAddComment !== undefined && (
          <>
            <DropdownMenuItem
              onSelect={() => {
                elsewhere.current = true;
                setOpen(false);
                onClose();
                onAddComment();
              }}
            >
              Add comment
            </DropdownMenuItem>
            <DropdownMenuSeparator />
          </>
        )}
        {canWrite ? (
          <>
            <DropdownMenuItem onSelect={run("insert_before")}>{`Insert ${count} ${plural} ${before}`}</DropdownMenuItem>
            <DropdownMenuItem onSelect={run("insert_after")}>{`Insert ${count} ${plural} ${after}`}</DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem onSelect={run("delete")}>{`Delete ${plural} ${span}`}</DropdownMenuItem>
            <DropdownMenuItem onSelect={run("hide")}>{`Hide ${plural} ${span}`}</DropdownMenuItem>
            <DropdownMenuItem onSelect={run("unhide")}>{`Show ${plural} ${span}`}</DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem onSelect={run("freeze_to")}>{`Freeze up to ${noun} ${name(axis, to)}`}</DropdownMenuItem>
            {(frozen.rows > 0 || frozen.columns > 0) && <DropdownMenuItem onSelect={run("unfreeze")}>Unfreeze all</DropdownMenuItem>}
          </>
        ) : (
          <DropdownMenuLabel className="font-normal text-muted-foreground">View only: you can read this workbook but not change it.</DropdownMenuLabel>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
