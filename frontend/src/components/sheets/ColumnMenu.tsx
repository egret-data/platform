import { ArrowDownAZ, ArrowDownZA, Eye, EyeOff, Filter, Hash, Pencil, Plus, Sigma, Snowflake, Trash2, X } from "lucide-react";
import { useState } from "react";

import type { SheetFilterOp, SortSpec } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

import { FILTER_OPS, filterOpsFor, type ColumnActions } from "./ColumnsPanel";
import { columnTitle, type ViewColumn } from "./doc/docOps";
import { FORMAT_CHOICES } from "./doc/formatCell";

export interface MenuAnchor {
  /** Viewport coordinates of the header's bottom-left corner. */
  x: number;
  y: number;
}

interface ColumnMenuProps {
  column: ViewColumn;
  anchor: MenuAnchor;
  sort: SortSpec | undefined;
  actions: ColumnActions;
  canWrite: boolean;
  /** False once the server refused to sort by this column (its type has no order): Sort is shown disabled. */
  sortable?: boolean;
  /** An inline sentence at the top of the menu, e.g. why the last sort was undone. */
  notice?: string | null;
  onClose: () => void;
}

type Dialogue = "rename" | "filter" | "delete" | null;

/**
 * The compact menu one column header opens (its chevron, or a right-click): sort, filter, hide, freeze, rename,
 * format. The toolbar's Columns panel stays for hiding and reordering many columns at once.
 */
export function ColumnMenu({ column, anchor, sort, actions, canWrite, sortable = true, notice = null, onClose }: ColumnMenuProps) {
  const [menuOpen, setMenuOpen] = useState(true);
  const [dialogue, setDialogue] = useState<Dialogue>(null);
  const title = columnTitle(column);
  const sorted = sort?.column === column.id ? sort.dir : null;
  const choices = FORMAT_CHOICES.map((choice, index) => ({ choice, index })).filter(({ choice }) => choice.types.includes(column.type));
  const current = choices.find(({ choice }) => JSON.stringify(choice.format) === JSON.stringify(column.format ?? { kind: "general" }))?.index ?? 0;

  // Every pick closes the menu; a dialogue the pick opened keeps the column until it closes too.
  const done = (then?: () => void) => () => {
    then?.();
    setMenuOpen(false);
    if (dialogue === null) onClose();
  };
  const openDialogue = (next: Exclude<Dialogue, null>) => () => {
    setDialogue(next);
    setMenuOpen(false);
  };

  return (
    <>
      <DropdownMenu
        open={menuOpen}
        onOpenChange={open => {
          setMenuOpen(open);
          if (!open && dialogue === null) onClose();
        }}
        modal={false}
      >
        <DropdownMenuTrigger asChild>
          <span aria-hidden style={{ position: "fixed", left: anchor.x, top: anchor.y, width: 1, height: 1, pointerEvents: "none" }} />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" sideOffset={2} aria-label={`Column ${title}`} aria-labelledby={undefined} className="w-60" data-name="column-menu" onCloseAutoFocus={event => event.preventDefault()}>
          {notice !== null && (
            <p role="alert" className="mx-2 my-1 rounded-sm bg-destructive/10 px-2 py-1 text-xs text-destructive">
              {notice}
            </p>
          )}
          {canWrite ? (
            <>
              <DropdownMenuItem disabled={!sortable} onSelect={done(() => actions.sort(column.id, "asc"))}>
                <ArrowDownAZ aria-hidden className="mr-2 h-4 w-4" /> Sort A → Z
              </DropdownMenuItem>
              <DropdownMenuItem disabled={!sortable} onSelect={done(() => actions.sort(column.id, "desc"))}>
                <ArrowDownZA aria-hidden className="mr-2 h-4 w-4" /> Sort Z → A
              </DropdownMenuItem>
              {sorted !== null && (
                <DropdownMenuItem onSelect={done(() => actions.sort(column.id, null))}>
                  <X aria-hidden className="mr-2 h-4 w-4" /> Clear sort
                </DropdownMenuItem>
              )}
              <DropdownMenuSeparator />
              <DropdownMenuItem onSelect={openDialogue("filter")}>
                <Filter aria-hidden className="mr-2 h-4 w-4" /> Filter…
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={done(() => actions.hide(column.id, !column.hidden))}>
                {column.hidden ? <Eye aria-hidden className="mr-2 h-4 w-4" /> : <EyeOff aria-hidden className="mr-2 h-4 w-4" />}
                {column.hidden ? "Show column" : "Hide column"}
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={done(() => actions.freezeUpTo(column.id))}>
                <Snowflake aria-hidden className="mr-2 h-4 w-4" /> Freeze up to this column
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem onSelect={openDialogue("rename")}>
                <Pencil aria-hidden className="mr-2 h-4 w-4" /> Rename…
              </DropdownMenuItem>
              {column.calc && actions.editFormula !== undefined && (
                <DropdownMenuItem onSelect={done(() => actions.editFormula?.(column.id))}>
                  <Sigma aria-hidden className="mr-2 h-4 w-4" /> Edit formula
                </DropdownMenuItem>
              )}
              <DropdownMenuSub>
                <DropdownMenuSubTrigger>
                  <Hash aria-hidden className="mr-2 h-4 w-4" /> Format
                </DropdownMenuSubTrigger>
                <DropdownMenuSubContent>
                  <DropdownMenuRadioGroup value={String(current)} onValueChange={next => done(() => actions.format(column.id, Number(next)))()}>
                    {choices.map(({ choice, index }) => (
                      <DropdownMenuRadioItem key={choice.label} value={String(index)}>
                        {choice.label}
                      </DropdownMenuRadioItem>
                    ))}
                  </DropdownMenuRadioGroup>
                </DropdownMenuSubContent>
              </DropdownMenuSub>
              {actions.addCalc !== undefined && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem onSelect={done(() => actions.addCalc?.(column.id))}>
                    <Plus aria-hidden className="mr-2 h-4 w-4" /> Add calculated column
                  </DropdownMenuItem>
                </>
              )}
              {column.calc && actions.deleteCalc !== undefined && (
                <DropdownMenuItem className="text-destructive focus:text-destructive" onSelect={openDialogue("delete")}>
                  <Trash2 aria-hidden className="mr-2 h-4 w-4" /> Delete column
                </DropdownMenuItem>
              )}
            </>
          ) : (
            <DropdownMenuLabel className="font-normal text-muted-foreground">View only: you can read this workbook but not change it.</DropdownMenuLabel>
          )}
        </DropdownMenuContent>
      </DropdownMenu>

      {dialogue === "rename" && (
        <RenameDialog
          column={column}
          onSubmit={name => (column.calc && actions.renameCalc !== undefined ? actions.renameCalc(column.id, name ?? "") : (actions.label(column.id, name), null))}
          onClose={onClose}
        />
      )}
      {dialogue === "delete" && (
        <AlertDialog open onOpenChange={open => !open && onClose()}>
          <AlertDialogContent onCloseAutoFocus={event => event.preventDefault()}>
            <AlertDialogHeader>
              <AlertDialogTitle>Delete column “{title}”?</AlertDialogTitle>
              <AlertDialogDescription>The column and its formula are removed from this tab. Other formulas that use it will show an error. You can undo this.</AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
              <AlertDialogAction
                onClick={() => {
                  actions.deleteCalc?.(column.id);
                  onClose();
                }}
              >
                Delete
              </AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      )}
      {dialogue === "filter" && <FilterDialog column={column} onSubmit={filter => actions.filter(filter)} onClose={onClose} />}
    </>
  );
}

