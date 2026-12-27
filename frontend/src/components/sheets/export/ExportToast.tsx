import { Download, Loader2, X } from "lucide-react";
import type { ExportJob } from "@/api/generated/model";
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
              {job?.state === "done" && job.truncated && <p className="text-xs text-warning">{truncatedText(job.rows_written)}</p>}
              {job?.state === "done" &&
                (job.warnings ?? []).map(w => (
                  <p key={w.message} className="break-words text-xs text-warning">
                    {w.message}
                  </p>
                ))}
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
