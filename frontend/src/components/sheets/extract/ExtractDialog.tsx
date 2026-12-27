import { useEffect, useId, useMemo, useRef, useState, type FormEvent, type ReactNode } from "react";
import { toast } from "sonner";
import type { CellRange, LinkedBlock, ExtractMode } from "@/api/generated/model";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import type { TableObject } from "../doc/objects";
import { formatAddress } from "../shell/nameBoxParse";
import { applyErrorText, isAboutTarget, previewErrorText } from "./extractErrors";
import { AUDIENCE_TEXT, blankText, blockedText, EXPLODE_TEXT, HISTORY_TEXT, maskedText, nothingText, parseTarget, reportText, rowsText, suggestTarget, tooLargeText, unknownText, UPDATE_COLUMNS_TEXT, UPDATE_TEXT, usedByText, type ExtractAsk } from "./extractModel";
import { useExtract, type RunExtract } from "./useExtract";

export interface ExtractDialogProps {
  ws: string;
  workbookId: string;
  /** The sheet the cells go to, which is the one the table is on. */
  tab: string;
  mode: ExtractMode;
  /** The connected tables of the sheet. */
  tables: readonly TableObject[];
  /** The table to start with: the selected one. */
  tableId: string | null;
  /** The block to update. */
  link: LinkedBlock | null;
  /** The selected cells, where an extract goes unless they are in the way of the table. */
  active: CellRange | null;
  run: RunExtract;
  onClose: () => void;
  /** Gives the focus back to the grid. */
  focusGrid: () => void;
}

const VERB: Record<ExtractMode, string> = { extract: "Extract", update: "Update", explode: "Explode table" };
const BUSY: Record<ExtractMode, string> = { extract: "Extracting…", update: "Updating…", explode: "Exploding…" };

function titleOf(mode: ExtractMode, table: string | null): string {
  if (mode === "extract") return `Extract ${table} to cells`;
  if (mode === "explode") return `Explode ${table}`;
  return table === null ? "Update extracted cells" : `Update the cells from ${table}`;
}

/** A checkbox with its sentence; the sentence is its name. */
function Tick({ checked, onChange, children }: { checked: boolean; onChange: (on: boolean) => void; children: ReactNode }) {
  const id = useId();
  return (
    <div className="flex items-start gap-2">
      <Checkbox id={id} className="mt-0.5" checked={checked} onCheckedChange={on => onChange(on === true)} />
      <Label htmlFor={id} className="min-w-0 font-normal leading-normal break-words">
        {children}
      </Label>
    </div>
  );
}

/**
 * Extract to cells, Update extract and Explode table. Who will see the values is said from the first moment and in every state: they
 * become ordinary cells, open to everyone who can open the workbook. The button waits for the server's preview of exactly what is on
 * screen, and for the ticks that preview asks for.
 */