function RenameDialog({ column, onSubmit, onClose }: { column: ViewColumn; onSubmit: (label: string | null) => string | null | void; onClose: () => void }) {
  // A calculated column is renamed, not relabelled: the dialog starts from its name and a refused name stays open.
  const [value, setValue] = useState(column.calc ? column.title : (column.label ?? ""));
  const [refused, setRefused] = useState<string | null>(null);
  return (
    <Dialog open onOpenChange={open => !open && onClose()}>
      <DialogContent className="sm:max-w-sm" onCloseAutoFocus={event => event.preventDefault()}>
        <DialogHeader>
          <DialogTitle>Rename column</DialogTitle>
        </DialogHeader>
        <form
          className="space-y-3"
          onSubmit={event => {
            event.preventDefault();
            const reason = onSubmit(value.trim() === "" ? null : value.trim());
            if (typeof reason === "string") {
              setRefused(reason);
              return;
            }
            onClose();
          }}
        >
          <Input aria-label="Column name" autoFocus value={value} onChange={event => setValue(event.target.value)} placeholder={column.title} />
          {refused !== null && (
            <p role="alert" className="text-xs text-destructive">
              {refused}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit">Rename</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function FilterDialog({ column, onSubmit, onClose }: { column: ViewColumn; onSubmit: (filter: { column: string; op: SheetFilterOp; values: string[] | null }) => void; onClose: () => void }) {
  const [op, setOp] = useState<SheetFilterOp>("eq");
  const [value, setValue] = useState("");
  const needsValue = FILTER_OPS.find(o => o.op === op)?.needsValue ?? true;
  return (
    <Dialog open onOpenChange={open => !open && onClose()}>
      <DialogContent className="sm:max-w-sm" onCloseAutoFocus={event => event.preventDefault()}>
        <DialogHeader>
          <DialogTitle>Filter {columnTitle(column)}</DialogTitle>
        </DialogHeader>
        <form
          className="space-y-3"
          onSubmit={event => {
            event.preventDefault();
            if (needsValue && value.trim() === "") return;
            onSubmit({ column: column.id, op, values: needsValue ? [value.trim()] : null });
            onClose();
          }}
        >
          <Select value={op} onValueChange={next => setOp(next as SheetFilterOp)}>
            <SelectTrigger aria-label="Filter operator">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {filterOpsFor(column).map(o => (
                <SelectItem key={o.op} value={o.op}>
                  {o.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {needsValue && <Input aria-label="Filter value" autoFocus value={value} onChange={event => setValue(event.target.value)} />}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit">Apply filter</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
