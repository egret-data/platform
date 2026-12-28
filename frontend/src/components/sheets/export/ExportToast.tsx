import { useEffect, useRef, useState } from "react";
import { Download, Loader2, X } from "lucide-react";
import type { ExportJob, ExportWarning, ExportWarningCode } from "@/api/generated/model";
import { cn } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { isActive, type ExportEntry } from "./useExportJob";

/** Spec §6.3: what an expired or used-up download says. */
export const EXPORT_GONE_TEXT = "This download has expired or was already used. Export again.";
/** Spec §6.3: what a job that ran past the 10-minute budget says. */
export const EXPORT_TIMEOUT_TEXT = "The export took more than 10 minutes. Add a filter or export fewer columns.";
export const FAILED_TEXT = "The export failed. Try again.";

/** A failed job's sentence, chosen by its fixed `error.code` (the server text is never shown raw). */
const JOB_ERROR_TEXT: Record<string, string> = { export_timeout: EXPORT_TIMEOUT_TEXT, export_gone: EXPORT_GONE_TEXT };

const count = (n: number) => n.toLocaleString("en-US");

/** The capped-rows warning (spec §6.2); the cap is the number of rows the file holds. */
export function truncatedText(rows: number): string {
  return `Only the first ${count(rows)} rows were exported (workspace limit).`;
}

function line(job: ExportJob): string {
  switch (job.state) {
    case "queued":
    case "running":
      return `Exporting ${job.file_name}… ${count(job.rows_written)} rows`;
    case "done":
      return `Downloaded ${job.file_name}`;
    case "cancelled":
      return "Export cancelled";
    default:
      return job.file_name;
  }
}

/** Why a job did not finish, or null. */
function failure(entry: ExportEntry): string | null {
  if (entry.error !== null) return entry.error;
  const job = entry.job;
  if (job?.state === "failed") return JOB_ERROR_TEXT[job.error?.code ?? ""] ?? FAILED_TEXT;
  if (job?.state === "expired") return EXPORT_GONE_TEXT;
  return null;
}

/** Rows of a table that are not in the file, first; then what else the file has differently; then what is only good to know. */
const RANK: Partial<Record<ExportWarningCode, number>> = { table_not_exported: 0, table_rows_not_exported: 1, table_latest_data: 3 };
const rank = (w: ExportWarning) => RANK[w.code] ?? 2;
/** Notes shown at once: a sheet can have many tables, and each may have its own. */
const SHOWN_NOTES = 3;

/** What a finished file holds differently from the tab. The place is there while the export runs, so a screen reader hears what comes into it. */
function ExportNotes({ job }: { job: ExportJob }) {
  const [all, setAll] = useState(false);
  const firstMore = useRef<HTMLLIElement | null>(null);
  // The button that had the focus is gone.
  useEffect(() => {
    if (all) firstMore.current?.focus();
  }, [all]);
  const done = job.state === "done";
  const notes = done ? [...(job.warnings ?? [])].sort((a, b) => rank(a) - rank(b)) : [];
  const more = all ? 0 : notes.length - SHOWN_NOTES;
  return (
    <div aria-live="polite" data-name="export-notes" className="space-y-1 text-xs">
      {done && job.truncated && <p className="text-foreground">{truncatedText(job.rows_written)}</p>}
      {notes.length > 0 && (
        <ul aria-label={`Notes on ${job.file_name}`} className="max-h-60 space-y-1 overflow-y-auto">
          {notes.slice(0, more > 0 ? SHOWN_NOTES : undefined).map((note, i) => (
            <li
              // The list never changes order, and two notes may have the same words.
              key={i}
              ref={i === SHOWN_NOTES ? firstMore : undefined}
              tabIndex={i === SHOWN_NOTES ? -1 : undefined}
              className={cn("break-words outline-none", note.code === "table_latest_data" ? "text-muted-foreground" : "text-foreground")}
            >
              {rank(note) < 2 ? <span className="font-medium">Missing: </span> : note.code === "table_latest_data" ? <span className="font-medium">Note: </span> : null}
              {note.message}
            </li>
          ))}
        </ul>
      )}
      {more > 0 && (
        <Button type="button" size="sm" variant="link" className="h-auto p-0 text-xs" onClick={() => setAll(true)}>
          {`Show ${more} more ${more === 1 ? "note" : "notes"}`}
        </Button>
      )}
    </div>
  );
}

/**
 * The downloads toast (S4 F3): one line per export with rows written and Cancel while it runs, the capped-rows warning
 * and what the file leaves out when done, and the server's sentence when it failed. It belongs to the workbook screen, so switching tabs keeps it.
 */
export function ExportToast({ entries, onCancel, onDismiss }: { entries: readonly ExportEntry[]; onCancel: (key: number) => void; onDismiss: (key: number) => void }) {
  if (entries.length === 0) return null;
  return (
    <section aria-label="Downloads" className="fixed bottom-4 right-4 z-50 flex w-80 flex-col gap-2">
      {entries.map(entry => {
        const job = entry.job;
        const name = job?.file_name ?? "export";
        const why = failure(entry);
        const running = isActive(entry) || (job === null && why === null);
        return (
          <div key={entry.key} className="flex items-start gap-2 rounded-md border bg-background p-3 text-sm shadow-md">
            {running ? <Loader2 aria-hidden className="mt-0.5 h-4 w-4 shrink-0 animate-spin" /> : <Download aria-hidden className="mt-0.5 h-4 w-4 shrink-0" />}
            <div className="min-w-0 flex-1 space-y-1">
              <p role="status" className="break-words">
                {job === null ? (why === null ? "Starting export…" : "Export not started") : line(job)}
              </p>
              {job !== null && <ExportNotes job={job} />}
              {why !== null && (
                <p role="alert" className="text-xs text-destructive">
                  {why}
                </p>
              )}
            </div>
            {running && job !== null ? (
              <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs" aria-label={`Cancel export of ${name}`} onClick={() => onCancel(entry.key)}>
                Cancel
              </Button>
            ) : (
              !running && (
                <Button type="button" size="icon" variant="ghost" className="h-6 w-6" aria-label={`Dismiss ${name}`} onClick={() => onDismiss(entry.key)}>
                  <X aria-hidden className="h-3.5 w-3.5" />
                </Button>
              )
            )}
          </div>
        );
      })}
    </section>
  );
}
