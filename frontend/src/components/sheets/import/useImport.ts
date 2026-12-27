import { useCallback, useEffect, useRef, useState } from "react";
import type { ImportCommit, ImportPreview, ImportResult, SheetTab, SheetsGetImportParams } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { sheetsCommitImport, sheetsDeleteImport, sheetsGetImport, sheetsUploadImport } from "@/api/generated/sheets/sheets";
import { errorText } from "@/lib/errorText";
import { OPEN_GATE, type LeaseGate } from "../collab/gate";
import { leaseCode } from "../collab/leaseErrors";
import { lateNotices } from "./importNotices";

/** Where one import is (S4 F4): nothing open, the file going up, its preview, or an upload the server refused. */
export type ImportState =
  | { phase: "idle" }
  | { phase: "uploading"; fileName: string }
  | { phase: "preview"; fileName: string; preview: ImportPreview; busy: "refetch" | "commit" | null; error: string | null }
  | { phase: "failed"; fileName: string; error: string };

export interface ImportFlow {
  state: ImportState;
  /** Uploads a picked or dropped file and opens its preview. */
  upload: (file: File) => void;
  /** Re-reads the preview for another worksheet (XLSX) or another encoding and delimiter (CSV). */
  refetch: (params: SheetsGetImportParams) => void;
  /** Stores the upload as a sheet tab with the confirmed choices; the new tab, or null when the server refused (the sentence shows). */
  commit: (body: ImportCommit) => Promise<ImportResult | null>;
  /** Closes the dialog; an upload that has a preview is deleted on the server. A commit under way still lands (`onImported`). */
  cancel: () => void;
}

export interface ImportOptions {
  /** The workspace's `import_max_mb`: a larger file is refused before it goes up. */
  maxMb: number;
  /** Gets the tab the server stored, even when the dialog was closed while Import was running, and what the preview had not said (`lateNotices`). */
  onImported: (tab: SheetTab, late: string[], fileName: string) => void;
  /** The edit lease: a tab that has it must send it, or the server takes the import for another tab's. */
  gate?: LeaseGate;
}

/** The extensions and types the file picker accepts (the server reads XLSX, CSV and TSV). */
export const IMPORT_ACCEPT = ".xlsx,.csv,.tsv,text/csv,text/tab-separated-values,application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const ACCEPTED = IMPORT_ACCEPT.split(",");
const EXTENSIONS = ACCEPTED.filter(a => a.startsWith("."));
const TYPES = ACCEPTED.filter(a => !a.startsWith("."));
/** The server's sentences for `415 import_format` and `413 import_too_large` (spec §5). */
export const IMPORT_FORMAT_TEXT = "Save the file as .xlsx or .csv and try again.";
const MB = 1024 * 1024;
export const importTooLargeText = (bytes: number, limitMb: number) => `This file is ${Math.ceil(bytes / MB)} MB; the limit is ${limitMb} MB.`;

/**
 * Why `file` cannot be imported, in the server's words, or null when it may go up. Its extension decides (any case); the
 * browser's type, which follows the OS's guess (a `.txt` may come typed `text/csv`), counts only for a name without one.
 */
export function importRefusal(file: Pick<File, "name" | "type" | "size">, maxMb: number): string | null {
  const name = file.name.toLowerCase();
  const dot = name.lastIndexOf(".");
  const fits = dot > 0 ? EXTENSIONS.includes(name.slice(dot)) : TYPES.includes(file.type);
  if (!fits) return IMPORT_FORMAT_TEXT;
  if (file.size > maxMb * MB) return importTooLargeText(file.size, maxMb);
  return null;
}

const UPLOAD_FAILED = "The file could not be read. Try again.";
const COMMIT_FAILED = "The file could not be imported. Try again.";

/**
 * One import at a time: upload → preview (re-fetched per sheet or encoding) → commit or cancel. A reply that lands after
 * the flow moved on (cancelled, or a newer upload or re-fetch) is ignored, and an upload nobody will see is deleted; a
 * commit always hands its tab to `onImported`.
 */
