import { useState } from "react";
import { AlertTriangle, Info, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { looksRaw } from "@/lib/errorText";
import { SourceForbidden } from "../../SourceForbidden";
import { PivotWarnings } from "../../viz/PivotEditor";
import type { PivotField } from "../../viz/pivotOps";
import type { PivotPlace } from "./pivotPlaces";
import type { PivotPhase } from "./usePivotCells";

const EMPTY_TEXT = "Add a field to Rows and one to Values to see the pivot.";
const FALLBACK_TEXT = "This pivot could not be calculated. Try again later.";
export const CALCULATE_AGAIN = "Calculate again";

const sentenceOf = ({ view }: PivotPlace) => (view.state === "empty" ? EMPTY_TEXT : view.message != null && view.message !== "" && !looksRaw(view.message, { allowLong: true }) ? view.message : FALLBACK_TEXT);
/** The server names the source in its sentence ("You do not have read access to orders"). */
const forbiddenObject = (message: string | null | undefined) => /\bread access to (.+?)\.?$/.exec(message ?? "")?.[1] ?? "the source of this pivot";

export interface PivotBadgeProps {
  ws: string;
  place: PivotPlace;
  phase: PivotPhase;
  /** The source's columns, to name the masked ones. */
  fields: readonly PivotField[];
  onRun: (ids?: readonly string[]) => void;
  /** Height of the anchor's row, so the badge covers its #N/A or #SPILL!. */
  rowHeight: number;
}

/** What a pivot says about itself, at its anchor: that it is calculating, why it is not shown, or notes on what it shows. */
export function PivotBadge({ ws, place, phase, fields, onRun, rowHeight }: PivotBadgeProps) {
  const { view, held } = place;
  const sentence = sentenceOf(place);
  // Put away for this message only: another one is news again.
  const [hidden, setHidden] = useState<string | null>(null);
  const line = { height: rowHeight };

  if (view.state === "pending") {
    return (
      <>
        {held && <div data-name="pivot-dim" aria-hidden className="absolute inset-0 bg-background/60" />}
        <span data-name="pivot-badge" style={line} className="absolute left-0 top-0 flex w-max items-center border bg-background px-1.5 text-xs text-muted-foreground shadow-sm">
          {phase === "running" ? "Calculating…" : "Not calculated yet"}
        </span>
      </>
    );
  }

  if (view.state === "ok") {
    if (view.masked_fields.length === 0 && view.warnings.length === 0) return null;
    return (
      <Popover>
        <PopoverTrigger asChild>
          <button type="button" aria-label="Notes on this pivot" className="pointer-events-auto absolute right-1 top-0 flex w-5 items-center justify-center rounded-sm bg-background/80 text-warning focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring" style={line}>
            <Info aria-hidden className="h-3.5 w-3.5" />
          </button>
        </PopoverTrigger>
        <PopoverContent align="end" className="w-80 p-2">
          <PivotWarnings status={{ maskedFields: view.masked_fields, warnings: view.warnings }} fields={fields} />
        </PopoverContent>
      </Popover>
    );
  }

  if (hidden === sentence) {
    return (
      <button type="button" aria-label="Show why the pivot is not shown" onClick={() => setHidden(null)} style={line} className="pointer-events-auto absolute left-0 top-0 flex w-6 items-center justify-center border bg-background text-destructive shadow-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
        <AlertTriangle aria-hidden className="h-3.5 w-3.5" />
      </button>
    );
  }
  const forbidden = view.code === "source_forbidden";
  return (
    <div data-name="pivot-badge" className="pointer-events-auto absolute left-0 top-0 flex w-80 max-w-[80vw] items-start gap-2 rounded-md border bg-popover p-2 text-sm text-popover-foreground shadow-md">
      <div className="min-w-0 flex-1 space-y-2">
        {forbidden ? <SourceForbidden ws={ws} object={forbiddenObject(view.message)} /> : <p>{sentence}</p>}
        {view.state === "error" && !forbidden && (
          <Button type="button" size="sm" variant="outline" disabled={phase === "running"} title={phase === "running" ? "Calculating…" : undefined} onClick={() => onRun([place.id])}>
            {CALCULATE_AGAIN}
          </Button>
        )}
      </div>
      <button type="button" aria-label="Hide message" onClick={() => setHidden(sentence)} className="flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
        <X aria-hidden className="h-3.5 w-3.5" />
      </button>
    </div>
  );
}

/** Said over the sheet while cells show #N/A only because a pivot, maybe on another sheet, has no values yet. */
export function PivotStatus({ phase, calculating, problem, onRun }: { phase: PivotPhase; calculating: boolean; problem: string | null; onRun: () => void }) {
  if (!calculating && phase !== "stopped" && phase !== "failed") return null;
  const text = calculating ? "Calculating pivots…" : phase === "failed" ? (problem ?? "The pivots could not be calculated.") : "Some pivots are not calculated yet.";
  return (
    <div data-name="pivot-status" role={phase === "failed" ? "alert" : "status"} className="absolute bottom-2 right-4 z-20 flex max-w-md items-center gap-3 rounded-md border bg-popover px-3 py-2 text-sm text-popover-foreground shadow-md">
      <p className="min-w-0 flex-1">
        {text} Cells that read a pivot show #N/A until then.
      </p>
      {!calculating && (
        <Button type="button" size="sm" variant="outline" onClick={onRun}>
          {CALCULATE_AGAIN}
        </Button>
      )}
    </div>
  );
}
