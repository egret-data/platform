import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import type { SheetOps } from "./useSheetOps";

/**
 * What a sheet tab must say out loud: a save that stopped (409 → Reload, anything else → its sentence), the edits it kept
 * (a list with Reapply when that is safe, Copy all, and Discard that asks first), and that edits are not being kept.
 */
export function SheetOpsBanner({ ops }: { ops: SheetOps }) {
  const kept = ops.kept ?? null;
  const keepFailed = ops.keepFailed === true;
  // A blocked paste has its own notice at the bottom of the grid; repeating it here would cover the column headers.
  const problem = ops.problem?.code === "paste_blocked" ? null : ops.problem;
  const [copied, setCopied] = useState<"no" | "yes" | "failed">("no");
  // What was copied is the list as it was: once the list changes, "Copied" (or the failure) is about an older list.
  const copyText = kept?.copyText ?? null;
  useEffect(() => setCopied("no"), [copyText]);
  const [asking, setAsking] = useState(false);
  const notice = ops.notice ?? null;
  if (problem === null && kept === null && !keepFailed && notice === null) return null;
  const unsent = problem === null ? 0 : problem.unsent.reduce((n, batch) => n + batch.length, 0);
  return (
    <div data-name="sheet-ops-banner" className="absolute inset-x-0 top-0 z-30 flex flex-col gap-1 p-2">
      {problem !== null && (
        <div role="alert" className="flex items-center gap-2 rounded-md border border-destructive/40 bg-background p-2 text-sm shadow">
          <span className="flex-1">
            {problem.kind === "conflict" ? "This sheet was changed by someone else, so your last change was not saved. Reload to see the latest version." : problem.message}
            {problem.kind === "conflict" && unsent > 0 ? ` ${unsent} unsaved ${unsent === 1 ? "entry is" : "entries are"} kept for you to copy.` : ""}
          </span>
          {(problem.kind === "conflict" || problem.code === "session_expired" || problem.code === "version_too_old") && (
            <Button type="button" size="sm" onClick={ops.reload}>
              Reload
            </Button>
          )}
          <Button type="button" size="sm" variant="ghost" onClick={ops.dismissProblem}>
            Dismiss
          </Button>
        </div>
      )}
      {notice !== null && (
        <div role="status" className="flex items-center gap-2 rounded-md border bg-background p-2 text-sm shadow">
          <span className="flex-1">{notice}</span>
          <Button type="button" size="sm" variant="ghost" onClick={ops.dismissNotice}>
            Dismiss
          </Button>
        </div>
      )}
      {keepFailed && (
        <p role="status" className="rounded-md border bg-background p-2 text-sm shadow">
          Your latest changes are not kept if this page reloads or closes, because this browser cannot store them. Keep typing as usual; they are saved as they are sent.
        </p>
      )}
      {kept !== null && (
        <section aria-label="Unsaved changes" className="rounded-md border bg-background p-2 text-sm shadow">
          <p className="font-medium">
            {kept.total} unsaved {kept.total === 1 ? "change" : "changes"} that did not reach the workbook.
          </p>
          <ul className="max-h-32 overflow-auto font-mono text-xs">
            {kept.rows.map((r, i) => (
              <li key={i}>
                {r.tab === "" ? "" : `${r.tab}!`}
                {r.cell}: {r.text}
                {r.now !== "" && r.now !== r.text ? <span className="text-muted-foreground"> (now: {r.now})</span> : null}
              </li>
            ))}
          </ul>
          {kept.why !== null && <p className="mt-1 text-xs text-muted-foreground">{kept.why}</p>}
          {asking ? (
            <div role="alertdialog" aria-label="Discard unsaved changes" className="mt-1 flex flex-wrap items-center gap-2">
              <span>
                Discard {kept.total} unsaved {kept.total === 1 ? "change" : "changes"}? They cannot be brought back.
                {copied === "failed" ? " They were not copied." : ""}
              </span>
              <Button type="button" size="sm" onClick={() => setAsking(false)}>
                Keep them
              </Button>
              <Button
                type="button"
                size="sm"
                variant="destructive"
                onClick={() => {
                  setAsking(false);
                  ops.discardKept();
                }}
              >
                Yes, discard
              </Button>
            </div>
          ) : (
            <div className="mt-1 flex flex-wrap gap-2">
              {kept.canReapply && (
                <Button type="button" size="sm" onClick={() => void ops.reapplyKept()}>
                  Reapply
                </Button>
              )}
              <Button
                type="button"
                size="sm"
                variant={kept.canReapply ? "outline" : "default"}
                onClick={() => {
                  const text = kept.copyText;
                  const write = navigator.clipboard === undefined ? Promise.reject(new Error("no clipboard")) : navigator.clipboard.writeText(text);
                  void write.then(
                    () => setCopied("yes"),
                    () => setCopied("failed"),
                  );
                }}
              >
                Copy all
              </Button>
              <Button type="button" size="sm" variant="ghost" onClick={() => setAsking(true)}>
                Discard
              </Button>
              {copied === "yes" && (
                <span role="status" className="self-center text-xs text-muted-foreground">
                  Copied
                </span>
              )}
              {copied === "failed" && (
                <span role="alert" className="self-center text-xs text-destructive">
                  Could not copy: this browser did not allow it. Select the list above and copy it by hand before you discard it.
                </span>
              )}
            </div>
          )}
        </section>
      )}
    </div>
  );
}