export function useImport(ws: string, workbookId: string, { maxMb, onImported, gate = OPEN_GATE }: ImportOptions): ImportFlow {
  const [state, setState] = useState<ImportState>({ phase: "idle" });
  const handOver = useRef(onImported);
  const gateNow = useRef(gate);
  useEffect(() => {
    handOver.current = onImported;
    gateNow.current = gate;
  });
  const run = useRef(0);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const current = useRef(state);
  useEffect(() => {
    current.current = state;
  });

  // The server keeps an upload for an hour; one nobody will import goes now. A failed delete changes nothing the person can act on.
  const forget = useCallback((importId: string) => void sheetsDeleteImport(ws, workbookId, importId).catch(() => undefined), [ws, workbookId]);

  const upload = useCallback(
    (file: File) => {
      const open = current.current;
      const mine = ++run.current;
      // A new file replaces the preview that was open; its upload goes now.
      if (open.phase === "preview" && open.busy !== "commit") forget(open.preview.id);
      const refusal = importRefusal(file, maxMb);
      if (refusal !== null) {
        setState({ phase: "failed", fileName: file.name, error: refusal });
        return;
      }
      setState({ phase: "uploading", fileName: file.name });
      sheetsUploadImport(ws, workbookId, { file }).then(
        reply => {
          if (!alive.current || run.current !== mine) {
            // Cancelled or replaced while it went up: nobody will see this upload.
            forget((reply.data as ImportPreview).id);
            return;
          }
          setState({ phase: "preview", fileName: file.name, preview: reply.data as ImportPreview, busy: null, error: null });
        },
        (error: unknown) => {
          if (!alive.current || run.current !== mine) return;
          setState({ phase: "failed", fileName: file.name, error: errorText(error, UPLOAD_FAILED) });
        },
      );
    },
    [ws, workbookId, maxMb, forget],
  );

  const refetch = useCallback(
    (params: SheetsGetImportParams) => {
      const open = current.current;
      if (open.phase !== "preview") return;
      const mine = ++run.current;
      setState({ ...open, busy: "refetch", error: null });
      sheetsGetImport(ws, workbookId, open.preview.id, params).then(
        reply => {
          if (!alive.current || run.current !== mine) return;
          setState(s => (s.phase === "preview" ? { ...s, preview: reply.data as ImportPreview, busy: null } : s));
        },
        (error: unknown) => {
          if (!alive.current || run.current !== mine) return;
          setState(s => (s.phase === "preview" ? { ...s, busy: null, error: errorText(error, UPLOAD_FAILED) } : s));
        },
      );
    },
    [ws, workbookId],
  );

  const commit = useCallback(
    async (body: ImportCommit): Promise<ImportResult | null> => {
      const open = current.current;
      if (open.phase !== "preview") return null;
      const mine = ++run.current;
      setState({ ...open, busy: "commit", error: null });
      const lease = gateNow.current;
      try {
        if (!(await lease.ensure())) throw new ApiError(409, lease.refusal() ?? "Someone else is editing this workbook.", "edit_locked");
        const reply = await sheetsCommitImport(ws, workbookId, open.preview.id, body, { headers: lease.headers(body) });
        if (!alive.current) return null;
        const result = reply.data as ImportResult;
        // The server stored the tab: it goes into the workbook even if the dialog was closed meanwhile.
        handOver.current(result.tab, lateNotices(open.preview, result, body.keep_formats ?? true), open.fileName);
        if (run.current === mine) setState({ phase: "idle" });
        return result;
      } catch (error) {
        const code = leaseCode(error);
        if (code !== null && error instanceof ApiError && error.body !== undefined) lease.refused(code, error.body);
        if (alive.current && run.current === mine) setState(s => (s.phase === "preview" ? { ...s, busy: null, error: errorText(error, COMMIT_FAILED) } : s));
        return null;
      } finally {
        // Each press of Import is a write of its own.
        lease.settle(body);
      }
    },
    [ws, workbookId],
  );

  const cancel = useCallback(() => {
    const open = current.current;
    run.current++;
    setState({ phase: "idle" });
    // An upload being committed is the server's now: deleting it would race the commit, whose tab still lands.
    if (open.phase === "preview" && open.busy !== "commit") forget(open.preview.id);
  }, [forget]);

  return { state, upload, refetch, commit, cancel };
}