export function ExtractDialog({ ws, workbookId, tab, mode, tables, tableId, link, active, run, onClose, focusGrid }: ExtractDialogProps) {
  const [picked, setPicked] = useState(tableId ?? tables[0]?.id ?? "");
  const objectId = mode === "update" && link !== null ? link.object : picked;
  const table = tables.find(t => t.id === objectId) ?? null;
  // The suggestion is made once per table; what the person typed stands through every new preview.
  const [typed, setTyped] = useState<string | null>(null);
  const suggested = useMemo(() => {
    if (mode !== "extract" || table === null) return "";
    const at = suggestTarget(table, active);
    return formatAddress(at.r, at.c);
  }, [mode, table, active]);
  const text = typed ?? suggested;
  const [header, setHeader] = useState(true);
  const [keepLink, setKeepLink] = useState(false);

  const parsed = useMemo(() => (mode === "extract" ? parseTarget(text) : null), [mode, text]);
  const badTarget = parsed !== null && "error" in parsed ? parsed.error : null;
  const ask = useMemo((): ExtractAsk | null => {
    if (objectId === "" || badTarget !== null) return null;
    return { mode, object: objectId, at: parsed !== null && "at" in parsed ? parsed.at : null, header: mode === "update" ? (link?.header ?? true) : header, link };
  }, [mode, objectId, parsed, badTarget, header, link]);
  const { preview, previewError, applyError, sending, unanswered, columns, apply } = useExtract({ ws, workbookId, tab, ask, known: table !== null, run });

  // A tick is for the review it was made on: another one asks again.
  const [ticks, setTicks] = useState<{ review: string; unknown: boolean; masked: boolean }>({ review: "", unknown: false, masked: false });
  const mine = preview !== null && ticks.review === preview.review ? ticks : { review: preview?.review ?? "", unknown: false, masked: false };

  const nameOf = (id: string) => (table?.columns ?? []).find(c => c.id === id)?.label ?? columns.find(c => c.id === id)?.title ?? id;
  const masked = (preview?.masked ?? []).map(nameOf);
  const unknown = (preview?.unknown ?? []).map(nameOf);
  // A masked one is named above, with the reason.
  const blank = (preview?.blank ?? []).filter(id => !preview!.masked.includes(id)).map(nameOf);

  const blocked = preview?.blocked_by == null ? null : blockedText(preview.blocked_by);
  const tooLarge = preview !== null && preview.cells > preview.max_cells ? tooLargeText(preview) : null;
  const nothing = preview === null ? null : nothingText(preview);
  const hasTarget = mode === "extract";
  const applyText = applyError === null ? null : applyErrorText(applyError);
  const atTarget = badTarget ?? (hasTarget ? (applyError !== null && isAboutTarget(applyError) ? applyText : previewError !== null && isAboutTarget(previewError) ? previewErrorText(previewError) : blocked) : null);
  const problem = (applyText !== atTarget ? applyText : null) ?? (previewError !== null && previewErrorText(previewError) !== atTarget ? previewErrorText(previewError) : null) ?? tooLarge ?? nothing ?? (hasTarget ? null : blocked);

  const canSend = preview !== null && !sending && !unanswered && blocked === null && tooLarge === null && nothing === null && (unknown.length === 0 || mine.unknown) && (mode !== "explode" || masked.length === 0 || mine.masked);

  const targetRef = useRef<HTMLInputElement | null>(null);
  useEffect(() => {
    if (applyError !== null && isAboutTarget(applyError)) targetRef.current?.focus();
  }, [applyError]);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!canSend) return;
    const reply = await apply(keepLink);
    if (reply === null) return;
    toast.success(reportText(mode, reply.extract));
    onClose();
  };
  const targetId = useId();
  const targetNote = useId();

  return (
    <Dialog
      open
      onOpenChange={open => {
        // While the write is on its way its answer has nowhere else to go.
        if (!open && !sending) onClose();
      }}
    >
      <DialogContent
        onCloseAutoFocus={event => {
          event.preventDefault();
          focusGrid();
        }}
      >
        <form className="grid gap-4" onSubmit={event => void submit(event)}>
          <DialogHeader>
            <DialogTitle>{titleOf(mode, table?.name ?? null)}</DialogTitle>
            <DialogDescription className="text-foreground">{AUDIENCE_TEXT}</DialogDescription>
          </DialogHeader>
          {mode === "update" && (
            <div className="space-y-1 text-sm">
              <p>{UPDATE_TEXT}</p>
              <p>{UPDATE_COLUMNS_TEXT}</p>
            </div>
          )}
          {mode === "explode" && <p className="text-sm">{EXPLODE_TEXT}</p>}
          {mode !== "update" && tables.length > 1 && (
            <div className="space-y-1.5">
              <Label htmlFor={`${targetId}-table`}>Table</Label>
              <Select
                value={picked}
                onValueChange={id => {
                  setPicked(id);
                  setTyped(null);
                }}
              >
                <SelectTrigger id={`${targetId}-table`} className="w-full">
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
          {hasTarget && (
            <div className="space-y-1.5">
              <Label htmlFor={targetId}>First cell</Label>
              <Input id={targetId} ref={targetRef} value={text} autoComplete="off" spellCheck={false} aria-invalid={atTarget !== null} aria-describedby={atTarget === null ? undefined : targetNote} onChange={e => setTyped(e.target.value)} />
              {atTarget !== null && (
                <p id={targetNote} role="alert" className="text-sm text-destructive">
                  {atTarget}
                </p>
              )}
            </div>
          )}
          {mode !== "update" && (
            <Tick checked={header} onChange={setHeader}>
              Column names in the first row
            </Tick>
          )}
          {hasTarget && (
            <Tick checked={keepLink} onChange={setKeepLink}>
              Keep a link so I can update it
            </Tick>
          )}
          <div className="space-y-2 border-t pt-3 text-sm">
            <p role="status" className={preview === null ? "text-muted-foreground" : undefined}>
              {preview !== null ? rowsText(preview) : previewError !== null || ask === null ? "No numbers yet." : "Reading the table…"}
            </p>
            {masked.length > 0 && <p className="break-words">{maskedText(masked)}</p>}
            {blank.length > 0 && <p className="break-words">{blankText(blank)}</p>}
            {mode === "explode" && masked.length > 0 && (
              <Tick checked={mine.masked} onChange={on => setTicks({ ...mine, masked: on })}>
                Remove the table although these columns are left out
              </Tick>
            )}
            {unknown.length > 0 && (
              <Tick checked={mine.unknown} onChange={on => setTicks({ ...mine, unknown: on })}>
                {unknownText(unknown)}
              </Tick>
            )}
            {(preview?.used_by.length ?? 0) > 0 && <p className="break-words">{usedByText(preview!.used_by)}</p>}
            <p className="text-muted-foreground">{HISTORY_TEXT}</p>
          </div>
          {problem !== null && (
            <Alert variant="destructive">
              <AlertDescription>{problem}</AlertDescription>
            </Alert>
          )}
          <DialogFooter>
            <Button type="button" variant="ghost" disabled={sending} onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={!canSend}>
              {sending ? BUSY[mode] : VERB[mode]}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
