import { useCallback, useEffect, useRef, useState } from "react";
import type { ImportCommit, ImportPreview, ImportResult, SheetsGetImportParams } from "@/api/generated/model";
import { sheetsCommitImport, sheetsDeleteImport, sheetsGetImport, sheetsUploadImport } from "@/api/generated/sheets/sheets";
import { errorText } from "@/lib/errorText";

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
  /** Closes the dialog; an upload that has a preview is deleted on the server. */
  cancel: () => void;
}

const UPLOAD_FAILED = "The file could not be read. Try again.";
const COMMIT_FAILED = "The file could not be imported. Try again.";

/**
 * One import at a time: upload → preview (re-fetched per sheet or encoding) → commit or cancel. A reply that lands after
 * the flow moved on (cancelled, or a newer re-fetch) is ignored.
 */
export function useImport(ws: string, workbookId: string): ImportFlow {
  const [state, setState] = useState<ImportState>({ phase: "idle" });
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

  const upload = useCallback(
    (file: File) => {
      const mine = ++run.current;
      setState({ phase: "uploading", fileName: file.name });
      sheetsUploadImport(ws, workbookId, { file }).then(
        reply => {
          if (!alive.current || run.current !== mine) return;
          setState({ phase: "preview", fileName: file.name, preview: reply.data as ImportPreview, busy: null, error: null });
        },
        (error: unknown) => {
          if (!alive.current || run.current !== mine) return;
          setState({ phase: "failed", fileName: file.name, error: errorText(error, UPLOAD_FAILED) });
        },
      );
    },
    [ws, workbookId],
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
      try {
        const reply = await sheetsCommitImport(ws, workbookId, open.preview.id, body);
        if (!alive.current || run.current !== mine) return null;
        setState({ phase: "idle" });
        return reply.data as ImportResult;
      } catch (error) {
        if (alive.current && run.current === mine) setState(s => (s.phase === "preview" ? { ...s, busy: null, error: errorText(error, COMMIT_FAILED) } : s));
        return null;
      }
    },
    [ws, workbookId],
  );

  const cancel = useCallback(() => {
    const open = current.current;
    run.current++;
    setState({ phase: "idle" });
    // The server keeps an upload for an hour; a cancelled one goes now. A failed delete changes nothing the person can act on.
    if (open.phase === "preview") void sheetsDeleteImport(ws, workbookId, open.preview.id).catch(() => undefined);
  }, [ws, workbookId]);

  return { state, upload, refetch, commit, cancel };
}
