import { useId, useRef, useState, type FormEvent } from "react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import type { TableObject } from "../doc/objects";
import { parseTarget } from "../extract/extractModel";
import type { CellOp } from "../grid/sheet/types";
import { formatAddress } from "../shell/nameBoxParse";
import { MAX_SIDE, placeOf, placeOps } from "./objectMove";

export interface MoveTableDialogProps {
  tables: readonly TableObject[];
  /** The table to start with: the selected one. */
  tableId: string | null;
  /** Sends the change; answers why it was refused, or null. */
  change: (ops: CellOp[]) => Promise<string | null>;
  onClose: () => void;
  /** Gives the focus back to this table. */
  focusTable: (id: string) => void;
}

interface Typed {
  cell: string;
  rows: string;
  cols: string;
}

const typedOf = (t: TableObject | undefined): Typed => (t === undefined ? { cell: "", rows: "", cols: "" } : { cell: formatAddress(t.anchor.r, t.anchor.c), rows: String(t.size.rows), cols: String(t.size.cols) });
const side = (text: string): number | null => (/^\d+$/.test(text.trim()) && Number(text) >= 1 && Number(text) <= MAX_SIDE ? Number(text) : null);
const SIDE_ERROR = `Type a whole number from 1 to ${MAX_SIDE}.`;

/** The keyboard's way to move and resize a table: the same changes as the drag, with the refusal beside what was typed. */
export function MoveTableDialog({ tables, tableId, change, onClose, focusTable }: MoveTableDialogProps) {
  const [picked, setPicked] = useState(tableId ?? tables[0]?.id ?? "");
  const table = tables.find(t => t.id === picked);
  const [typed, setTyped] = useState<Typed>(() => typedOf(table));
  const [refusal, setRefusal] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const busy = useRef(false);
  const id = useId();

  const target = parseTarget(typed.cell);
  const rows = side(typed.rows);
  const cols = side(typed.cols);
  const errors: Partial<Record<keyof Typed, string>> = { ...("error" in target ? { cell: target.error } : {}), ...(rows === null ? { rows: SIDE_ERROR } : {}), ...(cols === null ? { cols: SIDE_ERROR } : {}) };
  const ok = table !== undefined && Object.keys(errors).length === 0;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!ok || busy.current || "error" in target) return;
    const ops = placeOps(table.id, placeOf(table), { anchor: target.at, size: { rows: rows!, cols: cols! } });
    if (ops.length === 0) return onClose();
    busy.current = true;
    setSending(true);
    setRefusal(null);
    const why = await change(ops);
    busy.current = false;
    setSending(false);
    if (why === null) onClose();
    else setRefusal(why);
  };
  const field = (name: keyof Typed, label: string) => (
    <div className="space-y-1.5">
      <Label htmlFor={`${id}-${name}`}>{label}</Label>
      <Input
        id={`${id}-${name}`}
        value={typed[name]}
        inputMode={name === "cell" ? undefined : "numeric"}
        autoComplete="off"
        spellCheck={false}
        aria-invalid={errors[name] !== undefined}
        aria-describedby={errors[name] === undefined ? undefined : `${id}-${name}-note`}
        onChange={e => {
          setTyped({ ...typed, [name]: e.target.value });
          setRefusal(null);
        }}
      />
      {errors[name] !== undefined && (
        <p id={`${id}-${name}-note`} role="alert" className="text-sm text-destructive">
          {errors[name]}
        </p>
      )}
    </div>
  );

  return (
    <Dialog
      open
      onOpenChange={open => {
        if (!open && !sending) onClose();
      }}
    >
      <DialogContent
        onCloseAutoFocus={event => {
          event.preventDefault();
          focusTable(picked);
        }}
      >
        <form className="grid gap-4" onSubmit={event => void submit(event)}>
          <DialogHeader>
            <DialogTitle>{`Move or resize ${table?.name ?? "table"}`}</DialogTitle>
            <DialogDescription>The table keeps its rows and columns; its size is how much of them the sheet shows at once.</DialogDescription>
          </DialogHeader>
          {tables.length > 1 && (
            <div className="space-y-1.5">
              <Label htmlFor={`${id}-table`}>Table</Label>
              <Select
                value={picked}
                onValueChange={next => {
                  setPicked(next);
                  setTyped(typedOf(tables.find(t => t.id === next)));
                  setRefusal(null);
                }}
              >
                <SelectTrigger id={`${id}-table`} className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {tables.map(t => (
                    <SelectItem key={t.id} value={t.id}>
                      {t.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          )}
          {field("cell", "First cell")}
          <div className="grid gap-4 sm:grid-cols-2">
            {field("rows", "Rows shown")}
            {field("cols", "Columns shown")}
          </div>
          {refusal !== null && (
            <Alert variant="destructive">
              <AlertDescription>{refusal}</AlertDescription>
            </Alert>
          )}
          <DialogFooter>
            <Button type="button" variant="ghost" disabled={sending} onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={!ok || sending}>
              {sending ? "Moving…" : "Apply"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
