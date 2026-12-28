import { useId, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import type { BackPlace } from "./ownSheet";

/** Which sheet a chart goes to when the one it came from is gone or cannot take it. */
export function BackToSheetDialog({ name, places, onPick, onClose, onCloseFocus }: { name: string; places: readonly BackPlace[]; onPick: (key: string) => void; onClose: () => void; onCloseFocus: () => void }) {
  const id = useId();
  const [picked, setPicked] = useState(() => places.find(p => p.why === null)?.key ?? "");
  // The sheet may have been filled, or have gone, since it was picked.
  const ready = places.some(p => p.key === picked && p.why === null);
  return (
    <Dialog open onOpenChange={open => !open && onClose()}>
      <DialogContent
        onCloseAutoFocus={event => {
          event.preventDefault();
          onCloseFocus();
        }}
      >
        <DialogHeader>
          <DialogTitle className="[overflow-wrap:anywhere]">Move {name} to a sheet</DialogTitle>
          <DialogDescription>The sheet it came from is gone or has no room for it. It goes to cell B2 of the sheet you choose.</DialogDescription>
        </DialogHeader>
        <RadioGroup value={picked} onValueChange={setPicked} aria-label="Sheet" className="max-h-72 gap-1 overflow-y-auto">
          {places.map(p => (
            <div key={p.key} className="flex items-start gap-2 rounded-md px-2 py-1.5">
              <RadioGroupItem id={`${id}-${p.key}`} value={p.key} disabled={p.why !== null} aria-describedby={p.why === null ? undefined : `${id}-${p.key}-why`} className="mt-0.5 shrink-0" />
              <div className="min-w-0 flex-1">
                <Label htmlFor={`${id}-${p.key}`} className="block truncate leading-normal font-normal">
                  {p.own ? `${p.name} (this sheet, with cells)` : p.name}
                </Label>
                {p.why !== null && (
                  <p id={`${id}-${p.key}-why`} className="text-xs text-muted-foreground">
                    {p.why}
                  </p>
                )}
              </div>
            </div>
          ))}
        </RadioGroup>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            Cancel
          </Button>
          <Button type="button" disabled={!ready} onClick={() => onPick(picked)}>
            Move chart
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
