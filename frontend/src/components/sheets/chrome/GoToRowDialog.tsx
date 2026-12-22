import { useState, type FormEvent } from "react";

import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

export interface GoToRowDialogProps {
  open: boolean;
  /** Rows in the tab; null while still counting (then any positive row is accepted). */
  total: number | null;
  /** The 0-based row index to land on. */
  onGo: (row: number) => void;
  onOpenChange: (open: boolean) => void;
  /** Where focus goes once the dialog has closed (the grid's active cell); Radix's own return is skipped. */
  onCloseFocus?: () => void;
}

/** A 1-based row number typed with optional thousands separators; null when it is not a safe positive integer. */
export function parseRowNumber(text: string): number | null {
  const plain = text.trim().replace(/,/g, "");
  if (!/^\d+$/.test(plain)) return null;
  const n = Number(plain);
  return Number.isSafeInteger(n) && n >= 1 ? n : null;
}

/** Go to row N (spec §2 "go to row"): the grid scrolls to it and selects its cell in the current column. */
export function GoToRowDialog({ open, total, onGo, onOpenChange, onCloseFocus }: GoToRowDialogProps) {
  const [text, setText] = useState("");
  const [error, setError] = useState<string | null>(null);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const n = parseRowNumber(text);
    if (n === null || (total !== null && n > total)) {
      setError(total === null ? "Enter a whole row number of 1 or more." : `Enter a row number from 1 to ${total.toLocaleString("en-US")}.`);
      return;
    }
    setError(null);
    setText("");
    onGo(n - 1);
    onOpenChange(false);
  };

  return (
    <Dialog
      open={open}
      onOpenChange={next => {
        if (!next) setError(null);
        onOpenChange(next);
      }}
    >
      <DialogContent
        className="sm:max-w-sm"
        onCloseAutoFocus={event => {
          if (onCloseFocus === undefined) return;
          event.preventDefault();
          onCloseFocus();
        }}
      >
        <form onSubmit={submit} noValidate>
          <DialogHeader>
            <DialogTitle>Go to row</DialogTitle>
            <DialogDescription>
              {total === null ? "Rows are still being counted." : `This view has ${total.toLocaleString("en-US")} rows.`}
            </DialogDescription>
          </DialogHeader>
          <div className="my-4 grid gap-2">
            <Label htmlFor="sheet-go-to-row">Row number</Label>
            <Input
              id="sheet-go-to-row"
              inputMode="numeric"
              autoComplete="off"
              value={text}
              aria-invalid={error !== null}
              aria-describedby={error !== null ? "sheet-go-to-row-error" : undefined}
              onChange={event => setText(event.target.value)}
            />
            {error !== null && (
              <p id="sheet-go-to-row-error" role="alert" className="text-sm text-destructive">
                {error}
              </p>
            )}
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit">Go</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
