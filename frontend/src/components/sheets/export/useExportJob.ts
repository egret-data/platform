import { useCallback, useEffect, useRef, useState } from "react";
import type { CellRange, ExportFormat, ExportJob, ExportScope } from "@/api/generated/model";
import { getSheetsDownloadExportUrl, sheetsCancelExport, sheetsGetExport, sheetsStartExport } from "@/api/generated/sheets/sheets";
import { errorText } from "@/lib/errorText";

/** What one export sends: the tab (source id), the format, and the selection for scope `selection`. */
export interface ExportTarget {
  tab: string;
  format: ExportFormat;
  scope: ExportScope;
  selection: CellRange | null;
  /** The data tab's open session, so the file holds the snapshot on screen; null on other tabs. */
  session: string | null;
}

/** One line of the downloads toast: the job as last read, or why it could not start or be read. */
export interface ExportEntry {
  key: number;
  job: ExportJob | null;
  error: string | null;
}

/** How often a queued or running job is read again. */
export const EXPORT_POLL_MS = 1000;

const ACTIVE = new Set<ExportJob["state"]>(["queued", "running"]);

export function isActive(entry: ExportEntry): boolean {
  return entry.error === null && entry.job !== null && ACTIVE.has(entry.job.state);
}

/** The browser's own download of the file URL: same origin, so the auth cookie goes with it. */
export function downloadByAnchor(url: string, fileName: string): void {
  const a = document.createElement("a");
  a.href = url;
  a.download = fileName;
  a.rel = "noopener";
  document.body.appendChild(a);
  a.click();
  a.remove();
}

interface Options {
  /** Replaced in tests; the default clicks an anchor. */
  download?: (url: string, fileName: string) => void;
}

/**
 * The export jobs this screen started (S4 F3): each is read every second while queued or running, and its file is
 * downloaded once when it is done (the file URL works once: a second GET answers 410). Nothing resumes after a reload:
 * the job expires on the server. Polling stops when the screen unmounts.
 */
export function useExportJobs(ws: string, workbookId: string, { download = downloadByAnchor }: Options = {}) {
  const [entries, setEntries] = useState<ExportEntry[]>([]);
  const nextKey = useRef(1);
  const alive = useRef(true);
  // Jobs whose file was handed to the browser, and jobs the person cancelled: a late poll reply changes neither.
  const downloaded = useRef(new Set<string>());
  const cancelled = useRef(new Set<number>());
  const downloadRef = useRef(download);
  useEffect(() => {
    downloadRef.current = download;
  });
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const update = useCallback((key: number, patch: Partial<ExportEntry>) => {
    if (!alive.current || cancelled.current.has(key)) return;
    setEntries(list => list.map(e => (e.key === key ? { ...e, ...patch } : e)));
  }, []);

  const start = useCallback(
    (target: ExportTarget) => {
      const key = nextKey.current++;
      setEntries(list => [...list, { key, job: null, error: null }]);
      const body = { format: target.format, scope: target.scope, selection: target.selection, session: target.session };
      sheetsStartExport(ws, workbookId, target.tab, body).then(
        reply => update(key, { job: reply.data as ExportJob }),
        (error: unknown) => update(key, { error: errorText(error, "The export could not start. Try again.") }),
      );
    },
    [update, workbookId, ws],
  );

  // One timer for every active job; each reply changes `entries` and schedules the next read.
  useEffect(() => {
    const active = entries.filter(isActive);
    if (active.length === 0) return;
    const timer = setTimeout(() => {
      for (const entry of active) {
        const id = entry.job!.id;
        sheetsGetExport(ws, workbookId, id).then(
          reply => update(entry.key, { job: reply.data as ExportJob }),
          (error: unknown) => update(entry.key, { error: errorText(error, "The export could not be read. Export again.") }),
        );
      }
    }, EXPORT_POLL_MS);
    return () => clearTimeout(timer);
  }, [entries, update, workbookId, ws]);

  // A done job's file is handed to the browser once.
  useEffect(() => {
    for (const entry of entries) {
      const job = entry.job;
      if (job === null || job.state !== "done" || downloaded.current.has(job.id)) continue;
      downloaded.current.add(job.id);
      downloadRef.current(getSheetsDownloadExportUrl(ws, workbookId, job.id), job.file_name);
    }
  }, [entries, workbookId, ws]);

  const cancel = useCallback(
    (key: number) => {
      const entry = entries.find(e => e.key === key);
      if (entry?.job == null) return;
      const job = entry.job;
      cancelled.current.add(key);
      setEntries(list => list.map(e => (e.key === key ? { ...e, job: { ...job, state: "cancelled" } } : e)));
      sheetsCancelExport(ws, workbookId, job.id).catch((error: unknown) => {
        if (alive.current) setEntries(list => list.map(e => (e.key === key ? { ...e, error: errorText(error, "The export could not be cancelled.") } : e)));
      });
    },
    [entries, workbookId, ws],
  );

  const dismiss = useCallback((key: number) => setEntries(list => list.filter(e => e.key !== key)), []);

  return { entries, start, cancel, dismiss };
}
