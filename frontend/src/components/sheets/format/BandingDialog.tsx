import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import type { CellRange } from "@/api/generated/model";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { textOnFill } from "../grid/sheet/cellPaint";
import type { CellOp } from "../grid/sheet/types";
import { bandFill } from "./banding";
import { BAND_PRESETS, bandAt, bandDraftOf, bandOf, bandRefusal, newBandDraft, newBandId, type BandDraft, type BandRefusal } from "./bandModel";
import { ColorButton } from "./ColorButton";
import type { Banding } from "./condTypes";

export interface BandingDialogProps {
  /** The alternating colours of the sheet now. */
  bands: readonly Banding[];
  /** The cells selected when it was opened: a band among them is the one to change. */
  selected: CellRange | null;
  sheet: { rows: number; cols: number };
  /** Sends the change once; rejects when it was refused. */
  change: (ops: CellOp[]) => Promise<unknown>;
  /** Why someone else has control, for a refusal. */
  control: () => string | null;
  onClose: () => void;
  focusGrid: () => void;
}

const COLOURS = [
  ["header", "Header colour"],
  ["first", "First colour"],
  ["second", "Second colour"],
] as const;
const SAMPLE_ROWS = 5;

/** Alternating colours of one range of cells: added, changed or removed. */
export function BandingDialog({ bands, selected, sheet, change, control, onClose, focusGrid }: BandingDialogProps) {
  const id = useId();
  const [old] = useState(() => bandAt(bands, selected));
  const [draft, setDraft] = useState<BandDraft>(() => (old === null ? newBandDraft(selected) : bandDraftOf(old)));
  const [refusal, setRefusal] = useState<BandRefusal | null>(null);
  const [sending, setSending] = useState(false);
  const busy = useRef(false);
  const cells = useRef<HTMLInputElement | null>(null);
  const gone = old !== null && !bands.some(b => b.id === old.id);
  const set = (patch: Partial<BandDraft>) => {
    setDraft(before => ({ ...before, ...patch }));
    setRefusal(null);
  };
  // The refused field is where the person goes on.
  useEffect(() => {
    if (refusal?.range === true) cells.current?.focus();
  }, [refusal]);

  const send = async (op: CellOp) => {
    if (busy.current) return;
    busy.current = true;
    setSending(true);
    setRefusal(null);
    try {
      await change([op]);
      onClose();
    } catch (error) {
      setRefusal(bandRefusal(error, control()));
    } finally {
      busy.current = false;
      setSending(false);
    }
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const made = bandOf(draft, old?.id ?? newBandId(bands), sheet);
    if ("error" in made) return setRefusal({ range: true, text: made.error });
    if (old !== null && !gone && JSON.stringify(bandDraftOf(made.band)) === JSON.stringify(bandDraftOf(old))) return onClose();
    void send({ op: "band_set", band: made.band });
  };

  const shown: Banding = { id: "", range: { r0: 0, c0: 0, r1: SAMPLE_ROWS - 1, c1: 0 }, ...(draft.hasHeader ? { header: draft.header } : {}), first: draft.first, second: draft.second };
  const words = [draft.hasHeader && `header ${draft.header}`, `rows ${draft.first} and ${draft.second}`].filter(Boolean).join(", ");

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
          focusGrid();
        }}
      >
        <form className="grid gap-4" onSubmit={submit}>
          <DialogHeader>
            <DialogTitle>Alternating colours</DialogTitle>
            <DialogDescription>Rows take the two colours in turn. A cell&apos;s own fill and conditional formatting show over them.</DialogDescription>
          </DialogHeader>
          {gone && <p className="text-sm text-muted-foreground">These colours were removed meanwhile. Apply adds them again.</p>}
          <div className="space-y-1.5">
            <Label htmlFor={`${id}-range`}>Cells</Label>
            <Input id={`${id}-range`} ref={cells} value={draft.range} autoComplete="off" spellCheck={false} aria-invalid={refusal?.range === true} aria-describedby={refusal?.range === true ? `${id}-range-note` : undefined} onChange={e => set({ range: e.target.value })} />
            {refusal?.range === true && (
              <p id={`${id}-range-note`} role="alert" className="text-sm text-destructive">
                {refusal.text}
              </p>
            )}
          </div>
          <div className="grid gap-4 sm:grid-cols-2">
            <div className="space-y-3">
              <fieldset className="space-y-1.5">
                <legend className="text-sm font-medium">Colours</legend>
                <div className="flex flex-wrap gap-1.5">
                  {BAND_PRESETS.map(({ name, ...colours }) => (
                    <button
                      key={name}
                      type="button"
                      aria-label={name}
                      title={name}
                      aria-pressed={colours.header === draft.header && colours.first === draft.first && colours.second === draft.second}
                      onClick={() => set(colours)}
                      className="h-9 w-9 overflow-hidden rounded-md border focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring aria-pressed:ring-2 aria-pressed:ring-foreground"
                    >
                      {[colours.header, colours.first, colours.second].map((color, i) => (
                        <span key={i} aria-hidden className="block h-1/3" style={{ backgroundColor: color }} />
                      ))}
                    </button>
                  ))}
                </div>
              </fieldset>
              <div className="flex items-center gap-2">
                <Checkbox id={`${id}-header`} checked={draft.hasHeader} onCheckedChange={on => set({ hasHeader: on === true })} />
                <Label htmlFor={`${id}-header`} className="font-normal">
                  The first row is a header
                </Label>
              </div>
              <div className="flex flex-wrap gap-1.5">
                {COLOURS.filter(([key]) => key !== "header" || draft.hasHeader).map(([key, label]) => (
                  <ColorButton key={key} label={label} text={label.slice(0, label.indexOf(" "))} value={draft[key]} onPick={color => set({ [key]: color ?? BAND_PRESETS[0]![key] })} />
                ))}
              </div>
            </div>
            <div role="img" aria-label={`Sample: ${words}`} className="self-start overflow-hidden rounded-md border text-xs">
              {Array.from({ length: SAMPLE_ROWS }, (_, row) => {
                const fill = bandFill([shown], row, 0)!;
                const head = draft.hasHeader && row === 0;
                return (
                  <div key={row} data-testid="band-row" className="flex justify-between px-2 py-1" style={{ backgroundColor: fill, color: textOnFill(fill, undefined) ?? undefined }}>
                    <span>{head ? "Item" : `Row ${draft.hasHeader ? row : row + 1}`}</span>
                    <span>{head ? "Amount" : (row + 1) * 125}</span>
                  </div>
                );
              })}
            </div>
          </div>
          {refusal?.range === false && (
            <Alert variant="destructive">
              <AlertDescription>{refusal.text}</AlertDescription>
            </Alert>
          )}
          <DialogFooter>
            {old !== null && (
              <Button type="button" variant="outline" className="sm:mr-auto" disabled={sending || gone} onClick={() => void send({ op: "band_delete", id: old.id })}>
                Remove
              </Button>
            )}
            <Button type="button" variant="ghost" disabled={sending} onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={sending}>
              {sending ? "Applying…" : "Apply"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
