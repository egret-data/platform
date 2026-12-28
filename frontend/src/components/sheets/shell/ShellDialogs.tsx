import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { formatCodeLength, MAX_FORMAT_CODE } from "../grid/sheet/formats";
import { isMacPlatform } from "./keymap";
import { chartShortcutRows, shortcutRows } from "./shortcuts";

/** Format > Custom format…: a number format code for the selection; empty resets to Automatic. */
export function CustomFormatDialog({ open, initial, onApply, onOpenChange }: { open: boolean; initial: string; onApply: (code: string | null) => void; onOpenChange: (open: boolean) => void }) {
  // The field starts from the active cell's code each time the dialog opens.
  const [code, setCode] = useState(initial);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) setCode(initial);
  }
  const tooLong = formatCodeLength(code) > MAX_FORMAT_CODE;
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Custom number format</DialogTitle>
        </DialogHeader>
        <Input aria-label="Custom number format" value={code} onChange={e => setCode(e.target.value)} placeholder="#,##0.00;[Red]-#,##0.00" aria-invalid={tooLong} />
        {tooLong && (
          <p role="alert" className="text-xs text-destructive">
            A format code can have at most {MAX_FORMAT_CODE} characters.
          </p>
        )}
        <DialogFooter>
          <Button type="button" variant="ghost" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button
            type="button"
            disabled={tooLong}
            onClick={() => {
              onApply(code.trim() === "" ? null : code.trim());
              onOpenChange(false);
            }}
          >
            Apply
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** Help > Keyboard shortcuts: the keymap's shortcuts, one row each; Add comment only when this person can comment. */
export function ShortcutsDialog({ open, onOpenChange, comments = false, charts = false }: { open: boolean; onOpenChange: (open: boolean) => void; comments?: boolean; /** A sheet here can have charts over its cells. */ charts?: boolean }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent bodyClassName="flex flex-col overflow-hidden">
        <DialogHeader>
          <DialogTitle>Keyboard shortcuts</DialogTitle>
          <DialogDescription>Shortcuts work on the grid, and not while you are typing in a cell or a field.</DialogDescription>
        </DialogHeader>
        {/* It scrolls, so it takes the focus: the arrows scroll it. */}
        {/* eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex */}
        <div role="region" aria-label="Shortcuts" tabIndex={0} className="min-h-0 flex-1 space-y-4 overflow-y-auto rounded-sm focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none">
          <ShortcutTable label="On the grid" rows={shortcutRows(isMacPlatform(), comments)} />
          {charts && (
            <>
              <h3 className="text-sm font-semibold">On a selected chart</h3>
              <ShortcutTable label="On a selected chart" rows={chartShortcutRows(isMacPlatform())} />
            </>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function ShortcutTable({ label, rows }: { label: string; rows: readonly { label: string; keys: readonly string[] }[] }) {
  return (
    <table aria-label={label} className="w-full text-sm">
      <tbody>
        {rows.map(row => (
          <tr key={row.label} className="border-b last:border-0">
            <th scope="row" className="py-1.5 pr-4 text-left font-normal">
              {row.label}
            </th>
            <td className="py-1.5 text-right text-muted-foreground">
              {row.keys.map((k, i) => (
                <span key={k}>
                  {i > 0 && " or "}
                  <kbd>{k}</kbd>
                </span>
              ))}
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/** Merge cells when hidden cells hold values: only the upper-left value survives. */
export function MergeConfirmDialog({ open, onConfirm, onOpenChange }: { open: boolean; onConfirm: () => void; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Merge cells?</DialogTitle>
          <DialogDescription>Merging keeps only the upper-left value.</DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <Button type="button" variant="ghost" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button
            type="button"
            onClick={() => {
              onConfirm();
              onOpenChange(false);
            }}
          >
            OK
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
