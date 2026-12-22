import { useState } from "react";
import { Button } from "@/components/ui/button";
import { columnLetter } from "../theme/sheetTheme";
import type { CellOp } from "./types";
import type { SheetOps } from "./useSheetOps";

/** What the user had typed that never reached the server, one `address<TAB>text` line per cell. */
function unsavedLines(batches: readonly CellOp[][]): { address: string; text: string }[] {
  const out: { address: string; text: string }[] = [];
  for (const batch of batches) {
    for (const op of batch) {
      if (op.op === "set") out.push({ address: `${columnLetter(op.c)}${op.r + 1}`, text: op.input });
      else if (op.op === "set_range") op.inputs.forEach((row, i) => row.forEach((text, j) => out.push({ address: `${columnLetter(op.c + j)}${op.r + i + 1}`, text })));
      else if (op.op === "set_all") out.push({ address: `${columnLetter(op.range.c0)}${op.range.r0 + 1}:${columnLetter(op.range.c1)}${op.range.r1 + 1}`, text: op.input });
    }
  }
  return out;
}

/** The two things a sheet tab must say out loud: a save that stopped (409 → Reload, anything else → its sentence) and the unsaved copy kept after Reload. */
export function SheetOpsBanner({ ops }: { ops: SheetOps }) {
  const { unsavedCopy } = ops;
  // A blocked paste has its own notice at the bottom of the grid; repeating it here would cover the column headers.
  const problem = ops.problem?.code === "paste_blocked" ? null : ops.problem;
  const [copied, setCopied] = useState(false);
  if (problem === null && unsavedCopy === null) return null;
  const lines = unsavedCopy === null ? [] : unsavedLines(unsavedCopy);
  const kept = problem === null ? 0 : unsavedLines(problem.unsent).length;
  return (
    <div data-name="sheet-ops-banner" className="absolute inset-x-0 top-0 z-30 flex flex-col gap-1 p-2">
      {problem !== null && (
        <div role="alert" className="flex items-center gap-2 rounded-md border border-destructive/40 bg-background p-2 text-sm shadow">
          <span className="flex-1">
            {problem.kind === "conflict" ? "This sheet was changed by someone else, so your last change was not saved. Reload to see the latest version." : problem.message}
            {problem.kind === "conflict" && kept > 0 ? ` ${kept} unsaved ${kept === 1 ? "entry is" : "entries are"} kept for you to copy.` : ""}
          </span>
          {(problem.kind === "conflict" || problem.code === "session_expired") && (
            <Button type="button" size="sm" onClick={ops.reload}>
              Reload
            </Button>
          )}
          <Button type="button" size="sm" variant="ghost" onClick={ops.dismissProblem}>
            Dismiss
          </Button>
        </div>
      )}
      {unsavedCopy !== null && (
        <section aria-label="Unsaved changes" className="rounded-md border bg-background p-2 text-sm shadow">
          <p className="font-medium">What you typed before the reload was not saved.</p>
          <ul className="max-h-32 overflow-auto font-mono text-xs">
            {lines.map((l, i) => (
              <li key={i}>
                {l.address}: {l.text}
              </li>
            ))}
          </ul>
          <div className="mt-1 flex gap-2">
            <Button
              type="button"
              size="sm"
              onClick={() => {
                void navigator.clipboard.writeText(lines.map(l => `${l.address}\t${l.text}`).join("\n")).then(() => setCopied(true));
              }}
            >
              Copy
            </Button>
            <Button type="button" size="sm" variant="ghost" onClick={ops.dismissUnsavedCopy}>
              Dismiss
            </Button>
            {copied && <span role="status" className="self-center text-xs text-muted-foreground">Copied</span>}
          </div>
        </section>
      )}
    </div>
  );
}
