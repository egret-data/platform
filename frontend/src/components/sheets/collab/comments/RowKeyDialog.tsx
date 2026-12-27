import { useId, useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { columnTitle } from "../../doc/docOps";
import { keyChoices, MAX_KEY_COLUMNS } from "./rowKey";
import type { TableOnScreen } from "./rowStore";

export interface RowKeyDialogProps {
  table: TableOnScreen;
  /** The key there is; empty when none was chosen. */
  current: readonly string[];
  /** The key there is turned out to repeat: said at the top. */
  repeats: boolean;
  /** Null when saved, else the sentence to show. */
  onSave: (columns: string[]) => Promise<string | null>;
  onClose: () => void;
  /** The dialog is gone and gives the focus back: called instead of returning it to what opened it. */
  onClosed: () => void;
}

/** Chooses the 1 to 4 columns that name one row of a connected table (spec §7.2). */
export function RowKeyDialog({ table, current, repeats, onSave, onClose, onClosed }: RowKeyDialogProps) {
  const ids = useId();
  // Fixed while the dialog is open: rows that load behind it must not move the list under the pointer.
  const [choices] = useState(() => keyChoices(table.columns, table.source, table.declared));
  const [picked, setPicked] = useState<readonly string[]>(() => current.filter(id => choices.some(c => c.column.id === id)));
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(repeats ? "Several rows have the same row key. Choose columns that together name one row." : null);
  const full = picked.length >= MAX_KEY_COLUMNS;
  const same = useMemo(() => picked.length === current.length && picked.every((id, i) => id === current[i]), [picked, current]);

  const save = async () => {
    if (pending || picked.length === 0) return;
    setPending(true);
    setError(null);
    const answer = await onSave([...picked]);
    setPending(false);
    if (answer === null) onClose();
    else setError(answer);
  };

  return (
    <Dialog open onOpenChange={open => !open && !pending && onClose()}>
      <DialogContent data-name="row-key-dialog" onCloseAutoFocus={e => {
          e.preventDefault();
          onClosed();
        }}>
        <DialogHeader>
          <DialogTitle>{`Row key of ${table.name}`}</DialogTitle>
          <DialogDescription>Comments stay with their row through sorting, filtering and refreshes. Choose the columns that together name one row.</DialogDescription>
        </DialogHeader>
          <div className="space-y-3 text-sm">
            <p>The key must be unique in the whole table, not only in the rows you see. Egret cannot check rows that are hidden from you.</p>
            {current.length > 0 && <p data-name="row-key-change-note">A new key is for new comments only. Comments made before keep the key they were made with.</p>}
            {choices.length === 0 ? (
              <p role="status" className="text-muted-foreground">
                This table has no column that can be a row key. A key takes whole numbers, text, dates or UUIDs that you do not see masked.
              </p>
            ) : (
              <fieldset className="space-y-1">
                <legend className="mb-1 font-medium">{`Columns, 1 to ${MAX_KEY_COLUMNS}`}</legend>
                <ul className="max-h-64 overflow-y-auto rounded-md border p-1">
                  {choices.map(({ column, suggested }) => {
                    const on = picked.includes(column.id);
                    const id = `${ids}-${column.index}`;
                    return (
                      <li key={column.id} className="flex items-center gap-2 px-2 py-1.5">
                        <Checkbox
                          id={id}
                          checked={on}
                          disabled={pending || (!on && full)}
                          aria-describedby={!on && full ? `${ids}-full` : undefined}
                          onCheckedChange={next => setPicked(now => (next === true ? [...now, column.id] : now.filter(x => x !== column.id)))}
                        />
                        <Label htmlFor={id} className="min-w-0 flex-1 break-all font-normal">
                          {columnTitle(column)}
                        </Label>
                        {suggested && <span className="shrink-0 text-xs text-muted-foreground">Suggested</span>}
                      </li>
                    );
                  })}
                </ul>
                {full && (
                  <p id={`${ids}-full`} className="text-xs text-muted-foreground">
                    {`A row key has at most ${MAX_KEY_COLUMNS} columns. Clear one to choose another.`}
                  </p>
                )}
              </fieldset>
            )}
            {error !== null && (
              <p role="alert" className="text-destructive">
                {error}
              </p>
            )}
          </div>
        <DialogFooter>
          <Button type="button" variant="outline" disabled={pending} onClick={onClose}>
            Cancel
          </Button>
          <Button type="button" disabled={pending || picked.length === 0 || (same && !repeats)} onClick={() => void save()}>
            {pending ? "Checking…" : "Save row key"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
