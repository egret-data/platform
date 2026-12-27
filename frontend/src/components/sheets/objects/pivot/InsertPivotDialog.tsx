import { useId, useRef, useState } from "react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

export type PivotPlaceChoice = "sheet" | "cell";

export interface InsertPivotDialogProps {
  tables: readonly { key: string; name: string }[];
  /** The table to start with. */
  source: string;
  /** The selected cell ("F5"). */
  cell: string;
  /** Why a place cannot be chosen, or null. */
  why: Record<PivotPlaceChoice, string | null>;
  /** Puts the pivot there; answers why it was refused, or null. */
  onInsert: (source: string, place: PivotPlaceChoice) => Promise<string | null>;
  onClose: () => void;
  onCloseFocus: () => void;
}

/** Insert > Pivot table: what it reads, and where it goes. A refusal is said here, with everything as it was chosen. */
export function InsertPivotDialog({ tables, source, cell, why, onInsert, onClose, onCloseFocus }: InsertPivotDialogProps) {
  const [picked, setPicked] = useState(source);
  const [place, setPlace] = useState<PivotPlaceChoice>(why.sheet === null ? "sheet" : "cell");
  const [refusal, setRefusal] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const busy = useRef(false);
  const id = useId();

  const submit = async () => {
    if (busy.current || why[place] !== null) return;
    busy.current = true;
    setSending(true);
    setRefusal(null);
    const no = await onInsert(picked, place);
    busy.current = false;
    setSending(false);
    if (no === null) onClose();
    else setRefusal(no);
  };
  const choice = (value: PivotPlaceChoice, label: string) => (
    <div className="flex items-start gap-2">
      <RadioGroupItem id={`${id}-${value}`} value={value} disabled={why[value] !== null} aria-describedby={why[value] === null ? undefined : `${id}-${value}-why`} className="shrink-0" />
      <div>
        <Label htmlFor={`${id}-${value}`} className="font-normal">
          {label}
        </Label>
        {why[value] !== null && (
          <p id={`${id}-${value}-why`} className="text-xs text-muted-foreground">
            {why[value]}
          </p>
        )}
      </div>
    </div>
  );

  return (
    <Dialog open onOpenChange={open => !open && !sending && onClose()}>
      <DialogContent
        onCloseAutoFocus={event => {
          event.preventDefault();
          onCloseFocus();
        }}
      >
        {/* Not a form: in one, a radio button tells the document of each pick with an event the grid's own listener cannot read. */}
        <div className="grid gap-4">
          <DialogHeader>
            <DialogTitle>Insert a pivot table</DialogTitle>
            <DialogDescription>It summarises the rows of a connected table, in cells that formulas can read.</DialogDescription>
          </DialogHeader>
          <div className="space-y-1.5">
            <Label htmlFor={`${id}-table`}>Table</Label>
            <Select
              value={picked}
              onValueChange={next => {
                setPicked(next);
                setRefusal(null);
              }}
            >
              <SelectTrigger id={`${id}-table`} className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {tables.map(t => (
                  <SelectItem key={t.key} value={t.key}>
                    {t.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="space-y-2">
            <p id={`${id}-place`} className="text-sm font-medium">
              Put it on
            </p>
            <RadioGroup
              aria-labelledby={`${id}-place`}
              value={place}
              onValueChange={next => {
                setPlace(next as PivotPlaceChoice);
                setRefusal(null);
              }}
            >
              {choice("sheet", "New sheet")}
              {choice("cell", `Selected cell (${cell})`)}
            </RadioGroup>
            {refusal !== null && (
              <Alert variant="destructive">
                <AlertDescription>{refusal}</AlertDescription>
              </Alert>
            )}
          </div>
          <DialogFooter>
            <Button type="button" variant="ghost" disabled={sending} onClick={onClose}>
              Cancel
            </Button>
            <Button type="button" disabled={sending || why[place] !== null} onClick={() => void submit()}>
              {sending ? "Inserting…" : "Insert"}
            </Button>
          </DialogFooter>
        </div>
      </DialogContent>
    </Dialog>
  );
}
